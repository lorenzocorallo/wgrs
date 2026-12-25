//! A stand-in for `wgrsd` to work on the window without root and without WireGuard.
//!
//! ```sh
//! cargo build && cargo run --example demo-daemon -- target/debug/wgrs
//! cargo run --example demo-daemon -- --scenario many target/debug/wgrs
//! ```
//!
//! It starts a private message bus, serves made-up tunnels from memory and runs the given command
//! with `DBUS_SYSTEM_BUS_ADDRESS` pointing there. Without a command it prints the address and
//! waits. Scenarios: `normal`, `empty`, `many` (500 tunnels), `peers` (one of them with 2000 peers),
//! `extremes` (the longest texts there can be, and nothing at all), `denied` (every call is refused) and
//! `absent` (the service is not installed).
//!
//! The settings and the session bus are the real ones, so close a running wgrs first, and set
//! `XDG_CONFIG_HOME` to keep your settings as they are.
//!
//! Some of the tunnels misbehave: `unresolvable` never connects, `locked` acts as if the password
//! prompt was dismissed and cannot be imported, `shared` is changed by somebody else right after it
//! was opened, `office` failed at boot, and `old-server` has a config with a problem: it connects, but
//! cannot be disconnected or deleted. Tunnels with very long commands cannot be imported all at once.

use async_io::Timer;
use std::{
    collections::BTreeSet,
    collections::hash_map::DefaultHasher,
    env, error,
    f64::consts::TAU,
    fmt::Write as _,
    future,
    hash::{Hash as _, Hasher as _},
    io::{BufRead as _, BufReader},
    process::{Command, ExitCode, Stdio},
    sync::Mutex,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use wgrs_common::dbus::{
    Error, NamedConfig, Outcome, PATH, PeerInfo, PeerStats, SERVICE, SaveRequest, TunnelInfo, TunnelStats,
};
use wgrs_core::{SecretKey, TunnelName, parse};
use zbus::{DBusError as _, object_server::SignalEmitter};

type Result<T, E = Error> = std::result::Result<T, E>;

/// As long and wide as a name can be, and it cannot connect.
const LONGEST: &str = "WWWWWWWWWWWWWWW";

struct Tunnel {
    name: String,
    config: String,
    autostart: bool,
    connected: Option<Instant>,
    failure: &'static str,
    /// Counts the requests, so that a disconnect can end a connection attempt.
    request: u64,
}

impl Tunnel {
    fn new(name: &str, config: String) -> Self {
        Self { name: name.into(), config, autostart: false, connected: None, failure: "", request: 0 }
    }

    fn connected(mut self, since: Duration) -> Self {
        self.connected = Instant::now().checked_sub(since).or(Some(Instant::now()));
        self
    }

    fn etag(&self) -> String {
        let mut hasher = DefaultHasher::new();
        self.config.hash(&mut hasher);
        format!("{:x}", hasher.finish())
    }

    fn info(&self) -> TunnelInfo {
        let parsed = parse(&self.config);
        let problem = parsed.first_error().map(|e| format!("line {}: {}", e.line + 1, e.message));
        let interface = parsed.config.interface;
        let peers = parsed.config.peers.into_iter().map(|peer| PeerInfo {
            public_key: peer.public_key.to_string(),
            endpoint: peer.endpoint.unwrap_or_default(),
            allowed_ips: peer.allowed_ips.iter().map(|ip| ip.to_string()).collect(),
            persistent_keepalive: peer.persistent_keepalive.unwrap_or(0),
            has_preshared_key: peer.preshared_key.is_some(),
        });
        TunnelInfo {
            name: self.name.clone(),
            active: self.connected.is_some(),
            autostart: self.autostart,
            has_hooks: !interface.hooks.is_empty(),
            problem: problem.unwrap_or_default(),
            etag: self.etag(),
            public_key: interface.private_key.map(|key| key.public_key().to_string()).unwrap_or_default(),
            addresses: interface.addresses.iter().map(|address| address.to_string()).collect(),
            dns: interface.dns,
            listen_port: interface.listen_port.unwrap_or(0),
            mtu: interface.mtu.unwrap_or(0),
            peers: peers.collect(),
            failure: self.failure.into(),
        }
    }

    fn stats(&self, since: Instant) -> TunnelStats {
        let time = since.elapsed().as_secs_f64();
        let info = self.info();
        // Nobody uses this one: only what keeps the connection open.
        let is_idle = self.name == "phone";
        let peers = info.peers.into_iter().enumerate().map(|(index, peer)| {
            let size = 1.4e6 / (1 + index * index) as f64;
            // The integral of a rate that swings around its mean in two rhythms.
            let swing = |every: f64| every / TAU * (1. - (time * TAU / every).cos());
            // And a download of six seconds that comes back.
            let burst = |every: f64| (time / every).floor() + (time % every / 6.).min(1.);
            let total = |mean: f64| match is_idle {
                true => (time / 25.).floor() as u64 * 148,
                false => (mean * (time + 0.6 * swing(23.) + 0.35 * swing(7.) + 40. * burst(47.))) as u64,
            };
            let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
            let silent = index % 5 == 3 || self.name == "no-answer";
            PeerStats {
                public_key: peer.public_key,
                endpoint: if silent { String::new() } else { format!("203.0.113.{}:51820", index + 10) },
                last_handshake: if silent { 0 } else { now - time as u64 % 125 },
                received: if silent { 0 } else { total(size) },
                sent: if silent { 0 } else { total(size / 12.) },
            }
        });
        let listen_port = if info.listen_port == 0 { 41194 } else { info.listen_port };
        TunnelStats { name: self.name.clone(), listen_port, peers: peers.collect() }
    }
}

struct Manager {
    tunnels: Mutex<Vec<Tunnel>>,
    denied: bool,
}

fn not_found(name: &str) -> Error {
    Error::NotFound(format!("there is no tunnel named {name}"))
}

impl Manager {
    fn with<T>(&self, name: &str, f: impl FnOnce(&mut Tunnel) -> T) -> Result<T> {
        let mut tunnels = self.tunnels.lock().unwrap();
        tunnels.iter_mut().find(|tunnel| tunnel.name == name).map(f).ok_or_else(|| not_found(name))
    }

    fn authorize(&self, names: &[String]) -> Result<()> {
        match self.denied || names.iter().any(|name| name == "locked") {
            true => Err(Error::NotAuthorized("authentication was cancelled".into())),
            false => Ok(()),
        }
    }

    fn import(&self, name: &str, config: String, overwrite: bool) -> Result<()> {
        TunnelName::new(name).map_err(|error| Error::InvalidName(error.to_string()))?;
        if name == "locked" {
            return Err(Error::Failed("the file is locked".into()));
        }
        if let Some(error) = parse(&config).first_error() {
            return Err(Error::InvalidConfig(format!("line {}: {}", error.line + 1, error.message)));
        }
        let mut tunnels = self.tunnels.lock().unwrap();
        match tunnels.iter_mut().find(|tunnel| tunnel.name == name) {
            Some(_) if !overwrite => {
                return Err(Error::Exists(format!("a tunnel named {name} already exists")));
            }
            Some(tunnel) => tunnel.config = config,
            None => tunnels.push(Tunnel::new(name, config)),
        }
        Ok(())
    }

    async fn activate(&self, name: &str, active: bool) -> Result<(), String> {
        let request = self
            .with(name, |tunnel| {
                tunnel.failure = "";
                tunnel.request += 1;
                tunnel.request
            })
            .map_err(|error| error.to_string())?;
        if !active {
            pause(400).await;
            if name == "old-server" {
                return Err("wg-quick: the interface is busy".into());
            }
            return self.with(name, |tunnel| tunnel.connected = None).map_err(|error| error.to_string());
        }
        if name == LONGEST {
            // As much as wgrsd takes from the log of a unit.
            let line = format!("Error: {}", "/very-long-path".repeat(20));
            return Err([&line[..200]; 3].join("; "));
        }
        let steps = if name == "unresolvable" { 80 } else { 10 };
        for _ in 0..steps {
            pause(100).await;
            if !self.with(name, |tunnel| tunnel.request == request).unwrap_or(false) {
                return Err("the connection attempt was cancelled".into());
            }
        }
        if name == "unresolvable" {
            return Err("Name or service not known: `vpn.nowhere.invalid:51820'".into());
        }
        self.with(name, |tunnel| tunnel.connected = Some(Instant::now())).map_err(|error| error.to_string())
    }
}

async fn pause(milliseconds: u64) {
    Timer::after(Duration::from_millis(milliseconds)).await;
}

#[zbus::interface(name = "io.github.lorenzocorallo.Wgrs1")]
impl Manager {
    async fn list_tunnels(&self) -> Result<Vec<TunnelInfo>> {
        pause(15).await;
        self.authorize(&[])?;
        let mut tunnels: Vec<_> = self.tunnels.lock().unwrap().iter().map(Tunnel::info).collect();
        tunnels.sort_by_cached_key(|tunnel| (tunnel.name.to_ascii_lowercase(), tunnel.name.clone()));
        Ok(tunnels)
    }

    async fn stats(&self) -> Result<Vec<TunnelStats>> {
        self.authorize(&[])?;
        let tunnels = self.tunnels.lock().unwrap();
        Ok(tunnels.iter().filter_map(|tunnel| Some(tunnel.stats(tunnel.connected?))).collect())
    }

    async fn set_active(&self, names: Vec<String>, active: bool) -> Result<Vec<Outcome>> {
        self.authorize(&names)?;
        let work = names.into_iter().map(async |name| {
            let error = self.activate(&name, active).await.err().unwrap_or_default();
            Outcome { name, error }
        });
        Ok(futures::future::join_all(work).await)
    }

    async fn read_configs(&self, names: Vec<String>) -> Result<Vec<NamedConfig>> {
        self.authorize(&[])?;
        pause(100).await;
        let read = |name: String| {
            let config = self.with(&name, |tunnel| {
                let config = tunnel.config.clone();
                let change = "# changed by somebody else\n";
                if name == "shared" && !config.contains(change) {
                    tunnel.config += change;
                }
                config
            })?;
            Ok(NamedConfig { name, config })
        };
        names.into_iter().map(read).collect()
    }

    async fn save_tunnel(
        &self,
        request: SaveRequest,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> Result<String> {
        let SaveRequest { name, config, replaces, etag, reconnect } = request;
        self.authorize(&[name.clone(), replaces.clone()])?;
        pause(300).await;
        TunnelName::new(&name).map_err(|error| Error::InvalidName(error.to_string()))?;
        let parsed = parse(&config);
        if let Some(error) = parsed.first_error() {
            return Err(Error::InvalidConfig(format!("line {}: {}", error.line + 1, error.message)));
        }
        if replaces != name && self.with(&name, |_| ()).is_ok() {
            return Err(Error::Exists(format!("a tunnel named {name} already exists")));
        }
        let (etag, was_active) = if replaces.is_empty() {
            let tunnel = Tunnel::new(&name, config);
            let etag = tunnel.etag();
            self.tunnels.lock().unwrap().push(tunnel);
            (etag, false)
        } else {
            self.with(&replaces, |tunnel| {
                if tunnel.etag() != etag {
                    return Err(Error::Conflict(format!("{replaces} was changed since you opened it")));
                }
                if tunnel.connected.is_some() && !reconnect && parsed.config.interface.save_config {
                    return Err(Error::Failed("with SaveConfig, save and reconnect".into()));
                }
                tunnel.name = name.clone();
                tunnel.config = config;
                tunnel.failure = "";
                Ok((tunnel.etag(), tunnel.connected.is_some()))
            })??
        };
        emitter.tunnels_changed().await?;
        if reconnect && was_active {
            self.activate(&name, false).await.map_err(Error::Failed)?;
            let connected = self.activate(&name, true).await;
            connected.map_err(|error| Error::Failed(format!("saved, but not connected: {error}")))?;
        }
        Ok(etag)
    }

    async fn import_tunnels(
        &self,
        tunnels: Vec<NamedConfig>,
        overwrite: bool,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> Result<Vec<Outcome>> {
        self.authorize(&[])?;
        let configs = tunnels.iter().map(|tunnel| parse(&tunnel.config).config);
        let commands: BTreeSet<_> =
            configs.flat_map(|config| config.interface.hooks).map(|hook| hook.command).collect();
        if commands.iter().map(String::len).sum::<usize>() > 1500 {
            let message =
                "the commands are too long to show in the password prompt, import fewer tunnels at once";
            return Err(Error::Failed(message.into()));
        }
        pause(400).await;
        let import = |NamedConfig { name, config }| {
            let error = self.import(&name, config, overwrite).err();
            let error = error.as_ref().and_then(|error| error.description()).unwrap_or_default().to_owned();
            Outcome { name, error }
        };
        let outcomes = tunnels.into_iter().map(import).collect();
        emitter.tunnels_changed().await?;
        Ok(outcomes)
    }

    async fn delete_tunnels(
        &self,
        names: Vec<String>,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> Result<Vec<Outcome>> {
        self.authorize(&names)?;
        pause(500).await;
        let stays = |name: &str| name == "old-server";
        self.tunnels.lock().unwrap().retain(|tunnel| stays(&tunnel.name) || !names.contains(&tunnel.name));
        emitter.tunnels_changed().await?;
        let outcome = |name: String| {
            let error = if stays(&name) { "wg-quick: the interface is busy" } else { "" };
            Outcome { name, error: error.into() }
        };
        Ok(names.into_iter().map(outcome).collect())
    }

    async fn set_autostart(
        &self,
        name: String,
        enabled: bool,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> Result<()> {
        self.authorize(std::slice::from_ref(&name))?;
        pause(300).await;
        self.with(&name, |tunnel| tunnel.autostart = enabled)?;
        emitter.tunnels_changed().await?;
        Ok(())
    }

    #[zbus(signal)]
    async fn tunnels_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

fn private_key() -> String {
    SecretKey::generate().expect("the system has randomness").to_base64().to_string()
}

fn public_key() -> String {
    SecretKey::generate().expect("the system has randomness").public_key().to_string()
}

fn config(interface: &str, peers: &[&str]) -> String {
    let mut config = format!("[Interface]\nPrivateKey = {}\n{interface}\n", private_key());
    for peer in peers {
        write!(config, "\n[Peer]\nPublicKey = {}\n{peer}\n", public_key()).unwrap();
    }
    config
}

fn normal() -> Vec<Tunnel> {
    let everything = "AllowedIPs = 0.0.0.0/0, ::/0\nPersistentKeepalive = 25";
    let full = |address: &str, host: &str| {
        config(
            &format!("Address = {address}\nDNS = 10.64.0.1"),
            &[&format!("Endpoint = {host}:51820\n{everything}")],
        )
    };
    let sites: Vec<_> = (0..24)
        .map(|site| format!("# Site {site}\nAllowedIPs = 10.{}.0.0/16, fd00:{site:x}::/48", site + 20))
        .collect();
    let sites: Vec<_> = sites.iter().map(String::as_str).collect();
    let mut office = Tunnel::new(
        "office",
        config(
            "Address = 172.16.4.17/22\nDNS = 172.16.0.10, 172.16.0.11, corp.example.com\nMTU = 1380",
            &[
                "Endpoint = vpn.example.com:51820\nAllowedIPs = 172.16.0.0/16, 10.10.0.0/16, 192.168.40.0/24",
                "Endpoint = [2001:db8:40::7]:51821\nAllowedIPs = 10.99.0.0/16",
            ],
        ),
    );
    office.autostart = true;
    office.failure = "Temporary failure in name resolution: `vpn.example.com:51820'";
    vec![
        Tunnel::new(
            "home",
            config(
                "Address = 10.8.0.2/24, fd00:8::2/64\nDNS = 10.8.0.1",
                &[&format!(
                    "PresharedKey = {}\nEndpoint = home.example.net:51820\n{everything}",
                    private_key()
                )],
            ),
        )
        .connected(Duration::from_secs(5400)),
        office,
        Tunnel::new(
            "datacenter-fra1",
            config("Address = 10.0.0.1/8\nListenPort = 51820\nSaveConfig = true", &sites),
        )
        .connected(Duration::from_secs(400_000)),
        Tunnel::new(
            "lab",
            config(
                "Address = 192.168.77.2/24\n\
                 PostUp = nft add rule inet filter forward iifname %i accept\n\
                 PostDown = nft flush chain inet filter forward",
                &["Endpoint = 198.51.100.7:51820\nAllowedIPs = 192.168.77.0/24"],
            ),
        ),
        Tunnel::new("locked", full("10.64.0.9/32", "vpn.example.org")),
        Tunnel::new("nas", full("10.6.0.2/32", "nas.example.net")),
        Tunnel::new(
            "old-server",
            config("Address = 10.300.0.2/24", &["Endpoint = old.example.com\nAllowedIPs = 10.0.0.0/8"]),
        ),
        Tunnel::new(
            "phone",
            config("Address = 10.7.0.1/24\nListenPort = 51821", &["AllowedIPs = 10.7.0.2/32"]),
        )
        .connected(Duration::from_secs(700)),
        Tunnel::new("shared", full("10.64.0.21/32", "shared.example.org")),
        Tunnel::new("unresolvable", full("10.64.0.33/32", "vpn.nowhere.invalid")),
        Tunnel::new("vps-paris", full("10.64.0.5/32", "paris.example.org")),
        Tunnel::new("vps-tokyo", full("10.64.0.6/32", "tokyo.example.org")),
    ]
}

fn extremes() -> Vec<Tunnel> {
    let host = ["a-host-with-the-longest-name-that-a-label-can-have-in-the-dns"; 3].join(".");
    let peer = format!("Endpoint = {host}.example.com:51820\nAllowedIPs = 0.0.0.0/0, ::/0");
    let address = "2001:db8:1111:2222:3333:4444:5555";
    let interface = format!(
        "Address = {address}:6666/128, {address}:7777/128\nDNS = {address}:8888, {address}:9999, {host}"
    );
    let connected = |name: &str| {
        Tunnel::new(name, config(&interface, &[&peer, &peer])).connected(Duration::from_secs(9e8 as u64))
    };
    vec![
        Tunnel::new(LONGEST, config(&interface, &[&peer, &peer])),
        connected("MMMMMMMMMMMMMMM"),
        Tunnel::new("no-answer", config(&interface, &[&peer])).connected(Duration::from_secs(60)),
        Tunnel::new("no-peers", config("Address = 10.0.0.1/24", &[])).connected(Duration::from_secs(60)),
        Tunnel::new("nothing", config("", &[])),
    ]
}

fn many() -> Vec<Tunnel> {
    let tunnel = |n: usize| {
        let config = config(
            &format!("Address = 10.{}.{}.2/32", n / 250, n % 250),
            &[&format!("Endpoint = node{n}.example.net:51820\nAllowedIPs = 0.0.0.0/0")],
        );
        let tunnel = Tunnel::new(&format!("node-{n:03}"), config);
        if n % 7 == 3 { tunnel.connected(Duration::from_secs(60 * n as u64)) } else { tunnel }
    };
    (1..=500).map(tunnel).collect()
}

fn peers() -> Vec<Tunnel> {
    let peers: Vec<_> = (0..2000).map(|n| format!("AllowedIPs = 10.{}.{}.0/24", n / 250, n % 250)).collect();
    let peers: Vec<_> = peers.iter().map(String::as_str).collect();
    let hub = Tunnel::new("hub", config("Address = 10.0.0.1/8\nListenPort = 51820", &peers));
    vec![hub.connected(Duration::from_secs(9000))]
}

fn main() -> Result<ExitCode, Box<dyn error::Error>> {
    let mut command: Vec<_> = env::args_os().skip(1).collect();
    let mut scenario = "normal".to_owned();
    if command.first().is_some_and(|argument| argument == "--scenario") {
        let mut arguments = command.drain(..command.len().min(2));
        scenario = arguments.next_back().and_then(|name| name.into_string().ok()).unwrap_or_default();
    }
    let tunnels = match scenario.as_str() {
        "normal" => normal(),
        "many" => many(),
        "peers" => peers(),
        "extremes" => extremes(),
        "empty" | "denied" | "absent" => Vec::new(),
        other => return Err(format!("unknown scenario {other}").into()),
    };

    let mut bus = Command::new("dbus-daemon")
        .args(["--session", "--nofork", "--print-address=1"])
        .stdout(Stdio::piped())
        .spawn()?;
    let mut address = String::new();
    BufReader::new(bus.stdout.take().expect("stdout is a pipe")).read_line(&mut address)?;
    let address = address.trim();

    let manager = Manager { tunnels: Mutex::new(tunnels), denied: scenario == "denied" };
    let mut connection = zbus::connection::Builder::address(address)?.serve_at(PATH, manager)?;
    if scenario != "absent" {
        connection = connection.name(SERVICE)?;
    }
    let _connection = zbus::block_on(connection.build())?;

    if command.is_empty() {
        println!("DBUS_SYSTEM_BUS_ADDRESS='{address}'");
        zbus::block_on(future::pending::<()>());
    }
    let status =
        Command::new(&command[0]).args(&command[1..]).env("DBUS_SYSTEM_BUS_ADDRESS", address).status();
    bus.kill()?;
    Ok(if status?.success() { ExitCode::SUCCESS } else { ExitCode::FAILURE })
}

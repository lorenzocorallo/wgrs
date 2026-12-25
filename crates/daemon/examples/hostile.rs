//! What `busctl` cannot do for `testbed/test-daemon`: many calls at once and very large ones. Prints
//! one fact per line, which the script compares with its expectations.

use async_executor::LocalExecutor;
use futures_lite::future;
use std::{
    collections::BTreeMap,
    fmt::Write as _,
    fs::File,
    os::fd::AsFd as _,
    time::{Duration, Instant},
};
use wgrs_common::dbus::{Error, ManagerProxy, NamedConfig, PATH, SERVICE, SaveRequest};
use wgrs_core::{PublicKey, SecretKey};
use zbus::{Connection, DBusError as _, message::Message, zvariant::Fd};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn main() -> Result<()> {
    async_io::block_on(async {
        let conn = Connection::system().await?;
        let daemon = ManagerProxy::new(&conn).await?;
        let args: Vec<_> = std::env::args().skip(1).collect();
        let args: Vec<_> = args.iter().map(String::as_str).collect();
        match args[..] {
            ["burst", calls] => {
                println!("{}", at_once(calls.parse()?, async || daemon.list_tunnels().await.map(drop)).await);
            }
            ["later", seconds] => {
                async_io::Timer::after(Duration::from_secs(seconds.parse()?)).await;
                println!("{}", message(daemon.list_tunnels().await.map(drop)));
            }
            ["later", seconds, action @ ("connect" | "disconnect"), tunnel] => {
                async_io::Timer::after(Duration::from_secs(seconds.parse()?)).await;
                match daemon.set_active(&[tunnel.to_owned()], action == "connect").await {
                    Ok(outcomes) => println!("answered: {}", outcomes[0].error),
                    Err(e) => println!("{}", message(Err(e))),
                }
            }
            ["hooks"] => hooks(&daemon).await?,
            ["descriptors"] => descriptors(&conn).await?,
            ["flood", connections, seconds] => flood(connections.parse()?, seconds.parse()?).await?,
            ["patient", seconds] => patient(&daemon, seconds.parse()?).await?,
            ["oversized"] => oversized(&daemon).await?,
            ["latency", tunnel] => latency(&daemon, tunnel.to_owned()).await?,
            _ => {
                return Err(
                    "usage: hostile burst CALLS | later SECONDS [connect|disconnect TUNNEL] | hooks | descriptors | \
                            flood CONNECTIONS SECONDS | patient SECONDS | oversized | latency TUNNEL"
                        .into(),
                );
            }
        }
        Ok(())
    })
}

fn message(result: std::result::Result<(), Error>) -> String {
    match result {
        Ok(()) => "ok".to_owned(),
        Err(e) => e.description().unwrap_or("no description").to_owned(),
    }
}

/// Makes calls without waiting for answers in between, and counts the different answers.
async fn at_once(calls: usize, call: impl AsyncFn() -> std::result::Result<(), Error>) -> String {
    let executor = LocalExecutor::new();
    let answer = async || {
        let no_answer = async {
            async_io::Timer::after(Duration::from_secs(5)).await;
            "no answer".to_owned()
        };
        future::or(async { message(call().await) }, no_answer).await
    };
    let tasks: Vec<_> = (0..calls).map(|_| executor.spawn(answer())).collect();
    let mut answers = BTreeMap::new();
    let count = async {
        for task in tasks {
            *answers.entry(task.await).or_insert(0) += 1;
        }
    };
    executor.run(count).await;
    answers.iter().map(|(answer, count)| format!("{count} {answer}")).collect::<Vec<_>>().join(", ")
}

/// As many commands as possible, several times at once.
async fn hooks(daemon: &ManagerProxy<'_>) -> Result<()> {
    let commands: String = (0..80_000).map(|i| format!("PostUp={i:x}\n")).collect();
    let config = format!("[Interface]\n{commands}");
    let tunnels: Vec<_> =
        (0..15).map(|i| NamedConfig { name: format!("hooks{i}"), config: config.clone() }).collect();
    println!("{}", at_once(4, async || daemon.import_tunnels(&tunnels, false).await.map(drop)).await);
    Ok(())
}

async fn descriptors(conn: &Connection) -> Result<()> {
    let file = File::open("/dev/null")?;
    let files: Vec<_> = (0..200).map(|_| Fd::from(file.as_fd())).collect();
    let reply = conn.call_method(Some(SERVICE), PATH, Some(SERVICE), "ListTunnels", &files).await;
    println!("{}", message(reply.map(drop).map_err(Error::ZBus)));
    Ok(())
}

/// Sends calls without a pause and without looking at the answers.
async fn flood(connections: usize, seconds: u64) -> Result<()> {
    let end = Instant::now() + Duration::from_secs(seconds);
    let executor = LocalExecutor::new();
    let mut tasks = Vec::new();
    for _ in 0..connections {
        let conn = Connection::system().await?;
        tasks.push(executor.spawn(async move {
            while Instant::now() < end {
                let call =
                    Message::method_call(PATH, "ListTunnels")?.destination(SERVICE)?.interface(SERVICE)?;
                conn.send(&call.build(&())?).await?;
            }
            zbus::Result::Ok(())
        }));
    }
    executor
        .run(async {
            for task in tasks {
                task.await?;
            }
            Ok(())
        })
        .await
}

/// Makes one call after the other. Prints how many failed, and how many milliseconds the slowest took.
async fn patient(daemon: &ManagerProxy<'_>, seconds: u64) -> Result<()> {
    let end = Instant::now() + Duration::from_secs(seconds);
    let (mut failed, mut worst) = (0, Duration::ZERO);
    while Instant::now() < end {
        let start = Instant::now();
        failed += u32::from(daemon.list_tunnels().await.is_err());
        worst = worst.max(start.elapsed());
        async_io::Timer::after(Duration::from_millis(20)).await;
    }
    println!("{failed} {}", worst.as_millis());
    Ok(())
}

async fn oversized(daemon: &ManagerProxy<'_>) -> Result<()> {
    let names = vec!["x".repeat(1024); 20 * 1024];
    println!("20 MiB call: {}", message(daemon.read_configs(&names).await.map(drop)));
    let names = vec!["x".to_owned(); 1001];
    println!("1001 names: {}", message(daemon.read_configs(&names).await.map(drop)));

    let mut config = format!("[Interface]\nPrivateKey = {}\n", *SecretKey::generate()?.to_base64());
    for peer in 0..6000_u16 {
        let mut key = [7; 32];
        key[..2].copy_from_slice(&peer.to_le_bytes());
        let (a, b) = (peer / 256, peer % 256);
        writeln!(config, "[Peer]\nPublicKey = {}\nAllowedIPs = 10.{a}.{b}.0/24", PublicKey::from_bytes(key))?;
        // More than one netlink message can hold. One per line, because `wg-quick` takes minutes for
        // a very long line.
        if peer == 0 {
            (0..3000).try_for_each(|n| writeln!(config, "AllowedIPs = fd00:{n:x}::/64"))?;
        }
    }
    let text = config.clone();
    let request = SaveRequest { name: "large".into(), config: text, ..Default::default() };
    println!("6000 peers: {}", message(daemon.save_tunnel(&request).await.map(drop)));
    let list = daemon.list_tunnels().await?;
    let large = list.iter().find(|tunnel| tunnel.name == "large").ok_or("not listed")?;
    println!("listed: {} {:?}", large.peers.len(), large.problem);
    let outcomes = daemon.set_active(&["large".into()], true).await?;
    println!("connected: {:?}", outcomes[0].error);
    let stats = daemon.stats().await?;
    let large = stats.iter().find(|tunnel| tunnel.name == "large").ok_or("no counters")?;
    println!("counted: {}", large.peers.len());
    println!("disconnected: {:?}", daemon.set_active(&["large".into()], false).await?[0].error);

    config.push_str(&"#".repeat(1024 * 1024));
    let tunnels = [NamedConfig { name: "larger".into(), config }];
    println!("too large: {}", daemon.import_tunnels(&tunnels, false).await?[0].error);
    Ok(())
}

/// Average times, including the way through the bus.
async fn latency(daemon: &ManagerProxy<'_>, tunnel: String) -> Result<()> {
    const ROUNDS: u32 = 20;
    let mut times = [Duration::ZERO; 4];
    let names = [tunnel];
    for _ in 0..ROUNDS {
        let start = Instant::now();
        daemon.list_tunnels().await?;
        times[0] += start.elapsed();
        let start = Instant::now();
        daemon.set_active(&names, true).await?;
        times[1] += start.elapsed();
        let start = Instant::now();
        daemon.stats().await?;
        times[2] += start.elapsed();
        let start = Instant::now();
        daemon.set_active(&names, false).await?;
        times[3] += start.elapsed();
    }
    for (what, time) in ["list", "connect", "stats", "disconnect"].iter().zip(times) {
        println!("{what}: {:.1?}", time / ROUNDS);
    }
    Ok(())
}

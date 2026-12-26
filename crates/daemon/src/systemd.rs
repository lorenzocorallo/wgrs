//! The part of systemd's D-Bus interface that wgrs needs.

use crate::store::hex;
use futures_lite::{StreamExt as _, future, stream};
use serde::Serialize;
use std::{collections::BTreeSet, fs, process::Command, time::Duration};
use wgrs_common::dbus::SET_UP_DNS;
use wgrs_core::{TunnelName, config::Cidr};
use zbus::{
    Connection, MatchRule, MessageStream,
    message::{Message, Type as MessageType},
    names::OwnedUniqueName,
    zvariant::{DynamicType, OwnedObjectPath, OwnedValue, Value},
};

const SYSTEMD: &str = "org.freedesktop.systemd1";
const PATH: &str = "/org/freedesktop/systemd1";
const MANAGER: &str = "org.freedesktop.systemd1.Manager";

/// Where `systemctl enable` puts its links.
const ENABLED_UNITS: &str = "/etc/systemd/system";

/// systemd kills a unit that does not stop within 90 seconds. Longer than that means that we lost
/// track of the job, for example because systemd was restarted.
const JOB_LOST: Duration = Duration::from_secs(120);

/// The reason when `wg-quick` wanted to delete one of its routing rules, but another one was faster.
pub const RULE_GONE: &str = "another tunnel went down at the same moment; try again";

pub struct Systemd {
    conn: Connection,
}

pub struct UnitState {
    /// `active`, `activating`, `deactivating`, `reloading`, `inactive` or `failed`.
    pub active: String,
    /// The invocation ID of the last run. Empty if there was none that systemd remembers.
    pub run: Vec<u8>,
    /// Whether that run got as far as `active`.
    pub was_active: bool,
}

impl UnitState {
    pub fn is_down(&self) -> bool {
        matches!(self.active.as_str(), "inactive" | "failed")
    }
}

/// `wg-quick@NAME.service`
pub fn unit(name: &TunnelName) -> String {
    format!("wg-quick@{name}.service")
}

/// The opposite of [`unit`].
fn instance(unit: &str) -> Option<&str> {
    unit.strip_prefix("wg-quick@")?.strip_suffix(".service")
}

/// The message of a D-Bus error without its technical name.
pub fn error_text(error: zbus::Error) -> String {
    match error {
        zbus::Error::MethodError(_, Some(text), _) => text,
        error => error.to_string(),
    }
}

impl Systemd {
    pub async fn new(conn: &Connection) -> zbus::Result<Self> {
        let systemd = Self { conn: conn.clone() };
        // Without a subscriber, systemd does not send `JobRemoved`.
        systemd.call("Subscribe", &()).await?;
        Ok(systemd)
    }

    async fn call<B: Serialize + DynamicType>(&self, method: &str, body: &B) -> zbus::Result<Message> {
        self.conn.call_method(Some(SYSTEMD), PATH, Some(MANAGER), method, body).await
    }

    /// Starts a job and waits until it is done, which does not mean that it was successful.
    async fn job<B: Serialize + DynamicType>(&self, method: &str, unit: &str, body: &B) -> zbus::Result<()> {
        // Anybody may send us a signal, so it has to come from the owner of systemd's name.
        let bus = "org.freedesktop.DBus";
        let owner =
            self.conn.call_method(Some(bus), "/org/freedesktop/DBus", Some(bus), "GetNameOwner", &SYSTEMD);
        let owner: OwnedUniqueName = owner.await?.body().deserialize()?;
        let rule = MatchRule::builder()
            .msg_type(MessageType::Signal)
            .sender(owner)?
            .path(PATH)?
            .interface(MANAGER)?
            .member("JobRemoved")?
            .arg(2, unit)?
            .build();
        // Listen first: the job can be done before the reply that tells us its path. And read
        // meanwhile, because behind a full queue the reply would never arrive.
        let mut removed = MessageStream::for_match_rule(rule, &self.conn, None).await?;
        let mut early = Vec::new();
        let read = async {
            while let Some(signal) = removed.next().await {
                early.push(signal);
            }
            future::pending().await
        };
        let job: OwnedObjectPath = future::or(read, self.call(method, body)).await?.body().deserialize()?;
        let mut removed = stream::iter(early).chain(removed);
        let done = async {
            while let Some(signal) = removed.next().await {
                let (_, path, _, _): (u32, OwnedObjectPath, String, String) = signal?.body().deserialize()?;
                if path == job {
                    return Ok(());
                }
            }
            Err(zbus::Error::Failure("lost the connection to systemd".into()))
        };
        let lost = async {
            async_io::Timer::after(JOB_LOST).await;
            Err(zbus::Error::Failure("systemd did not finish in time".into()))
        };
        future::or(done, lost).await
    }

    pub async fn start(&self, unit: &str) -> zbus::Result<()> {
        self.job("StartUnit", unit, &(unit, "replace")).await
    }

    pub async fn stop(&self, unit: &str) -> zbus::Result<()> {
        self.job("StopUnit", unit, &(unit, "replace")).await
    }

    /// Lets systemd stop a unit without waiting until it is done.
    pub async fn abandon(&self, unit: &str) {
        let _ = self.call("StopUnit", &(unit, "replace")).await;
    }

    /// Runs one command as a unit of its own and waits for it.
    pub async fn run(&self, unit: &str, description: &str, argv: &[&str]) -> zbus::Result<()> {
        let command = vec![(argv[0], argv, false)];
        let properties = vec![
            ("Description", Value::from(description)),
            ("Type", Value::from("oneshot")),
            ("ExecStart", Value::from(command)),
            ("TimeoutStartUSec", Value::from(60_000_000_u64)),
        ];
        let auxiliary: Vec<(&str, Vec<(&str, Value<'_>)>)> = Vec::new();
        self.job("StartTransientUnit", unit, &(unit, "replace", properties, auxiliary)).await
    }

    /// Clears a failure and the count of recent starts, which would otherwise make systemd refuse
    /// a user who reconnects a few times in a row.
    pub async fn reset_failed(&self, unit: &str) {
        // Fails when the unit is not loaded, and then there is nothing to reset.
        let _ = self.call("ResetFailedUnit", &unit).await;
    }

    pub async fn state(&self, unit: &str) -> zbus::Result<UnitState> {
        let path: OwnedObjectPath = self.call("LoadUnit", &unit).await?.body().deserialize()?;
        let get = async |property: &str| -> zbus::Result<OwnedValue> {
            let properties = Some("org.freedesktop.DBus.Properties");
            let property = ("org.freedesktop.systemd1.Unit", property);
            self.conn
                .call_method(Some(SYSTEMD), &path, properties, "Get", &property)
                .await?
                .body()
                .deserialize()
        };
        let started: u64 = get("InactiveExitTimestampMonotonic").await?.try_into()?;
        let active: u64 = get("ActiveEnterTimestampMonotonic").await?.try_into()?;
        Ok(UnitState {
            active: get("ActiveState").await?.try_into()?,
            run: get("InvocationID").await?.try_into()?,
            was_active: active >= started,
        })
    }

    /// Names of the tunnels whose unit failed. A single call for all of them.
    pub async fn failed(&self) -> zbus::Result<Vec<TunnelName>> {
        type Unit =
            (String, String, String, String, String, String, OwnedObjectPath, u32, String, OwnedObjectPath);
        let patterns = (&["failed"][..], &["wg-quick@*.service"][..]);
        let reply = self.call("ListUnitsByPatterns", &patterns).await?.body();
        let units: Vec<Unit> = reply.deserialize()?;
        let name = |unit: Unit| TunnelName::new(instance(&unit.0)?).ok();
        Ok(units.into_iter().filter_map(name).collect())
    }

    /// Links or unlinks a unit for the next boot. Call [`Self::reload`] afterwards.
    pub async fn set_enabled(&self, unit: &str, enabled: bool) -> zbus::Result<()> {
        if enabled {
            self.call("EnableUnitFiles", &(&[unit][..], false, false)).await?;
        } else {
            self.call("DisableUnitFiles", &(&[unit][..], false)).await?;
        }
        Ok(())
    }

    pub async fn reload(&self) -> zbus::Result<()> {
        self.call("Reload", &()).await.map(drop)
    }
}

/// Names of the tunnels that connect at boot. Looks at the links directly: asking systemd costs a
/// search through all its directories for every single tunnel.
pub fn enabled() -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for dir in fs::read_dir(ENABLED_UNITS).into_iter().flatten().flatten() {
        let path = dir.path();
        if !path.extension().is_some_and(|extension| extension == "wants" || extension == "requires") {
            continue;
        }
        for link in fs::read_dir(path).into_iter().flatten().flatten() {
            let link = link.file_name();
            names.extend(link.to_str().and_then(instance).map(str::to_owned));
        }
    }
    names
}

/// The end of what a unit's processes printed during one run, as one line for the user.
/// Empty when they printed nothing useful.
pub async fn log(run: &[u8]) -> String {
    if run.is_empty() {
        return String::new();
    }
    let filter = format!("_SYSTEMD_INVOCATION_ID={}", hex(run));
    let output = blocking::unblock(move || {
        let journalctl = || {
            let mut command = Command::new("/usr/bin/journalctl");
            command.env_clear().env("LC_ALL", "C.UTF-8");
            command
        };
        // The unit may have failed before journald has seen its last words.
        let _ = journalctl().arg("--sync").output();
        journalctl().args(["--quiet", "--no-pager", "--output=cat", "--lines=40"]).arg(filter).output()
    });
    let timeout = async {
        async_io::Timer::after(Duration::from_secs(5)).await;
        Err(std::io::ErrorKind::TimedOut.into())
    };
    match future::or(output, timeout).await {
        Ok(output) => summarize(&String::from_utf8_lossy(&output.stdout)),
        Err(_) => String::new(),
    }
}

fn summarize(log: &str) -> String {
    const MAX_LINES: usize = 3;
    const MAX_CHARS: usize = 200;
    // openresolv advises `resolvconf -u`. That would switch to the DNS servers of the tunnel, which it
    // remembers although the tunnel is down.
    if log.contains("resolvconf: signature mismatch") {
        return format!("another program manages /etc/resolv.conf; {SET_UP_DNS}");
    }
    let mut lines: Vec<String> = Vec::new();
    let mut command = "";
    // `wg` says this after the actual reason.
    let is_useful = |line: &&str| !line.is_empty() && *line != "Configuration parsing error";
    for line in log.lines().map(str::trim).filter(is_useful) {
        // This starts the lines in which wg-quick repeats the commands it runs.
        if line.starts_with("[#]") {
            command = line;
            continue;
        }
        // The last step of cleaning up. A `wg-quick` that is stopped cleans up twice, and then complains
        // that there is nothing left. And bash says that a command was killed, newer versions with its line in
        // `wg-quick`.
        if command.starts_with("[#] ip link delete dev ")
            || line == "Terminated"
            || line.ends_with("\"$@\"")
            || line.ends_with("( eval \"$hook\" )")
        {
            continue;
        }
        let explained = if line == "RTNETLINK answers: File exists" {
            added_route(command).map(|network| {
                format!(
                    "another connection already has a route to {network}; disconnect it or change the allowed IPs"
                )
            })
        } else if line.ends_with("resolvconf: command not found") {
            Some(format!("the program resolvconf is missing; {SET_UP_DNS}"))
        } else if line.starts_with("Failed to connect to service /run/systemd/resolve/")
            || line.contains("dbus-org.freedesktop.resolve1.service not found")
        {
            // From the resolvconf of systemd, in newer and older versions.
            Some(format!("the service systemd-resolved is not running; {SET_UP_DNS}"))
        } else if line == "RTNETLINK answers: No such file or directory"
            && ["[#] ip -4 rule delete table ", "[#] ip -6 rule delete table "]
                .iter()
                .any(|delete| command.starts_with(delete))
        {
            Some(RULE_GONE.into())
        } else {
            None
        };
        if let Some(line) = explained {
            lines.push(line);
            continue;
        }
        // `wg` quotes what it does not understand, and that can be a mistyped key.
        let quotes_secret = ["Key is not the correct length or format", "Line unrecognized"]
            .into_iter()
            .find(|message| line.contains(message));
        // Printed for every attempt, with a different number of seconds each time.
        let line = quotes_secret.unwrap_or_else(|| line.split(". Trying again in ").next().unwrap_or(line));
        // Also makes control characters harmless.
        let words = line.split(|c: char| c.is_whitespace() || c.is_control());
        let words: Vec<_> = words.map(|word| if contains_key(word) { "(key)" } else { word }).collect();
        let mut line = words.join(" ");
        if let Some((end, _)) = line.char_indices().nth(MAX_CHARS) {
            line.truncate(end);
            line.push('…');
        }
        if lines.last() != Some(&line) {
            lines.push(line);
        }
    }
    lines.split_off(lines.len().saturating_sub(MAX_LINES)).join("; ")
}

/// The network in `[#] ip -4 route add NETWORK dev NAME`. Other parts of a command are not for users.
fn added_route(command: &str) -> Option<Cidr> {
    let mut words = command.strip_prefix("[#] ip -")?.split_whitespace();
    let is_route = matches!(words.next()?, "4" | "6") && words.next()? == "route" && words.next()? == "add";
    words.next().filter(|_| is_route)?.parse().ok()
}

/// Whether there may be a WireGuard key in `word`: 43 base64 characters and a `=`.
fn contains_key(word: &str) -> bool {
    word.split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '+' | '/'))).any(|run| run.len() >= 43)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logs_are_short_and_without_keys() {
        let key = "yAnz5TF+lXXJte14tji3zlMNq+hd2rYUIgJBgB3fBm";
        let log = format!(
            "[#] ip link add dev wg0 type wireguard\n\
             Key is not the correct length or format: `{key}'\n\
             Line unrecognized: `PrivateKey={key}'\n\
             Configuration parsing error\n\
             wg0\t{key}k=\toff\n\
             Name or service not known: `vpn.invalid:1'. Trying again in 1.00 seconds...\n\
             Name or service not known: `vpn.invalid:1'. Trying again in 1.20 seconds...\n\
             [#] ip link delete dev wg0\n"
        );
        assert_eq!(
            summarize(&log),
            "Line unrecognized; wg0 (key) off; \
             Name or service not known: `vpn.invalid:1'"
        );
        let long = summarize(&format!("\u{1b}[31m{}\n", "x ".repeat(5000)));
        assert_eq!(long.chars().count(), 201);
        assert!(!long.contains('\u{1b}'));
        assert_eq!(summarize("\n[#] sleep 1\n"), "");
        assert_eq!(
            summarize("reason\nTerminated\n[#] ip link delete dev a\nCannot find device \"a\"\n"),
            "reason"
        );
        assert_eq!(
            summarize(
                "[#] resolvconf -a b -m 0 -x\n/usr/bin/wg-quick: line 32: resolvconf: command not found\n"
            ),
            "the program resolvconf is missing; set up DNS for tunnels"
        );
    }

    #[test]
    fn names_the_network_of_a_route_conflict_and_nothing_else_of_a_command() {
        let error = "RTNETLINK answers: File exists";
        let after = |command: &str| summarize(&format!("[#] {command}\n{error}\n[#] ip link delete dev b\n"));
        assert_eq!(
            after("ip -6 route add fd00::/64 dev b table 7"),
            "another connection already has a route to fd00::/64; disconnect it or change the allowed IPs"
        );
        assert_eq!(after("ip -4 route add secret dev b"), error);
        assert_eq!(after("ip -4 address add 10.0.0.1/24 dev b"), error);
    }

    #[test]
    fn knows_when_wg_quick_misses_one_of_its_routing_rules() {
        let error = "RTNETLINK answers: No such file or directory";
        let after = |command: &str| summarize(&format!("[#] {command}\n{error}\n"));
        assert_eq!(after("ip -4 rule delete table 51820"), RULE_GONE);
        assert_eq!(after("ip -6 rule delete table main suppress_prefixlength 0"), RULE_GONE);
        assert_eq!(after("ip rule delete pref 100"), error);
    }
}

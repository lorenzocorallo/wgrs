//! `wgrs list`, `wgrs up` and `wgrs down`.

use super::{print, run::Lease};
use crate::backend::Failure;
use serde_json::json;
use std::{collections::HashMap, fmt::Write as _, process::ExitCode};
use wgrs_common::{
    dbus::{Error, ManagerProxy, Outcome, TunnelInfo},
    links,
    settings::Settings,
};
use zbus::Connection;

/// Configs can have thousands of networks.
const MAX_NETWORKS: usize = 4;

/// Asks the service to connect or disconnect. Without a password prompt, because it could appear on a desktop
/// where nobody is looking, and then a script would wait for it.
pub async fn request(names: &[String], active: bool) -> Result<Vec<Outcome>, Failure> {
    let manager = ManagerProxy::new(&Connection::system().await?).await?;
    let result = manager.inner().call("SetActive", &(names, active)).await.map_err(Error::from);
    match result.map_err(Failure::from) {
        // Then nothing had to be done, and that is no matter of permissions.
        Err(Failure::NotAuthorized(_)) if active && are_active(names) => {
            Ok(names.iter().map(|name| Outcome { name: name.clone(), ..Outcome::default() }).collect())
        }
        result => result,
    }
}

fn are_active(names: &[String]) -> bool {
    links::active().is_ok_and(|active| names.iter().all(|name| active.contains(name)))
}

pub fn explain(failure: &Failure) -> String {
    match failure {
        Failure::NotAuthorized(_) => {
            "This needs a session on the desktop of this computer. How to allow it from elsewhere: \
             https://github.com/lorenzocorallo/wgrs/blob/main/docs/command-line.md#over-ssh"
                .into()
        }
        failure => failure.message(),
    }
}

pub async fn set_active(names: &[String], active: bool) -> ExitCode {
    let leases: Vec<_> = names.iter().filter(|_| active).filter_map(|name| Lease::join(name)).collect();
    let outcomes = match request(names, active).await {
        Ok(outcomes) => outcomes,
        Err(failure) => {
            eprintln!("wgrs: {}", explain(&failure));
            return ExitCode::FAILURE;
        }
    };
    let mut code = ExitCode::SUCCESS;
    for Outcome { name, error } in outcomes {
        if !error.is_empty() {
            eprintln!("wgrs: {name}: {error}");
            code = ExitCode::FAILURE;
            continue;
        }
        print(&format!("{name} is {}\n", state(active)));
    }
    leases.into_iter().for_each(Lease::keep_connected);
    code
}

fn state(active: bool) -> &'static str {
    if active { "connected" } else { "disconnected" }
}

pub async fn list(json: bool) -> ExitCode {
    let (mut tunnels, handshakes) = match read().await {
        Ok(read) => read,
        Err(failure) => {
            eprintln!("wgrs: {}", explain(&failure));
            return ExitCode::FAILURE;
        }
    };
    let hidden = Settings::load().hidden;
    tunnels.retain(|tunnel| !hidden.contains(&tunnel.name));
    print(&if json { as_json(&tunnels, &handshakes) } else { as_table(&tunnels) });
    ExitCode::SUCCESS
}

/// The tunnels, and when the connected ones last heard from a peer.
async fn read() -> Result<(Vec<TunnelInfo>, HashMap<String, u64>), Failure> {
    let manager = ManagerProxy::new(&Connection::system().await?).await?;
    let tunnels = manager.list_tunnels().await?;
    let mut handshakes = HashMap::new();
    if tunnels.iter().any(|tunnel| tunnel.active) {
        for tunnel in manager.stats().await? {
            let last = tunnel.peers.iter().map(|peer| peer.last_handshake).max();
            handshakes.extend(last.filter(|last| *last > 0).map(|last| (tunnel.name, last)));
        }
    }
    Ok((tunnels, handshakes))
}

fn networks(tunnel: &TunnelInfo) -> Vec<&str> {
    tunnel.peers.iter().flat_map(|peer| &peer.allowed_ips).map(String::as_str).collect()
}

fn as_json(tunnels: &[TunnelInfo], handshakes: &HashMap<String, u64>) -> String {
    let tunnels = tunnels.iter().map(|tunnel| {
        let error = [&tunnel.failure, &tunnel.problem].into_iter().find(|error| !error.is_empty());
        json!({
            "name": tunnel.name,
            "connected": tunnel.active,
            "networks": networks(tunnel),
            "dns": tunnel.dns,
            "last_handshake": handshakes.get(&tunnel.name),
            "error": error,
        })
    });
    format!("{:#}\n", tunnels.collect::<serde_json::Value>())
}

fn as_table(tunnels: &[TunnelInfo]) -> String {
    let mut table = format!("{:<16}{:<14}NETWORKS\n", "NAME", "STATE");
    for tunnel in tunnels {
        let networks = networks(tunnel);
        let shown = networks[..networks.len().min(MAX_NETWORKS)].join(", ");
        let _ = write!(table, "{:<16}{:<14}{shown}", tunnel.name, state(tunnel.active));
        if networks.len() > MAX_NETWORKS {
            let _ = write!(table, " and {} more", networks.len() - MAX_NETWORKS);
        }
        table.push('\n');
    }
    table
}

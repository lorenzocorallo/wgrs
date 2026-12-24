//! Keeps the tray agent in step with the settings.

use std::{
    env, io,
    os::unix::process::CommandExt as _,
    path::PathBuf,
    process::{Command, Stdio},
};
use wgrs_common::dbus::TrayProxy;
use zbus::Connection;

/// Tells the agent that the settings changed, and starts it if it is `wanted` but does not run. If it
/// is not wanted, it ends by itself.
pub async fn update(wanted: bool) -> Result<(), String> {
    let reloaded = async { TrayProxy::new(&Connection::session().await?).await?.reload().await };
    match reloaded.await {
        Ok(()) => Ok(()),
        Err(_) if !wanted => Ok(()),
        Err(_) => start().map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => "wgrs-tray is not installed.".to_owned(),
            _ => format!("wgrs-tray does not start: {error}."),
        }),
    }
}

fn start() -> io::Result<()> {
    let quiet = |command: &mut Command| {
        command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    };
    let mut systemctl = Command::new("systemctl");
    quiet(systemctl.args(["--user", "start", "wgrs-tray.service"]));
    if systemctl.status().is_ok_and(|status| status.success()) {
        return Ok(());
    }
    // wgrs was not installed as a package, or the session has no systemd.
    let sibling = env::current_exe().ok().map(|path| path.with_file_name("wgrs-tray"));
    let program = sibling.filter(|path| path.is_file()).unwrap_or_else(|| PathBuf::from("wgrs-tray"));
    let mut agent = Command::new(program);
    quiet(&mut agent);
    // It outlives this process, also when that ends with its terminal.
    agent.process_group(0).spawn().map(drop)
}

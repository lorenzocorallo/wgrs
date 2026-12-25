//! `wgrs run`: connects a tunnel while a command runs.

use super::tunnels::{explain, request};
use async_process::{Command, ExitStatus};
use async_signal::{Signal, Signals};
use futures::{
    StreamExt as _,
    future::{Either, select},
};
use rustix::{
    process::{Pid, geteuid, getpgrp, kill_process},
    termios::tcgetpgrp,
};
use std::{
    env,
    ffi::{OsStr, OsString},
    fs::{self, DirBuilder, File, OpenOptions},
    io::{self, Read as _, Seek as _, Write as _},
    os::unix::{
        fs::{DirBuilderExt as _, OpenOptionsExt as _},
        process::ExitStatusExt as _,
    },
    path::PathBuf,
    pin::pin,
    process::ExitCode,
};
use wgrs_core::TunnelName;

/// As in `env` and `timeout`, to tell a failure of wgrs from one of the command.
const FAILED: u8 = 125;
const CANNOT_START: u8 = 126;
const NOT_FOUND: u8 = 127;

pub async fn run(tunnel: TunnelName, program: &OsStr, arguments: &[OsString]) -> ExitCode {
    let failed = |error: String| {
        eprintln!("wgrs: {tunnel}: {error}");
        ExitCode::from(FAILED)
    };
    let mut lease = match Lease::take(&tunnel) {
        Ok(lease) => lease,
        Err(error) => return failed(format!("cannot note who uses it: {error}")),
    };
    // From here on they do not end this process, because the tunnel must not stay connected.
    let signals = Signals::new([Signal::Int, Signal::Quit, Signal::Term, Signal::Hup]);
    let mut signals = match signals {
        Ok(signals) => signals,
        Err(error) => return failed(format!("cannot listen for signals: {error}")),
    };

    let before = interface(&tunnel);
    let connected = match select(pin!(set_active(&tunnel, true)), signals.next()).await {
        Either::Left((connected, _)) => connected,
        Either::Right((signal, _)) => {
            lease.claim(before.as_deref());
            lease.release(true).await;
            return ExitCode::from(signal.and_then(Result::ok).map_or(FAILED, |signal| 128 + signal as u8));
        }
    };
    if let Err(error) = connected {
        return failed(error);
    }
    lease.claim(before.as_deref());

    let code = match execute(program, arguments, &mut signals).await {
        // As a shell reports it.
        Ok(status) => {
            status.code().or_else(|| Some(128 + status.signal()?)).map_or(FAILED, |code| code as u8)
        }
        Err(error) => {
            eprintln!("wgrs: cannot start {}: {error}", program.display());
            if error.kind() == io::ErrorKind::NotFound { NOT_FOUND } else { CANNOT_START }
        }
    };
    lease.release(false).await;
    ExitCode::from(code)
}

/// Runs the command and passes on the signals that only this process got.
async fn execute(program: &OsStr, arguments: &[OsString], signals: &mut Signals) -> io::Result<ExitStatus> {
    let mut child = Command::new(program).args(arguments).spawn()?;
    let pid = i32::try_from(child.id()).ok().and_then(Pid::from_raw);
    let mut status = pin!(child.status());
    loop {
        let signal = match select(status.as_mut(), signals.next()).await {
            Either::Left((status, _)) => return status,
            Either::Right((signal, _)) => match signal {
                Some(Ok(Signal::Term)) => rustix::process::Signal::TERM,
                Some(Ok(Signal::Hup)) => rustix::process::Signal::HUP,
                Some(Ok(Signal::Int)) if !in_foreground() => rustix::process::Signal::INT,
                Some(Ok(Signal::Quit)) if !in_foreground() => rustix::process::Signal::QUIT,
                _ => continue,
            },
        };
        if let Some(pid) = pid {
            let _ = kill_process(pid, signal);
        }
    }
}

/// Then ctrl+c in the terminal reaches the command, too. Some programs take a second one for an emergency.
fn in_foreground() -> bool {
    File::open("/dev/tty").is_ok_and(|terminal| tcgetpgrp(terminal) == Ok(getpgrp()))
}

async fn set_active(tunnel: &TunnelName, active: bool) -> Result<(), String> {
    let outcomes = request(&[tunnel.to_string()], active).await.map_err(|failure| explain(&failure))?;
    match outcomes.into_iter().find(|outcome| !outcome.error.is_empty()) {
        Some(outcome) => Err(outcome.error),
        None => Ok(()),
    }
}

/// The index of the interface, also while it is not up yet. A tunnel that is connected again has another one.
fn interface(tunnel: &TunnelName) -> Option<String> {
    fs::read_to_string(format!("/sys/class/net/{tunnel}/ifindex")).ok().map(|index| index.trim().to_owned())
}

/// Whoever uses the tunnel holds a shared lock on the same file, so the last one notices that nobody is left,
/// and disconnects. But only what `wgrs run` connected, and nobody asked to keep: the file has a line for each
/// [`interface`] that was `made` or is to be `kept`. They can come in any order.
pub struct Lease {
    tunnel: TunnelName,
    file: File,
}

impl Lease {
    /// Waits while the last user of the tunnel disconnects it.
    fn take(tunnel: &TunnelName) -> io::Result<Self> {
        let directory = runtime_directory()
            .ok_or_else(|| io::Error::other("XDG_RUNTIME_DIR is not set; use `wgrs up` and `wgrs down`"))?;
        // Everybody can enter `/run`, and the umask may be anything.
        DirBuilder::new().recursive(true).mode(0o700).create(&directory)?;
        let path = directory.join(tunnel.as_str());
        let file = OpenOptions::new().read(true).append(true).create(true).mode(0o600).open(path)?;
        file.lock_shared()?;
        Ok(Self { tunnel: tunnel.clone(), file })
    }

    /// For somebody who does not say when the tunnel is not needed any more. `None` if there can be no others,
    /// or the name is not valid, which the service explains.
    pub fn join(tunnel: &str) -> Option<Self> {
        Self::take(&TunnelName::new(tunnel).ok()?).ok()
    }

    /// The tunnel stays connected when the last command ends.
    pub fn keep_connected(mut self) {
        if let Some(interface) = interface(&self.tunnel) {
            self.note("kept", &interface);
        }
    }

    /// Notes that the tunnel was connected for a command, unless it is still the interface from `before`: then
    /// somebody else connected it, or was about to.
    fn claim(&mut self, before: Option<&str>) {
        if let Some(interface) = interface(&self.tunnel).filter(|now| Some(now.as_str()) != before) {
            self.note("made", &interface);
        }
    }

    /// In one piece, because others may write at the same moment. `writeln!` writes each part on its own.
    fn note(&mut self, what: &str, interface: &str) {
        let _ = self.file.write_all(format!("{what} {interface}\n").as_bytes());
    }

    fn is_ours(&mut self, interface: &str) -> bool {
        let mut notes = String::new();
        let _ = self.file.rewind().and_then(|()| self.file.read_to_string(&mut notes));
        let noted = |what| notes.lines().any(|line| line.strip_prefix(what) == Some(interface));
        noted("made ") && !noted("kept ")
    }

    /// `connecting` if the service may still be busy with that.
    async fn release(mut self, connecting: bool) {
        // One after the other, because the last two may end at the same time, and one of them has to notice.
        if self.file.unlock().is_err() || self.file.try_lock().is_err() {
            return;
        }
        let ours = match interface(&self.tunnel) {
            Some(interface) => self.is_ours(&interface),
            None => connecting,
        };
        if ours && let Err(error) = set_active(&self.tunnel, false).await {
            eprintln!("wgrs: {} is still connected: {error}", self.tunnel);
            // The next command that ends tries again.
            return;
        }
        let _ = self.file.set_len(0);
    }
}

/// Root does not look at the variable: it may have got that of a user, who could lead it to any file.
fn runtime_directory() -> Option<PathBuf> {
    let runtime = if geteuid().is_root() { "/run".into() } else { env::var_os("XDG_RUNTIME_DIR")? };
    Some(PathBuf::from(runtime).join("wgrs")).filter(|directory| directory.is_absolute())
}

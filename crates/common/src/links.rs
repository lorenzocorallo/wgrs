//! Notices WireGuard interfaces coming and going, without privileges and without polling.

use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    fd::OwnedFd,
    io::Errno,
    net::{AddressFamily, RecvFlags, SocketFlags, SocketType, bind, netlink, recv, socket_with},
};
use std::{collections::BTreeSet, fs, io};

/// `RTMGRP_LINK`: interfaces were added, removed or changed.
const LINK_GROUP: u32 = 1;

/// Changes that arrive this close together are reported once.
const SETTLE: Timespec = Timespec { tv_sec: 0, tv_nsec: 40_000_000 };

/// Names of all WireGuard interfaces that exist right now.
pub fn active() -> io::Result<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    for entry in fs::read_dir("/sys/class/net")? {
        let entry = entry?;
        // The interface may disappear while we look at it.
        let Ok(uevent) = fs::read_to_string(entry.path().join("uevent")) else { continue };
        if uevent.lines().any(|line| line == "DEVTYPE=wireguard")
            && let Ok(name) = entry.file_name().into_string()
        {
            names.insert(name);
        }
    }
    Ok(names)
}

/// Blocks a thread until the set of WireGuard interfaces changes.
pub struct LinkWatcher {
    socket: OwnedFd,
    known: BTreeSet<String>,
}

impl LinkWatcher {
    pub fn new() -> io::Result<Self> {
        let flags = SocketFlags::CLOEXEC | SocketFlags::NONBLOCK;
        // Protocol 0 (`None`) is NETLINK_ROUTE.
        let socket = socket_with(AddressFamily::NETLINK, SocketType::RAW, flags, None)?;
        bind(&socket, &netlink::SocketAddrNetlink::new(0, LINK_GROUP))?;
        // Subscribe first, look second: a change in between is not lost.
        Ok(Self { socket, known: active()? })
    }

    pub fn known(&self) -> &BTreeSet<String> {
        &self.known
    }

    /// Waits for a change and returns the new set.
    pub fn wait(&mut self) -> io::Result<&BTreeSet<String>> {
        loop {
            self.poll(None)?;
            // The messages only say "look again", so drop them, and let a burst finish. Bounded,
            // so that constant unrelated activity cannot delay a report forever.
            for _ in 0..8 {
                self.drain()?;
                if !self.poll(Some(&SETTLE))? {
                    break;
                }
            }
            let now = active()?;
            if now != self.known {
                self.known = now;
                return Ok(&self.known);
            }
        }
    }

    fn poll(&self, timeout: Option<&Timespec>) -> io::Result<bool> {
        loop {
            match poll(&mut [PollFd::new(&self.socket, PollFlags::IN)], timeout) {
                Ok(ready) => return Ok(ready > 0),
                Err(Errno::INTR) => {}
                Err(e) => return Err(e.into()),
            }
        }
    }

    fn drain(&self) -> io::Result<()> {
        let mut buffer = [0; 8192];
        loop {
            match recv(&self.socket, &mut buffer, RecvFlags::empty()) {
                // ENOBUFS: messages were dropped, which again only means "look again".
                Ok(_) | Err(Errno::INTR | Errno::NOBUFS) => {}
                Err(Errno::AGAIN) => return Ok(()),
                Err(e) => return Err(e.into()),
            }
        }
    }
}

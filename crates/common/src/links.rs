//! Notices WireGuard interfaces coming and going, without privileges and without polling.

use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    fd::OwnedFd,
    io::Errno,
    net::{AddressFamily, RecvFlags, SocketFlags, SocketType, bind, netlink, recv, socket_with},
};
use std::{collections::BTreeSet, fs, io, path::Path};

/// `RTMGRP_LINK`: interfaces were added, removed or changed.
const LINK_GROUP: u32 = 1;

/// Changes that arrive this close together are reported once.
const SETTLE: Timespec = Timespec { tv_sec: 0, tv_nsec: 40_000_000 };

/// Names of all WireGuard interfaces that are up.
///
/// Existing is not enough: `wg-quick` creates the interface first and then may wait a long time for
/// the endpoint's name to resolve. It sets the interface up once the config is applied.
pub fn active() -> io::Result<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    for entry in fs::read_dir("/sys/class/net")? {
        let entry = entry?;
        // The interface may disappear while we look at it.
        let Ok(uevent) = fs::read_to_string(entry.path().join("uevent")) else { continue };
        if uevent.lines().any(|line| line == "DEVTYPE=wireguard")
            && is_up(&entry.path())
            && let Ok(name) = entry.file_name().into_string()
        {
            names.insert(name);
        }
    }
    Ok(names)
}

fn is_up(interface: &Path) -> bool {
    const IFF_UP: u32 = 1;
    let flags = fs::read_to_string(interface.join("flags")).unwrap_or_default();
    u32::from_str_radix(flags.trim().trim_start_matches("0x"), 16).is_ok_and(|flags| flags & IFF_UP != 0)
}

/// Blocks a thread until the set of active WireGuard interfaces changes.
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
            // Other interfaces (containers, Wi-Fi) are none of our business.
            if !self.drain()? {
                continue;
            }
            // Let a burst finish. Bounded, so that constant activity cannot delay a report forever.
            for _ in 0..8 {
                if !self.poll(Some(&SETTLE))? {
                    break;
                }
                self.drain()?;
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

    /// Reads everything that is queued. Returns whether any of it may concern WireGuard.
    fn drain(&self) -> io::Result<bool> {
        // Every link message names the kind of link, so there is no need to decode it.
        const KIND: &[u8] = b"wireguard";
        let mut buffer = [0; 8192];
        let mut relevant = false;
        loop {
            match recv(&self.socket, &mut buffer, RecvFlags::empty()) {
                Ok((length, _)) => relevant |= buffer[..length].windows(KIND.len()).any(|w| w == KIND),
                // Messages were dropped, so any interface may have changed.
                Err(Errno::NOBUFS) => relevant = true,
                Err(Errno::INTR) => {}
                Err(Errno::AGAIN) => return Ok(relevant),
                Err(e) => return Err(e.into()),
            }
        }
    }
}

//! Live counters, read from the kernel over generic netlink. This is what `wg show` does.
//!
//! The kernel's answer also contains the private key and the preshared keys. They stay in the
//! receive buffer, which is wiped.

use rustix::{
    fd::OwnedFd,
    io::Errno,
    net::{
        AddressFamily, RecvFlags, SendFlags, SocketFlags, SocketType, netlink, recv, send, socket_with,
        sockopt::{Timeout, set_socket_timeout},
    },
};
use std::{
    net::{Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6},
    time::Duration,
};
use wgrs_common::dbus::{PeerStats, TunnelStats};
use wgrs_core::PublicKey;
use zeroize::Zeroizing;

// linux/netlink.h
const NLMSG_ERROR: u16 = 2;
const NLMSG_DONE: u16 = 3;
const NLM_F_REQUEST: u16 = 0x1;
const NLM_F_ACK: u16 = 0x4;
const NLM_F_DUMP: u16 = 0x300;
const NLA_TYPE_MASK: u16 = 0x3fff;

// linux/genetlink.h
const GENL_ID_CTRL: u16 = 0x10;
const CTRL_CMD_GETFAMILY: u8 = 3;
const CTRL_ATTR_FAMILY_ID: u16 = 1;
const CTRL_ATTR_FAMILY_NAME: u16 = 2;

// linux/wireguard.h
const WG_CMD_GET_DEVICE: u8 = 0;
const WGDEVICE_A_IFNAME: u16 = 2;
const WGDEVICE_A_LISTEN_PORT: u16 = 6;
const WGDEVICE_A_PEERS: u16 = 8;
const WGPEER_A_PUBLIC_KEY: u16 = 1;
const WGPEER_A_ENDPOINT: u16 = 4;
const WGPEER_A_LAST_HANDSHAKE_TIME: u16 = 6;
const WGPEER_A_RX_BYTES: u16 = 7;
const WGPEER_A_TX_BYTES: u16 = 8;

/// Netlink message header, then generic netlink header.
const HEADER: usize = 16;
const GENERIC_HEADER: usize = 4;

pub struct Counters {
    socket: OwnedFd,
    buffer: Zeroizing<Vec<u8>>,
    wireguard: u16,
}

impl Counters {
    /// Fails when the kernel has no WireGuard support loaded.
    pub fn open() -> Result<Self, Errno> {
        let socket = socket_with(
            AddressFamily::NETLINK,
            SocketType::RAW,
            SocketFlags::CLOEXEC,
            Some(netlink::GENERIC),
        )?;
        // The kernel answers at once. This only makes sure that a surprise cannot hang the daemon.
        set_socket_timeout(&socket, Timeout::Recv, Some(Duration::from_secs(2)))?;
        // The kernel never sends more than 32 KiB at a time.
        let mut counters = Self { socket, buffer: Zeroizing::new(vec![0; 32 * 1024]), wireguard: 0 };
        let mut family = None;
        let request = (GENL_ID_CTRL, CTRL_CMD_GETFAMILY, NLM_F_ACK);
        counters.request(request, (CTRL_ATTR_FAMILY_NAME, "wireguard"), |answer| {
            family = attributes(answer)
                .find(|(kind, _)| *kind == CTRL_ATTR_FAMILY_ID)
                .and_then(|(_, value)| Some(u16::from_ne_bytes(value.try_into().ok()?)));
        })?;
        counters.wireguard = family.ok_or(Errno::NOENT)?;
        Ok(counters)
    }

    pub fn read(&mut self, interface: &str) -> Result<TunnelStats, Errno> {
        let mut stats = TunnelStats { name: interface.to_owned(), ..Default::default() };
        let request = (self.wireguard, WG_CMD_GET_DEVICE, NLM_F_DUMP);
        self.request(request, (WGDEVICE_A_IFNAME, interface), |answer| add_device(&mut stats, answer))?;
        Ok(stats)
    }

    /// Sends one request and passes the attributes of every message in the answer to `each`.
    fn request(
        &mut self,
        (family, command, flags): (u16, u8, u16),
        (attribute, value): (u16, &str),
        mut each: impl FnMut(&[u8]),
    ) -> Result<(), Errno> {
        let attribute_len = 4 + value.len() + 1;
        let len = HEADER + GENERIC_HEADER + attribute_len.next_multiple_of(4);
        let mut request = Vec::with_capacity(len);
        request.extend((len as u32).to_ne_bytes());
        request.extend(family.to_ne_bytes());
        request.extend((NLM_F_REQUEST | flags).to_ne_bytes());
        request.extend([0; 8]); // sequence and port: one request at a time on our own socket
        request.extend([command, 1, 0, 0]);
        request.extend((attribute_len as u16).to_ne_bytes());
        request.extend(attribute.to_ne_bytes());
        request.extend(value.as_bytes());
        request.resize(len, 0);
        send(&self.socket, &request, SendFlags::empty())?;

        loop {
            let (_, len) = recv(&self.socket, self.buffer.as_mut_slice(), RecvFlags::TRUNC)?;
            let mut rest = self.buffer.get(..len).ok_or(Errno::MSGSIZE)?;
            while !rest.is_empty() {
                let header = rest.first_chunk::<HEADER>().ok_or(Errno::BADMSG)?;
                let len = u32::from_ne_bytes([header[0], header[1], header[2], header[3]]) as usize;
                let payload = rest.get(HEADER..len).ok_or(Errno::BADMSG)?;
                match u16::from_ne_bytes([header[4], header[5]]) {
                    NLMSG_DONE => return Ok(()),
                    // Error 0 is the acknowledgement.
                    NLMSG_ERROR => {
                        let error = payload.first_chunk().map_or(0, |code| i32::from_ne_bytes(*code));
                        return if error == 0 { Ok(()) } else { Err(Errno::from_raw_os_error(-error)) };
                    }
                    _ => each(payload.get(GENERIC_HEADER..).ok_or(Errno::BADMSG)?),
                }
                rest = rest.get(len.next_multiple_of(4)..).unwrap_or_default();
            }
        }
    }
}

/// Adds one message of a device dump. A device with many peers needs several messages, and a peer
/// with many allowed IPs is continued in the next one, where only its public key is repeated.
fn add_device(stats: &mut TunnelStats, message: &[u8]) {
    for (kind, value) in attributes(message) {
        match kind {
            WGDEVICE_A_LISTEN_PORT => stats.listen_port = value.try_into().map_or(0, u16::from_ne_bytes),
            WGDEVICE_A_PEERS => {
                for (_, peer) in attributes(value) {
                    add_peer(&mut stats.peers, peer);
                }
            }
            _ => {}
        }
    }
}

fn add_peer(peers: &mut Vec<PeerStats>, attribute: &[u8]) {
    let number = |value: &[u8]| value.first_chunk().map_or(0, |bytes| u64::from_ne_bytes(*bytes));
    let mut continued = false;
    let mut peer = PeerStats::default();
    for (kind, value) in attributes(attribute) {
        match kind {
            WGPEER_A_PUBLIC_KEY => {
                let Ok(key) = value.try_into() else { return };
                peer.public_key = PublicKey::from_bytes(key).to_string();
                continued = peers.last().is_some_and(|last| last.public_key == peer.public_key);
            }
            WGPEER_A_ENDPOINT => peer.endpoint = endpoint(value).map(|a| a.to_string()).unwrap_or_default(),
            // struct __kernel_timespec, of which the seconds come first.
            WGPEER_A_LAST_HANDSHAKE_TIME => peer.last_handshake = number(value),
            WGPEER_A_RX_BYTES => peer.received = number(value),
            WGPEER_A_TX_BYTES => peer.sent = number(value),
            _ => {}
        }
    }
    if !continued {
        peers.push(peer);
    }
}

/// `struct sockaddr_in` or `struct sockaddr_in6`.
fn endpoint(value: &[u8]) -> Option<SocketAddr> {
    let port = u16::from_be_bytes(value.get(2..4)?.try_into().ok()?);
    match value.len() {
        16 => {
            let address: [u8; 4] = value[4..8].try_into().ok()?;
            Some(SocketAddrV4::new(Ipv4Addr::from(address), port).into())
        }
        28 => {
            let address: [u8; 16] = value[8..24].try_into().ok()?;
            let scope = u32::from_ne_bytes(value[24..28].try_into().ok()?);
            Some(SocketAddrV6::new(Ipv6Addr::from(address), port, 0, scope).into())
        }
        _ => None,
    }
}

/// Splits netlink attributes. Stops at the first malformed one.
fn attributes(mut bytes: &[u8]) -> impl Iterator<Item = (u16, &[u8])> {
    std::iter::from_fn(move || {
        let header = bytes.first_chunk::<4>()?;
        let len = usize::from(u16::from_ne_bytes([header[0], header[1]]));
        let kind = u16::from_ne_bytes([header[2], header[3]]) & NLA_TYPE_MASK;
        let value = bytes.get(4..len)?;
        bytes = bytes.get(len.next_multiple_of(4)..).unwrap_or_default();
        Some((kind, value))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attribute(kind: u16, value: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend((4 + value.len() as u16).to_ne_bytes());
        out.extend(kind.to_ne_bytes());
        out.extend(value);
        out.resize(out.len().next_multiple_of(4), 0);
        out
    }

    #[test]
    fn joins_a_peer_that_was_split_between_messages() {
        const NESTED: u16 = 0x8000;
        let key = |byte| attribute(WGPEER_A_PUBLIC_KEY, &[byte; 32]);
        let full = |byte, received: u64| {
            let endpoint = [&[2, 0, 0xca, 0x6c, 192, 0, 2, 1][..], &[0; 8]].concat();
            [
                key(byte),
                attribute(WGPEER_A_ENDPOINT, &endpoint),
                attribute(WGPEER_A_RX_BYTES, &received.to_ne_bytes()),
                attribute(WGPEER_A_LAST_HANDSHAKE_TIME, &[7_u64.to_ne_bytes(), [0; 8]].concat()),
            ]
            .concat()
        };
        let peers = |list: &[Vec<u8>]| {
            let list: Vec<_> = list.iter().flat_map(|peer| attribute(NESTED, peer)).collect();
            attribute(WGDEVICE_A_PEERS | NESTED, &list)
        };
        let first =
            [attribute(WGDEVICE_A_LISTEN_PORT, &51820_u16.to_ne_bytes()), peers(&[full(1, u64::MAX)])];
        let mut stats = TunnelStats::default();
        add_device(&mut stats, &first.concat());
        add_device(&mut stats, &peers(&[key(1), full(2, 5)]));
        assert_eq!(stats.listen_port, 51820);
        assert_eq!(stats.peers.iter().map(|p| p.received).collect::<Vec<_>>(), [u64::MAX, 5]);
        assert_eq!(stats.peers[0].endpoint, "192.0.2.1:51820");
        assert_eq!(stats.peers[0].last_handshake, 7);
    }

    #[test]
    fn survives_truncated_attributes() {
        let whole = attribute(1, &[1; 9]);
        for len in 0..whole.len() {
            let _ = attributes(&whole[..len]).count();
        }
        assert_eq!(attributes(&[3, 0, 1, 0, 0, 0, 0, 0]).count(), 0);
    }
}

//! Live counters, read from the kernel over generic netlink. This is what `wg show` does.
//!
//! The kernel's answer also contains the private key and the preshared keys. They stay in the
//! receive buffer, which is wiped.

use crate::netlink::{NLM_F_ACK, NLM_F_DUMP, Netlink, attribute, attributes};
use rustix::{io::Errno, net::netlink};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6};
use wgrs_common::dbus::{PeerStats, TunnelStats};
use wgrs_core::PublicKey;

// linux/genetlink.h
const GENL_ID_CTRL: u16 = 0x10;
const CTRL_CMD_GETFAMILY: u8 = 3;
const CTRL_ATTR_FAMILY_ID: u16 = 1;
const CTRL_ATTR_FAMILY_NAME: u16 = 2;

// linux/wireguard.h
const WG_CMD_GET_DEVICE: u8 = 0;
const WGDEVICE_A_IFNAME: u16 = 2;
const WGDEVICE_A_LISTEN_PORT: u16 = 6;
const WGDEVICE_A_FWMARK: u16 = 7;
const WGDEVICE_A_PEERS: u16 = 8;
const WGPEER_A_PUBLIC_KEY: u16 = 1;
const WGPEER_A_ENDPOINT: u16 = 4;
const WGPEER_A_LAST_HANDSHAKE_TIME: u16 = 6;
const WGPEER_A_RX_BYTES: u16 = 7;
const WGPEER_A_TX_BYTES: u16 = 8;
const WGPEER_A_ALLOWEDIPS: u16 = 9;
const WGALLOWEDIP_A_CIDR_MASK: u16 = 3;

/// `struct genlmsghdr`
const HEADER: usize = 4;

pub struct Counters {
    netlink: Netlink,
    wireguard: u16,
}

impl Counters {
    /// Fails when the kernel has no WireGuard support loaded.
    pub fn open() -> Result<Self, Errno> {
        let mut counters = Self { netlink: Netlink::open(Some(netlink::GENERIC))?, wireguard: 0 };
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
        self.device(interface, |answer| add_device(&mut stats, answer))?;
        Ok(stats)
    }

    /// The firewall mark of an interface that has a default route among its allowed IPs. These are the
    /// interfaces for which `wg-quick` makes routing rules, unless the config says `Table`.
    pub fn default_route_mark(&mut self, interface: &str) -> Option<u32> {
        let (mut mark, mut default_route) = (None, false);
        let device = self.device(interface, |answer| {
            for (kind, value) in attributes(answer) {
                match kind {
                    WGDEVICE_A_FWMARK => mark = value.try_into().map(u32::from_ne_bytes).ok(),
                    WGDEVICE_A_PEERS => default_route |= has_default_route(value),
                    _ => {}
                }
            }
        });
        device.ok()?;
        mark.filter(|mark| *mark != 0 && default_route)
    }

    fn device(&mut self, interface: &str, each: impl FnMut(&[u8])) -> Result<(), Errno> {
        self.request((self.wireguard, WG_CMD_GET_DEVICE, NLM_F_DUMP), (WGDEVICE_A_IFNAME, interface), each)
    }

    /// Sends one request and passes the attributes of every message in the answer to `each`.
    fn request(
        &mut self,
        (family, command, flags): (u16, u8, u16),
        (kind, value): (u16, &str),
        mut each: impl FnMut(&[u8]),
    ) -> Result<(), Errno> {
        let value = attribute(kind, &[value.as_bytes(), &[0]].concat());
        let payload = [&[command, 1, 0, 0], &value[..]].concat();
        self.netlink.request(family, flags, &payload, |answer| each(answer.get(HEADER..).unwrap_or_default()))
    }
}

fn has_default_route(peers: &[u8]) -> bool {
    let peers = attributes(peers).flat_map(|(_, peer)| attributes(peer));
    let ips = peers.filter(|(kind, _)| *kind == WGPEER_A_ALLOWEDIPS).flat_map(|(_, ips)| attributes(ips));
    ips.flat_map(|(_, ip)| attributes(ip)).any(|part| part == (WGALLOWEDIP_A_CIDR_MASK, &[0]))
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

#[cfg(test)]
mod tests {
    use super::*;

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
}

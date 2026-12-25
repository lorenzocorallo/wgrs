//! Requests to the kernel over netlink.

use rustix::{
    fd::OwnedFd,
    io::Errno,
    net::{
        AddressFamily, Protocol, RecvFlags, SendFlags, SocketFlags, SocketType, recv, send, socket_with,
        sockopt::{Timeout, set_socket_timeout},
    },
};
use std::time::Duration;
use zeroize::Zeroizing;

// linux/netlink.h
const NLMSG_ERROR: u16 = 2;
const NLMSG_DONE: u16 = 3;
const NLM_F_REQUEST: u16 = 0x1;
pub const NLM_F_ACK: u16 = 0x4;
pub const NLM_F_DUMP: u16 = 0x300;
pub const NLM_F_CREATE: u16 = 0x400;
const NLA_TYPE_MASK: u16 = 0x3fff;

/// `struct nlmsghdr`
const HEADER: usize = 16;

pub struct Netlink {
    socket: OwnedFd,
    /// Wiped, because an answer about WireGuard contains keys.
    buffer: Zeroizing<Vec<u8>>,
}

impl Netlink {
    /// Without a protocol, this is `NETLINK_ROUTE`.
    pub fn open(protocol: Option<Protocol>) -> Result<Self, Errno> {
        let socket = socket_with(AddressFamily::NETLINK, SocketType::RAW, SocketFlags::CLOEXEC, protocol)?;
        // The kernel answers at once. This only makes sure that a surprise cannot hang the daemon.
        set_socket_timeout(&socket, Timeout::Recv, Some(Duration::from_secs(2)))?;
        // The kernel never sends more than 32 KiB at a time.
        Ok(Self { socket, buffer: Zeroizing::new(vec![0; 32 * 1024]) })
    }

    /// Sends one request, which needs `NLM_F_ACK` or `NLM_F_DUMP`, and passes the payload of every
    /// message in the answer to `each`.
    pub fn request(
        &mut self,
        kind: u16,
        flags: u16,
        payload: &[u8],
        mut each: impl FnMut(&[u8]),
    ) -> Result<(), Errno> {
        let len = HEADER + payload.len();
        let mut request = Vec::with_capacity(len);
        request.extend((len as u32).to_ne_bytes());
        request.extend(kind.to_ne_bytes());
        request.extend((NLM_F_REQUEST | flags).to_ne_bytes());
        request.extend([0; 8]); // sequence and port: one request at a time on our own socket
        request.extend(payload);
        send(&self.socket, &request, SendFlags::empty())?;

        loop {
            let (_, len) = recv(&self.socket, self.buffer.as_mut_slice(), RecvFlags::TRUNC)?;
            let mut rest = self.buffer.get(..len).ok_or(Errno::MSGSIZE)?;
            while !rest.is_empty() {
                let header = rest.first_chunk::<HEADER>().ok_or(Errno::BADMSG)?;
                let len = u32::from_ne_bytes([header[0], header[1], header[2], header[3]]) as usize;
                let payload = rest.get(HEADER..len).ok_or(Errno::BADMSG)?;
                match u16::from_ne_bytes([header[4], header[5]]) {
                    // Both carry a result. 0 is success.
                    NLMSG_DONE | NLMSG_ERROR => {
                        let error = payload.first_chunk().map_or(0, |code| i32::from_ne_bytes(*code));
                        return if error == 0 { Ok(()) } else { Err(Errno::from_raw_os_error(-error)) };
                    }
                    _ => each(payload),
                }
                rest = rest.get(len.next_multiple_of(4)..).unwrap_or_default();
            }
        }
    }
}

pub fn attribute(kind: u16, value: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + value.len().next_multiple_of(4));
    out.extend((4 + value.len() as u16).to_ne_bytes());
    out.extend(kind.to_ne_bytes());
    out.extend(value);
    out.resize(out.len().next_multiple_of(4), 0);
    out
}

/// Splits netlink attributes. Stops at the first malformed one.
pub fn attributes(mut bytes: &[u8]) -> impl Iterator<Item = (u16, &[u8])> {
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

    #[test]
    fn survives_truncated_attributes() {
        let whole = attribute(1, &[1; 9]);
        for len in 0..whole.len() {
            let _ = attributes(&whole[..len]).count();
        }
        assert_eq!(attributes(&[3, 0, 1, 0, 0, 0, 0, 0]).count(), 0);
    }
}

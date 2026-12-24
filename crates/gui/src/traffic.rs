//! Transfer rates, derived from two readings of the kernel's counters.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};
use wgrs_common::dbus::{PeerStats, TunnelStats};

/// Readings further apart than this (the window was hidden in between) say nothing about now.
const MAX_GAP: Duration = Duration::from_secs(4);

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Transfer<T> {
    pub received: T,
    pub sent: T,
}

/// One reading of a tunnel's counters.
pub struct Traffic {
    pub listen_port: u16,
    pub last_handshake: u64,
    pub total: Transfer<u64>,
    /// Bytes per second. Unknown after a single reading.
    pub rate: Option<Transfer<f64>>,
    peers: HashMap<String, PeerStats>,
    at: Instant,
}

impl Traffic {
    pub fn new(stats: TunnelStats, at: Instant, previous: Option<&Self>) -> Self {
        let last_handshake = stats.peers.iter().map(|peer| peer.last_handshake).max().unwrap_or(0);
        let total = Transfer {
            received: stats.peers.iter().map(|peer| peer.received).sum(),
            sent: stats.peers.iter().map(|peer| peer.sent).sum(),
        };
        let rate = previous.and_then(|previous| {
            let elapsed = at.duration_since(previous.at);
            if elapsed.is_zero() || elapsed > MAX_GAP {
                return None;
            }
            let (mut received, mut sent) = (0, 0);
            for peer in &stats.peers {
                let before = previous.peer(&peer.public_key);
                received += since(before.map(|before| before.received), peer.received);
                sent += since(before.map(|before| before.sent), peer.sent);
            }
            let seconds = elapsed.as_secs_f64();
            Some(Transfer { received: received as f64 / seconds, sent: sent as f64 / seconds })
        });
        let peers = stats.peers.into_iter().map(|peer| (peer.public_key.clone(), peer)).collect();
        Self { listen_port: stats.listen_port, last_handshake, total, rate, peers, at }
    }

    pub fn peer(&self, public_key: &str) -> Option<&PeerStats> {
        self.peers.get(public_key)
    }
}

/// Counters start again at zero when a peer is removed and added, or the tunnel is restarted.
fn since(before: Option<u64>, now: u64) -> u64 {
    before.and_then(|before| now.checked_sub(before)).unwrap_or(now)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stats(peers: &[(&str, u64, u64)]) -> TunnelStats {
        let peers = peers.iter().map(|&(key, received, sent)| PeerStats {
            public_key: key.into(),
            received,
            sent,
            ..Default::default()
        });
        TunnelStats { peers: peers.collect(), ..Default::default() }
    }

    #[test]
    fn rates() {
        let start = Instant::now();
        let first = Traffic::new(stats(&[("a", 1000, 50), ("b", 10, 10)]), start, None);
        assert_eq!(first.rate, None);

        let later = start + Duration::from_secs(2);
        // The counters of `b` restarted.
        let second = Traffic::new(stats(&[("b", 4, 0), ("a", 3000, 50)]), later, Some(&first));
        assert_eq!(second.rate, Some(Transfer { received: 1002., sent: 0. }));

        let much_later = later + Duration::from_secs(60);
        assert_eq!(Traffic::new(stats(&[("a", 9000, 50)]), much_later, Some(&second)).rate, None);
    }
}

//! Restores the routing rules of `wg-quick`.
//!
//! For a default route, `wg-quick up` adds two rules:
//!
//! ```text
//! 32764:  from all lookup main suppress_prefixlength 0
//! 32765:  not from all fwmark 0xca6c lookup 51820
//! ```
//!
//! The second one sends everything into the tunnel. The first one exempts what has a more specific
//! route, such as the local network. `wg-quick down` deletes the first one of every tunnel, not only
//! its own. The others stay up, but then nothing is exempt any more.

use crate::netlink::{NLM_F_ACK, NLM_F_CREATE, NLM_F_DUMP, Netlink, attribute, attributes};
use rustix::{io::Errno, net::AddressFamily};
use std::mem;

// linux/rtnetlink.h
const RTM_NEWRULE: u16 = 32;
const RTM_GETRULE: u16 = 34;
const RT_TABLE_MAIN: u32 = 254;

// linux/fib_rules.h
const FIB_RULE_INVERT: u32 = 2;
const FR_ACT_TO_TBL: u8 = 1;
const FRA_PRIORITY: u16 = 6;
const FRA_FWMARK: u16 = 10;
const FRA_SUPPRESS_PREFIXLEN: u16 = 14;
const FRA_TABLE: u16 = 15;
const FRA_FWMASK: u16 = 16;
const FRA_PROTOCOL: u16 = 21;

/// `struct fib_rule_hdr`
const HEADER: usize = 12;

/// The rules above. Everything else is somebody else's.
enum Rule {
    Exemption,
    Tunnel { priority: u32, mark: u32 },
}

/// The second rule of a tunnel.
#[derive(Clone, Copy, PartialEq)]
struct Tunnel {
    family: AddressFamily,
    priority: u32,
    mark: u32,
    /// Whether the rule directly in front of it, among those above, is an exemption. If not, a command of
    /// the user may have deleted it, so that nothing can leave past the tunnel.
    exempt: bool,
}

/// The tunnels that have rules, at one moment.
///
/// Whatever is unclear or fails leaves a tunnel without its exemption: then too much goes through it, not
/// too little.
#[derive(Clone)]
pub struct Rules(Vec<Tunnel>);

impl Rules {
    pub fn read() -> Self {
        let mut tunnels = Vec::new();
        for family in [AddressFamily::INET, AddressFamily::INET6] {
            let mut exempt = false;
            // In the order in which the kernel applies them.
            let each = |rule: &[u8]| match Rule::parse(rule) {
                Some(Rule::Exemption) => exempt = true,
                Some(Rule::Tunnel { priority, mark }) => {
                    tunnels.push(Tunnel { family, priority, mark, exempt: mem::take(&mut exempt) });
                }
                None => {}
            };
            let dump =
                |mut netlink: Netlink| netlink.request(RTM_GETRULE, NLM_F_DUMP, &header(family, 0), each);
            match Netlink::open(None).and_then(dump) {
                // Without IPv6 there are none.
                Ok(()) | Err(Errno::AFNOSUPPORT) => {}
                Err(e) => eprintln!("cannot read the routing rules: {e}"),
            }
        }
        Self(tunnels)
    }

    /// Only the tunnels that were already there at another moment, and the same then.
    pub fn also_in(mut self, other: &Self) -> Self {
        self.0.retain(|tunnel| other.0.contains(tunnel));
        self
    }

    /// Without the tunnel that has this firewall mark.
    pub fn without(mut self, mark: u32) -> Self {
        self.0.retain(|tunnel| tunnel.mark != mark);
        self
    }

    /// Gives the tunnels that had an exemption, and are still up, what `wg-quick` took from them.
    pub fn restore(&self) {
        add_exemptions(|tunnel| self.0.contains(&Tunnel { exempt: true, ..*tunnel }));
    }

    /// Gives a tunnel that came up since then its exemption, if another one went down meanwhile and can
    /// have taken it.
    pub fn restore_new(&self, mark: u32) {
        let now = Self::read().0;
        let is_up = |old: &Tunnel| now.iter().any(|t| Tunnel { exempt: old.exempt, ..*t } == *old);
        if !self.0.iter().all(is_up) {
            add_exemptions(|tunnel| tunnel.mark == mark);
        }
    }
}

/// Where they are missing. Never deletes anything.
fn add_exemptions(to: impl Fn(&Tunnel) -> bool) {
    for tunnel in Rules::read().0.iter().filter(|tunnel| !tunnel.exempt && to(tunnel)) {
        tunnel.add_exemption();
    }
}

impl Tunnel {
    fn add_exemption(&self) {
        // Where `wg-quick` had put it. A rule that the user placed in front of it stays there.
        let rule = [
            header(self.family, FR_ACT_TO_TBL).to_vec(),
            attribute(FRA_PRIORITY, &self.priority.saturating_sub(1).to_ne_bytes()),
            attribute(FRA_TABLE, &RT_TABLE_MAIN.to_ne_bytes()),
            attribute(FRA_SUPPRESS_PREFIXLEN, &0_u32.to_ne_bytes()),
        ];
        let add = |mut netlink: Netlink| {
            netlink.request(RTM_NEWRULE, NLM_F_ACK | NLM_F_CREATE, &rule.concat(), |_| {})
        };
        if let Err(e) = Netlink::open(None).and_then(add) {
            eprintln!("cannot restore a routing rule: {e}");
        }
    }
}

fn header(family: AddressFamily, action: u8) -> [u8; HEADER] {
    let mut header = [0; HEADER];
    header[0] = family.as_raw() as u8;
    header[7] = action;
    header
}

impl Rule {
    fn parse(message: &[u8]) -> Option<Self> {
        let (header, rest) = message.split_first_chunk::<HEADER>()?;
        let [_, destination, source, tos, _, _, _, action, flags @ ..] = *header;
        let (mut table, mut priority, mut mark, mut mask, mut suppress) = (0, 0, 0, 0, u32::MAX);
        for (kind, value) in attributes(rest) {
            let field = match kind {
                FRA_TABLE => &mut table,
                FRA_PRIORITY => &mut priority,
                FRA_FWMARK => &mut mark,
                FRA_FWMASK => &mut mask,
                FRA_SUPPRESS_PREFIXLEN => &mut suppress,
                FRA_PROTOCOL => continue,
                // It selects by something that these rules do not look at.
                _ => return None,
            };
            *field = u32::from_ne_bytes(value.try_into().ok()?);
        }
        if (destination, source, tos, action) != (0, 0, 0, FR_ACT_TO_TBL) {
            return None;
        }
        match (u32::from_ne_bytes(flags), table, mark, mask, suppress) {
            (0, RT_TABLE_MAIN, 0, 0, 0) => Some(Self::Exemption),
            (FIB_RULE_INVERT, table, mark, u32::MAX, u32::MAX) if table == mark => {
                Some(Self::Tunnel { priority, mark })
            }
            _ => None,
        }
    }
}

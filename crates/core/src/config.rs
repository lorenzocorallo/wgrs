//! Parser and validator for the `wg-quick` configuration format.
//!
//! # Why this parser is strict
//!
//! `wg-quick` runs `PreUp`, `PostUp`, `PreDown` and `PostDown` through `eval` as root. The daemon
//! asks for administrator authentication before storing such commands, so it has to recognise every
//! line that `wg-quick` would treat as one. `wg-quick` is lenient in surprising ways: for it,
//! `PostUp # = id` is a hook that runs `id`.
//!
//! Instead of imitating that leniency, every line has to match a small grammar, and anything else
//! is an [error](Severity::Error). A config without errors contains only:
//!
//! * blank lines and lines whose first visible character is `#`;
//! * `[Interface]` and `[Peer]`, optionally followed by a comment;
//! * `Key = value`, where the key is one of [`INTERFACE_KEYS`] or [`PEER_KEYS`] in its own section.
//!
//! Control characters are errors everywhere, non-ASCII text is an error outside comments and hook
//! commands, and hook commands may not contain non-ASCII whitespace, so shell locale rules (case
//! folding, `[[:space:]]`) cannot change what a line means.
//! Do not relax any of this without comparing against `parse_options` in `wg-quick`.

use crate::keys::{PublicKey, SecretKey};
use std::{
    collections::HashMap,
    fmt,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    ops::Range,
    str::FromStr,
};
use zeroize::Zeroizing;

/// Largest configuration wgrs reads or writes. Roughly 6000 peers.
pub const MAX_CONFIG_LEN: usize = 1024 * 1024;

/// Errors kept per parse, and separately everything else, so that notes cannot crowd out the
/// reason why a config is rejected. More are counted but not reported.
const MAX_DIAGNOSTICS: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    /// Worth knowing, nothing to fix.
    Info,
    /// Accepted by WireGuard, but probably not what was meant.
    Warning,
    /// Not accepted: the config cannot be saved.
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub severity: Severity,
    /// Zero-based line number.
    pub line: usize,
    /// Byte range in the parsed text. Never spans lines, and may be empty.
    pub span: Range<usize>,
    pub message: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Config {
    pub interface: Interface,
    /// Peers with a usable public key, in file order.
    pub peers: Vec<Peer>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Interface {
    /// Can be missing in a valid config: a hook may set the key instead.
    pub private_key: Option<SecretKey>,
    pub listen_port: Option<u16>,
    /// `None` is `off`.
    pub fwmark: Option<u32>,
    pub addresses: Vec<Cidr>,
    /// Name servers and search domains.
    pub dns: Vec<String>,
    pub mtu: Option<u32>,
    pub table: Table,
    pub save_config: bool,
    /// Commands `wg-quick` runs as root, in file order.
    pub hooks: Vec<Hook>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Peer {
    pub public_key: PublicKey,
    pub preshared_key: Option<SecretKey>,
    pub endpoint: Option<String>,
    pub allowed_ips: Vec<Cidr>,
    /// Seconds. `None` is `off`.
    pub persistent_keepalive: Option<u16>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Table {
    #[default]
    Auto,
    Off,
    /// A routing table number or name.
    Other(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HookKind {
    PreUp,
    PostUp,
    PreDown,
    PostDown,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Hook {
    pub kind: HookKind,
    pub command: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Cidr {
    pub addr: IpAddr,
    pub prefix: u8,
}

/// The result of [`parse`].
#[derive(Clone, Debug)]
pub struct Parsed {
    /// Everything that could be understood, even when there are errors.
    pub config: Config,
    /// In line order, limited to a sane number.
    pub diagnostics: Vec<Diagnostic>,
    errors: usize,
}

impl Parsed {
    /// Whether the text satisfies the strict grammar described in the [module docs](self).
    pub fn is_valid(&self) -> bool {
        self.errors == 0
    }

    pub fn error_count(&self) -> usize {
        self.errors
    }

    pub fn first_error(&self) -> Option<&Diagnostic> {
        self.diagnostics.iter().find(|d| d.severity == Severity::Error)
    }
}

impl Config {
    /// Whether `wg-quick` installs its policy routing for this config (a `/0` route in the
    /// automatic table). Bringing up two of those at the same time is racy.
    pub fn is_full_tunnel(&self) -> bool {
        self.interface.table == Table::Auto
            && self.peers.iter().flat_map(|p| &p.allowed_ips).any(|ip| ip.prefix == 0)
    }

    /// Whether every hook here already occurs in `trusted`, in the same order. Dropping hooks is
    /// fine; adding, changing or reordering them is not.
    pub fn hooks_are_subset_of(&self, trusted: &Config) -> bool {
        let mut trusted = trusted.interface.hooks.iter();
        self.interface.hooks.iter().all(|hook| trusted.any(|t| t == hook))
    }
}

impl FromStr for Cidr {
    type Err = ();

    /// `ADDRESS` or `ADDRESS/PREFIX`.
    fn from_str(s: &str) -> Result<Self, ()> {
        let (addr, prefix) = match s.split_once('/') {
            Some((addr, prefix)) => (addr, Some(prefix)),
            None => (s, None),
        };
        let addr: IpAddr = addr.parse().map_err(drop)?;
        let max = if addr.is_ipv4() { 32 } else { 128 };
        let prefix = match prefix {
            Some(p) => number::<u8>(p).filter(|p| *p <= max).ok_or(())?,
            None => max,
        };
        Ok(Self { addr, prefix })
    }
}

impl fmt::Display for Cidr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.addr, self.prefix)
    }
}

impl HookKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PreUp => "PreUp",
            Self::PostUp => "PostUp",
            Self::PreDown => "PreDown",
            Self::PostDown => "PostDown",
        }
    }
}

/// Keys allowed in `[Interface]`, in their usual order.
pub const INTERFACE_KEYS: [&str; 12] = [
    "PrivateKey",
    "Address",
    "DNS",
    "ListenPort",
    "MTU",
    "Table",
    "FwMark",
    "SaveConfig",
    "PreUp",
    "PostUp",
    "PreDown",
    "PostDown",
];

/// Keys allowed in `[Peer]`, in their usual order.
pub const PEER_KEYS: [&str; 5] =
    ["PublicKey", "PresharedKey", "Endpoint", "AllowedIPs", "PersistentKeepalive"];

/// Per-app settings that the Android app writes into its exports. `wg` rejects them.
const ANDROID_KEYS: [&str; 2] = ["IncludedApplications", "ExcludedApplications"];

/// Prepares text from outside (a file, the clipboard, the editor) for storage: drops a byte order
/// mark, converts CRLF to LF, turns settings that only the Android app knows into comments, and
/// ends the text with exactly one newline.
pub fn normalize(text: &str) -> Zeroizing<String> {
    let text = text.trim_start_matches('\u{feff}').trim_end_matches(['\n', '\r', ' ', '\t']);
    // Reserved up front, because growing would leave an unwiped copy of the keys behind. The longest
    // possible result adds a `# ` to lines of at least 20 bytes, and one newline.
    let mut out = Zeroizing::new(String::with_capacity(text.len() + text.len() / 8 + 1));
    for line in text.split('\n') {
        let line = line.trim_end_matches('\r');
        let key = line.split(['=', '#']).next().unwrap_or_default().trim_matches([' ', '\t']);
        if find_key(&ANDROID_KEYS, key).is_some() {
            out.push_str("# ");
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// Starting point for a tunnel written by hand. What only the user can know is empty, which is an error,
/// so that nobody saves an example and sends all traffic to a server that does not exist.
pub fn template(private_key: &SecretKey) -> Zeroizing<String> {
    Zeroizing::new(format!(
        "[Interface]\nPrivateKey = {}\nAddress = \n\n\
         [Peer]\nPublicKey = \nEndpoint = \nAllowedIPs = 0.0.0.0/0, ::/0\n\
         PersistentKeepalive = 25\n",
        *private_key.to_base64()
    ))
}

#[derive(Clone, Copy, PartialEq)]
enum Section {
    /// Before the first header.
    None,
    Interface,
    /// A peer block that started at this index of `Parser::peers`.
    Peer(usize),
    /// After a header that was rejected; its content is skipped.
    Unknown,
}

struct PeerDraft {
    header: Line,
    public_key: Option<(PublicKey, Range<usize>, usize)>,
    has_allowed_ips: bool,
    preshared_key: Option<SecretKey>,
    endpoint: Option<String>,
    allowed_ips: Vec<(Cidr, Range<usize>, usize)>,
    persistent_keepalive: Option<u16>,
    seen: HashMap<&'static str, usize>,
}

/// A line's number and the byte range of its visible content.
#[derive(Clone)]
struct Line {
    number: usize,
    span: Range<usize>,
}

struct Parser<'a> {
    text: &'a str,
    config: Config,
    peers: Vec<PeerDraft>,
    interface_header: Option<Line>,
    save_config: Option<Line>,
    interface_seen: HashMap<&'static str, usize>,
    diagnostics: Vec<Diagnostic>,
    errors: usize,
    notes: usize,
}

/// Parses `text` and reports everything wrong or suspicious about it.
pub fn parse(text: &str) -> Parsed {
    let mut parser = Parser {
        text,
        config: Config::default(),
        peers: Vec::new(),
        interface_header: None,
        save_config: None,
        interface_seen: HashMap::new(),
        diagnostics: Vec::new(),
        errors: 0,
        notes: 0,
    };
    parser.run();
    parser.finish()
}

impl Parser<'_> {
    fn report(&mut self, severity: Severity, line: usize, span: Range<usize>, message: impl Into<String>) {
        let count = if severity == Severity::Error { &mut self.errors } else { &mut self.notes };
        *count += 1;
        if *count <= MAX_DIAGNOSTICS {
            self.diagnostics.push(Diagnostic { severity, line, span, message: message.into() });
        }
    }

    fn error(&mut self, line: usize, span: Range<usize>, message: impl Into<String>) {
        self.report(Severity::Error, line, span, message);
    }

    fn warn(&mut self, line: usize, span: Range<usize>, message: impl Into<String>) {
        self.report(Severity::Warning, line, span, message);
    }

    fn run(&mut self) {
        let text = self.text;
        if text.starts_with('\u{feff}') {
            self.error(0, 0..'\u{feff}'.len_utf8(), "remove the byte order mark at the start of the file");
            return;
        }
        let mut section = Section::None;
        let mut start = 0;
        for (number, raw) in text.split('\n').enumerate() {
            let end = start + raw.len();
            // Only a CR that belongs to a CRLF line ending is tolerated.
            let content = start..end - usize::from(raw.ends_with('\r'));
            section = self.line(section, number, content);
            start = end + 1;
        }
    }

    fn line(&mut self, section: Section, number: usize, content: Range<usize>) -> Section {
        let raw = &self.text[content.clone()];
        if let Some((at, c)) = raw.char_indices().find(|(_, c)| c.is_control() && *c != '\t') {
            let at = content.start + at;
            self.error(number, at..at + c.len_utf8(), "control characters are not allowed");
            return section;
        }
        // Everything after the first `#` is a comment, except inside hook commands.
        let body = trim(self.text, content.start..content.start + raw.find('#').unwrap_or(raw.len()));
        if body.is_empty() {
            return section;
        }
        let body_text = &self.text[body.clone()];
        if body_text.starts_with('[') {
            return self.section(Line { number, span: body });
        }
        let Some(equals) = body_text.find('=') else {
            self.error(number, body, "expected `Key = value`");
            return section;
        };
        let equals = body.start + equals;
        let key = trim(self.text, body.start..equals);
        let value = trim(self.text, equals + 1..body.end);
        match section {
            Section::Unknown => {}
            Section::None => {
                self.error(number, body, "settings must come after an `[Interface]` or `[Peer]` line");
            }
            Section::Interface => match find_key(&INTERFACE_KEYS, &self.text[key.clone()]) {
                Some(name) => {
                    let hook = trim(self.text, equals + 1..content.end);
                    self.interface_key(name, number, key, value, hook);
                }
                None => self.unknown_key(number, key, &INTERFACE_KEYS, &PEER_KEYS, "[Peer]"),
            },
            Section::Peer(index) => match find_key(&PEER_KEYS, &self.text[key.clone()]) {
                Some(name) => self.peer_key(index, name, number, key, value),
                None => self.unknown_key(number, key, &PEER_KEYS, &INTERFACE_KEYS, "[Interface]"),
            },
        }
        section
    }

    fn section(&mut self, line: Line) -> Section {
        let name = &self.text[line.span.clone()];
        if name.eq_ignore_ascii_case("[Interface]") {
            if let Some(first) = &self.interface_header {
                let message = format!("`[Interface]` is already on line {}", first.number + 1);
                self.error(line.number, line.span, message);
            } else {
                self.interface_header = Some(line);
            }
            return Section::Interface;
        }
        if name.eq_ignore_ascii_case("[Peer]") {
            self.peers.push(PeerDraft {
                header: line,
                public_key: None,
                has_allowed_ips: false,
                preshared_key: None,
                endpoint: None,
                allowed_ips: Vec::new(),
                persistent_keepalive: None,
                seen: HashMap::new(),
            });
            return Section::Peer(self.peers.len() - 1);
        }
        self.error(line.number, line.span, "only `[Interface]` and `[Peer]` sections exist");
        Section::Unknown
    }

    fn unknown_key(
        &mut self,
        line: usize,
        key: Range<usize>,
        here: &[&str],
        other: &[&'static str],
        other_name: &str,
    ) {
        if self.errors >= MAX_DIAGNOSTICS {
            self.errors += 1; // Nobody will see the message, so do not search for a suggestion.
            return;
        }
        let name = &self.text[key.clone()];
        let message = if find_key(&ANDROID_KEYS, name).is_some() {
            "only the Android app knows this key; remove the line".into()
        } else if let Some(name) = find_key(other, name) {
            format!("`{name}` belongs in the `{other_name}` section")
        } else if let Some(name) = suggest(here, name) {
            format!("unknown key; did you mean `{name}`?")
        } else {
            "unknown key".into()
        };
        self.error(line, key, message);
    }

    /// Checks shared by all single-line values. Returns false when the value cannot be used.
    fn check_value(&mut self, name: &str, line: usize, key: Range<usize>, value: &Range<usize>) -> bool {
        let text = &self.text[value.clone()];
        if text.is_empty() {
            self.error(line, key, format!("`{name}` needs a value"));
            return false;
        }
        if !text.is_ascii() {
            self.error(line, value.clone(), "only ASCII characters are allowed here");
            return false;
        }
        true
    }

    fn note_repeat(&mut self, name: &str, previous: Option<usize>, line: usize, key: Range<usize>) {
        if let Some(previous) = previous {
            self.warn(line, key, format!("replaces the `{name}` on line {}", previous + 1));
        }
    }

    fn interface_key(
        &mut self,
        name: &'static str,
        line: usize,
        key: Range<usize>,
        value: Range<usize>,
        hook: Range<usize>,
    ) {
        let kind = match name {
            "PreUp" => Some(HookKind::PreUp),
            "PostUp" => Some(HookKind::PostUp),
            "PreDown" => Some(HookKind::PreDown),
            "PostDown" => Some(HookKind::PostDown),
            _ => None,
        };
        if let Some(kind) = kind {
            if hook.is_empty() {
                self.warn(line, key, format!("`{name}` has no command and does nothing"));
                return;
            }
            let command = self.text[hook.clone()].to_owned();
            // bash trims these in some locales, and they make a command look like something else.
            if command.chars().any(|c| c.is_whitespace() && !c.is_ascii()) {
                self.error(line, hook, "the command contains unusual whitespace characters");
                return;
            }
            self.config.interface.hooks.push(Hook { kind, command });
            self.report(
                Severity::Info,
                line,
                hook,
                "runs as root; saving it needs administrator authentication",
            );
            return;
        }
        if !matches!(name, "Address" | "DNS") {
            let previous = self.interface_seen.insert(name, line);
            self.note_repeat(name, previous, line, key.clone());
        }
        if !self.check_value(name, line, key, &value) {
            return;
        }
        let text = &self.text[value.clone()];
        match name {
            "PrivateKey" => match SecretKey::from_base64(text) {
                Ok(key) => self.config.interface.private_key = Some(key),
                Err(e) => self.error(line, value, e.to_string()),
            },
            "ListenPort" => match number::<u16>(text) {
                Some(port) => self.config.interface.listen_port = Some(port),
                None => self.error(line, value, "expected a port between 0 and 65535"),
            },
            "FwMark" => match fwmark(text) {
                Some(mark) => self.config.interface.fwmark = Some(mark).filter(|m| *m != 0),
                None => self.error(line, value, "expected `off`, a number or a hexadecimal `0x` number"),
            },
            "MTU" => match number::<u32>(text) {
                Some(mtu @ 68..=65535) => {
                    self.config.interface.mtu = Some(mtu);
                    if mtu < 1280 {
                        self.warn(line, value, "IPv6 needs an MTU of at least 1280");
                    }
                }
                _ => self.error(line, value, "expected an MTU between 68 and 65535"),
            },
            "Table" => match table(text) {
                Ok(table) => self.config.interface.table = table,
                Err(message) => self.error(line, value, message),
            },
            "SaveConfig" => match text {
                _ if text.eq_ignore_ascii_case("true") => {
                    self.config.interface.save_config = true;
                    self.save_config = Some(Line { number: line, span: value.clone() });
                    self.warn(
                        line,
                        value,
                        "WireGuard rewrites this file, without comments, on every disconnect",
                    );
                }
                _ if text.eq_ignore_ascii_case("false") => self.config.interface.save_config = false,
                _ => self.error(line, value, "expected `true` or `false`"),
            },
            "Address" => {
                for item in items(self.text, value, |b| b == b',' || is_blank(b)) {
                    match self.text[item.clone()].parse() {
                        Ok(cidr) => self.config.interface.addresses.push(cidr),
                        Err(()) => self.error(line, item, "expected an address such as `10.0.0.2/24`"),
                    }
                }
            }
            "DNS" => {
                for item in items(self.text, value, |b| b == b',' || is_blank(b)) {
                    let server = &self.text[item.clone()];
                    if is_dns_entry(server) {
                        self.config.interface.dns.push(server.to_owned());
                    } else {
                        self.error(line, item, "expected a DNS server address or a search domain");
                    }
                }
            }
            _ => unreachable!("unhandled key {name}"),
        }
    }

    fn peer_key(
        &mut self,
        index: usize,
        name: &'static str,
        line: usize,
        key: Range<usize>,
        value: Range<usize>,
    ) {
        if name == "AllowedIPs" {
            self.peers[index].has_allowed_ips = true;
        }
        if name != "AllowedIPs" {
            let previous = self.peers[index].seen.insert(name, line);
            self.note_repeat(name, previous, line, key.clone());
        }
        if !self.check_value(name, line, key, &value) {
            return;
        }
        let text = &self.text[value.clone()];
        match name {
            "PublicKey" => match PublicKey::from_base64(text) {
                Ok(key) => self.peers[index].public_key = Some((key, value, line)),
                Err(e) => self.error(line, value, e.to_string()),
            },
            "PresharedKey" => match SecretKey::from_base64(text) {
                Ok(key) => self.peers[index].preshared_key = Some(key),
                Err(e) => self.error(line, value, e.to_string()),
            },
            "Endpoint" => match check_endpoint(text) {
                Ok(()) => self.peers[index].endpoint = Some(text.to_owned()),
                Err(message) => self.error(line, value, message),
            },
            "PersistentKeepalive" => match text {
                _ if text.eq_ignore_ascii_case("off") => self.peers[index].persistent_keepalive = None,
                _ => match number::<u16>(text) {
                    Some(seconds) => {
                        self.peers[index].persistent_keepalive = Some(seconds).filter(|s| *s != 0)
                    }
                    None => self.error(line, value, "expected `off` or seconds between 0 and 65535"),
                },
            },
            "AllowedIPs" => {
                // Unlike Address, this goes to `wg`, which splits on commas only.
                let mut rest = value;
                loop {
                    let comma = self.text[rest.clone()].find(',').map(|at| rest.start + at);
                    let item = trim(self.text, rest.start..comma.unwrap_or(rest.end));
                    match self.text[item.clone()].parse() {
                        Ok(cidr) => self.peers[index].allowed_ips.push((cidr, item, line)),
                        Err(()) => self.error(
                            line,
                            item,
                            "expected a range such as `10.0.0.0/24`, separated by commas",
                        ),
                    }
                    match comma {
                        Some(comma) => rest = comma + 1..rest.end,
                        None => break,
                    }
                }
            }
            _ => unreachable!("unhandled key {name}"),
        }
    }

    /// Checks that need the whole file.
    fn finish(mut self) -> Parsed {
        match self.interface_header.clone() {
            None => {
                if self.errors == 0 {
                    self.error(0, 0..0, "an `[Interface]` section is required");
                }
            }
            Some(header) => {
                let interface = &self.config.interface;
                let has_hooks = !interface.hooks.is_empty();
                let no_address = interface.addresses.is_empty() && !self.has_error_on("Address");
                if interface.private_key.is_none() && !self.interface_seen.contains_key("PrivateKey") {
                    let severity = if has_hooks { Severity::Warning } else { Severity::Error };
                    self.report(severity, header.number, header.span.clone(), "`PrivateKey` is missing");
                }
                if no_address {
                    self.warn(
                        header.number,
                        header.span.clone(),
                        "no `Address`: the interface gets no IP address",
                    );
                }
                if self.peers.is_empty() {
                    self.warn(
                        header.number,
                        header.span,
                        "no `[Peer]` section: there is nothing to connect to",
                    );
                }
            }
        }

        // `save_config` in wg-quick puts the file through a bash pattern substitution. Since bash 5.2 that
        // replaces `&` with other text and `\\` with `\`, so root would run a command nobody approved.
        if let Some(line) = self.save_config.take()
            && self.config.interface.save_config
            && self
                .config
                .interface
                .hooks
                .iter()
                .any(|hook| hook.command.contains('&') || hook.command.contains(r"\\"))
        {
            self.error(
                line.number,
                line.span,
                "with this, wg-quick would change the commands that contain `&` or `\\\\`",
            );
        }

        let own_key = self.config.interface.private_key.as_ref().map(SecretKey::public_key);
        let mut keys = HashMap::new();
        let mut ranges = HashMap::new();
        for peer in std::mem::take(&mut self.peers) {
            let Some((public_key, span, line)) = peer.public_key else {
                if !peer.seen.contains_key("PublicKey") {
                    self.error(peer.header.number, peer.header.span, "`PublicKey` is missing");
                }
                continue;
            };
            if own_key == Some(public_key) {
                self.warn(line, span.clone(), "this is the interface's own public key");
            }
            if let Some(previous) = keys.insert(public_key, line) {
                self.warn(line, span, format!("the peer on line {} has the same key", previous + 1));
            }
            if !peer.has_allowed_ips {
                self.warn(
                    peer.header.number,
                    peer.header.span,
                    "no `AllowedIPs`: nothing is routed to this peer",
                );
            }
            let mut allowed_ips = Vec::with_capacity(peer.allowed_ips.len());
            for (cidr, span, line) in peer.allowed_ips {
                match ranges.insert(network(cidr), (public_key, line)) {
                    Some((other, previous)) if other != public_key => self.warn(
                        line,
                        span,
                        format!("taken from the peer on line {}; a range belongs to one peer", previous + 1),
                    ),
                    _ => {}
                }
                allowed_ips.push(cidr);
            }
            self.config.peers.push(Peer {
                public_key,
                preshared_key: peer.preshared_key,
                endpoint: peer.endpoint,
                allowed_ips,
                persistent_keepalive: peer.persistent_keepalive,
            });
        }
        self.diagnostics.sort_by_key(|d| (d.line, d.span.start));
        Parsed { config: self.config, diagnostics: self.diagnostics, errors: self.errors }
    }

    /// Whether some value of `key` was already rejected, so that "missing" would be misleading.
    fn has_error_on(&self, key: &str) -> bool {
        self.diagnostics.iter().filter(|d| d.severity == Severity::Error).any(|d| {
            let line = self.text[..d.span.start].rfind('\n').map_or(0, |at| at + 1);
            let line = self.text[line..].trim_start_matches([' ', '\t']);
            line.get(..key.len()).is_some_and(|start| start.eq_ignore_ascii_case(key))
        })
    }
}

fn is_blank(b: u8) -> bool {
    matches!(b, b' ' | b'\t')
}

/// Shrinks `range` past surrounding spaces and tabs. Deliberately not `str::trim`, which also
/// strips Unicode whitespace that `wg-quick` would treat as part of the key.
fn trim(text: &str, mut range: Range<usize>) -> Range<usize> {
    let bytes = text.as_bytes();
    while range.start < range.end && is_blank(bytes[range.start]) {
        range.start += 1;
    }
    while range.start < range.end && is_blank(bytes[range.end - 1]) {
        range.end -= 1;
    }
    range
}

/// The non-empty pieces of `range` between separators.
fn items(text: &str, range: Range<usize>, separator: impl Fn(u8) -> bool) -> Vec<Range<usize>> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut start = range.start;
    for at in range.clone() {
        if separator(bytes[at]) {
            out.push(start..at);
            start = at + 1;
        }
    }
    out.push(start..range.end);
    out.retain(|r| !r.is_empty());
    out
}

fn find_key(keys: &[&'static str], name: &str) -> Option<&'static str> {
    keys.iter().find(|key| key.eq_ignore_ascii_case(name)).copied()
}

/// The closest key within two edits.
fn suggest<'a>(keys: &[&'a str], name: &str) -> Option<&'a str> {
    if name.len() > 24 {
        return None;
    }
    let name = name.to_ascii_lowercase();
    keys.iter()
        .map(|key| (edit_distance(&name, &key.to_ascii_lowercase()), *key))
        .filter(|(distance, key)| *distance <= 2 && *distance < key.len())
        .min_by_key(|(distance, _)| *distance)
        .map(|(_, key)| key)
}

fn edit_distance(a: &str, b: &str) -> usize {
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.bytes().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, y) in b.bytes().enumerate() {
            let substitute = diagonal + usize::from(x != y);
            diagonal = row[j + 1];
            row[j + 1] = substitute.min(row[j] + 1).min(diagonal + 1);
        }
    }
    row[b.len()]
}

/// Plain decimal digits. Leading zeros are rejected because `ip` reads such numbers as octal, and
/// `str::parse` alone would accept a leading `+`.
fn number<T: FromStr>(text: &str) -> Option<T> {
    let plain = text.bytes().all(|b| b.is_ascii_digit()) && (text == "0" || !text.starts_with('0'));
    plain.then(|| text.parse().ok())?
}

fn fwmark(text: &str) -> Option<u32> {
    if text.eq_ignore_ascii_case("off") {
        return Some(0);
    }
    match text.strip_prefix("0x") {
        Some(hex) if !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit()) => {
            u32::from_str_radix(hex, 16).ok()
        }
        Some(_) => None,
        None => number(text),
    }
}

fn table(text: &str) -> Result<Table, &'static str> {
    match text {
        "auto" => Ok(Table::Auto),
        "off" => Ok(Table::Off),
        // wg-quick compares these case-sensitively.
        _ if text.eq_ignore_ascii_case("auto") || text.eq_ignore_ascii_case("off") => {
            Err("`auto` and `off` must be lowercase")
        }
        _ if text.starts_with(|c: char| c.is_ascii_digit()) => match number::<u32>(text) {
            Some(1..) => Ok(Table::Other(text.to_owned())),
            _ => Err("expected a table number between 1 and 4294967295"),
        },
        _ if text.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
            && !text.starts_with('-') =>
        {
            Ok(Table::Other(text.to_owned()))
        }
        _ => Err("expected `auto`, `off`, or a routing table number or name"),
    }
}

fn is_hostname(text: &str) -> bool {
    let text = text.strip_suffix('.').unwrap_or(text);
    text.len() <= 253
        && text.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && label.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        })
}

/// Looks like an attempt at an IPv4 address rather than a name.
fn is_numeric_host(text: &str) -> bool {
    text.bytes().all(|b| b.is_ascii_digit() || b == b'.')
}

fn is_dns_entry(text: &str) -> bool {
    // wg-quick treats digits-and-dots and anything with a colon as a server, the rest as a domain.
    if is_numeric_host(text) || text.contains(':') {
        text.parse::<IpAddr>().is_ok()
    } else {
        is_hostname(text)
    }
}

fn check_endpoint(text: &str) -> Result<(), &'static str> {
    const FORMAT: &str = "expected `host:port`, such as `vpn.example.com:51820`";
    let (host, port) = text.rsplit_once(':').ok_or(FORMAT)?;
    if number::<u16>(port).is_none_or(|port| port == 0) {
        return Err("the endpoint must end with a port between 1 and 65535");
    }
    if let Some(inner) = host.strip_prefix('[') {
        let inner = inner.strip_suffix(']').ok_or(FORMAT)?;
        let (address, scope) = inner.split_once('%').map_or((inner, None), |(a, s)| (a, Some(s)));
        let scope_ok = scope.is_none_or(|s| {
            (1..=15).contains(&s.len())
                && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
        });
        return if address.parse::<Ipv6Addr>().is_ok() && scope_ok {
            Ok(())
        } else {
            Err("invalid IPv6 address")
        };
    }
    if host.contains(':') {
        return Err("IPv6 endpoints need brackets, such as `[2001:db8::1]:51820`");
    }
    let valid = if is_numeric_host(host) { host.parse::<Ipv4Addr>().is_ok() } else { is_hostname(host) };
    if valid { Ok(()) } else { Err("invalid host name or address") }
}

/// Zeroes the host bits, the way the kernel stores allowed IPs.
fn network(cidr: Cidr) -> (IpAddr, u8) {
    let addr = match cidr.addr {
        IpAddr::V4(ip) => {
            let mask = u32::MAX.checked_shl(32 - u32::from(cidr.prefix)).unwrap_or(0);
            IpAddr::V4(Ipv4Addr::from_bits(ip.to_bits() & mask))
        }
        IpAddr::V6(ip) => {
            let mask = u128::MAX.checked_shl(128 - u32::from(cidr.prefix)).unwrap_or(0);
            IpAddr::V6(Ipv6Addr::from_bits(ip.to_bits() & mask))
        }
    };
    (addr, cidr.prefix)
}

#[cfg(test)]
mod tests;

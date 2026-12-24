//! Tunnel names. A name is an interface name, a file name and a systemd unit instance at once.

use std::{fmt, str::FromStr};

/// `IFNAMSIZ` minus the terminating NUL.
pub const MAX_LEN: usize = 15;

/// A name that is safe as an interface, as `/etc/wireguard/NAME.conf` and as the instance in
/// `wg-quick@NAME.service`.
///
/// This is narrower than what `wg-quick` accepts: `=` and `+` cannot appear unescaped in a unit
/// name, and a leading `.` or `-` would be a hidden file or look like an option.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TunnelName(Box<str>);

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum NameError {
    #[error("a name is required")]
    Empty,
    #[error("names can be at most {MAX_LEN} characters long")]
    TooLong,
    #[error("names can only contain letters, digits, `_`, `-` and `.`")]
    InvalidCharacter,
    #[error("names must start with a letter, a digit or `_`")]
    InvalidStart,
    #[error("this name is reserved")]
    Reserved,
}

impl TunnelName {
    pub fn new(name: &str) -> Result<Self, NameError> {
        let first = *name.as_bytes().first().ok_or(NameError::Empty)?;
        if !name.bytes().all(is_name_byte) {
            return Err(NameError::InvalidCharacter);
        }
        if name.len() > MAX_LEN {
            return Err(NameError::TooLong);
        }
        if matches!(first, b'-' | b'.') {
            return Err(NameError::InvalidStart);
        }
        // `all` and `default` are pseudo-interfaces in /proc/sys/net/ipv*/conf, and `wg show` takes
        // `all` and `interfaces` for keywords, which makes wg-quick skip the routes.
        if matches!(name, "all" | "default" | "interfaces" | "lo") {
            return Err(NameError::Reserved);
        }
        Ok(Self(name.into()))
    }

    /// Derives a valid name from an arbitrary file stem, for imports.
    /// Returns `None` when nothing usable is left.
    pub fn from_file_stem(stem: &str) -> Option<Self> {
        let mut name = String::with_capacity(MAX_LEN);
        for c in stem.trim().chars() {
            let c = if c.is_ascii() && is_name_byte(c as u8) { c } else { '-' };
            let skip = (name.is_empty() && matches!(c, '-' | '.')) || (c == '-' && name.ends_with('-'));
            if !skip {
                name.push(c);
            }
            if name.len() == MAX_LEN {
                break;
            }
        }
        Self::new(name.trim_end_matches(['-', '.'])).ok()
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

fn is_name_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')
}

impl AsRef<str> for TunnelName {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for TunnelName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for TunnelName {
    type Err = NameError;

    fn from_str(s: &str) -> Result<Self, NameError> {
        Self::new(s)
    }
}

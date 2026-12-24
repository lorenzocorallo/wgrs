//! WireGuard configuration for wgrs: tunnel names, the `wg-quick` file format, and keys.
//!
//! Both sides of the privilege boundary use this crate. The GUI uses it for live diagnostics;
//! the root daemon uses the *same* parser to decide whether a file is acceptable and whether it
//! contains commands that `wg-quick` would run as root. See [`config`] for why that parser is
//! strict.

pub mod config;
pub mod keys;
pub mod name;

pub use config::{Config, Diagnostic, Hook, HookKind, Interface, Parsed, Peer, Severity, parse};
pub use keys::{KeyError, PublicKey, SecretKey};
pub use name::{NameError, TunnelName};

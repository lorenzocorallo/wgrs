//! Moves tunnels between machines: a zip file with one `NAME.conf` per tunnel, which the official
//! WireGuard apps can import, optionally encrypted with [age](https://age-encryption.org).
//!
//! Archives come from untrusted places, so their size is limited, and nothing in here believes what
//! they say about themselves: the limits for configs apply to the bytes that come out while
//! decompressing. The list of files is read as a whole before their number is checked, which costs
//! at most a few times the archive's size in memory. Names are only ever shown or turned into a
//! [`TunnelName`], never used as paths.
//!
//! Everything here blocks, and a passphrase alone costs about a second. Do not call it on the UI
//! thread.

mod export;
mod file;
mod import;
#[cfg(test)]
mod tests;

pub use export::export;
pub use file::{read_file, write_file};
pub use import::{Import, ImportedTunnel, SkipReason, Skipped, import};

use std::{fmt, io};
use wgrs_core::{TunnelName, config::MAX_CONFIG_LEN};
use zeroize::Zeroizing;

/// Files in an archive, including those that are not configs.
const MAX_ENTRIES: usize = 4096;

/// All configs of an archive together, uncompressed.
const MAX_TOTAL_LEN: usize = 16 * 1024 * 1024;

/// An archive as it is on disk. Leaves room for `MAX_TOTAL_LEN` of configs that do not compress,
/// so that every export can be imported.
const MAX_ARCHIVE_LEN: usize = 32 * 1024 * 1024;

/// A tunnel to export.
pub struct Entry {
    pub name: TunnelName,
    pub config: Zeroizing<String>,
}

impl fmt::Debug for Entry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Entry").field("name", &self.name).finish_non_exhaustive()
    }
}

/// The messages are meant for users.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("enter the passphrase")]
    PassphraseNeeded,
    #[error("wrong passphrase")]
    WrongPassphrase,
    #[error("this file cannot be decrypted here, try `age -d` in a terminal and import the result")]
    UnsupportedEncryption,
    #[error("the file is damaged")]
    Damaged,
    #[error("there are no `.conf` files in this archive")]
    NothingToImport,
    #[error("there are no tunnels to export")]
    NothingToExport,
    #[error(
        "too large: an archive can hold {MAX_ENTRIES} files, {} MiB each and {} MiB together",
        MAX_CONFIG_LEN >> 20,
        MAX_TOTAL_LEN >> 20
    )]
    TooLarge,
    #[error("there are two tunnels with the name `{0}`")]
    DuplicateName(TunnelName),
    #[error("this is not a regular file")]
    NotAFile,
    #[error("cannot read the file: {0}")]
    Read(#[source] io::Error),
    #[error("cannot write the file: {0}")]
    Write(#[source] io::Error),
}

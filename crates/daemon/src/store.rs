//! The files in `/etc/wireguard`.
//!
//! Everything here is synchronous and works on small local files. As the daemon has one thread, a
//! check and the write that depends on it cannot be separated by another call.

use rustix::{
    fd::OwnedFd,
    fs::{
        AtFlags, Dir, FileType, Mode, OFlags, RenameFlags, fstat, fsync, open, openat, renameat_with, statat,
        unlinkat,
    },
    io::Errno,
};
use sha2::{Digest, Sha256};
use std::{
    cell::Cell,
    fs::File,
    io::{self, Read as _, Write as _},
};
use wgrs_core::{TunnelName, config::MAX_CONFIG_LEN};
use zeroize::{Zeroize as _, Zeroizing};

const DIR: &str = "/etc/wireguard";

/// Names of temporary files. They do not end in `.conf`, so nobody takes them for a tunnel.
const TEMPORARY: (&str, &str) = (".wgrs-", ".tmp");

pub struct Stored {
    pub text: Zeroizing<String>,
    pub etag: String,
}

#[derive(Debug)]
pub enum ReadError {
    Missing,
    /// Not something wgrs would write over.
    NotAFile,
    /// A regular file that holds no usable text. Says why.
    Unusable(String),
}

/// New content that is safely on disk, but not visible under a tunnel's name yet.
pub struct Staged {
    dir: OwnedFd,
    file: String,
    etag: String,
}

fn directory() -> Result<OwnedFd, Errno> {
    open(DIR, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty())
}

fn file_name(name: &TunnelName) -> String {
    format!("{name}.conf")
}

/// Every tunnel, sorted without regard to case, whatever its file looks like inside.
pub fn names() -> Result<Vec<TunnelName>, Errno> {
    let mut names = Vec::new();
    for entry in Dir::read_from(directory()?)? {
        let entry = entry?;
        let stem = entry.file_name().to_str().ok().and_then(|name| name.strip_suffix(".conf"));
        names.extend(stem.and_then(|stem| TunnelName::new(stem).ok()));
    }
    names.sort_by_cached_key(|name: &TunnelName| (name.as_str().to_ascii_lowercase(), name.clone()));
    Ok(names)
}

pub fn exists(name: &TunnelName) -> Result<bool, Errno> {
    match statat(directory()?, file_name(name), AtFlags::SYMLINK_NOFOLLOW) {
        Ok(_) => Ok(true),
        Err(Errno::NOENT) => Ok(false),
        Err(e) => Err(e),
    }
}

pub fn read(name: &TunnelName) -> Result<Stored, ReadError> {
    let unusable = |e: &dyn std::fmt::Display| ReadError::Unusable(format!("cannot be read: {e}"));
    // Neither follow a link nor wait for the other end of a FIFO.
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC;
    let dir = directory().map_err(|e| unusable(&e))?;
    let fd = openat(dir, file_name(name), flags, Mode::empty()).map_err(|e| match e {
        Errno::NOENT => ReadError::Missing,
        Errno::LOOP | Errno::NXIO => ReadError::NotAFile,
        e => unusable(&e),
    })?;
    let stat = fstat(&fd).map_err(|e| unusable(&e))?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
        return Err(ReadError::NotAFile);
    }
    let too_large = || ReadError::Unusable("is larger than 1 MiB".into());
    let size = usize::try_from(stat.st_size).ok().filter(|size| *size <= MAX_CONFIG_LEN);
    // One byte more than expected, so that reading does not move the secrets to a larger buffer.
    let mut bytes = Zeroizing::new(Vec::with_capacity(size.ok_or_else(too_large)? + 1));
    let limit = MAX_CONFIG_LEN as u64 + 1;
    File::from(fd).take(limit).read_to_end(&mut bytes).map_err(|e| unusable(&e))?;
    if bytes.len() > MAX_CONFIG_LEN {
        return Err(too_large());
    }
    let etag = etag(&bytes);
    match String::from_utf8(std::mem::take(&mut *bytes)) {
        // D-Bus strings cannot carry a NUL.
        Ok(text) if !text.contains('\0') => Ok(Stored { text: Zeroizing::new(text), etag }),
        Ok(mut text) => {
            text.zeroize();
            Err(ReadError::Unusable("is not a text file".into()))
        }
        Err(e) => {
            e.into_bytes().zeroize();
            Err(ReadError::Unusable("is not a text file".into()))
        }
    }
}

fn etag(content: &[u8]) -> String {
    hex(&Sha256::digest(content))
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Writes `text` to a temporary file.
pub fn stage(text: &str) -> io::Result<Staged> {
    thread_local!(static COUNTER: Cell<u64> = const { Cell::new(0) });
    let number = COUNTER.replace(COUNTER.get() + 1);
    let dir = directory()?;
    let file = format!("{}{number}{}", TEMPORARY.0, TEMPORARY.1);
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let fd = openat(&dir, &file, flags, Mode::RUSR | Mode::WUSR)?;
    // Created here, so that dropping it removes the file if writing fails.
    let staged = Staged { dir, file, etag: etag(text.as_bytes()) };
    let mut file = File::from(fd);
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    Ok(staged)
}

impl Staged {
    /// Atomically becomes the config of `name`, and returns its etag. Without `replace`, an
    /// existing file is an [`Errno::EXIST`] error.
    pub fn commit(self, name: &TunnelName, replace: bool) -> Result<String, Errno> {
        let flags = if replace { RenameFlags::empty() } else { RenameFlags::NOREPLACE };
        renameat_with(&self.dir, &self.file, &self.dir, file_name(name), flags)?;
        fsync(&self.dir)?;
        Ok(self.etag.clone())
    }
}

impl Drop for Staged {
    /// Fails after a successful commit, because the name is gone. That is fine.
    fn drop(&mut self) {
        let _ = unlinkat(&self.dir, &self.file, AtFlags::empty());
    }
}

pub fn remove(name: &TunnelName) -> Result<(), Errno> {
    let dir = directory()?;
    unlinkat(&dir, file_name(name), AtFlags::empty())?;
    fsync(&dir)
}

/// Removes what an earlier instance left behind when it was killed while writing.
pub fn remove_leftovers() -> Result<(), Errno> {
    let dir = directory()?;
    for entry in Dir::read_from(&dir)? {
        let entry = entry?;
        let name = entry.file_name();
        if name.to_str().is_ok_and(|name| name.starts_with(TEMPORARY.0) && name.ends_with(TEMPORARY.1)) {
            unlinkat(&dir, name, AtFlags::empty())?;
        }
    }
    Ok(())
}

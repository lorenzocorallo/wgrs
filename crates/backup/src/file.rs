use crate::{Error, MAX_ARCHIVE_LEN};
use rustix::{
    fs::{AtFlags, FileType, Mode, OFlags, fsync, open, openat, renameat, statat, unlinkat},
    io::Errno,
};
use std::{
    fs::File,
    io::{self, Read as _, Write as _},
    path::Path,
};
use zeroize::Zeroizing;

/// Reads a file that the user chose. Anything but a regular file is refused, because opening or
/// reading a pipe or a device can block forever.
pub fn read_file(path: &Path) -> Result<Zeroizing<Vec<u8>>, Error> {
    // `NONBLOCK` matters for opening a pipe and is ignored for regular files.
    let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC;
    let file = File::from(open(path, flags, Mode::empty()).map_err(|e| Error::Read(e.into()))?);
    let metadata = file.metadata().map_err(Error::Read)?;
    if !metadata.is_file() {
        return Err(Error::NotAFile);
    }
    if metadata.len() > MAX_ARCHIVE_LEN as u64 {
        return Err(Error::TooLarge);
    }
    let mut bytes = Zeroizing::new(Vec::with_capacity(metadata.len() as usize + 1));
    // The size is only what it was a moment ago.
    file.take(MAX_ARCHIVE_LEN as u64 + 1).read_to_end(&mut bytes).map_err(Error::Read)?;
    if bytes.len() > MAX_ARCHIVE_LEN {
        return Err(Error::TooLarge);
    }
    Ok(bytes)
}

/// Writes an export, readable by its owner only. An existing regular file is replaced in one step,
/// so it is either the old or the new one at any time. Everything else at `path` is refused,
/// including symlinks.
///
/// Wait for this before exiting: a process that ends halfway leaves a hidden `.wgrs-*.tmp` file
/// with a part of the export next to `path`.
pub fn write_file(path: &Path, bytes: &[u8]) -> Result<(), Error> {
    let name = path.file_name().ok_or(Error::NotAFile)?;
    let parent = path.parent().filter(|parent| !parent.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let write_error = |error: Errno| Error::Write(error.into());

    let directory = open(parent, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty())
        .map_err(write_error)?;
    // Early feedback, not protection: `renameat` replaces a symlink instead of following it.
    match statat(&directory, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile => {
            return Err(Error::NotAFile);
        }
        Ok(_) | Err(Errno::NOENT) => {}
        Err(error) => return Err(write_error(error)),
    }

    let random = getrandom::u64().map_err(|error| Error::Write(io::Error::other(error)))?;
    let temporary = format!(".wgrs-{random:016x}.tmp");
    // `EXCL` also refuses symlinks.
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC;
    let mut file =
        File::from(openat(&directory, &temporary, flags, Mode::RUSR | Mode::WUSR).map_err(write_error)?);
    let result = file
        .write_all(bytes)
        .and_then(|()| file.sync_all())
        .and_then(|()| Ok(renameat(&directory, &temporary, &directory, name)?));
    if let Err(error) = result {
        let _ = unlinkat(&directory, &temporary, AtFlags::empty());
        return Err(Error::Write(error));
    }
    match fsync(&directory) {
        // Some file systems cannot sync directories, for example network shares.
        Ok(()) | Err(Errno::INVAL) => Ok(()),
        Err(error) => Err(write_error(error)),
    }
}

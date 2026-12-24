use crate::{Error, MAX_ARCHIVE_LEN, MAX_CONFIG_LEN, MAX_ENTRIES, MAX_TOTAL_LEN, TunnelName};
use age::{DecryptError, Decryptor, Identity, scrypt, secrecy::SecretString};
use std::{
    collections::{HashMap, HashSet},
    fmt,
    io::{self, Cursor, Read},
    iter,
};
use wgrs_core::{config::normalize, name::MAX_LEN};
use zeroize::Zeroizing;
use zip::{ZipArchive, read::ZipFileEntry};

/// 1 GiB of memory and a few seconds. `age` uses 18, and `rage` whatever takes a second.
const MAX_WORK_FACTOR: u8 = 20;

/// A header for a passphrase has about 150 bytes.
const MAX_HEADER_LEN: usize = 1024;

/// Longest path kept for display.
const MAX_SHOWN_PATH: usize = 255;

enum Kind {
    Zip,
    Age,
    /// Neither of the others, so at best a single config.
    Config,
}

#[derive(Debug, Default)]
pub struct Import {
    /// In the order of the archive.
    pub tunnels: Vec<ImportedTunnel>,
    /// `.conf` files that could not be read. Other files are not mentioned.
    pub skipped: Vec<Skipped>,
}

pub struct ImportedTunnel {
    /// Where the config comes from, for display. Not a usable path.
    pub file: String,
    /// The name that the file asks for. Several files can ask for the same one, so use
    /// [`Import::names`] for the names to save under.
    pub wanted: TunnelName,
    /// `wanted` is not the file's own name but made from it, because that is not a valid name.
    derived: bool,
    /// Normalized but not validated.
    pub config: Zeroizing<String>,
}

impl fmt::Debug for ImportedTunnel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ImportedTunnel")
            .field("file", &self.file)
            .field("wanted", &self.wanted)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Skipped {
    /// For display. Not a usable path.
    pub file: String,
    pub reason: SkipReason,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SkipReason {
    #[error("not a UTF-8 text file")]
    NotText,
    #[error("larger than {} MiB", MAX_CONFIG_LEN >> 20)]
    TooLarge,
    #[error("damaged")]
    Damaged,
    #[error("uses a compression or encryption that is not supported")]
    Unsupported,
}

/// Looks at the content only: extensions get lost or changed on the way.
fn detect(bytes: &[u8]) -> Kind {
    // An empty archive consists of the end record alone.
    if bytes.starts_with(b"PK\x03\x04") || bytes.starts_with(b"PK\x05\x06") {
        Kind::Zip
    } else if bytes.starts_with(b"age-encryption.org/") || is_armored(bytes) {
        Kind::Age
    } else {
        Kind::Config
    }
}

/// The text form of age files, which is recognised but not supported.
fn is_armored(bytes: &[u8]) -> bool {
    bytes.starts_with(b"-----BEGIN AGE ENCRYPTED FILE-----")
}

/// Reads a zip file, an age file or a single config. `file_name` names the tunnel in a single
/// config and is not needed for archives.
///
/// To find out whether a passphrase is needed, call it without one: [`Error::PassphraseNeeded`] costs
/// nothing.
///
/// Fails if there is no `.conf` file at all. If there are some but none can be read, `tunnels` is
/// empty and `skipped` tells why.
pub fn import(bytes: &[u8], file_name: &str, passphrase: Option<&str>) -> Result<Import, Error> {
    if bytes.len() > MAX_ARCHIVE_LEN {
        return Err(Error::TooLarge);
    }
    let mut import = Import::default();
    match detect(bytes) {
        Kind::Zip => read_zip(bytes, &mut import)?,
        Kind::Config => read_single(bytes, file_name, &mut import),
        Kind::Age => {
            let plaintext = decrypt(bytes, passphrase)?;
            match detect(&plaintext) {
                Kind::Zip => read_zip(&plaintext, &mut import)?,
                Kind::Config => {
                    read_single(&plaintext, strip_extension(file_name, ".age"), &mut import);
                }
                Kind::Age => return Err(Error::UnsupportedEncryption),
            }
        }
    }
    Ok(import)
}

fn decrypt(bytes: &[u8], passphrase: Option<&str>) -> Result<Zeroizing<Vec<u8>>, Error> {
    if is_armored(bytes) {
        return Err(Error::UnsupportedEncryption);
    }
    let error = |error| match error {
        DecryptError::DecryptionFailed | DecryptError::KeyDecryptionFailed => Error::WrongPassphrase,
        DecryptError::ExcessiveWork { .. } | DecryptError::UnknownFormat => Error::UnsupportedEncryption,
        _ => Error::Damaged,
    };
    // age parses the whole header again for each of its lines, so a long one would take hours. If the
    // header is complete in the first bytes, age does not look for its end in the others either.
    let start = &bytes[..bytes.len().min(MAX_HEADER_LEN)];
    match Decryptor::new_buffered(start) {
        Err(DecryptError::Io(_)) if start.len() < bytes.len() => return Err(Error::UnsupportedEncryption),
        result => drop(result.map_err(error)?),
    }
    let decryptor = Decryptor::new_buffered(bytes).map_err(error)?;
    if !decryptor.is_scrypt() {
        return Err(Error::UnsupportedEncryption);
    }
    let passphrase = passphrase.filter(|p| !p.is_empty()).ok_or(Error::PassphraseNeeded)?;
    let mut identity = scrypt::Identity::new(SecretString::from(passphrase));
    identity.set_max_work_factor(MAX_WORK_FACTOR);
    let mut reader = decryptor.decrypt(iter::once(&identity as &dyn Identity)).map_err(error)?;
    // The plaintext is shorter than the file, so the buffer never grows and leaves no copies.
    let mut plaintext = Zeroizing::new(Vec::with_capacity(bytes.len()));
    reader.read_to_end(&mut plaintext).map_err(|_| Error::Damaged)?;
    Ok(plaintext)
}

fn read_single(bytes: &[u8], file_name: &str, import: &mut Import) {
    let text = if bytes.len() > MAX_CONFIG_LEN {
        Err(SkipReason::TooLarge)
    } else {
        str::from_utf8(bytes).map_err(|_| SkipReason::NotText)
    };
    import.add(file_name, text);
}

fn read_zip(bytes: &[u8], import: &mut Import) -> Result<(), Error> {
    let mut archive = ZipArchive::new(Cursor::new(bytes)).map_err(|_| Error::Damaged)?;
    if archive.len() > MAX_ENTRIES {
        return Err(Error::TooLarge);
    }
    // Of files with the same path only the last one is accessible, and no archiver writes this.
    if archive.has_duplicate_names() {
        return Err(Error::Damaged);
    }
    let mut compressed = 0;
    let mut total = 0;
    // Reused, and large enough for everything that is read into it: a buffer that grows leaves
    // copies behind.
    let mut content = Zeroizing::new(Vec::with_capacity(MAX_CONFIG_LEN + 1));
    for index in 0..archive.len() {
        let entry = archive.by_index_data(index).map_err(|_| Error::Damaged)?;
        let path = path_of(&entry)?;
        if !entry.is_file() || !is_config(&path) {
            continue;
        }
        // More data than the archive has means that files overlap. No archiver does that, but it
        // is how a small archive keeps its reader busy for hours.
        compressed += u128::from(entry.compressed_size());
        if compressed > bytes.len() as u128 {
            return Err(Error::Damaged);
        }

        content.clear();
        let result = read_entry(&mut archive, index, &mut content);
        total += content.len();
        if total > MAX_TOTAL_LEN {
            return Err(Error::TooLarge);
        }
        let text = match result {
            Err(error) if error.kind() == io::ErrorKind::Unsupported => Err(SkipReason::Unsupported),
            // Checked first, as the content is incomplete and its checksum was not verified.
            _ if content.len() > MAX_CONFIG_LEN => Err(SkipReason::TooLarge),
            Err(_) => Err(SkipReason::Damaged),
            Ok(()) => str::from_utf8(&content).map_err(|_| SkipReason::NotText),
        };
        import.add(&path, text);
    }
    if import.tunnels.is_empty() && import.skipped.is_empty() {
        return Err(Error::NothingToImport);
    }
    Ok(())
}

/// Reads at most one byte more than allowed, whatever size the archive claims.
fn read_entry(
    archive: &mut ZipArchive<Cursor<&[u8]>>,
    index: usize,
    content: &mut Vec<u8>,
) -> io::Result<()> {
    let file = archive.by_index(index)?;
    file.take(MAX_CONFIG_LEN as u64 + 1).read_to_end(content)?;
    Ok(())
}

fn path_of(entry: &ZipFileEntry<'_>) -> Result<String, Error> {
    // macOS stores UTF-8 without saying so, which would be decoded as the DOS code page.
    match str::from_utf8(entry.name_raw()) {
        Ok(path) => Ok(path.to_owned()),
        Err(_) => entry.name().map(Into::into).map_err(|_| Error::Damaged),
    }
}

/// The last component of a path in an archive. Some Windows programs write backslashes.
fn base_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// Hidden files are not tunnels: macOS adds a `__MACOSX/._NAME.conf` with metadata to each file.
fn is_config(path: &str) -> bool {
    let name = base_name(path);
    !name.starts_with('.') && strip_extension(name, ".conf") != name
}

fn strip_extension<'a>(name: &'a str, extension: &str) -> &'a str {
    match name.len().checked_sub(extension.len()).and_then(|at| name.split_at_checked(at)) {
        Some((stem, end)) if end.eq_ignore_ascii_case(extension) => stem,
        _ => name,
    }
}

impl Import {
    fn add(&mut self, path: &str, text: Result<&str, SkipReason>) {
        // A long path loses its start, because the file name at its end tells the tunnels apart.
        let start = path.char_indices().rev().nth(MAX_SHOWN_PATH - 1).map_or(0, |(at, _)| at);
        let file = path[start..].replace(char::is_control, "\u{fffd}");
        match text {
            Ok(text) => {
                let stem = strip_extension(base_name(path), ".conf");
                let (wanted, derived) = match TunnelName::new(stem) {
                    Ok(name) => (name, false),
                    Err(_) => {
                        let name = TunnelName::from_file_stem(stem);
                        (name.unwrap_or_else(|| TunnelName::new("tunnel").expect("a valid name")), true)
                    }
                };
                self.tunnels.push(ImportedTunnel { file, wanted, derived, config: normalize(text) });
            }
            Err(reason) => self.skipped.push(Skipped { file, reason }),
        }
    }

    /// The names to save the tunnels under, in the order of `tunnels` and all different. Cheap, so
    /// call it again when the user changes their mind.
    ///
    /// `exists` tells which names are in use on this machine, and `replace` which of those tunnels the
    /// user wants to have replaced. A tunnel that cannot have its wanted name gets the first free one
    /// of `NAME-2`, `NAME-3` and so on, so exactly the returned names that exist are replacements.
    pub fn names(
        &self,
        exists: impl Fn(&TunnelName) -> bool,
        replace: impl Fn(&TunnelName) -> bool,
    ) -> Vec<TunnelName> {
        let mut names = vec![None; self.tunnels.len()];
        let mut used = HashSet::new();
        // A file that really has a name goes before one whose name merely resembles it.
        for derived in [false, true] {
            for (tunnel, name) in self.tunnels.iter().zip(&mut names) {
                let wanted = &tunnel.wanted;
                if tunnel.derived == derived
                    && (!exists(wanted) || replace(wanted))
                    && used.insert(wanted.clone())
                {
                    *name = Some(wanted.clone());
                }
            }
        }

        // Where to go on counting, so that thousands of equal names do not each start from 2.
        let mut next = HashMap::new();
        let mut numbered = |wanted: &TunnelName| {
            let start = |suffix_len| &wanted.as_str()[..wanted.as_str().len().min(MAX_LEN - suffix_len)];
            let number = next.entry(start("-2".len()).to_owned()).or_insert(2u32);
            loop {
                let suffix = format!("-{number}");
                *number += 1;
                let name = TunnelName::new(&format!("{}{suffix}", start(suffix.len())))
                    .expect("the start of a name with a number is a name");
                if !exists(&name) && used.insert(name.clone()) {
                    return name;
                }
            }
        };
        self.tunnels
            .iter()
            .zip(names)
            .map(|(tunnel, name)| name.unwrap_or_else(|| numbered(&tunnel.wanted)))
            .collect()
    }
}

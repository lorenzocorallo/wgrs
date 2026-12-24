use crate::{Entry, Error, MAX_CONFIG_LEN, MAX_ENTRIES, MAX_TOTAL_LEN};
use age::{Encryptor, Recipient, scrypt, secrecy::SecretString};
use std::{
    collections::HashSet,
    io::{Cursor, Write as _},
    iter,
};
use zeroize::Zeroizing;
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

/// 256 MiB of memory and under a second. The default of `age`, and fixed instead of measured, so
/// that a fast machine cannot write a file that a slower one refuses.
const WORK_FACTOR: u8 = 18;

/// Packs tunnels into a zip file, encrypted if there is a passphrase. An empty passphrase is an
/// error, not a request for an unencrypted file.
pub fn export(entries: &[Entry], passphrase: Option<&str>) -> Result<Zeroizing<Vec<u8>>, Error> {
    if passphrase == Some("") {
        return Err(Error::PassphraseNeeded);
    }
    let zip = pack(entries)?;
    match passphrase {
        Some(passphrase) => Ok(Zeroizing::new(encrypt(&zip, passphrase))),
        None => Ok(zip),
    }
}

fn pack(entries: &[Entry]) -> Result<Zeroizing<Vec<u8>>, Error> {
    if entries.is_empty() {
        return Err(Error::NothingToExport);
    }
    let total: usize = entries.iter().map(|entry| entry.config.len()).sum();
    if entries.len() > MAX_ENTRIES
        || total > MAX_TOTAL_LEN
        || entries.iter().any(|entry| entry.config.len() > MAX_CONFIG_LEN)
    {
        return Err(Error::TooLarge);
    }
    let mut names = HashSet::new();
    if let Some(entry) = entries.iter().find(|entry| !names.insert(&entry.name)) {
        return Err(Error::DuplicateName(entry.name.clone()));
    }

    // Enough for headers and data that does not compress: a buffer that grows leaves copies behind.
    let mut bytes = Zeroizing::new(Vec::with_capacity(total + total / 64 + entries.len() * 256 + 1024));
    let options =
        SimpleFileOptions::default().compression_method(CompressionMethod::Deflated).unix_permissions(0o600);
    let mut zip = ZipWriter::new(Cursor::new(&mut *bytes));
    for entry in entries {
        zip.start_file(format!("{}.conf", entry.name), options)
            .and_then(|()| Ok(zip.write_all(entry.config.as_bytes())?))
            .expect("names are unique and writing to memory succeeds");
    }
    zip.finish().expect("writing to memory succeeds");
    Ok(bytes)
}

fn encrypt(plaintext: &[u8], passphrase: &str) -> Vec<u8> {
    let mut recipient = scrypt::Recipient::new(SecretString::from(passphrase));
    recipient.set_work_factor(WORK_FACTOR);
    let encryptor = Encryptor::with_recipients(iter::once(&recipient as &dyn Recipient))
        .expect("a single passphrase is a valid set of recipients");
    let mut bytes = Vec::new();
    encryptor
        .wrap_output(&mut bytes)
        .and_then(|mut writer| {
            writer.write_all(plaintext)?;
            writer.finish()
        })
        .expect("writing to memory succeeds");
    bytes
}

use super::*;
use std::{
    fs,
    io::{Cursor, Write as _},
    os::unix::fs::{PermissionsExt as _, symlink},
    path::PathBuf,
};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

const CONFIG: &str = "[Interface]\nPrivateKey = yAnz5TF+lXXJte14tji3zlMNq+hd2rYUIgJBgB3fBmk=\n";

fn entry(name: &str, config: &str) -> Entry {
    Entry { name: name.parse().unwrap(), config: Zeroizing::new(config.into()) }
}

fn zip(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for (name, content) in files {
        zip.start_file(*name, options).unwrap();
        zip.write_all(content).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

/// Replaces every occurrence, in the local headers as well as in the central directory.
fn patch(bytes: &mut [u8], from: &[u8], to: &[u8]) {
    assert_eq!(from.len(), to.len());
    let mut found = 0;
    for at in 0..bytes.len() - from.len() {
        if bytes[at..].starts_with(from) {
            bytes[at..at + to.len()].copy_from_slice(to);
            found += 1;
        }
    }
    assert_eq!(found, 2);
}

/// Which file gets which name on a machine without tunnels.
fn assert_names(import: &Import, expected: &[(&str, &str)]) {
    let names = import.names(|_| false, |_| false);
    let names: Vec<_> =
        import.tunnels.iter().zip(&names).map(|(t, name)| (t.file.as_str(), name.as_str())).collect();
    assert_eq!(names, expected);
}

/// A directory of its own for a test, removed at the end.
struct Directory(PathBuf);

impl Directory {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("wgrs-backup-{name}-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn round_trip() {
    let entries = [entry("home", CONFIG), entry("work-vpn_2.x", "[Interface]\n")];
    let check = |import: Import| {
        assert_names(&import, &[("home.conf", "home"), ("work-vpn_2.x.conf", "work-vpn_2.x")]);
        assert_eq!(*import.tunnels[0].config, CONFIG);
        assert!(import.skipped.is_empty());
        assert!(!format!("{import:?} {entries:?}").contains("PrivateKey"));
    };

    let plain = export(&entries, None).unwrap();
    check(import(&plain, "", None).unwrap());

    let encrypted = export(&entries, Some("correct horse")).unwrap();
    check(import(&encrypted, "", Some("correct horse")).unwrap());
    assert!(matches!(import(&encrypted, "", None), Err(Error::PassphraseNeeded)));
    assert!(matches!(import(&encrypted, "", Some("wrong")), Err(Error::WrongPassphrase)));
    let truncated = &encrypted[..encrypted.len() - 1];
    assert!(matches!(import(truncated, "", Some("correct horse")), Err(Error::Damaged)));
}

#[test]
fn export_refuses_what_would_surprise() {
    let one = [entry("home", CONFIG)];
    // An empty field must not turn into an unencrypted file.
    assert!(matches!(export(&one, Some("")), Err(Error::PassphraseNeeded)));
    assert!(matches!(export(&[], None), Err(Error::NothingToExport)));
    assert!(matches!(export(&[entry("a", ""), entry("a", "")], None), Err(Error::DuplicateName(_))));
}

#[test]
fn expensive_and_foreign_encryption_is_refused() {
    let header = |stanza: &str| {
        let mac = "A".repeat(43);
        format!("age-encryption.org/v1\n-> {stanza}\n{}\n--- {mac}\n{}", "A".repeat(43), "x".repeat(32))
    };
    let expensive = header("scrypt AAAAAAAAAAAAAAAAAAAAAA 21");
    let to_a_key = header(&format!("X25519 {}", "A".repeat(43)));
    for file in [expensive.as_str(), &to_a_key, "-----BEGIN AGE ENCRYPTED FILE-----\n"] {
        assert!(matches!(import(file.as_bytes(), "", Some("p")), Err(Error::UnsupportedEncryption)));
    }
    // Would take hours if age saw all of it.
    let long = format!("age-encryption.org/v1\n{}", "-> x\n\n".repeat(1 << 20));
    assert!(matches!(import(long.as_bytes(), "", None), Err(Error::UnsupportedEncryption)));
}

#[test]
fn single_config() {
    let import = import("\u{feff}[Interface]\r\n".as_bytes(), "Home Wi-Fi.CONF", None).unwrap();
    assert_names(&import, &[("Home Wi-Fi.CONF", "Home-Wi-Fi")]);
    assert_eq!(*import.tunnels[0].config, "[Interface]\n");
}

#[test]
fn archives_are_flattened_and_names_made_unique() {
    let bytes = zip(&[
        ("wg0.conf", b"1"),
        ("other/wg0.conf", b"2"),
        ("__MACOSX/._wg0.conf", b"\0\x05\x16\x07"),
        ("notes.txt", b"\xff"),
        ("../../etc/wg0.conf", b"3"),
        ("C:\\vpn\\wg0.CONF", b"4"),
        ("folder.conf/", b""),
        ("/etc/a very long name.conf", b"5"),
        ("caf\u{e9}/\u{4f60}\u{597d}.conf", b"6"),
        ("line\nbreak.conf", b"7"),
        ("binary.conf", b"\xff\xfe"),
    ]);
    let import = import(&bytes, "", None).unwrap();
    assert_names(
        &import,
        &[
            ("wg0.conf", "wg0"),
            ("other/wg0.conf", "wg0-2"),
            ("../../etc/wg0.conf", "wg0-3"),
            ("C:\\vpn\\wg0.CONF", "wg0-4"),
            ("/etc/a very long name.conf", "a-very-long-nam"),
            ("caf\u{e9}/\u{4f60}\u{597d}.conf", "tunnel"),
            ("line\u{fffd}break.conf", "line-break"),
        ],
    );
    let contents: String = import.tunnels.iter().map(|t| t.config.trim()).collect();
    assert_eq!(contents, "1234567");
    assert_eq!(import.skipped, [Skipped { file: "binary.conf".into(), reason: SkipReason::NotText }]);
}

#[test]
fn names_on_a_machine_with_tunnels() {
    let bytes = zip(&[
        ("a/a b.conf", b""),
        ("b/a-b.conf", b""),
        ("c/a--b.conf", b""),
        ("d/wg0-.conf", b""),
        ("e/wg0.conf", b""),
        ("f/wg0.conf", b""),
        ("g/wg0-2.conf", b""),
        ("h/abcdefghijklmno.conf", b""),
    ]);
    let import = import(&bytes, "", None).unwrap();
    let existing = ["wg0", "wg0-3", "abcdefghijklmno"];
    let exists = |name: &TunnelName| existing.contains(&name.as_str());
    let names = |replace: &[&str]| -> Vec<String> {
        import.names(exists, |n| replace.contains(&n.as_str())).iter().map(TunnelName::to_string).collect()
    };

    // Exact names go to the files that have them, and numbered ones to nobody who asked for them.
    assert_eq!(names(&[]), ["a-b-2", "a-b", "a--b", "wg0-", "wg0-4", "wg0-5", "wg0-2", "abcdefghijklm-2"]);
    // Only one file can replace a tunnel, and the other one does not replace `wg0-3` by accident.
    assert_eq!(
        names(&existing),
        ["a-b-2", "a-b", "a--b", "wg0-", "wg0", "wg0-4", "wg0-2", "abcdefghijklmno"]
    );
}

#[test]
fn decompression_is_limited() {
    let bomb = vec![b'#'; 4 * MAX_CONFIG_LEN];
    let reason = |bytes: &[u8]| import(bytes, "", None).unwrap().skipped[0].reason;
    assert_eq!(reason(&zip(&[("a.conf", &bomb)])), SkipReason::TooLarge);

    // Claims to be small.
    let mut lying = zip(&[("a.conf", &bomb)]);
    patch(&mut lying, &(bomb.len() as u32).to_le_bytes(), &10u32.to_le_bytes());
    assert_eq!(reason(&lying), SkipReason::Damaged);

    // More than the limit for all together, unless reading stops at the limit for one.
    let five = ["a.conf", "b.conf", "c.conf", "d.conf", "e.conf"].map(|name| (name, &bomb[..]));
    assert!(five.len() * bomb.len() > MAX_TOTAL_LEN);
    assert_eq!(import(&zip(&five), "", None).unwrap().skipped.len(), five.len());

    let many: Vec<_> = (0..=MAX_TOTAL_LEN / MAX_CONFIG_LEN).map(|i| format!("{i}.conf")).collect();
    let many: Vec<_> = many.iter().map(|name| (name.as_str(), &bomb[..MAX_CONFIG_LEN])).collect();
    assert!(matches!(import(&zip(&many), "", None), Err(Error::TooLarge)));

    let many: Vec<_> = (0..=MAX_ENTRIES).map(|i| i.to_string()).collect();
    let many: Vec<_> = many.iter().map(|name| (name.as_str(), &b""[..])).collect();
    assert!(matches!(import(&zip(&many), "", None), Err(Error::TooLarge)));
}

#[test]
fn overlapping_files_are_refused() {
    let content: Vec<u8> =
        (0..20_000u32).flat_map(|i| (i.wrapping_mul(2_654_435_761)).to_le_bytes()).collect();
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file("a.conf", SimpleFileOptions::default()).unwrap();
    zip.write_all(&content).unwrap();
    // A second directory entry for the same data.
    zip.shallow_copy_file("a.conf", "b.conf").unwrap();
    let bytes = zip.finish().unwrap().into_inner();
    assert!(matches!(import(&bytes, "", None), Err(Error::Damaged)));
}

#[test]
fn ambiguous_archives_are_refused() {
    let mut bytes = zip(&[("wg0.conf", b"1"), ("wg1.conf", b"2")]);
    patch(&mut bytes, b"wg1.conf", b"wg0.conf");
    assert!(matches!(import(&bytes, "", None), Err(Error::Damaged)));
}

#[test]
fn nothing_usable() {
    assert!(matches!(import(&zip(&[]), "", None), Err(Error::NothingToImport)));
    assert!(matches!(import(&zip(&[("a.txt", b"")]), "", None), Err(Error::NothingToImport)));
    let bytes = zip(&[("a.conf", b"")]);
    assert!(matches!(import(&bytes[..bytes.len() - 30], "", None), Err(Error::Damaged)));
}

#[test]
fn files_are_private_and_symlinks_are_not_followed() {
    let directory = Directory::new("write");
    let path = directory.0.join("tunnels.zip");
    let mode = || fs::metadata(&path).unwrap().permissions().mode() & 0o777;

    write_file(&path, b"1").unwrap();
    assert_eq!(mode(), 0o600);
    // An existing file does not pass on its permissions.
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    write_file(&path, b"2").unwrap();
    assert_eq!(mode(), 0o600);
    assert_eq!(*read_file(&path).unwrap(), b"2");

    let link = directory.0.join("link");
    symlink(&path, &link).unwrap();
    assert!(matches!(write_file(&link, b"3"), Err(Error::NotAFile)));
    assert_eq!(fs::read(&path).unwrap(), b"2");
    assert!(matches!(write_file(&directory.0, b""), Err(Error::NotAFile)));
    // Nothing temporary is left.
    assert_eq!(fs::read_dir(&directory.0).unwrap().count(), 2);
}

#[test]
fn reading_does_not_hang() {
    let directory = Directory::new("read");
    let pipe = directory.0.join("pipe");
    rustix::fs::mknodat(
        rustix::fs::CWD,
        &pipe,
        rustix::fs::FileType::Fifo,
        rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
        0,
    )
    .unwrap();
    for path in [pipe.as_path(), "/dev/zero".as_ref(), &directory.0] {
        assert!(matches!(read_file(path), Err(Error::NotAFile)));
    }

    let large = directory.0.join("large");
    fs::File::create(&large).unwrap().set_len(MAX_ARCHIVE_LEN as u64 + 1).unwrap();
    assert!(matches!(read_file(&large), Err(Error::TooLarge)));
}

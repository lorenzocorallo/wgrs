use super::*;
use std::{fmt::Write as _, fs, process::Command};

const KEY: &str = "yAnz5TF+lXXJte14tji3zlMNq+hd2rYUIgJBgB3fBmk=";
const PEER: &str = "xTIBA5rboUvnH4htodjb6e697QjLERt1NAB4mZqp8Dg=";

fn errors(text: &str) -> Vec<String> {
    let parsed = parse(text);
    parsed.diagnostics.into_iter().filter(|d| d.severity == Severity::Error).map(|d| d.message).collect()
}

#[test]
fn accepts_a_complete_config() {
    let text = format!(
        "# home\r\n[interface]\r\nprivatekey={KEY}\r\nAddress = 10.0.0.2/24, fd00::2/64\r\nAddress = 10.1.0.2\r\n\
         DNS = 1.1.1.1 corp.example.com # office\r\nMTU = 1420\r\nTable = auto\r\nFwMark = 0xca6c\r\n\
         PostUp = iptables -A FORWARD -i %i # keep = this\r\n\r\n[Peer] # server\r\nPublicKey = {PEER}\r\n\
         PresharedKey = {KEY}\r\nEndpoint = [2001:db8::1]:51820\r\nAllowedIPs = 0.0.0.0/0 , ::/0\r\nPersistentKeepalive = off\r\n"
    );
    let parsed = parse(&text);
    assert!(parsed.is_valid(), "{:?}", parsed.diagnostics);
    let config = parsed.config;
    assert_eq!(config.interface.addresses.len(), 3);
    assert_eq!(config.interface.dns, ["1.1.1.1", "corp.example.com"]);
    assert_eq!(config.interface.fwmark, Some(0xca6c));
    assert_eq!(config.interface.hooks[0].command, "iptables -A FORWARD -i %i # keep = this");
    assert_eq!(config.peers[0].allowed_ips.len(), 2);
    assert!(config.is_full_tunnel());
}

#[test]
fn rejects_what_wireguard_would_reject() {
    let base = |interface: &str, peer: &str| {
        format!(
            "[Interface]\nPrivateKey = {KEY}\nAddress = 10.0.0.2\n{interface}\n[Peer]\nPublicKey = {PEER}\n{peer}\n"
        )
    };
    assert_eq!(errors(&base("", "AllowedIPs =")), Vec::<String>::new());
    for bad in [
        "ListenPort = +5",
        "ListenPort = 65536",
        "MTU = 10",
        "Table = Off",
        "Address = 10.0.0.300/24",
        "Address = 10.0.0.1/33",
        "DNS = 1.1.1",
        "DNS = *",
        "SaveConfig = yes",
        "FwMark = 0x",
        "PrivateKey = abc",
        "Endpoint = a:1",
        "Adress = 10.0.0.1",
        "PostUp",
        "PostUp =",
        "[Interface]",
        "MTU = 1420\u{0}",
        "MTU\u{a0}= 1420",
    ] {
        assert_eq!(errors(&base(bad, "")).len(), 1, "{bad:?}");
    }
    for bad in [
        "Endpoint = example.com",
        "Endpoint = 2001:db8::1:51820",
        "Endpoint = a b:1",
        "Endpoint = 1.2.3:51820",
        "AllowedIPs = 10.0.0.0/8 10.1.0.0/16",
        "AllowedIPs = 10.0.0.0/8,",
        "PersistentKeepalive = 70000",
        "Address = 10.0.0.1",
    ] {
        assert_eq!(errors(&base("", bad)).len(), 1, "{bad:?}");
    }
}

#[test]
fn spans_point_at_the_offending_text() {
    let text = format!("[Interface]\nPrivateKey = {KEY}\nAddress = 10.0.0.1/24, nope\n");
    let parsed = parse(&text);
    let error = parsed.first_error().unwrap();
    assert_eq!((error.line, &text[error.span.clone()]), (2, "nope"));
}

#[test]
fn new_hooks_are_not_a_subset() {
    let with = |hooks: &str| parse(&format!("[Interface]\nPrivateKey = {KEY}\n{hooks}")).config;
    let stored = with("PostUp = a\nPostUp = b\nPostDown = c\n");
    assert!(with("").hooks_are_subset_of(&stored));
    assert!(with("PostUp = a\nPostDown = c\n").hooks_are_subset_of(&stored));
    assert!(!with("PostUp = b\nPostUp = a\n").hooks_are_subset_of(&stored));
    assert!(!with("PostUp = a\nPostUp = a\n").hooks_are_subset_of(&stored));
    assert!(!with("PreUp = a\n").hooks_are_subset_of(&stored));
}

/// Runs the installed `wg-quick`'s own parser over mutated configs. Whenever ours calls a config
/// valid, both must agree on the exact commands that would run as root; a disagreement would let
/// a config without visible hooks execute code. Skipped where wg-quick is not installed.
#[test]
fn agrees_with_wg_quick_about_hooks() {
    let Ok(script) = fs::read_to_string("/usr/bin/wg-quick") else { return };
    let function = |name: &str| {
        let start = script.find(&format!("\n{name}() {{\n")).expect("wg-quick changed its layout");
        let end = start + script[start..].find("\n}\n").unwrap() + 3;
        script[start..end].to_owned()
    };

    const FRAGMENTS: [&str; 44] = [
        "PostUp",
        "postUP",
        "PreUp",
        "PreDown",
        "PostDown",
        "MTU",
        "Address",
        "Post Up",
        "\u{17f}aveConfig",
        "Po\u{17f}tUp",
        "=",
        " = ",
        "==",
        "#",
        " # ",
        "\t",
        " ",
        "  ",
        "\r",
        "\u{b}",
        "\u{c}",
        "\u{0}",
        "\u{a0}",
        "\u{2003}",
        "\u{85}",
        "\u{feff}",
        "\n",
        "\n",
        "\r\n",
        "\\",
        "\\\n",
        "'",
        "\"",
        "$(id)",
        "[Interface]",
        "[interface]",
        "[Peer]",
        "[Interface",
        "[",
        "]",
        "id",
        "1420",
        "10.0.0.1/24",
        "é",
    ];
    let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
    let mut random = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };

    let dir = std::env::temp_dir().join(format!("wgrs-differential-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let mut expected = Vec::new();
    for case in 0..20_000 {
        let mut text = format!("[Interface]\nPrivateKey = {KEY}\n");
        for _ in 0..1 + random(3) {
            // Mostly well-formed lines, so that a good share of cases is accepted.
            if random(3) > 0 {
                let _ = write!(
                    text,
                    "{}{}{}",
                    FRAGMENTS[random(5)],
                    FRAGMENTS[10 + random(8)],
                    FRAGMENTS[random(44)]
                );
            }
            for _ in 0..random(4) {
                text.push_str(FRAGMENTS[random(44)]);
            }
            text.push('\n');
        }
        let parsed = parse(&text);
        if parsed.is_valid() {
            fs::write(dir.join(format!("c{case}.conf")), &text).unwrap();
            let mut hooks = parsed.config.interface.hooks;
            hooks.sort_by_key(|h| h.kind as u8); // stable: keeps file order within a kind
            let hooks: Vec<_> =
                hooks.into_iter().map(|h| format!("{}:{}", h.kind.as_str(), h.command)).collect();
            expected.push((format!("c{case}"), text, hooks));
        }
    }
    assert!(expected.len() > 1_500, "only {} valid cases", expected.len());
    assert!(expected.iter().filter(|(_, _, hooks)| !hooks.is_empty()).count() > 700);

    let list: String = expected.iter().map(|(name, ..)| format!("{name}\n")).collect();
    fs::write(dir.join("list"), list).unwrap();
    let program = format!(
        "shopt -s extglob; export LC_ALL=C.UTF-8; PROGRAM=t\n{}{}{}\nstat() {{ echo 0600; }}; readlink() {{ echo \"$2\"; }}\n\
         while read -r name <&3; do\n\
           PRE_UP=(); POST_UP=(); PRE_DOWN=(); POST_DOWN=(); ADDRESSES=(); DNS=(); DNS_SEARCH=(); WG_CONFIG=\n\
           parse_options \"$PWD/$name.conf\"; printf '%s\\0' \"$name\"\n\
           for h in \"${{PRE_UP[@]}}\"; do printf 'PreUp:%s\\0' \"$h\"; done\n\
           for h in \"${{POST_UP[@]}}\"; do printf 'PostUp:%s\\0' \"$h\"; done\n\
           for h in \"${{PRE_DOWN[@]}}\"; do printf 'PreDown:%s\\0' \"$h\"; done\n\
           for h in \"${{POST_DOWN[@]}}\"; do printf 'PostDown:%s\\0' \"$h\"; done\n\
           printf '\\n\\0'\n\
         done 3< list",
        function("die"),
        function("parse_options"),
        function("read_bool"),
    );
    let output = Command::new("bash").arg("-c").arg(program).current_dir(&dir).output().unwrap();
    fs::remove_dir_all(&dir).unwrap();
    let output = String::from_utf8(output.stdout).unwrap();
    let mut fields = output.split('\0');
    for (name, text, hooks) in expected {
        assert_eq!(fields.next(), Some(name.as_str()));
        let actual: Vec<_> = fields.by_ref().take_while(|f| *f != "\n").collect();
        assert_eq!(actual, hooks, "wg-quick disagrees about {text:?}");
    }
}

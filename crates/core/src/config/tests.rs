use super::*;
use std::{fs, process::Command};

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
    assert_eq!(errors(&base("PreUp =", "AllowedIPs = 10.0.0.0/8")), Vec::<String>::new());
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
        "AllowedIPs =",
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

#[test]
fn rejects_values_that_the_tools_would_misread() {
    let with =
        |line: &str| errors(&format!("[Interface]\nPrivateKey = {KEY}\nAddress = 10.0.0.2\n{line}\n")).len();
    // `ip` would read these as octal.
    for octal in ["MTU = 01420", "Address = 10.0.0.1/024", "Table = 010"] {
        assert_eq!(with(octal), 1, "{octal}");
    }
    // Saving would change these commands.
    for (hook, errors) in [("a && b", 1), (r"a \\ b", 1), (r"a \\\; b", 1), (r"a \; b", 0)] {
        assert_eq!(with(&format!("PostUp = {hook}\nSaveConfig = true")), errors, "{hook}");
        assert_eq!(with(&format!("PostUp = {hook}")), 0, "{hook}");
    }
}

#[test]
fn reports_the_error_even_after_many_notes() {
    let text = format!("[Interface]\nPrivateKey = {KEY}\n{}Bogus = 1\n", "PostUp = id\n".repeat(1000));
    assert_eq!(parse(&text).first_error().unwrap().line, 1002);
}

#[test]
fn normalizes_foreign_files_once_and_for_all() {
    let text = "\u{feff}[Interface]\r\nexcludedapplications = a.b, c\r\nMTU = 1420\r\r\n\r\n \r";
    let normal = normalize(text);
    assert_eq!(*normal, "[Interface]\n# excludedapplications = a.b, c\nMTU = 1420\n");
    assert_eq!(normalize(&normal), normal);
}

/// Runs the installed `wg-quick`'s own parser over generated configs. Whenever ours calls a config
/// valid, both must agree on every value that `wg-quick` acts on, above all on the commands that it
/// runs as root: a disagreement could let a config without visible hooks execute code.
#[test]
fn agrees_with_wg_quick() {
    let Ok(script) = fs::read_to_string("/usr/bin/wg-quick") else {
        eprintln!("skipped: wg-quick is not installed");
        return;
    };
    let function = |name: &str| {
        let start = script.find(&format!("\n{name}() {{\n")).expect("wg-quick changed its layout");
        let end = start + script[start..].find("\n}\n").unwrap() + 3;
        script[start..end].to_owned()
    };

    let interface = [
        "PostUp = echo %i # x = y",
        "postdown=id",
        "PreUp = a 'b' \"$(id)\"",
        "PreDown=\\",
        "PostUp =",
        "MTU = 1420",
        "Address = 10.0.0.1/24, fd00::1/64",
        "address=10.1.0.1 10.2.0.1/8,",
        "DNS = 1.1.1.1, example.com fd00::53",
        "Table = off",
        "Table = 1234",
        "Table = auto",
        "SaveConfig = TRUE",
        "SaveConfig = false",
        "ListenPort = 51820",
        "# PostUp = id",
        "",
    ];
    let preshared = format!("PresharedKey = {KEY}");
    let peer = [
        &*preshared,
        "AllowedIPs = 10.0.0.0/8, ::/0",
        "Endpoint = example.com:1",
        "PersistentKeepalive = 25",
        "# PostUp = id",
        "[Peer] # another",
        "PostUp = id",
        "[Interface]",
        "",
    ];
    // Dropped into those lines at random places.
    const NOISE: [&str; 42] = [
        "=",
        " = ",
        "#",
        " # ",
        "\t",
        " ",
        ",",
        "\r",
        "\u{b}",
        "\u{c}",
        "\u{0}",
        "\u{a0}",
        "\u{2003}",
        "\u{85}",
        "\u{feff}",
        "\n",
        "\r\n",
        "\\",
        "\\\n",
        "'",
        "\"",
        "$(id)",
        "*",
        "/etc/*",
        "?",
        "[",
        "]",
        "[Interface]",
        "[Peer]",
        "PostUp",
        "PostUp = id",
        "\nPostUp = id",
        "PreUp",
        "Address",
        "MTU",
        "\u{17f}",
        "\u{131}",
        "é",
        "0",
        "1",
        "-",
        "&",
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
    let mut cases = Vec::new();
    for number in 0..6_000 {
        let mut text = String::new();
        let mut lines = vec!["[Interface]".to_owned(), format!("PrivateKey = {KEY}")];
        lines.extend((0..random(5)).map(|_| interface[random(interface.len())].to_owned()));
        for _ in 0..random(3) {
            lines.extend(["[Peer]".to_owned(), format!("PublicKey = {PEER}")]);
            lines.extend((0..random(3)).map(|_| peer[random(peer.len())].to_owned()));
        }
        for _ in 0..random(3) {
            let line = random(lines.len());
            let line = &mut lines[line];
            // Almost any change to a key only makes it invalid, so it says nothing about wg-quick.
            let at = if line.ends_with('=') { line.len() } else { random(line.len() + 1) };
            if line.is_char_boundary(at) {
                line.insert_str(at, NOISE[random(NOISE.len())]);
            }
        }
        for line in lines {
            text.push_str(&line);
            text.push('\n');
        }
        let parsed = parse(&text);
        if parsed.is_valid() {
            fs::write(dir.join(format!("c{number}.conf")), &text).unwrap();
            cases.push((format!("c{number}"), text, parsed.config));
        }
    }
    // The comparison is only worth something if enough interesting configs pass our parser.
    let count = |f: &dyn Fn(&Config) -> bool| cases.iter().filter(|(_, _, config)| f(config)).count();
    assert!(count(&|c| !c.interface.hooks.is_empty() && !c.peers.is_empty()) > 100);
    assert!(count(&|c| !c.interface.addresses.is_empty() && !c.peers.is_empty()) > 100);
    assert!(count(&|c| !c.interface.dns.is_empty() && c.interface.table != Table::Auto) > 10);

    fs::write(dir.join("list"), cases.iter().map(|(name, ..)| format!("{name}\n")).collect::<String>())
        .unwrap();
    let program = format!(
        "shopt -s extglob; PROGRAM=t\n{}{}{}\nstat() {{ echo 0600; }}; readlink() {{ echo \"$2\"; }}\n\
         show() {{ local k=$1 v; shift; for v in \"$@\"; do printf '%s:%s\\0' $k \"$v\"; done; }}\n\
         while read -r name <&3; do\n\
           PRE_UP=(); POST_UP=(); PRE_DOWN=(); POST_DOWN=(); ADDRESSES=(); DNS=(); DNS_SEARCH=()\n\
           WG_CONFIG= TABLE= MTU= SAVE_CONFIG=0\n\
           parse_options \"$PWD/$name.conf\"; printf '%s\\0' \"$name\"\n\
           show PreUp \"${{PRE_UP[@]}}\"; show PostUp \"${{POST_UP[@]}}\"\n\
           show PreDown \"${{PRE_DOWN[@]}}\"; show PostDown \"${{POST_DOWN[@]}}\"\n\
           show address \"${{ADDRESSES[@]}}\"; show dns \"${{DNS[@]}}\"; show search \"${{DNS_SEARCH[@]}}\"\n\
           show table \"${{TABLE:-auto}}\"; show mtu \"$MTU\"; show save $SAVE_CONFIG; printf '\\n\\0'\n\
         done 3< list",
        function("die"),
        function("parse_options"),
        function("read_bool"),
    );
    for locale in ["C", "C.UTF-8"] {
        let output = Command::new("bash")
            .args(["-c", &program])
            .env("LC_ALL", locale)
            .current_dir(&dir)
            .output()
            .unwrap();
        let output = String::from_utf8(output.stdout).unwrap();
        let mut fields = output.split('\0');
        for (name, text, config) in &cases {
            assert_eq!(fields.next(), Some(name.as_str()));
            let actual: Vec<_> = fields
                .by_ref()
                .take_while(|f| *f != "\n")
                // An empty hook runs nothing, so we do not report it as one.
                .filter(|f| !matches!(*f, "PreUp:" | "PostUp:" | "PreDown:" | "PostDown:"))
                .map(|f| match f.strip_prefix("address:") {
                    Some(address) => format!("address:{}", address.parse::<Cidr>().unwrap()),
                    None => f.to_owned(),
                })
                .collect();
            assert_eq!(actual, what_wg_quick_uses(config), "{locale}: wg-quick disagrees about {text:?}");
        }
    }
    fs::remove_dir_all(&dir).unwrap();
}

fn what_wg_quick_uses(config: &Config) -> Vec<String> {
    let interface = &config.interface;
    let mut hooks: Vec<_> = interface.hooks.iter().collect();
    hooks.sort_by_key(|hook| hook.kind as u8); // Stable, so file order is kept within a kind.
    let (servers, domains): (Vec<_>, Vec<_>) =
        interface.dns.iter().partition(|d| d.parse::<IpAddr>().is_ok());
    let table = match &interface.table {
        Table::Auto => "auto",
        Table::Off => "off",
        Table::Other(table) => table,
    };
    let mut out: Vec<_> = hooks.into_iter().map(|h| format!("{}:{}", h.kind.as_str(), h.command)).collect();
    out.extend(interface.addresses.iter().map(|address| format!("address:{address}")));
    out.extend(servers.iter().map(|server| format!("dns:{server}")));
    out.extend(domains.iter().map(|domain| format!("search:{domain}")));
    out.push(format!("table:{table}"));
    out.push(format!("mtu:{}", interface.mtu.map(|mtu| mtu.to_string()).unwrap_or_default()));
    out.push(format!("save:{}", u8::from(interface.save_config)));
    out
}

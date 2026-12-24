//! Asks polkit whether a caller may do something. Every time: nothing is cached here.

use std::{collections::HashMap, mem};
use wgrs_common::dbus::{Error, actions};
use wgrs_core::{Config, TunnelName};
use zbus::{Connection, names::UniqueName, zvariant::Value};

/// The lines that fit into a prompt, together with its password field, on a laptop screen of 1366x768:
/// measured with polkit-gnome, which has large bold text and does not scroll. It needs one more line if
/// there are several administrators to choose from.
const MAX_LINES: usize = 18;
/// The length of a line, in the unit of [`width`]: the widest that polkit-gnome does not break again.
const LINE: usize = 960;
/// The text after a line break must not look like an entry of its own.
const INDENT: &str = "    ";

pub type Details = HashMap<&'static str, String>;

/// `interactive` allows polkit to open a password prompt, which can take minutes. polkit closes it
/// when the caller leaves the bus.
pub async fn authorize(
    conn: &Connection,
    caller: &UniqueName<'_>,
    action: &str,
    details: &Details,
    interactive: bool,
) -> Result<(), Error> {
    let subject = ("system-bus-name", HashMap::from([("name", Value::from(caller.as_str()))]));
    let reply = conn
        .call_method(
            Some("org.freedesktop.PolicyKit1"),
            "/org/freedesktop/PolicyKit1/Authority",
            Some("org.freedesktop.PolicyKit1.Authority"),
            "CheckAuthorization",
            &(subject, action, details, u32::from(interactive), ""),
        )
        .await;
    let cancelled = || Err(Error::NotAuthorized("authentication was cancelled".into()));
    let reply = match reply {
        Err(zbus::Error::MethodError(name, ..)) if name == "org.freedesktop.PolicyKit1.Error.Cancelled" => {
            return cancelled();
        }
        reply => reply.map_err(|e| Error::NotAuthorized(format!("polkit failed: {e}")))?,
    };
    let (authorized, challenge, details): (bool, bool, HashMap<String, String>) =
        reply.body().deserialize()?;
    if authorized {
        return Ok(());
    }
    if details.contains_key("polkit.dismissed") {
        return cancelled();
    }
    // After a prompt polkit answers without a challenge, so one that is left had no agent to go to.
    Err(Error::NotAuthorized(match action {
        _ if !challenge => "you are not authorized to do this".into(),
        _ if interactive => "no password prompt could be shown; start a polkit agent, such as \
                             hyprpolkitagent, and try again"
            .into(),
        actions::HOOKS => "administrator authentication is needed to store commands that run as root".into(),
        _ => "administrator authentication is needed".into(),
    }))
}

/// Describes the commands in `configs` for the prompt; see the message of the `hooks` action. `None`
/// if they do not fit: what the prompt cannot show must not be approved.
pub fn describe_hooks<'a>(configs: impl Iterator<Item = (&'a TunnelName, Config)>) -> Option<Details> {
    let mut names = Vec::new();
    let mut commands = Vec::new();
    let mut lines = vec![String::new()];
    for (name, config) in configs {
        names.push(name.as_str());
        for hook in &config.interface.hooks {
            let command = format!("{} = {}", hook.kind.as_str(), hook.command);
            if !commands.contains(&command) {
                wrap(&format!("{}. {command}", commands.len() + 1), &mut lines)?;
                commands.push(command);
            }
        }
    }
    let what = if commands.len() == 1 { "command" } else { "commands" };
    lines[0] = format!("{} {what} as root:", commands.len());
    // A backup can have a hundred tunnels with the same commands. Their names may be left out.
    let entries = lines.len();
    if wrap(&format!("Tunnels: {}", names.join(", ")), &mut lines).is_none() {
        lines.truncate(entries);
        wrap(&format!("Tunnels: {}", names.len()), &mut lines)?;
    }
    Some(HashMap::from([("commands", lines.join("\n"))]))
}

/// Appends an entry to `lines`. `None` if there is no room.
///
/// Every line break is made here. Agents follow the rules of Unicode instead, which keep long parts
/// together even if they contain spaces, and so would let a command decide what is outside of the
/// screen. A break stands for a single space. Only a word that is longer than a line is broken too,
/// and then the line ends with `\`. Different commands never look the same.
fn wrap(entry: &str, lines: &mut Vec<String>) -> Option<()> {
    let mut push = |line| {
        lines.push(line);
        (lines.len() <= MAX_LINES).then_some(())
    };
    let mut line = String::new();
    let mut rest = Some(entry);
    while let Some(text) = rest {
        // Of several spaces only the first separates words. The others are shown as a part of the next.
        let start = text.len() - text.trim_start_matches(' ').len();
        let end = text[start..].find(' ').map_or(text.len(), |space| start + space);
        let (word, after) = text.split_at(end);
        rest = after.strip_prefix(' ');
        let needed: usize = word.chars().map(|c| width(&printable(c))).sum();
        if !line.is_empty() && width(&line) + width(" ") + needed <= LINE {
            line.push(' ');
        } else if !line.is_empty() {
            push(mem::replace(&mut line, INDENT.into()))?;
        }
        let too_long = width(INDENT) + needed > LINE;
        for c in word.chars() {
            let c = printable(c);
            if too_long && width(&line) + width(&c) + width("\\") > LINE {
                line.push('\\');
                push(mem::replace(&mut line, INDENT.into()))?;
            }
            line.push_str(&c);
        }
    }
    push(line)
}

/// At least the thousandths of a line that `text` needs in bold DejaVu Sans, Adwaita Sans, Noto Sans,
/// Cantarell and common monospace fonts. Fewer classes would leave no room for an ordinary kill switch, and
/// [`LINE`] leaves some for the other sans-serif fonts.
fn width(text: &str) -> usize {
    let width = |c| match c {
        'W' | 'M' | 'm' | 'w' | '%' | '@' => 33,
        'E' | 'F' | 'S' | 'T' => 21,
        'I' | 'J' | 'L' => 19,
        'A'..='Z' | '#' | '+' | '=' | '^' | '~' => 26,
        '0'..='9' | 'a' | 'b' | 'd' | 'e' | 'g' | 'h' | 'k' | 'n'..='q' | 'u' | '{' | '}' | '$' => 21,
        _ => 19,
    };
    text.chars().map(width).sum()
}

/// A character of a word. A command must not be able to hide a part of itself from the person who
/// approves it. So nothing is left that a prompt could take for something else than plain text:
/// polkit-gnome, for example, interprets markup.
fn printable(c: char) -> String {
    match c {
        '!'..='~' if !matches!(c, '<' | '>' | '&' | '\\') => c.into(),
        c if c.is_ascii() => format!("\\x{:02x}", u32::from(c)),
        c => c.escape_unicode().collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn describe(configs: &[(&str, String)]) -> Option<String> {
        let names: Vec<_> = configs.iter().map(|(name, _)| TunnelName::new(name).unwrap()).collect();
        let configs =
            configs.iter().map(|(_, hooks)| wgrs_core::parse(&format!("[Interface]\n{hooks}")).config);
        describe_hooks(names.iter().zip(configs)).map(|mut details| details.remove("commands").unwrap())
    }

    /// The commands that somebody reads in a prompt.
    fn read(prompt: &str) -> Vec<String> {
        let entries = prompt.replace(&format!("\\\n{INDENT}"), "").replace(&format!("\n{INDENT}"), " ");
        let commands = entries.lines().filter_map(|entry| entry.split_once(". PostUp = "));
        let plain = |(_, shown): (&str, &str)| {
            let mut parts = shown.split('\\');
            let mut text = parts.next().unwrap().to_owned();
            for part in parts {
                let (code, rest) = match part.strip_prefix("u{") {
                    Some(part) => part.split_once('}').unwrap(),
                    None => part[1..].split_at(2),
                };
                text.push(char::from_u32(u32::from_str_radix(code, 16).unwrap()).unwrap());
                text.push_str(rest);
            }
            text
        };
        commands.map(plain).collect()
    }

    #[test]
    fn a_prompt_is_complete_or_refused() {
        let hook = |n: usize| format!("PostUp = {n}\n");
        assert_eq!(
            describe(&[("a", hook(1) + &hook(2)), ("b", hook(2) + &hook(3))]).unwrap(),
            "3 commands as root:\n1. PostUp = 1\n2. PostUp = 2\n3. PostUp = 3\nTunnels: a, b"
        );
        assert!(describe(&[("a", (2..MAX_LINES).map(hook).collect())]).is_some());
        assert!(describe(&[("a", (1..MAX_LINES).map(hook).collect())]).is_none());
        assert!(describe(&[("a", format!("PostUp = {}", "x ".repeat(1000)))]).is_none());
        // Forwarding for IPv4 and IPv6, with the long escapes of `&`, is a config that people have.
        let forward = |change: &str| {
            let rules = format!("-{change} FORWARD -i %i -j ACCEPT");
            let nat = format!("-t nat -{change} POSTROUTING -o eth0 -j MASQUERADE");
            format!("iptables {rules} && iptables {nat} && ip6tables {rules} && ip6tables {nat}")
        };
        let forwarding = format!("PostUp = {}\nPostDown = {}", forward("A"), forward("D"));
        assert!(describe(&[("a", forwarding)]).is_some());
        let many: Vec<_> = (0..100).map(|n| (format!("tunnel{n}"), hook(1))).collect();
        let many: Vec<_> = many.iter().map(|(name, hooks)| (name.as_str(), hooks.clone())).collect();
        assert_eq!(describe(&many).unwrap(), "1 command as root:\n1. PostUp = 1\nTunnels: 100");
    }

    #[test]
    fn a_command_cannot_hide_from_the_prompt() {
        let mut commands = vec![
            "a\u{202e}b\u{200b}é\tc".to_owned(),
            r"<b>a</b> && \x26 \\ \ \".into(),
            format!("iptables -j MASQUERADE{};sh", " ".repeat(100)),
            format!("a {} b", "W".repeat(100)),
            "( ".repeat(100).trim().into(),
            "é\\<".repeat(30),
        ];
        // Wherever the line ends, it can be seen whether there is a space.
        for n in 0..60 {
            let x = "x".repeat(n);
            commands
                .extend(["word", " word", "  word", "\\ word"].map(|word| format!("rm {x} /home/{word}")));
            commands.push(format!("true {x} 2. PostUp = true"));
        }
        for command in commands {
            let prompt = describe(&[("a", format!("PostUp = {command}"))]).unwrap();
            assert_eq!(read(&prompt), [command], "{prompt}");
            let lines: Vec<_> = prompt.lines().collect();
            assert!(lines.iter().all(|line| width(line) <= LINE), "{prompt}");
            let (first, last) = (1, lines.len() - 1);
            assert!(lines[first].starts_with("1. ") && lines[last].starts_with("Tunnels: "), "{prompt}");
            for (n, line) in lines.iter().enumerate().take(last).skip(first) {
                assert!(n == first || line.starts_with(INDENT), "{prompt}");
                let text = line.strip_prefix(INDENT).unwrap_or(line);
                // Every other space can be seen, and a word is broken only if it fills a line.
                assert!(text.split(' ').all(|word| !word.is_empty()), "{prompt}");
                assert!(!text.ends_with('\\') || n > first && !text.contains(' '), "{prompt}");
            }
        }
    }
}

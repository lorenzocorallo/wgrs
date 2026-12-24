//! Reading and changing config text while it is being written.
//!
//! This works on unfinished text and only serves the editor. What is valid is decided by
//! [`wgrs_core::parse`].

use std::ops::Range;
use wgrs_core::{
    SecretKey,
    config::{INTERFACE_KEYS, PEER_KEYS},
};
use zeroize::Zeroizing;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Token {
    Section,
    Key,
    /// A key whose value is run as root.
    Hook,
    Equals,
    Value,
    Comment,
}

/// Splits a line, without its line ending, into tokens. White space between them is left out.
pub fn tokens(line: &str) -> Vec<(Range<usize>, Token)> {
    let mut tokens = Vec::with_capacity(4);
    let mut push = |range: Range<usize>, token| {
        let text = &line[range.clone()];
        let start = range.start + text.len() - text.trim_start().len();
        let end = start + text.trim().len();
        if start < end {
            tokens.push((start..end, token));
        }
    };
    let comment = line.find('#').unwrap_or(line.len());
    match line[..comment].find('=') {
        _ if line.trim_start().starts_with('[') => push(0..comment, Token::Section),
        Some(equals) if is_hook(line[..equals].trim()) => {
            push(0..equals, Token::Hook);
            push(equals..equals + 1, Token::Equals);
            // The shell sees the whole rest of the line.
            push(equals + 1..line.len(), Token::Value);
            return tokens;
        }
        Some(equals) => {
            push(0..equals, Token::Key);
            push(equals..equals + 1, Token::Equals);
            push(equals + 1..comment, Token::Value);
        }
        None => push(0..comment, Token::Key),
    }
    push(comment..line.len(), Token::Comment);
    tokens
}

fn is_hook(key: &str) -> bool {
    ["PreUp", "PostUp", "PreDown", "PostDown"].iter().any(|hook| hook.eq_ignore_ascii_case(key))
}

/// Commands that may not be what they look like: right-to-left and invisible characters are shown as they are.
/// Returns the line, where the command is, and the code points in it that are not ASCII.
pub fn deceptive_commands(text: &str) -> impl Iterator<Item = (usize, Range<usize>, String)> {
    let mut next = 0;
    text.split('\n').enumerate().filter_map(move |(number, line)| {
        let start = next;
        next += line.len() + 1;
        let [(_, Token::Hook), .., (command, Token::Value)] = &tokens(line)[..] else { return None };
        let mut characters: Vec<_> = line[command.clone()].chars().filter(|c| !c.is_ascii()).collect();
        characters.sort();
        characters.dedup();
        let mut list: Vec<_> = characters.iter().map(|&c| format!("U+{:04X}", u32::from(c))).collect();
        if list.len() > 5 {
            list.truncate(5);
            list.push("…".into());
        }
        (!list.is_empty()).then(|| (number, start + command.start..start + command.end, list.join(", ")))
    })
}

/// Keys that may occur more than once in a section.
fn repeats(key: &str) -> bool {
    is_hook(key) || matches!(key, "Address" | "DNS" | "AllowedIPs")
}

/// Replaces `range` with `text` and puts the cursor at `cursor`.
pub struct Edit {
    pub range: Range<usize>,
    pub text: Zeroizing<String>,
    pub cursor: usize,
}

impl Edit {
    fn new(range: Range<usize>, text: String) -> Self {
        Self { cursor: range.start + text.len(), range, text: Zeroizing::new(text) }
    }
}

/// A header and the lines up to the next one.
struct Section<'a> {
    text: &'a str,
    is_peer: bool,
    /// Where its lines start, header first.
    lines: Vec<usize>,
}

impl Section<'_> {
    fn line(&self, start: usize) -> &str {
        let rest = &self.text[start..];
        rest[..rest.find('\n').unwrap_or(rest.len())].trim_end_matches('\r')
    }

    /// Where the line with this key starts.
    fn find(&self, key: &str) -> Option<usize> {
        self.lines.iter().copied().find(|&start| {
            let line = self.line(start);
            matches!(tokens(line).first(), Some((range, Token::Key)) if line[range.clone()].eq_ignore_ascii_case(key))
        })
    }

    /// Gives `key` a new value, or adds it below `after` or the header.
    fn set(&self, key: &str, value: &str, after: &str) -> Edit {
        if let Some(start) = self.find(key) {
            let line = self.line(start);
            let tokens = tokens(line);
            let find = |token| tokens.iter().find(|(_, t)| *t == token).map(|(range, _)| range.clone());
            let (range, text) = match (find(Token::Value), find(Token::Equals)) {
                (Some(range), _) => (range, value.to_owned()),
                (None, Some(equals)) => (equals.end..equals.end, format!(" {value}")),
                (None, None) => (line.len()..line.len(), format!(" = {value}")),
            };
            return Edit::new(start + range.start..start + range.end, text);
        }
        let above = self.find(after).unwrap_or(self.lines[0]);
        let end = above + self.line(above).len();
        Edit::new(end..end, format!("\n{key} = {value}"))
    }
}

fn sections(text: &str) -> Vec<Section<'_>> {
    let mut sections = Vec::<Section>::new();
    let mut start = 0;
    for line in text.split('\n') {
        let header = line.trim_start();
        if header.starts_with('[') {
            let is_peer = header.get(..5).is_some_and(|name| name.eq_ignore_ascii_case("[peer"));
            sections.push(Section { text, is_peer, lines: vec![start] });
        } else if let Some(section) = sections.last_mut() {
            section.lines.push(start);
        }
        start += line.len() + 1;
    }
    sections
}

pub fn set_private_key(text: &str, key: &SecretKey) -> Edit {
    let key = key.to_base64();
    match sections(text).iter().find(|section| !section.is_peer) {
        Some(interface) => interface.set("PrivateKey", &key, ""),
        None => Edit::new(0..0, format!("[Interface]\nPrivateKey = {}\n\n", *key)),
    }
}

/// Sets the preshared key of the peer at `cursor`, or else of the last peer.
pub fn set_preshared_key(text: &str, cursor: usize, key: &SecretKey) -> Option<Edit> {
    let sections = sections(text);
    let at_cursor = sections.iter().rfind(|section| section.lines[0] <= cursor);
    let peer = at_cursor
        .filter(|section| section.is_peer)
        .or_else(|| sections.iter().rfind(|section| section.is_peer))?;
    Some(peer.set("PresharedKey", &key.to_base64(), "PublicKey"))
}

pub fn add_peer(text: &str) -> Edit {
    let end = text.trim_end().len();
    let gap = if end == 0 { "" } else { "\n\n" };
    let start = format!("{gap}[Peer]\nPublicKey = ");
    let cursor = end + start.len();
    Edit { cursor, ..Edit::new(end..text.len(), start + "\nEndpoint = \nAllowedIPs = \n") }
}

/// What could complete the word that ends at `cursor`, and where that word starts.
pub fn completions(text: &str, cursor: usize) -> Option<(usize, Vec<&'static str>)> {
    let line_start = text[..cursor].rfind('\n').map_or(0, |newline| newline + 1);
    let word = text[line_start..cursor].trim_start();
    let rest = text[cursor..].lines().next().unwrap_or("");
    if word.is_empty() || !rest.trim().is_empty() {
        return None;
    }
    let sections = sections(&text[..line_start]);
    let candidates: Vec<_> = if word.starts_with('[') {
        let has_interface = sections.iter().any(|section| !section.is_peer);
        ["[Interface]", "[Peer]"].into_iter().skip(usize::from(has_interface)).collect()
    } else {
        let section = sections.last()?;
        let keys: &[_] = if section.is_peer { &PEER_KEYS } else { &INTERFACE_KEYS };
        keys.iter().copied().filter(|key| repeats(key) || section.find(key).is_none()).collect()
    };
    let matches =
        |candidate: &&str| candidate.get(..word.len()).is_some_and(|start| start.eq_ignore_ascii_case(word));
    let candidates: Vec<_> = candidates.into_iter().filter(matches).collect();
    (!candidates.is_empty()).then_some((cursor - word.len(), candidates))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(text: &str, edit: Edit) -> String {
        let mut text = text.to_owned();
        text.replace_range(edit.range, &edit.text);
        // Makes the cursor visible and proves that it is a valid position.
        text.insert(edit.cursor, '|');
        text
    }

    #[test]
    fn finds_deceptive_commands() {
        let text =
            "[Interface]\n# é\nPostUp = a\nDNS = é\n postup = b\u{202e}\u{200b}c\u{202e}\r\n#PostUp = é";
        let found: Vec<_> = deceptive_commands(text).collect();
        let [(4, span, characters)] = &found[..] else { panic!("{found:?}") };
        assert_eq!(&text[span.clone()], "b\u{202e}\u{200b}c\u{202e}");
        assert_eq!(characters, "U+200B, U+202E");
    }

    #[test]
    fn splits_lines() {
        let split = |line: &str| -> Vec<_> {
            tokens(line).into_iter().map(|(range, token)| (line[range].to_owned(), token)).collect()
        };
        let own = |text: &str, token| (text.to_owned(), token);
        assert_eq!(
            split(" MTU = 1420 # é "),
            [
                own("MTU", Token::Key),
                own("=", Token::Equals),
                own("1420", Token::Value),
                own("# é", Token::Comment)
            ]
        );
        assert_eq!(
            split("postup=a # b"),
            [own("postup", Token::Hook), own("=", Token::Equals), own("a # b", Token::Value)]
        );
        assert_eq!(split("[Peer] # x"), [own("[Peer]", Token::Section), own("# x", Token::Comment)]);
        assert_eq!(split("  "), []);
        assert_eq!(split("Addr"), [own("Addr", Token::Key)]);
        assert_eq!(split("#PostUp = x"), [own("#PostUp = x", Token::Comment)]);
    }

    #[test]
    fn sets_keys_in_place() {
        let key = SecretKey::generate().unwrap();
        let base64 = key.to_base64();
        let base64 = base64.as_str();
        let private = |text: &str| apply(text, set_private_key(text, &key));

        assert_eq!(private(""), format!("[Interface]\nPrivateKey = {base64}\n\n|"));
        assert_eq!(
            private("[Peer]\n[interface] # é\nMTU = 1"),
            format!("[Peer]\n[interface] # é\nPrivateKey = {base64}|\nMTU = 1")
        );
        assert_eq!(
            private("[Interface]\r\nprivatekey=old # c\r\n"),
            format!("[Interface]\r\nprivatekey={base64}| # c\r\n")
        );
        assert_eq!(private("[Interface]\nPrivateKey ="), format!("[Interface]\nPrivateKey = {base64}|"));

        let text = "[Interface]\n[Peer]\nPublicKey = a\n[Peer]\nPublicKey = b\n";
        let shared = |cursor| apply(text, set_preshared_key(text, cursor, &key).unwrap());
        let first =
            format!("[Interface]\n[Peer]\nPublicKey = a\nPresharedKey = {base64}|\n[Peer]\nPublicKey = b\n");
        let last =
            format!("[Interface]\n[Peer]\nPublicKey = a\n[Peer]\nPublicKey = b\nPresharedKey = {base64}|\n");
        assert_eq!(shared(20), first);
        assert_eq!(shared(0), last);
        assert_eq!(shared(text.len()), last);
        assert!(set_preshared_key("[Interface]\n", 0, &key).is_none());
    }

    #[test]
    fn completes_what_is_missing() {
        let complete = |text: &str| completions(text, text.len()).map(|(_, found)| found);
        assert_eq!(complete("[Interface]\nPr"), Some(vec!["PrivateKey", "PreUp", "PreDown"]));
        assert_eq!(complete("[Interface]\nPrivateKey = x\nPr"), Some(vec!["PreUp", "PreDown"]));
        assert_eq!(complete("[Interface]\n[Peer]\nal"), Some(vec!["AllowedIPs"]));
        assert_eq!(complete("[Interface]\n["), Some(vec!["[Peer]"]));
        assert_eq!(complete("[Interface]\nMTU = 1"), None);
        assert_eq!(complete("# a"), None);
        assert_eq!(completions("[Interface]\nMT = 5", 14), None);
        assert_eq!(completions("[Interface]\n M\n[Peer]", 14), Some((13, vec!["MTU"])));
    }
}

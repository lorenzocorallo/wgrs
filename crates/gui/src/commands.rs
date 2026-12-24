//! Shows what a config from elsewhere runs as root. Password agents may cut the commands in their prompt,
//! so this is where a person can see what they are about to approve.

use crate::widgets::literal;
use gpui_kit::{
    App, Div, HighlightStyle, ParentElement as _, SharedString, Styled as _, StyledText,
    component::{ActiveTheme as _, v_flex},
    div,
};
use std::{collections::HashSet, iter, ops::Range};
use wgrs_core::Hook;

/// Limits per tunnel, the second one in bytes. The service takes less than that, because its password prompt
/// has only 17 lines, so everything that can be approved is shown in full.
const MAX_SHOWN: usize = 20;
const MAX_LENGTH: usize = 1000;

/// The commands of one tunnel. Those that do not fit are only counted, never cut.
pub struct Commands {
    shown: Vec<Command>,
    count: usize,
}

struct Command {
    text: SharedString,
    /// What is not in the command like this.
    marks: Vec<Range<usize>>,
}

/// Drawn on a background of its own.
const SPACE: &str = "·";
/// These take no room. One lets a line end after a space, the other one keeps words together that would
/// otherwise break after a `/` or `-`, unless they are longer than a line.
const BREAK: char = '\u{200b}';
const JOIN: char = '\u{2060}';

impl Command {
    /// Two different commands never look the same, wherever their lines end and whatever the colours are.
    /// So everything in a command leaves something to see. Printable ASCII is shown as it is and nothing
    /// else is, so that a command cannot imitate the marks for the rest.
    fn new(hook: &Hook) -> Self {
        let mut text = format!("{} = ", hook.kind.as_str());
        let mut marks = Vec::new();
        let mut chars = hook.command.chars().peekable();
        while let Some(c) = chars.next() {
            let start = text.len();
            match c {
                '!'..='~' => {
                    text.push(c);
                    if c.is_ascii_punctuation() {
                        text.push(JOIN);
                    }
                    continue;
                }
                // Many of them could push the rest out of sight.
                ' ' => match 1 + iter::from_fn(|| chars.next_if_eq(&' ')).count() {
                    1 => text.push_str(SPACE),
                    count => text.push_str(&format!("«{count}\u{a0}spaces»")),
                },
                '\t' => text.push_str("«tab»"),
                c => text.push_str(&format!("«U+{:04X}»", u32::from(c))),
            }
            marks.push(start..text.len());
            if c.is_ascii_whitespace() {
                text.push(BREAK);
            }
        }
        Self { text: text.into(), marks }
    }
}

impl Commands {
    /// The same command more than once counts as one, as in the prompt.
    pub fn new(hooks: &[Hook]) -> Self {
        let mut distinct = HashSet::new();
        let mut shown = Vec::new();
        let mut room = MAX_LENGTH;
        for hook in hooks.iter().filter(|hook| distinct.insert(*hook)) {
            if shown.len() < MAX_SHOWN && hook.command.len() <= room {
                room -= hook.command.len();
                shown.push(Command::new(hook));
            }
        }
        Self { shown, count: distinct.len() }
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn view(&self, cx: &App) -> Div {
        let theme = cx.theme();
        let what = match self.count {
            1 => "a command".to_owned(),
            count => format!("{count} commands"),
        };
        let title = format!("Runs {what} as root. This needs an administrator password.");
        let missing = match self.count - self.shown.len() {
            0 => None,
            _ if self.count == 1 => Some("It is too long to be shown here. Open the file to read it.".into()),
            1 => Some("1 of them is not shown here. Open the file to read it.".into()),
            missing => Some(format!("{missing} of them are not shown here. Open the file to read them.")),
        };
        let missing = || missing.clone().map(|text| div().text_sm().text_color(theme.danger).child(text));
        let commands = self.shown.iter().map(|Command { text, marks }| {
            let marks = marks.iter().map(|range| {
                // The dot alone is too much like a period: `/ cache` must not pass for `/.cache`.
                let is_space = text[range.clone()] == *SPACE;
                let (color, background_color) = if is_space {
                    (theme.muted_foreground, Some(theme.foreground.opacity(0.2)))
                } else {
                    (theme.warning, None)
                };
                (range.clone(), HighlightStyle { color: Some(color), background_color, ..Default::default() })
            });
            div()
                .px_2()
                .py_1()
                .rounded(theme.radius)
                .bg(theme.muted)
                .font_family(theme.mono_font_family.clone())
                .text_size(theme.mono_font_size)
                .font_features(literal())
                .child(StyledText::new(text.clone()).with_highlights(marks))
        });
        v_flex()
            .gap_1()
            .child(div().text_sm().text_color(theme.warning).child(title))
            .children(missing())
            .children(commands)
            // Also for somebody who scrolled past the first one.
            .children(missing().filter(|_| !self.shown.is_empty()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wgrs_core::HookKind;

    fn commands(lines: impl IntoIterator<Item = String>) -> Commands {
        let lines = lines.into_iter().map(|command| format!("PostUp = {command}\n"));
        Commands::new(
            &wgrs_core::parse(&format!("[Interface]\n{}", lines.collect::<String>())).config.interface.hooks,
        )
    }

    /// Reads a command from what is on the screen. The end of a line may be anywhere and is not a sign.
    fn read(text: &str) -> String {
        let text = text.strip_prefix("PostUp = ").unwrap().replace([BREAK, JOIN], "");
        let mut parts = text.split('«');
        let mut command = parts.next().unwrap().replace(SPACE, " ");
        for part in parts {
            let (mark, rest) = part.split_once('»').unwrap();
            if mark == "tab" {
                command.push('\t');
            } else if let Some(count) = mark.strip_suffix("\u{a0}spaces") {
                command.push_str(&" ".repeat(count.parse().unwrap()));
            } else {
                let code = u32::from_str_radix(mark.strip_prefix("U+").unwrap(), 16).unwrap();
                command.push(char::from_u32(code).unwrap());
            }
            command.push_str(&rest.replace(SPACE, " "));
        }
        command
    }

    #[test]
    fn a_command_can_be_read_back() {
        let every_character: String = (char::MIN..=char::MAX).collect();
        let commands = [
            "rm -rf /home/ x",
            "rm -rf /home/x",
            " a  b   ",
            "a\tb\\tc \t d",
            "a·b«tab»«2 spaces»«2\u{a0}spaces»«U+0020»",
            "\u{202e}a\u{200b}b\u{200b} \\u{202e}\r\n",
            &every_character,
        ];
        for command in commands {
            let Command { text, marks } =
                Command::new(&Hook { kind: HookKind::PostUp, command: command.to_owned() });
            assert!(read(&text) == command, "{text}");
            // A space without a mark could be read, too, but not seen.
            let mut rest = text.to_string();
            marks.into_iter().rev().for_each(|mark| rest.replace_range(mark, ""));
            let rest = rest["PostUp = ".len()..].replace([BREAK, JOIN], "");
            assert!(rest.chars().all(|c| matches!(c, '!'..='~')), "{rest}");
        }
    }

    #[test]
    fn what_is_not_shown_is_counted() {
        let shown = |commands: Commands| (commands.shown.len(), commands.count);
        assert_eq!(shown(commands((0..50_000).map(|n| n.to_string()))), (MAX_SHOWN, 50_000));
        assert_eq!(shown(commands((0..50_000).map(|n| (n / 25_000).to_string()))), (2, 2));
        assert_eq!(shown(commands(["x".repeat(850), "y".repeat(200), "z".to_owned()])), (2, 3));
    }
}

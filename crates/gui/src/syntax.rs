//! Connects [`config_text`](crate::config_text) to the toolkit's code editor.

use crate::config_text::{Token, completions, tokens};
use gpui_kit::{
    App, Context, HighlightStyle, Hsla, SharedString, Task, UnderlineStyle, Window,
    base::input::{
        CompletionProvider, EditorState, FoldRange, HighlightStyleResolver, HoverProvider, InputEdit,
        InputHighlighter, LineDecoration, LineDecorationProvider, Rope, RopeExt as _, TextDecoration,
        TextDecorationCollection,
    },
    px,
};
use lsp_types::{
    CompletionContext, CompletionItem, CompletionItemKind, CompletionResponse, CompletionTextEdit, Hover,
    HoverContents, MarkedString, TextEdit,
};
use std::{cell::RefCell, ops::Range, rc::Rc};

/// Sets up colours, completion and marks for config text.
pub fn install(state: &mut EditorState, cx: &mut Context<EditorState>) -> Marks {
    let marks = Marks {
        underlines: state.create_decorations_collection(Vec::new(), cx),
        messages: Rc::new(Messages(RefCell::default())),
    };
    state.create_line_decorations_collection(marks.messages.clone(), cx);
    state.set_highlighter_factory(Rc::new(|_| Some(Box::<Highlighter>::default())), cx);
    let lsp = state.lsp_mut();
    lsp.completion_provider = Some(Rc::new(KeyNames));
    lsp.hover_provider = Some(marks.messages.clone());
    marks
}

pub struct Mark {
    pub range: Range<usize>,
    /// If this whole line stands out.
    pub line: Option<usize>,
    pub message: SharedString,
    /// `None` for what only says something and is nothing to fix.
    pub color: Option<Hsla>,
}

/// Places in the text that explain themselves under the mouse. Problems are underlined, and their whole line has a
/// touch of their colour, so that a look finds them. The toolkit's own
/// diagnostics would do the same, but without tree-sitter their popups have no background.
pub struct Marks {
    underlines: TextDecorationCollection,
    messages: Rc<Messages>,
}

impl Marks {
    pub fn set(&self, marks: Vec<Mark>, cx: &mut App) {
        let underline = |mark: &Mark| {
            let style = UnderlineStyle { thickness: px(1.), color: Some(mark.color?), wavy: true };
            let style = HighlightStyle { underline: Some(style), ..Default::default() };
            Some(TextDecoration::new(mark.range.clone(), style))
        };
        let underlines = marks.iter().filter_map(underline).collect();
        self.messages.0.replace(marks);
        self.underlines.set(underlines, cx);
    }
}

struct Messages(RefCell<Vec<Mark>>);

impl LineDecorationProvider for Messages {
    fn line_decorations(&self, rows: Range<usize>, _: &App) -> Vec<LineDecoration> {
        let marks = self.0.borrow();
        let mut lines: Vec<_> = marks
            .iter()
            .filter_map(|mark| {
                let line = mark.line.filter(|line| rows.contains(line))?;
                Some(LineDecoration::new(line).with_background(mark.color?.opacity(0.07)))
            })
            .collect();
        // Two on one line would add up.
        lines.dedup_by_key(|line| line.row());
        lines
    }
}

impl HoverProvider for Messages {
    fn hover(
        &self,
        text: &Rope,
        offset: usize,
        _: &mut Window,
        _: &mut App,
    ) -> Task<anyhow::Result<Option<Hover>>> {
        let marks = self.0.borrow();
        let hover = marks.iter().rfind(|mark| mark.range.contains(&offset)).map(|mark| Hover {
            contents: HoverContents::Scalar(MarkedString::String(mark.message.to_string())),
            range: Some(lsp_types::Range::new(
                text.offset_to_position(mark.range.start),
                text.offset_to_position(mark.range.end),
            )),
        });
        Task::ready(Ok(hover))
    }
}

/// Lines do not depend on each other, so there is nothing to keep but the text, and only the lines
/// on screen are looked at.
#[derive(Default)]
struct Highlighter(Rope);

impl InputHighlighter for Highlighter {
    fn language(&self) -> SharedString {
        "wireguard".into()
    }

    fn update(
        &mut self,
        _: Option<InputEdit>,
        text: &Rope,
        _: bool,
        _: &mut Window,
        _: &mut Context<EditorState>,
    ) {
        self.0 = text.clone();
    }

    fn styles(
        &self,
        range: &Range<usize>,
        resolver: &dyn HighlightStyleResolver,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        let mut runs = Vec::new();
        let mut done = range.start;
        let end = range.end.min(self.0.len());
        for row in self.0.offset_to_point(range.start).row..self.0.lines_len() {
            let line_start = self.0.line_start_offset(row);
            if line_start >= end {
                break;
            }
            let line = self.0.slice_line(row).to_string();
            for (span, token) in tokens(&line) {
                let start = (line_start + span.start).max(done);
                let stop = (line_start + span.end).min(end);
                if start >= stop {
                    continue;
                }
                if done < start {
                    runs.push((done..start, HighlightStyle::default()));
                }
                runs.push((start..stop, resolver.style(style_name(token)).unwrap_or_default()));
                done = stop;
            }
        }
        if done < range.end {
            runs.push((done..range.end, HighlightStyle::default()));
        }
        runs
    }

    fn fold_ranges(&self, _: &Rope) -> Vec<FoldRange> {
        Vec::new()
    }
}

fn style_name(token: Token) -> &'static str {
    match token {
        Token::Section => "title",
        Token::Key => "property",
        Token::Hook => "keyword",
        Token::Equals => "punctuation",
        Token::Value => "string",
        Token::Comment => "comment",
    }
}

struct KeyNames;

impl CompletionProvider for KeyNames {
    fn completions(
        &self,
        text: &Rope,
        offset: usize,
        _: CompletionContext,
        _: &mut Window,
        _: &mut App,
    ) -> Task<anyhow::Result<CompletionResponse>> {
        let (start, names) = completions(&text.to_string(), offset).unwrap_or_default();
        let range = lsp_types::Range::new(text.offset_to_position(start), text.offset_to_position(offset));
        let items = names.into_iter().map(|name| {
            let is_section = name.starts_with('[');
            let new_text = if is_section { format!("{name}\n") } else { format!("{name} = ") };
            CompletionItem {
                label: name.into(),
                kind: Some(if is_section { CompletionItemKind::MODULE } else { CompletionItemKind::FIELD }),
                text_edit: Some(CompletionTextEdit::Edit(TextEdit { range, new_text })),
                ..Default::default()
            }
        });
        Task::ready(Ok(CompletionResponse::Array(items.collect())))
    }

    fn is_completion_trigger(&self, _: usize, new_text: &str, _: &mut App) -> bool {
        new_text.len() == 1 && new_text.starts_with(|c: char| c.is_ascii_alphabetic() || c == '[')
    }
}

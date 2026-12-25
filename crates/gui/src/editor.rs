//! Writing the config of a new or an existing tunnel.
//!
//! This is the only place that holds config texts, and they go away with it.

use crate::{
    actions::*,
    backend::{Backend, Failure},
    config_text::{self, Edit},
    format,
    page::is_low,
    state::Store,
    syntax::{self, Mark, Marks},
    widgets::{Copy, Tone, banner, is_narrow, literal, margin, mono, revive},
};
use gpui_kit::{
    AnyElement, App, AppContext as _, ClickEvent, Context, Div, Entity, EventEmitter, FocusHandle,
    Focusable as _, Hsla, InteractiveElement as _, IntoElement, ParentElement as _, Render, Role,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window,
    base::input::{Position, Rope, RopeExt as _},
    component::{
        ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _,
        button::{Button, ButtonVariants as _},
        h_flex,
        input::{
            Editor as CodeEditor, EditorState, GutterStyle, IndentInline, Input, InputEvent, InputState,
            OutdentInline,
        },
        tooltip::Tooltip,
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    px, transparent_black,
};
use std::{mem, ops::Range, time::Duration};
use wgrs_common::dbus::{Error, SaveRequest, TunnelInfo};
use wgrs_core::{Severity, TunnelName, config};
use zeroize::{Zeroize as _, Zeroizing};

/// Typing pauses this long before the config is checked.
const PAUSE: Duration = Duration::from_millis(150);
/// As many as the parser reports of its own.
const MAX_DECEPTIVE: usize = 128;

pub enum EditorEvent {
    /// The user wants to leave.
    Close,
    Saved {
        name: SharedString,
        /// It is stored, but connecting with it failed.
        failure: Option<Failure>,
    },
}

/// A tunnel as it was read.
pub struct Stored {
    pub name: SharedString,
    etag: String,
    text: Zeroizing<String>,
}

impl Stored {
    pub fn read(name: SharedString, backend: &Backend, cx: &App) -> Task<Result<Self, Failure>> {
        backend.call(cx, async move |manager| {
            // The etag first: if the file changes in between, saving reports a conflict instead of
            // overwriting the change.
            let tunnels = manager.list_tunnels().await?;
            let mut configs = manager.read_configs(&[name.to_string()]).await?;
            let text = configs.pop().map(|named| Zeroizing::new(named.config)).unwrap_or_default();
            let etag = tunnels.into_iter().find(|tunnel| tunnel.name == name).map(|tunnel| tunnel.etag);
            Ok(Self { name, etag: etag.unwrap_or_default(), text })
        })
    }
}

/// What the last check found.
#[derive(Default)]
struct Checked {
    lines: usize,
    problems: Vec<Problem>,
    /// Nothing to fix, only shown in the text.
    remarks: Vec<Problem>,
    errors: usize,
    public_key: Option<SharedString>,
    has_hooks: bool,
    save_config: bool,
}

struct Problem {
    severity: Severity,
    /// There is no value yet, which is nothing that the user did wrong.
    is_missing: bool,
    line: usize,
    span: Range<usize>,
    message: SharedString,
}

impl Problem {
    /// Where somebody who wants to fix it goes on.
    fn place(&self, text: &Rope) -> usize {
        if self.is_missing { text.line_end_offset(self.line) } else { self.span.start }
    }
}

fn check(text: &str) -> Checked {
    let parsed = wgrs_core::parse(text);
    let errors = parsed.error_count();
    let has_no_value = |line: usize| {
        let line = text.lines().nth(line).unwrap_or_default();
        line.split_once('=').is_some_and(|(_, value)| value.trim().is_empty())
    };
    let problems = parsed.diagnostics.into_iter().map(|problem| Problem {
        severity: problem.severity,
        is_missing: problem.severity == Severity::Error && has_no_value(problem.line),
        line: problem.line,
        span: problem.span,
        message: format::sentence(&problem.message.replace('`', "'")).into(),
    });
    let (remarks, mut problems): (Vec<_>, Vec<_>) =
        problems.partition(|problem| problem.severity == Severity::Info);
    let deceptive = config_text::deceptive_commands(text).take(MAX_DECEPTIVE);
    problems.extend(deceptive.map(|(line, span, characters)| Problem {
        severity: Severity::Warning,
        is_missing: false,
        line,
        span,
        message: format!("Special characters can make this command look different: {characters}").into(),
    }));
    problems.sort_by_key(|problem| (problem.line, problem.span.start));
    Checked {
        lines: line_count(text),
        problems,
        remarks,
        errors,
        public_key: parsed.config.interface.private_key.map(|key| key.public_key().to_string().into()),
        has_hooks: !parsed.config.interface.hooks.is_empty(),
        save_config: parsed.config.interface.save_config,
    }
}

/// As the text field counts them.
fn line_count(text: &str) -> usize {
    1 + text.matches('\n').count()
}

enum Message {
    /// With what the user chose when saving.
    Conflict {
        reconnect: bool,
    },
    Failed(Failure),
    /// Nobody knows whether the changes are stored.
    Unclear(Failure),
    Hint(&'static str),
}

struct Working {
    /// Whether the tunnel was active at the start. Saving can rename or reconnect it.
    active: bool,
    label: &'static str,
    _task: Task<()>,
}

pub struct Editor {
    store: Entity<Store>,
    /// `None` for a new tunnel.
    stored: Option<Stored>,
    name: Entity<InputState>,
    text: Entity<EditorState>,
    marks: Marks,
    /// Name and text without changes.
    original: (SharedString, Zeroizing<String>),
    name_error: Option<SharedString>,
    checked: Checked,
    message: Option<Message>,
    checking: Task<()>,
    /// Saving or reloading.
    working: Option<Working>,
    /// An attempt to save ended with [`Message::Unclear`], so a conflict may be with that one.
    unclear: bool,
    _subscriptions: [Subscription; 2],
}

impl EventEmitter<EditorEvent> for Editor {}

impl Editor {
    /// Puts the cursor where work starts: into the config, or for a new tunnel into its name.
    pub fn enter(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.stored.is_some() {
            self.text.update(cx, |text, cx| text.focus(window, cx));
        } else {
            self.name.update(cx, |name, cx| {
                name.focus(window, cx);
                name.select_all(window, cx);
            });
        }
    }

    /// Without `stored`, starts a new tunnel with a fresh key.
    pub fn new(
        stored: Option<Stored>,
        store: Entity<Store>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (name, content, message) = match &stored {
            Some(stored) => (stored.name.clone(), stored.text.clone(), None),
            None => {
                let name = (0..).map(|n| format!("wg{n}")).find(|name| store.read(cx).owner(name).is_none());
                let name = name.unwrap_or_default().into();
                match wgrs_core::SecretKey::generate() {
                    Ok(key) => (name, config::template(&key), None),
                    Err(error) => {
                        let failure = Failure::Other(format!("Could not generate a key: {error}"));
                        (name, Zeroizing::default(), Some(Message::Failed(failure)))
                    }
                }
            }
        };
        let name_input = cx.new(|cx| InputState::new(window, cx).default_value(name.clone()));
        let text = cx.new(|cx| {
            EditorState::new(window, cx)
                .language("wireguard")
                .line_number(true)
                .folding(false)
                .soft_wrap(true)
                .default_value(content.as_str())
        });
        let marks = text.update(cx, syntax::install);
        let original = (name, Zeroizing::new(text.read(cx).text().to_string()));
        let subscriptions = [
            cx.subscribe_in(&name_input, window, |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.message = None;
                    this.check_name(cx);
                }
                // For a new tunnel that is the first value to fill in.
                InputEvent::PressEnter { .. } if this.is_new() && !this.checked.problems.is_empty() => {
                    this.next_problem(window, cx);
                }
                InputEvent::PressEnter { .. } => this.text.update(cx, |text, cx| text.focus(window, cx)),
                _ => {}
            }),
            cx.subscribe_in(&text, window, |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.message = None;
                    // The marks of whole lines would stay behind when those move.
                    let moved = this.text.read(cx).text().lines_len() != this.checked.lines;
                    this.check_text(if moved { Duration::ZERO } else { PAUSE }, window, cx);
                }
            }),
        ];
        let mut this = Self {
            store,
            stored,
            name: name_input,
            text,
            marks,
            original,
            name_error: None,
            checked: Checked::default(),
            message,
            checking: Task::ready(()),
            working: None,
            unclear: false,
            _subscriptions: subscriptions,
        };
        this.check_text(Duration::ZERO, window, cx);
        this
    }

    /// See [`revive`].
    pub fn moved(&self, window: &mut Window, cx: &mut Context<Self>) {
        revive(&self.name, window, cx);
        self.text.update(cx, |text, cx| text.focus(window, cx));
    }

    /// Where to go on typing if the focus is somewhere else.
    pub fn typing_elsewhere(&self, window: &Window, cx: &App) -> Option<FocusHandle> {
        let text = self.text.focus_handle(cx);
        let is_here = text.is_focused(window) || self.name.focus_handle(cx).is_focused(window);
        (!is_here).then_some(text)
    }

    pub fn is_dirty(&self, cx: &App) -> bool {
        self.name.read(cx).value() != self.original.0
            || *self.text.read(cx).text() != *self.original.1.as_str()
    }

    pub fn is_new(&self) -> bool {
        self.stored.is_none()
    }

    /// Whether a call is running. The editor has to stay until it knows the answer.
    pub fn is_working(&self) -> bool {
        self.working.is_some()
    }

    /// The tunnel being edited, unless it is new.
    fn stored_name(&self) -> Option<&SharedString> {
        self.stored.as_ref().map(|stored| &stored.name)
    }

    fn check_name(&mut self, cx: &mut Context<Self>) {
        let name = self.name.read(cx).value();
        let is_own = self.stored_name().is_some_and(|stored| *stored == name);
        let store = self.store.read(cx);
        self.name_error = match TunnelName::new(&name) {
            Err(error) => Some(format::sentence(&error.to_string()).into()),
            Ok(_) if is_own || store.owner(&name).is_none() => None,
            Ok(_) if store.get(&name).is_none() => Some("A hidden tunnel already has this name.".into()),
            Ok(_) => Some("A tunnel with this name already exists.".into()),
        };
        cx.notify();
    }

    fn check_text(&mut self, delay: Duration, window: &mut Window, cx: &mut Context<Self>) {
        self.checking = cx.spawn_in(window, async move |this, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            // The next change replaces this task, so the result always belongs to the current text.
            let Ok(text) = this.read_with(cx, |this, cx| this.text.read(cx).text().clone()) else { return };
            let checked = cx.background_spawn(async move { check(&Zeroizing::new(text.to_string())) }).await;
            let _ = this.update(cx, |this, cx| this.apply_check(checked, cx));
        });
    }

    fn apply_check(&mut self, checked: Checked, cx: &mut Context<Self>) {
        let text = self.text.read(cx).text();
        let marks = checked.remarks.iter().chain(&checked.problems).map(|problem| {
            let range = if problem.span.is_empty() && problem.line < text.lines_len() {
                text.line_start_offset(problem.line)..text.line_end_offset(problem.line)
            } else {
                problem.span.clone()
            };
            let color = match problem.severity {
                Severity::Info => None,
                _ if problem.is_missing => Some(cx.theme().muted_foreground),
                severity => Some(severity_color(severity, cx)),
            };
            let line = (problem.severity != Severity::Info && !problem.is_missing).then_some(problem.line);
            Mark { range, line, message: problem.message.clone(), color }
        });
        self.marks.set(marks.collect(), cx);
        self.checked = checked;
        cx.notify();
    }

    fn jump_to(&mut self, problem: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(problem) = self.checked.problems.get(problem) else { return };
        let place = problem.place(self.text.read(cx).text());
        self.text.update(cx, |state, cx| {
            let position: Position = state.text().offset_to_position(place);
            state.set_cursor_position(position, window, cx);
        });
    }

    fn apply(&mut self, edit: Edit, window: &mut Window, cx: &mut Context<Self>) {
        self.text.update(cx, |state, cx| {
            state.set_selected_range(edit.range, cx);
            state.replace(edit.text.as_str().to_owned(), window, cx);
            let position = state.text().offset_to_position(edit.cursor);
            state.set_cursor_position(position, window, cx);
        });
    }

    /// Changes the text with a new key, if the system has randomness to offer.
    fn with_key<E: std::fmt::Display>(
        &mut self,
        key: Result<wgrs_core::SecretKey, E>,
        edit: impl FnOnce(&str, usize, &wgrs_core::SecretKey) -> Option<Edit>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match key {
            Ok(key) => {
                let state = self.text.read(cx);
                let text = Zeroizing::new(state.text().to_string());
                match edit(&text, state.cursor(), &key) {
                    Some(edit) => self.apply(edit, window, cx),
                    None => self.message = Some(Message::Hint("Add a peer first.")),
                }
            }
            Err(error) => {
                self.message =
                    Some(Message::Failed(Failure::Other(format!("Could not generate a key: {error}"))));
            }
        }
        cx.notify();
    }

    /// The problem at the cursor or, if there is none, the next one after it.
    fn current_problem(&self, cx: &App) -> Option<usize> {
        let state = self.text.read(cx);
        let cursor = state.cursor();
        let line = state.text().offset_to_position(cursor).line as usize;
        let problems = &self.checked.problems;
        let here = problems.iter().rposition(|problem| problem.line == line && problem.span.start <= cursor);
        here.or_else(|| problems.iter().position(|problem| problem.line >= line))
            .or_else(|| (!problems.is_empty()).then_some(0))
    }

    fn next_problem(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(current) = self.current_problem(cx) else { return };
        let state = self.text.read(cx);
        let is_there = self.checked.problems[current].place(state.text()) == state.cursor()
            && state.focus_handle(cx).is_focused(window);
        let next = if is_there { (current + 1) % self.checked.problems.len() } else { current };
        self.jump_to(next, window, cx);
    }

    fn work(&mut self, label: &'static str, task: Task<()>, cx: &mut Context<Self>) {
        self.working = Some(Working { active: self.is_active(cx), label, _task: task });
        cx.notify();
    }

    fn is_active(&self, cx: &App) -> bool {
        if let Some(working) = &self.working {
            return working.active;
        }
        let store = self.store.read(cx);
        self.stored_name().and_then(|name| store.get(name)).is_some_and(|tunnel| tunnel.info.active)
    }

    /// Why this can only be saved together with a reconnect.
    fn must_reconnect(&self, cx: &App) -> Option<&'static str> {
        if !self.is_active(cx) {
            None
        } else if self.stored_name().is_some_and(|stored| *stored != self.name.read(cx).value()) {
            Some("A new name needs a reconnect.")
        } else if self.checked.save_config {
            Some("With SaveConfig, only a reconnect keeps changes.")
        } else {
            None
        }
    }

    /// With `overwrite`, replaces what another program stored in the meantime.
    pub fn save(&mut self, reconnect: bool, overwrite: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_working() {
            return;
        }
        self.check_name(cx);
        if self.name_error.is_some() {
            self.name.update(cx, |name, cx| name.focus(window, cx));
            return;
        }
        if !reconnect && self.must_reconnect(cx).is_some() {
            self.message = Some(Message::Hint("This needs “Save and reconnect”."));
            cx.notify();
            return;
        }
        self.message = None;
        let text = self.text.read(cx).text().clone();
        // The last check may be older than the last keystroke. This comes before anything makes the text
        // read-only, because then the toolkit forgets what can be undone.
        let checked = check(&Zeroizing::new(text.to_string()));
        if checked.errors > 0 {
            self.apply_check(checked, cx);
            let first = self.checked.problems.iter().position(|p| p.severity == Severity::Error);
            self.jump_to(first.unwrap_or(0), window, cx);
            return;
        }
        let original = self.original.1.clone();
        let name = self.name.read(cx).value();
        let (replaces, etag) = match &self.stored {
            Some(stored) => (stored.name.to_string(), stored.etag.clone()),
            None => Default::default(),
        };
        let in_use = etag.clone();
        let backend = self.store.update(cx, |store, _| {
            store.renaming = Some((replaces.clone().into(), name.clone()));
            store.backend.clone()
        });
        let task = cx.spawn_in(window, async move |this, cx| {
            let (mut config, has_effect) = cx
                .background_spawn(async move {
                    let text = Zeroizing::new(text.to_string());
                    let has_effect = wgrs_core::parse(&text).config != wgrs_core::parse(&original).config;
                    (config::normalize(&text), has_effect)
                })
                .await;
            let config = mem::take(&mut *config);
            let request = SaveRequest { name: name.to_string(), config, replaces, etag, reconnect };
            let Ok(call) = this.update(cx, |_, cx| save(request, overwrite, &backend, cx)) else { return };
            let result = call.await;
            let _ = this.update(cx, |this, cx| {
                this.stop_working(cx);
                match result {
                    Ok(Saved::Yes { failure, tunnels }) => {
                        this.store.update(cx, |store, cx| {
                            match tunnels {
                                Some(tunnels) => store.replace(tunnels, cx),
                                None => store.refresh(cx),
                            }
                            if reconnect && failure.is_none() {
                                store.reconnected(&name, cx);
                            } else if has_effect {
                                store.stored_for_later(&name, in_use, cx);
                            }
                        });
                        cx.emit(EditorEvent::Saved { name, failure });
                    }
                    Ok(Saved::Unclear(failure)) => {
                        this.unclear = true;
                        this.message = Some(Message::Unclear(failure));
                        this.store.update(cx, |store, cx| store.refresh(cx));
                    }
                    Err(Failure::Conflict) => this.message = Some(Message::Conflict { reconnect }),
                    Err(Failure::Exists) => this.name_error = Some(Failure::Exists.message().into()),
                    Err(failure) => this.message = Some(Message::Failed(failure)),
                }
                cx.notify();
            });
        });
        self.work(if reconnect { "Reconnecting…" } else { "Saving…" }, task, cx);
    }

    fn stop_working(&mut self, cx: &mut Context<Self>) {
        self.working = None;
        self.store.update(cx, |store, _| store.renaming = None);
        cx.notify();
    }

    /// After a conflict: gives up the changes and takes the version that is stored now.
    fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.stored_name().cloned() else { return };
        let read = Stored::read(name, &self.store.read(cx).backend, cx);
        let task = cx.spawn_in(window, async move |this, cx| {
            let result = read.await;
            let _ = this.update(cx, |this, cx| this.stop_working(cx));
            let _ = this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(stored) => {
                        this.text.update(cx, |state, cx| state.set_value(stored.text.as_str(), window, cx));
                        this.name.update(cx, |state, cx| state.set_value(stored.name.clone(), window, cx));
                        let text = Zeroizing::new(this.text.read(cx).text().to_string());
                        this.original = (stored.name.clone(), text);
                        this.stored = Some(stored);
                        this.message = None;
                        this.unclear = false;
                        this.name_error = None;
                        this.check_text(Duration::ZERO, window, cx);
                    }
                    Err(failure) => this.message = Some(Message::Failed(failure)),
                }
                cx.notify();
            });
        });
        self.work("Reloading…", task, cx);
    }

    /// The name and the buttons are where they are in the details, so that nothing jumps.
    fn header(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let narrow = is_narrow(window);
        let working = self.working.as_ref().map(|working| working.label);
        let invalid = self.checked.errors > 0 || self.name_error.is_some();
        let active = self.is_active(cx);
        let must_reconnect = self.must_reconnect(cx).is_some();
        let save = |id: &'static str, label: &'static str, reconnect: bool| {
            Button::new(id).label(label).disabled(working.is_some() || invalid).on_click(
                cx.listener(move |this, _: &ClickEvent, window, cx| this.save(reconnect, false, window, cx)),
            )
        };
        let main = match active {
            true => save("save-reconnect", working.unwrap_or("Save and reconnect"), true),
            false => save("save", working.unwrap_or("Save"), false).tooltip_with_action("Save", &Save, None),
        };
        let later = (active && !must_reconnect && working.is_none()).then(|| {
            save("save", "Save", false).tooltip_with_action(
                "Takes effect with the next connection",
                &Save,
                None,
            )
        });
        let back = || {
            Button::new("back")
                .ghost()
                .tooltip_with_action("Back", &Back, None)
                .on_click(cx.listener(|_, _, _, cx| cx.emit(EditorEvent::Close)))
        };
        // As high as the buttons, and as the line below the name in the details.
        let below = div().h_5().text_sm().line_height(px(20.));
        let below = match (&self.name_error, &self.checked.public_key) {
            (Some(error), _) => below.h_auto().text_color(cx.theme().danger).child(error.clone()),
            (None, Some(key)) => below
                .flex()
                .gap_3()
                .child(div().flex_none().text_color(cx.theme().muted_foreground).child("Public key"))
                .child(div().min_w_0().child(Copy::new(
                    "public-key",
                    key.clone(),
                    mono(key.clone(), cx).truncate(),
                ))),
            (None, None) => below.text_color(cx.theme().muted_foreground).child("No valid private key"),
        };
        h_flex()
            .flex_none()
            .flex_wrap()
            .items_start()
            .gap_x_4()
            .gap_y_3()
            .px(margin(window))
            .pt_3()
            .pb_4()
            .when(narrow, |header| {
                header.gap_x_2().gap_y_2().pb_3().child(back().ml(px(-8.)).icon(IconName::ArrowLeft))
            })
            .child(
                v_flex()
                    .flex_1()
                    .min_w(px(140.))
                    .gap_1()
                    .child(self.name_input(window, cx))
                    .when(!is_low(window) || self.name_error.is_some(), |title| title.child(below)),
            )
            .child(
                h_flex()
                    .flex_none()
                    .gap_2()
                    .when(!narrow, |actions| actions.child(back().label("Cancel")))
                    .children(later)
                    .child(main.primary()),
            )
    }

    /// Looks like the title that it is, and like something that can be changed.
    fn name_input(&self, window: &Window, cx: &App) -> Div {
        let theme = cx.theme();
        let hover = theme.accent;
        let border = match &self.name_error {
            Some(_) => theme.danger,
            None if self.name.focus_handle(cx).is_focused(window) => theme.ring,
            None => transparent_black(),
        };
        div()
            .max_w(px(320.))
            // The text is where the title is in the details.
            .ml(px(-9.))
            .rounded(theme.radius)
            .border_1()
            .border_color(border)
            .bg(theme.muted)
            .hover(move |name| name.bg(hover))
            .child(
                Input::new(&self.name)
                    .appearance(false)
                    .disabled(self.working.is_some())
                    .aria_label("Name")
                    .h(px(30.))
                    .px_2()
                    .text_xl()
                    .font_semibold(),
            )
    }

    fn tools(&self, cx: &mut Context<Self>) -> Div {
        let tool = |id: &'static str, label: &'static str, tooltip: &'static str| {
            Button::new(id).ghost().small().label(label).tooltip(tooltip).disabled(self.working.is_some())
        };
        h_flex()
            .flex_none()
            .child(tool("add-peer", "Add peer", "Adds a section at the end").icon(IconName::Plus).on_click(
                cx.listener(|this, _, window, cx| {
                    let text = Zeroizing::new(this.text.read(cx).text().to_string());
                    this.apply(config_text::add_peer(&text), window, cx);
                }),
            ))
            .child(
                tool(
                    "add-preshared",
                    "Preshared key",
                    "Generates one for the peer at the cursor. The peer needs the same key.",
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.with_key(
                        wgrs_core::SecretKey::generate_preshared(),
                        config_text::set_preshared_key,
                        window,
                        cx,
                    );
                })),
            )
            .child(
                tool("new-key", "New keys", "Replaces the private key. The peers need the new public key.")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.with_key(
                            wgrs_core::SecretKey::generate(),
                            |text, _, key| Some(config_text::set_private_key(text, key)),
                            window,
                            cx,
                        );
                    })),
            )
    }

    fn message(&self, cx: &mut Context<Self>) -> Option<Div> {
        Some(match self.message.as_ref()? {
            Message::Hint(text) => banner(Tone::Neutral, *text, None, cx),
            Message::Failed(failure @ Failure::NotAuthorized(_)) => {
                banner(Tone::Neutral, failure.message(), None, cx)
            }
            Message::Failed(failure) => banner(Tone::Error, failure.message(), None, cx),
            Message::Unclear(failure) => {
                let text = format!("{} It is not known whether your changes were saved.", failure.message());
                banner(Tone::Error, text, None, cx)
            }
            &Message::Conflict { reconnect } => {
                let actions = h_flex()
                    .gap_2()
                    .child(
                        Button::new("reload")
                            .small()
                            .label("Reload")
                            .tooltip("Discard your changes")
                            .on_click(cx.listener(|this, _, window, cx| this.reload(window, cx))),
                    )
                    .child(
                        Button::new("overwrite")
                            .small()
                            .label("Overwrite")
                            .tooltip("Replace what is stored with your version")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.save(reconnect, true, window, cx);
                            })),
                    );
                let text = if self.unclear {
                    "This tunnel is not the one you opened any more. Maybe your last attempt was saved, or \
                     another program changed it."
                } else {
                    "Another program changed this tunnel while you were editing it."
                };
                banner(Tone::Warning, text, Some(actions.into_any_element()), cx)
            }
        })
    }

    /// The one line that says what there is to fix or to know before saving.
    fn status(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme();
        let line = || h_flex().min_w_0().items_start().gap_2().text_sm().line_height(px(20.));
        let note = |icon: IconName, color, text: &'static str| {
            line()
                .py(px(2.))
                .child(Icon::new(icon).size_4().mt(px(2.)).flex_none().text_color(color))
                .child(div().min_w_0().text_color(theme.sidebar_foreground).child(text))
                .into_any_element()
        };
        let must_reconnect = self.must_reconnect(cx);
        // What prevents saving comes first, and what is only odd comes last.
        if let Some(reason) = must_reconnect.filter(|_| self.checked.errors == 0) {
            return Some(note(IconName::Info, theme.muted_foreground, reason));
        }
        if let Some(current) = self.current_problem(cx) {
            let count = self.checked.problems.len();
            let problem = &self.checked.problems[current];
            let (icon, color) = match problem.severity {
                _ if problem.is_missing => (IconName::Info, theme.muted_foreground),
                Severity::Error => (IconName::CircleAlert, theme.danger),
                _ => (IconName::TriangleAlert, theme.warning),
            };
            let place = match count {
                1 => format!("Line {}", problem.line + 1),
                _ => format!("Line {}, {} of {count}", problem.line + 1, current + 1),
            };
            let (hover, ring) = (theme.accent, theme.ring);
            return Some(
                line()
                    .id("problem")
                    .role(Role::Button)
                    .aria_label(format!("{place}: {}", problem.message))
                    .tab_index(0)
                    .ml(px(-7.))
                    .px(px(6.))
                    .py(px(3.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(transparent_black())
                    .cursor_pointer()
                    .hover(move |line| line.bg(hover))
                    .focus_visible(move |line| line.border_color(ring))
                    .tooltip(move |window, cx| {
                        let text = if count == 1 { "Go there" } else { "Go to the next one" };
                        Tooltip::new(text).action(&NextProblem, None).build(window, cx)
                    })
                    .child(Icon::new(icon).size_4().mt(px(2.)).flex_none().text_color(color))
                    .child(
                        h_flex()
                            .min_w_0()
                            .flex_wrap()
                            .gap_x_3()
                            .child(div().min_w_0().child(problem.message.clone()))
                            .child(div().flex_none().text_color(theme.muted_foreground).child(place)),
                    )
                    .on_click(cx.listener(|this, _, window, cx| this.next_problem(window, cx)))
                    .into_any_element(),
            );
        }
        if self.checked.has_hooks {
            let text = "The commands run as root. Changing them takes an administrator password.";
            return Some(note(IconName::TriangleAlert, theme.warning, text));
        }
        let text = "“Save” takes effect with the next connection.";
        (self.is_active(cx) && self.is_dirty(cx)).then(|| note(IconName::Info, theme.muted_foreground, text))
    }

    /// Below the text: what there is to say about it, and what helps to write it.
    fn bar(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let status = self.status(cx);
        h_flex()
            .flex_none()
            .flex_wrap()
            .gap_x_4()
            .gap_y_1()
            // In one line with the bar below the list, unless there is much to say.
            .min_h(px(44.))
            .px(margin(window))
            .py(px(6.))
            .border_t_1()
            .border_color(cx.theme().border)
            // Around the content, so that what can be clicked ends with it.
            .children(status.map(|status| h_flex().flex_1().min_w(px(240.)).child(status)))
            .child(match is_narrow(window) {
                true => self.tools(cx).ml(px(-8.)),
                false => self.tools(cx).ml_auto().mr(px(-8.)),
            })
    }
}

fn severity_color(severity: Severity, cx: &App) -> Hsla {
    match severity {
        Severity::Error => cx.theme().danger,
        Severity::Warning => cx.theme().warning,
        Severity::Info => cx.theme().info,
    }
}

enum Saved {
    Yes {
        /// It is stored, but connecting with it failed.
        failure: Option<Failure>,
        /// All tunnels afterwards, so that the window can go from the editor straight to the result.
        tunnels: Option<Vec<TunnelInfo>>,
    },
    /// Saving failed, and what is stored now is not known either.
    Unclear(Failure),
}

fn save(
    mut request: SaveRequest,
    overwrite: bool,
    backend: &Backend,
    cx: &App,
) -> Task<Result<Saved, Failure>> {
    let call = backend.call(cx, async move |manager| {
        if overwrite {
            let tunnels = manager.list_tunnels().await?;
            let stored = tunnels.into_iter().find(|tunnel| tunnel.name == request.replaces);
            // If it was deleted, this creates it again.
            (request.replaces, request.etag) =
                stored.map(|tunnel| (tunnel.name, tunnel.etag)).unwrap_or_default();
        }
        let result = manager.save_tunnel(&request).await;
        request.config.zeroize();
        let tunnels = manager.list_tunnels().await.ok();
        let failure = match result {
            Ok(_) => return Ok(Ok(Saved::Yes { failure: None, tunnels })),
            // Deleted in the meantime. Overwriting creates it again.
            Err(Error::NotFound(_)) => Failure::Conflict,
            Err(error) => error.into(),
        };
        if !matches!(failure, Failure::Other(_) | Failure::Unreachable(_)) {
            return Ok(Err(failure));
        }
        // Either storing failed or what comes after it, or there was no answer.
        let Some(tunnels) = tunnels else { return Ok(Ok(Saved::Unclear(failure))) };
        let renamed = request.name != request.replaces;
        let is_stored = tunnels
            .iter()
            .any(|tunnel| tunnel.name == request.name && (renamed || tunnel.etag != request.etag));
        Ok(if is_stored {
            Ok(Saved::Yes { failure: request.reconnect.then_some(failure), tunnels: Some(tunnels) })
        } else {
            Err(failure)
        })
    });
    cx.background_spawn(async move { call.await.flatten() })
}

impl Render for Editor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let message =
            self.message(cx).map(|message| div().flex_none().px(margin(window)).pb_4().child(message));
        v_flex()
            .size_full()
            .key_context("Editing")
            .on_action(cx.listener(|this, _: &NextProblem, window, cx| this.next_problem(window, cx)))
            .child(self.header(window, cx))
            .children(message)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .font_features(literal())
                    // Indenting means nothing in a config, and the keyboard could not leave it.
                    .capture_action(|_: &IndentInline, window, cx| {
                        cx.stop_propagation();
                        window.focus_next(cx);
                    })
                    .capture_action(|_: &OutdentInline, window, cx| {
                        cx.stop_propagation();
                        window.focus_prev(cx);
                    })
                    .child(
                        CodeEditor::new(&self.text)
                            .bordered(false)
                            .rounded_none()
                            .gutter_style(GutterStyle::default().with_gap(px(16.)))
                            .h_full()
                            .readonly(self.working.is_some())
                            .aria_label("Config"),
                    ),
            )
            .child(self.bar(window, cx))
    }
}

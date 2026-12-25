//! Writing the config of a new or an existing tunnel.
//!
//! This is the only place that holds config texts, and they go away with it.

use crate::{
    actions::*,
    backend::{Backend, Failure},
    config_text::{self, Edit},
    format,
    state::Store,
    syntax::{self, Mark, Marks},
    widgets::{Tone, banner, is_narrow, literal, revive},
};
use gpui_kit::{
    AnyElement, App, AppContext as _, ClickEvent, Context, Div, Entity, EventEmitter, Hsla,
    InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window,
    base::input::{Position, RopeExt as _},
    component::{
        ActiveTheme as _, Disableable as _, IconName, Sizable as _, StyledExt as _, WindowExt as _,
        button::{Button, ButtonVariants as _},
        clipboard::Clipboard,
        h_flex,
        input::{Editor as CodeEditor, EditorState, Input, InputEvent, InputState},
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    px,
};
use std::{mem, ops::Range, time::Duration};
use wgrs_common::dbus::{Error, SaveRequest, TunnelInfo};
use wgrs_core::{Severity, TunnelName, config};
use zeroize::{Zeroize as _, Zeroizing};

/// Typing pauses this long before the config is checked.
const PAUSE: Duration = Duration::from_millis(150);
/// Whoever has more problems than this has to fix some first.
const PROBLEMS_SHOWN: usize = 50;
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
    line: usize,
    span: Range<usize>,
    message: SharedString,
}

fn check(text: &str) -> Checked {
    let parsed = wgrs_core::parse(text);
    let errors = parsed.error_count();
    let problems = parsed.diagnostics.into_iter().map(|problem| Problem {
        severity: problem.severity,
        line: problem.line,
        span: problem.span,
        message: problem.message.replace('`', "'").into(),
    });
    let (remarks, mut problems): (Vec<_>, Vec<_>) =
        problems.partition(|problem| problem.severity == Severity::Info);
    let deceptive = config_text::deceptive_commands(text).take(MAX_DECEPTIVE);
    problems.extend(deceptive.map(|(line, span, characters)| Problem {
        severity: Severity::Warning,
        line,
        span,
        message: format!("special characters can make this command look different: {characters}").into(),
    }));
    problems.sort_by_key(|problem| problem.line);
    Checked {
        problems,
        remarks,
        errors,
        public_key: parsed.config.interface.private_key.map(|key| key.public_key().to_string().into()),
        has_hooks: !parsed.config.interface.hooks.is_empty(),
        save_config: parsed.config.interface.save_config,
    }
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
                InputEvent::PressEnter { .. } => this.text.update(cx, |text, cx| text.focus(window, cx)),
                _ => {}
            }),
            cx.subscribe_in(&text, window, |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.message = None;
                    this.check_text(PAUSE, window, cx);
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

    pub fn is_dirty(&self, cx: &App) -> bool {
        self.name.read(cx).value() != self.original.0
            || *self.text.read(cx).text() != *self.original.1.as_str()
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
            Mark { range, message: problem.message.clone(), color: severity_color(problem.severity, cx) }
        });
        self.marks.set(marks.collect(), cx);
        self.checked = checked;
        cx.notify();
    }

    fn jump_to(&mut self, problem: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(problem) = self.checked.problems.get(problem) else { return };
        let start = problem.span.start;
        self.text.update(cx, |state, cx| {
            let position: Position = state.text().offset_to_position(start);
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

    fn work(&mut self, task: Task<()>, cx: &mut Context<Self>) {
        self.working = Some(Working { active: self.is_active(cx), _task: task });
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
            Some("A connected tunnel has to reconnect to get a new name. Use “Save and reconnect”.")
        } else if self.checked.save_config {
            Some("SaveConfig would undo your changes at the next disconnect. Use “Save and reconnect”.")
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
        if !reconnect && let Some(reason) = self.must_reconnect(cx) {
            self.message = Some(Message::Hint(reason));
            cx.notify();
            return;
        }
        self.message = None;
        let text = self.text.read(cx).text().clone();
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
            // The last check may be older than the last keystroke.
            let (checked, mut config, has_effect) = cx
                .background_spawn(async move {
                    let text = Zeroizing::new(text.to_string());
                    let has_effect = wgrs_core::parse(&text).config != wgrs_core::parse(&original).config;
                    (check(&text), config::normalize(&text), has_effect)
                })
                .await;
            if checked.errors > 0 {
                let _ = this.update(cx, |this, cx| {
                    this.stop_working(cx);
                    this.apply_check(checked, cx);
                });
                let _ = this.update_in(cx, |this, window, cx| {
                    if window.has_active_dialog(cx) {
                        return;
                    }
                    let first = this.checked.problems.iter().position(|p| p.severity == Severity::Error);
                    this.jump_to(first.unwrap_or(0), window, cx);
                });
                return;
            }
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
        self.work(task, cx);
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
        self.work(task, cx);
    }

    fn header(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let working = self.working.is_some();
        let invalid = self.checked.errors > 0 || self.name_error.is_some();
        let active = self.is_active(cx);
        let must_reconnect = self.must_reconnect(cx);
        let save = |id: &'static str, label: &'static str, reconnect: bool| {
            Button::new(id).label(label).disabled(working || invalid).on_click(
                cx.listener(move |this, _: &ClickEvent, window, cx| this.save(reconnect, false, window, cx)),
            )
        };
        let title = match self.stored_name() {
            Some(name) => format!("Edit {name}"),
            None => "New tunnel".into(),
        };
        h_flex()
            .flex_none()
            .flex_wrap()
            .gap_2()
            .px_3()
            .py_3()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                Button::new("back")
                    .ghost()
                    .icon(IconName::ArrowLeft)
                    .tooltip_with_action("Back", &Back, None)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(EditorEvent::Close))),
            )
            .child(div().flex_1().min_w(px(120.)).truncate().font_semibold().child(title))
            .child(
                h_flex()
                    .flex_none()
                    .gap_2()
                    .when(working, |actions| {
                        actions
                            .child(div().text_sm().text_color(cx.theme().muted_foreground).child("Working…"))
                    })
                    .map(|actions| {
                        if active {
                            actions
                                .child(
                                    save("save", "Save", false)
                                        .disabled(working || invalid || must_reconnect.is_some())
                                        .tooltip_with_action(
                                            must_reconnect.unwrap_or("Takes effect with the next connection"),
                                            &Save,
                                            None,
                                        ),
                                )
                                .child(save("save-reconnect", "Save and reconnect", true).primary())
                        } else {
                            actions.child(
                                save("save", "Save", false)
                                    .primary()
                                    .tooltip_with_action("Save", &Save, None),
                            )
                        }
                    }),
            )
            .when(is_narrow(window), |header| header.gap_y_3())
    }

    fn fields(&self, cx: &mut Context<Self>) -> Div {
        let label = |text: &'static str| {
            div().flex_none().w(px(80.)).text_sm().text_color(cx.theme().muted_foreground).child(text)
        };
        let public_key = match &self.checked.public_key {
            Some(key) => h_flex()
                .min_w_0()
                .gap_1()
                .child(
                    div()
                        .truncate()
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_size(cx.theme().mono_font_size)
                        .child(key.clone()),
                )
                .child(Clipboard::new("public-key").value(key.clone()).tooltip("Copy")),
            None => div().text_sm().text_color(cx.theme().muted_foreground).child("No valid private key"),
        };
        v_flex()
            .flex_none()
            .gap_2()
            .child(
                h_flex().gap_3().child(label("Name")).child(
                    div().flex_1().max_w(px(280.)).child(
                        Input::new(&self.name)
                            .disabled(self.working.is_some())
                            .aria_label("Name")
                            .when(self.name_error.is_some(), |input| input.border_color(cx.theme().danger)),
                    ),
                ),
            )
            .children(self.name_error.clone().map(|error| {
                h_flex()
                    .gap_3()
                    .child(label(""))
                    .child(div().flex_1().text_sm().text_color(cx.theme().danger).child(error))
            }))
            .child(h_flex().gap_3().h(px(28.)).child(label("Public key")).child(public_key.flex_1()))
    }

    fn helpers(&self, cx: &mut Context<Self>) -> Div {
        let working = self.working.is_some();
        h_flex()
            .flex_none()
            .flex_wrap()
            .gap_2()
            .child(
                Button::new("add-peer")
                    .outline()
                    .disabled(working)
                    .small()
                    .label("Add peer")
                    .icon(IconName::Plus)
                    .on_click(cx.listener(|this, _, window, cx| {
                        let text = Zeroizing::new(this.text.read(cx).text().to_string());
                        this.apply(config_text::add_peer(&text), window, cx);
                    })),
            )
            .child(
                Button::new("add-preshared")
                    .outline()
                    .disabled(working)
                    .small()
                    .label("Add preshared key")
                    .tooltip("Generates a key for the peer at the cursor. The peer needs the same key.")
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
                Button::new("new-key")
                    .outline()
                    .disabled(working)
                    .small()
                    .label("New key pair")
                    .tooltip("Replaces the private key. The peers need the new public key.")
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
                            .outline()
                            .small()
                            .label("Reload")
                            .tooltip("Discard your changes")
                            .on_click(cx.listener(|this, _, window, cx| this.reload(window, cx))),
                    )
                    .child(
                        Button::new("overwrite")
                            .outline()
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

    fn problems(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let count = self.checked.problems.len();
        let shown = &self.checked.problems[..count.min(PROBLEMS_SHOWN)];
        let last_line = shown.iter().map(|problem| problem.line + 1).max()?;
        // “Line ” and the digits.
        let line_width = px(32. + 9. * last_line.to_string().len() as f32);
        let rows = (0..shown.len()).map(|index| self.problem(index, line_width, cx)).collect::<Vec<_>>();
        let more = (count > PROBLEMS_SHOWN).then(|| {
            let text = format!("and {} more", count - PROBLEMS_SHOWN);
            div().px_2().text_sm().text_color(cx.theme().muted_foreground).child(text)
        });
        let list = div().id("problems").max_h(px(132.)).overflow_y_scroll().children(rows).children(more);
        // Only the first ones are visible without scrolling.
        let title = (count > 1).then(|| {
            div().px_2().text_sm().text_color(cx.theme().muted_foreground).child(format!("{count} problems"))
        });
        Some(v_flex().flex_none().gap_1().children(title).child(list).into_any_element())
    }

    fn problem(&self, index: usize, line_width: Pixels, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let problem = &self.checked.problems[index];
        h_flex()
            .id(index)
            .w_full()
            .items_start()
            .px_2()
            .py(px(3.))
            .gap_2()
            .rounded(theme.radius)
            .text_sm()
            .line_height(px(20.))
            .cursor_pointer()
            .hover(|row| row.bg(theme.list_hover))
            .child(
                div()
                    .flex_none()
                    .mt(px(7.))
                    .size(px(6.))
                    .rounded_full()
                    .bg(severity_color(problem.severity, cx)),
            )
            .child(
                div()
                    .flex_none()
                    .w(line_width)
                    .whitespace_nowrap()
                    .text_color(theme.muted_foreground)
                    .child(format!("Line {}", problem.line + 1)),
            )
            .child(div().flex_1().min_w_0().child(problem.message.clone()))
            .on_click(cx.listener(move |this, _, window, cx| this.jump_to(index, window, cx)))
            .into_any_element()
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
        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .key_context("Editing")
            .child(self.header(window, cx))
            .child(
                v_flex()
                    .id("content")
                    .flex_1()
                    .min_h_0()
                    // In a small window not everything fits.
                    .overflow_y_scroll()
                    .gap_3()
                    .p_4()
                    .children(self.message(cx))
                    .child(self.fields(cx))
                    .child(self.helpers(cx))
                    .child(
                        div().flex_1().min_h(px(120.)).font_features(literal()).child(
                            CodeEditor::new(&self.text)
                                .h_full()
                                .readonly(self.working.is_some())
                                .aria_label("Config"),
                        ),
                    )
                    .children(self.problems(cx))
                    .when(self.checked.has_hooks, |pane| {
                        pane.child(banner(
                            Tone::Warning,
                            "PreUp, PostUp, PreDown and PostDown commands run as root. \
                             Saving new or changed ones asks for an administrator password.",
                            None,
                            cx,
                        ))
                    }),
            )
    }
}

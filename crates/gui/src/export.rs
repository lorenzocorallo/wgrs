//! Saving tunnels to a file, encrypted unless the user decides otherwise.

use crate::{
    backend::Failure,
    format,
    import::count,
    page::{self, NO_DIALOG, PageEvent, column, footer, page},
    state::{Store, Tunnel},
    widgets::{Tone, banner},
};
use gpui_kit::{
    AppContext as _, Context, Div, Entity, EventEmitter, FocusHandle, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, Styled as _, Subscription, Window,
    component::{
        ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _,
        button::{Button, ButtonVariants as _},
        checkbox::Checkbox,
        input::{Input, InputEvent, InputState},
        scroll::ScrollableElement as _,
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    px,
};
use std::{env, mem, path::PathBuf, rc::Rc};
use wgrs_backup::Entry;
use wgrs_common::dbus::TunnelInfo;
use wgrs_core::TunnelName;
use zeroize::Zeroizing;

enum Stage {
    Asking,
    InDialog,
    /// The user types a path, because there is no file dialog or because they like it better.
    Typing,
    Reading,
    Writing,
    Saved(PathBuf),
}

pub struct Exporter {
    store: Entity<Store>,
    /// Save every tunnel there is, and not only `names`.
    everything: bool,
    names: Vec<SharedString>,
    /// The files that the service cannot read. A backup of everything does without them.
    left_out: Vec<SharedString>,
    /// Those of `names` that an import will refuse.
    with_problem: Vec<SharedString>,
    title: SharedString,
    stage: Stage,
    passphrase: Entity<InputState>,
    repeated: Entity<InputState>,
    path: Entity<InputState>,
    /// The user wants a file without a passphrase.
    open: bool,
    no_dialog: bool,
    /// The dialog closed without a path. Either the user cancelled it or it could not open, which
    /// looks the same.
    no_path: bool,
    error: Option<SharedString>,
    /// The user wanted to quit while the file was being written.
    quit: bool,
    confirm: FocusHandle,
    _subscriptions: [Subscription; 3],
}

impl EventEmitter<PageEvent> for Exporter {}

impl Exporter {
    /// Exports `names`, or everything.
    pub fn new(
        names: Option<Vec<SharedString>>,
        store: Entity<Store>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let everything = names.is_none();
        let (names, left_out, title) = match names {
            Some(names) => {
                let title = format!("Export {}", count(&names));
                (names, Vec::new(), title)
            }
            None => all(store.read(cx)),
        };
        let with_problem = with_problem(&names, store.read(cx));
        let field = |placeholder: &'static str, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder).masked(true))
        };
        let passphrase = field("Passphrase", window, cx);
        let repeated = field("Repeat the passphrase", window, cx);
        let path = cx.new(|cx| InputState::new(window, cx));
        let on_input = |input: &Entity<InputState>, window: &mut Window, cx: &mut Context<Self>| {
            cx.subscribe_in(input, window, |this, input, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.error = None;
                    cx.notify();
                }
                InputEvent::PressEnter { .. } if *input == this.passphrase => {
                    this.repeated.update(cx, |input, cx| input.focus(window, cx));
                }
                InputEvent::PressEnter { .. } => this.go_on(window, cx),
                _ => {}
            })
        };
        let subscriptions = [&passphrase, &repeated, &path].map(|input| on_input(input, window, cx));
        Self {
            store,
            everything,
            names,
            left_out,
            with_problem,
            title: title.into(),
            stage: Stage::Asking,
            passphrase,
            repeated,
            path,
            open: false,
            no_dialog: false,
            no_path: false,
            error: None,
            quit: false,
            confirm: cx.focus_handle().tab_stop(true),
            _subscriptions: subscriptions,
        }
    }

    pub fn inputs(&self) -> [Entity<InputState>; 3] {
        [self.passphrase.clone(), self.repeated.clone(), self.path.clone()]
    }

    pub fn enter(&self, window: &mut Window, cx: &mut Context<Self>) {
        let input = match self.stage {
            Stage::Asking if !self.open => &self.passphrase,
            Stage::Typing => &self.path,
            _ => return self.confirm.focus(window, cx),
        };
        input.update(cx, |input, cx| input.focus(window, cx));
    }

    pub fn is_writing(&self) -> bool {
        matches!(self.stage, Stage::Writing)
    }

    pub fn is_busy(&self) -> bool {
        matches!(self.stage, Stage::InDialog | Stage::Reading | Stage::Writing)
    }

    /// Quits once the file is complete. Ending the process earlier would leave a part of it behind.
    pub fn quit_when_written(&mut self) {
        self.quit = true;
    }

    fn go_on(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.stage {
            Stage::Asking => self.choose(window, cx),
            Stage::Typing => {
                let path = self.path.read(cx).value();
                if !path.trim().is_empty() {
                    self.export(page::typed_path(&path), true, window, cx);
                }
            }
            Stage::Saved(_) => cx.emit(PageEvent::Close),
            _ => {}
        }
    }

    fn choose(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let passphrase = self.passphrase.read(cx).value();
        if !self.open {
            let error = if passphrase.is_empty() {
                Some("Enter a passphrase, or choose to save without one.")
            } else if passphrase != self.repeated.read(cx).value() {
                Some("The passphrases are not the same.")
            } else {
                None
            };
            if let Some(error) = error {
                self.error = Some(error.into());
                let input = if passphrase.is_empty() { &self.passphrase } else { &self.repeated };
                input.update(cx, |input, cx| input.focus(window, cx));
                cx.notify();
                return;
            }
        }
        let date = jiff::ZonedDateTime::now().strftime("%Y-%m-%d");
        let what = match &self.names[..] {
            [only] => only.as_str(),
            _ => "wgrs",
        };
        let file = format!("{what}-{date}.zip{}", if self.open { "" } else { ".age" });
        let home = env::home_dir().unwrap_or_default();
        let answer = cx.prompt_for_new_path(&home, Some(&file));
        self.path.update(cx, |path, cx| path.set_value(format!("~/{file}"), window, cx));
        self.stage = Stage::InDialog;
        self.no_path = false;
        cx.emit(PageEvent::Focus);
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await;
            this.update_in(cx, |this, window, cx| {
                if !matches!(this.stage, Stage::InDialog) {
                    return;
                }
                match answer {
                    Ok(Ok(Some(path))) => this.export(path, false, window, cx),
                    Ok(Ok(None)) => {
                        this.stage = Stage::Asking;
                        this.no_path = true;
                    }
                    Ok(Err(_)) | Err(_) => {
                        this.stage = Stage::Typing;
                        this.no_dialog = true;
                    }
                }
                cx.emit(PageEvent::Focus);
                cx.notify();
            })
        })
        .detach();
    }

    /// Without a file dialog nobody has asked yet whether a file may be replaced, so a `typed` path
    /// has to be new.
    fn export(&mut self, path: PathBuf, typed: bool, window: &mut Window, cx: &mut Context<Self>) {
        let everything = self.everything;
        let mut names: Vec<_> = self.names.iter().map(|name| name.to_string()).collect();
        let reading = self.store.read(cx).backend.call(cx, async move |manager| {
            let mut tunnels = None;
            if everything {
                // The list in the window can be older than the last change to the files.
                let list = tunnels.insert(manager.list_tunnels().await?);
                names = list.iter().filter(|info| is_readable(info)).map(|info| info.name.clone()).collect();
            }
            Ok((manager.read_configs(&names).await?, tunnels))
        });
        self.stage = Stage::Reading;
        self.error = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = match reading.await {
                Ok((configs, tunnels)) => {
                    let mut entries = Vec::with_capacity(configs.len());
                    let mut invalid = None;
                    for mut named in configs {
                        let config = Zeroizing::new(mem::take(&mut named.config));
                        match TunnelName::new(&named.name) {
                            Ok(name) => entries.push(Entry { name, config }),
                            Err(error) => invalid = Some(format!("{}: {error}", named.name)),
                        }
                    }
                    let Ok(writing) = this.update(cx, |this, cx| {
                        let passphrase = this.passphrase.read(cx).value();
                        let passphrase = (!this.open).then(|| Zeroizing::new(passphrase.to_string()));
                        if let Some(tunnels) = tunnels {
                            this.store.update(cx, |store, cx| store.replace(tunnels, cx));
                            let (names, left_out, title) = all(this.store.read(cx));
                            this.with_problem = with_problem(&names, this.store.read(cx));
                            (this.names, this.left_out, this.title) = (names, left_out, title.into());
                        }
                        this.stage = Stage::Writing;
                        cx.notify();
                        let path = path.clone();
                        cx.background_spawn(async move {
                            if let Some(invalid) = invalid {
                                return Err(invalid);
                            }
                            if typed && path.exists() {
                                return Err("this file exists already, choose another name".into());
                            }
                            let passphrase = passphrase.as_ref().map(|passphrase| passphrase.as_str());
                            wgrs_backup::export(&entries, passphrase)
                                .and_then(|bytes| wgrs_backup::write_file(&path, &bytes))
                                .map_err(|error| error.to_string())
                        })
                    }) else {
                        return;
                    };
                    writing.await.map_err(|error| format::sentence(&error))
                }
                Err(Failure::NotAuthorized(reason)) => Err(format!("{reason}. Nothing was exported.")),
                Err(failure) => Err(failure.message()),
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.exported(result.map(|()| path), typed, window, cx);
            });
        })
        .detach();
    }

    fn exported(
        &mut self,
        result: Result<PathBuf, String>,
        typed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(path) => {
                for input in [&self.passphrase, &self.repeated] {
                    input.update(cx, |input, cx| input.set_value("", window, cx));
                }
                self.stage = Stage::Saved(path);
                if self.quit {
                    cx.emit(PageEvent::Quit);
                }
            }
            Err(error) => {
                // Stay open even if the user wanted to quit: there is no file.
                self.quit = false;
                // The tunnel may be gone.
                self.store.update(cx, |store, cx| store.refresh(cx));
                self.stage = if typed { Stage::Typing } else { Stage::Asking };
                self.error = Some(error.into());
            }
        }
        cx.emit(PageEvent::Focus);
        cx.notify();
    }

    fn asking(&self, cx: &mut Context<Self>) -> Div {
        let busy = !matches!(self.stage, Stage::Asking);
        let muted = cx.theme().muted_foreground;
        let field = |input, label: &'static str| {
            Input::new(input).mask_toggle().disabled(busy || self.open).aria_label(label)
        };
        v_flex()
            .gap_4()
            .child(div().text_sm().text_color(muted).child(
                "The file contains the private keys, so protect it with a passphrase. \
                 Without the passphrase nobody can open it, not even you.",
            ))
            .child(
                v_flex()
                    .max_w(px(360.))
                    .gap_2()
                    .child(field(&self.passphrase, "Passphrase"))
                    .child(field(&self.repeated, "Repeat the passphrase")),
            )
            .child(
                Checkbox::new("open")
                    .label("Save without a passphrase")
                    .checked(self.open)
                    .disabled(busy)
                    .on_click(cx.listener(|this, &open, _, cx| {
                        this.open = open;
                        this.error = None;
                        cx.emit(PageEvent::Focus);
                        cx.notify();
                    })),
            )
            .child(if self.open {
                banner(
                    Tone::Warning,
                    "Everybody who gets this file can use your tunnels: it contains their private keys.",
                    None,
                    cx,
                )
            } else {
                div().text_sm().text_color(muted).child(
                    "The WireGuard apps for phones and other systems only open files without a passphrase.",
                )
            })
    }

    fn content(&self, cx: &mut Context<Self>) -> Div {
        let content = match &self.stage {
            Stage::Typing => v_flex()
                .gap_4()
                .when(self.no_dialog, |content| content.child(banner(Tone::Neutral, NO_DIALOG, None, cx)))
                .child(div().text_sm().child("Save as"))
                .child(Input::new(&self.path).aria_label("Path")),
            Stage::Saved(path) => {
                let saved = if self.names.len() == 1 { "was" } else { "were" };
                v_flex()
                    .gap_2()
                    .child(Icon::new(IconName::CircleCheck).size_8().mb_2().text_color(cx.theme().success))
                    .child(div().font_semibold().child(format!("{} {saved} saved", count(&self.names))))
                    .child(
                        div()
                            .font_family(cx.theme().mono_font_family.clone())
                            .text_size(cx.theme().mono_font_size)
                            .child(page::shown_path(path)),
                    )
            }
            _ => self.asking(cx),
        };
        let error = self.error.clone().map(|error| banner(Tone::Error, error, None, cx));
        let no_path = (self.no_path && matches!(self.stage, Stage::Asking)).then(|| {
            let action = self.by_hand(cx).outline().small().into_any_element();
            banner(Tone::Neutral, "Nothing was saved yet.", Some(action), cx)
        });
        let left_out = (!self.left_out.is_empty()).then(|| {
            let text = match &self.left_out[..] {
                [only] => format!("{only} cannot be read and is not part of the backup."),
                several => {
                    let names = format::names(several);
                    format!("These cannot be read and are not part of the backup: {names}.")
                }
            };
            banner(Tone::Warning, text, None, cx)
        });
        let with_problem = (!self.with_problem.is_empty()).then(|| {
            let names = format::names(&self.with_problem);
            let text = match self.with_problem.len() {
                1 => format!(
                    "The config of {names} has a problem. It can only be imported after you correct it."
                ),
                _ => format!(
                    "These configs have problems. They can only be imported after you correct them: {names}."
                ),
            };
            banner(Tone::Warning, text, None, cx)
        });
        column()
            .py_6()
            .child(content.children(left_out).children(with_problem).children(error).children(no_path))
    }

    fn by_hand(&self, cx: &mut Context<Self>) -> Button {
        Button::new("by-hand").label("Type a path instead").on_click(cx.listener(|this, _, _, cx| {
            this.stage = Stage::Typing;
            cx.emit(PageEvent::Focus);
            cx.notify();
        }))
    }

    fn actions(&self, cx: &mut Context<Self>) -> Div {
        let (label, busy) = match self.stage {
            Stage::Asking => ("Save…", false),
            Stage::Typing => ("Save", false),
            Stage::InDialog => return div().child(self.by_hand(cx).track_focus(&self.confirm)),
            Stage::Reading | Stage::Writing => ("Saving…", true),
            Stage::Saved(_) => ("Done", false),
        };
        div()
            .when(!matches!(self.stage, Stage::Saved(_)), |actions| {
                actions.child(
                    Button::new("cancel")
                        .label("Cancel")
                        .disabled(self.is_writing())
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(PageEvent::Close))),
                )
            })
            .child(
                Button::new("save")
                    .primary()
                    .track_focus(&self.confirm)
                    .label(label)
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, window, cx| this.go_on(window, cx))),
            )
    }
}

fn is_readable(tunnel: &TunnelInfo) -> bool {
    !tunnel.etag.is_empty()
}

fn with_problem(names: &[SharedString], store: &Store) -> Vec<SharedString> {
    let has_problem =
        |name: &&SharedString| store.owner(name).is_some_and(|tunnel| !tunnel.info.problem.is_empty());
    names.iter().filter(has_problem).cloned().collect()
}

/// What a backup of everything contains, what it has to leave out, and its title.
fn all(store: &Store) -> (Vec<SharedString>, Vec<SharedString>, String) {
    let (readable, others): (Vec<_>, Vec<_>) =
        store.all().iter().partition(|tunnel| is_readable(&tunnel.info));
    let hidden = readable.iter().filter(|tunnel| store.get(&tunnel.name).is_none()).count();
    let names = |tunnels: Vec<&Rc<Tunnel>>| tunnels.iter().map(|tunnel| tunnel.name.clone()).collect();
    let [readable, others]: [Vec<_>; 2] = [readable, others].map(names);
    let title = match hidden {
        0 => format!("Back up {}", count(&readable)),
        hidden => format!("Back up {}, with {hidden} hidden", count(&readable)),
    };
    (readable, others, title)
}

impl Render for Exporter {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = div().id("export").size_full().overflow_y_scrollbar().child(self.content(cx));
        page(self.title.clone(), true, content, cx).child(footer(self.actions(cx), cx))
    }
}

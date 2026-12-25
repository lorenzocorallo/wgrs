//! Saving tunnels to a file, encrypted unless the user decides otherwise.

use crate::{
    backend::Failure,
    format,
    import::count,
    page::{self, NO_DIALOG, PageEvent, field, form},
    state::{Store, Tunnel},
    widgets::{Copy, Tone, banner, mono, panel, segmented},
};
use gpui_kit::{
    App, AppContext as _, Context, Div, Entity, EventEmitter, FocusHandle, IntoElement, ParentElement as _,
    Render, ScrollHandle, SharedString, Styled as _, Subscription, Window,
    assets::IconName,
    component::{
        ActiveTheme as _, Disableable as _, Icon, Sizable as _,
        button::{Button, ButtonVariants as _},
        h_flex,
        input::{Input, InputEvent, InputState},
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    px,
};
use std::{
    env, mem,
    path::{Path, PathBuf},
    rc::Rc,
};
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

/// What an error is about.
#[derive(Clone, Copy, PartialEq)]
enum Place {
    Passphrase,
    Repeated,
    Path,
    Everything,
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
    /// How many of `names` the user does not see in the list.
    hidden: usize,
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
    error: Option<(Place, SharedString)>,
    /// The user wanted to quit while the file was being written.
    quit: bool,
    confirm: FocusHandle,
    scroll: ScrollHandle,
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
        let (names, left_out, hidden) = match names {
            Some(names) => (names, Vec::new(), 0),
            None => all(store.read(cx)),
        };
        let with_problem = with_problem(&names, store.read(cx));
        let secret = |window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).masked(true))
        };
        let [passphrase, repeated] = [secret(window, cx), secret(window, cx)];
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
            hidden,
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
            scroll: ScrollHandle::new(),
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
                Some((Place::Passphrase, "Enter a passphrase.", &self.passphrase))
            } else if passphrase != self.repeated.read(cx).value() {
                Some((Place::Repeated, "This is not the same passphrase.", &self.repeated))
            } else {
                None
            };
            if let Some((place, error, input)) = error {
                self.error = Some((place, error.into()));
                // The fields are the end of the form. In a small window they can be out of sight.
                self.scroll.scroll_to_bottom();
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
                            (this.names, this.left_out, this.hidden) = all(this.store.read(cx));
                            this.with_problem = with_problem(&this.names, this.store.read(cx));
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
                    let place = if typed { Place::Path } else { Place::Everything };
                    writing.await.map_err(|error| (place, wgrs_common::sentence(&error)))
                }
                Err(Failure::NotAuthorized(reason)) => {
                    Err((Place::Everything, format!("{reason}. Nothing was exported.")))
                }
                Err(failure) => Err((Place::Everything, failure.message())),
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.exported(result.map(|()| path), typed, window, cx);
            });
        })
        .detach();
    }

    fn exported(
        &mut self,
        result: Result<PathBuf, (Place, String)>,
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
            Err((place, error)) => {
                // Stay open even if the user wanted to quit: there is no file.
                self.quit = false;
                // The tunnel may be gone.
                self.store.update(cx, |store, cx| store.refresh(cx));
                self.stage = if typed { Stage::Typing } else { Stage::Asking };
                self.error = Some((place, error.into()));
            }
        }
        cx.emit(PageEvent::Focus);
        cx.notify();
    }

    fn error_at(&self, place: Place) -> Option<SharedString> {
        self.error.as_ref().filter(|(at, _)| *at == place).map(|(_, error)| error.clone())
    }

    fn asking(&self, cx: &mut Context<Self>) -> Div {
        let busy = !matches!(self.stage, Stage::Asking);
        let secret = |label: &'static str, input, place| {
            let error = self.error_at(place);
            let input = Input::new(input)
                .mask_toggle()
                .disabled(busy)
                .aria_label(label)
                .when(error.is_some(), |input| input.border_color(cx.theme().danger));
            field(label, input, error, cx)
        };
        let intro = match (self.names.len(), self.hidden) {
            (1, _) => "The file contains the config with its private key.".to_owned(),
            (_, 0) => "The file contains the configs with their private keys.".into(),
            (_, 1) => {
                "The file contains the configs with their private keys, also of the hidden tunnel.".into()
            }
            (_, hidden) => {
                format!(
                    "The file contains the configs with their private keys, also of {hidden} hidden tunnels."
                )
            }
        };
        let this = cx.weak_entity();
        let choice = segmented(
            "protection",
            "Protection",
            ["With a passphrase", "Without"],
            Some(usize::from(self.open)),
            busy,
            move |choice, _, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.open = choice == 1;
                    this.error = None;
                    cx.notify();
                });
            },
            cx,
        );
        let content = v_flex()
            .gap_5()
            .child(page::text(intro, cx))
            .children(self.notes(cx))
            .child(h_flex().child(choice));
        if self.open {
            let warning = "Anyone who gets this file can use your tunnels. \
                           Choose this for the WireGuard apps, which only open files without a passphrase.";
            return content.child(banner(Tone::Warning, warning, None, cx));
        }
        content
            .child(page::text("Without the passphrase nobody can open the file, not even you.", cx))
            .child(secret("Passphrase", &self.passphrase, Place::Passphrase))
            .child(secret("Repeat the passphrase", &self.repeated, Place::Repeated))
    }

    /// The file, and what to remember about it.
    fn saved(&self, path: &Path, cx: &Context<Self>) -> Div {
        let icon = if self.open { IconName::File } else { IconName::FileLock };
        let file = h_flex()
            .items_start()
            .gap_3()
            .p_4()
            .text_sm()
            .line_height(px(20.))
            .child(Icon::new(icon).size_5().flex_none().text_color(cx.theme().muted_foreground))
            .child(Copy::new("path", path.display().to_string(), mono(page::shown_path(path), cx)));
        let advice = if self.open {
            "Anyone who gets this file can use your tunnels. Delete it when you do not need it any more."
        } else {
            "Keep the passphrase. Nobody can open the file without it."
        };
        v_flex().gap_5().child(panel(cx).child(file)).child(page::text(advice, cx))
    }

    fn content(&self, cx: &mut Context<Self>) -> Div {
        let content = match &self.stage {
            Stage::Typing => {
                let error = self.error_at(Place::Path);
                let input = Input::new(&self.path)
                    .aria_label("Path")
                    .when(error.is_some(), |input| input.border_color(cx.theme().danger));
                v_flex()
                    .gap_5()
                    .when(self.no_dialog, |content| content.child(banner(Tone::Neutral, NO_DIALOG, None, cx)))
                    .child(field("Save as", input, error, cx))
            }
            Stage::Saved(path) => self.saved(path, cx).children(self.notes(cx)),
            _ => self.asking(cx),
        };
        let error = self.error_at(Place::Everything).map(|error| banner(Tone::Error, error, None, cx));
        let no_path = (self.no_path && matches!(self.stage, Stage::Asking)).then(|| {
            let action = self.by_hand(cx).small().into_any_element();
            banner(Tone::Neutral, "Nothing was saved yet.", Some(action), cx)
        });
        content.children(error).children(no_path)
    }

    /// What is not as good in the file as somebody would expect.
    fn notes(&self, cx: &App) -> impl Iterator<Item = Div> + use<> {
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
        left_out.into_iter().chain(with_problem)
    }

    fn title(&self) -> String {
        let what = count(&self.names);
        match self.stage {
            Stage::Saved(_) => format!("Saved {what}"),
            _ if self.everything => format!("Back up {what}"),
            _ => format!("Export {what}"),
        }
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
        div().child(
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

/// What a backup of everything contains, what it has to leave out, and how much of it is hidden.
fn all(store: &Store) -> (Vec<SharedString>, Vec<SharedString>, usize) {
    let (readable, others): (Vec<_>, Vec<_>) =
        store.all().iter().partition(|tunnel| is_readable(&tunnel.info));
    let hidden = readable.iter().filter(|tunnel| store.get(&tunnel.name).is_none()).count();
    let names = |tunnels: Vec<&Rc<Tunnel>>| tunnels.iter().map(|tunnel| tunnel.name.clone()).collect();
    let [readable, others]: [Vec<_>; 2] = [readable, others].map(names);
    (readable, others, hidden)
}

impl Render for Exporter {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        form(self.title(), self.content(cx), Some(self.actions(cx)), &self.scroll, window, cx)
    }
}

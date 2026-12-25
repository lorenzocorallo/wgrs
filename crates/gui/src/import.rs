//! Importing configs and backups: reads the files, shows what is in them, and stores what the user
//! wants to have.

use crate::{
    backend::Failure,
    commands::Commands,
    format,
    page::{self, NO_DIALOG, PageEvent, column, footer, page},
    state::Store,
    widgets::{Tone, banner, segmented},
};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Div, Entity, EventEmitter, FocusHandle, Focusable as _,
    InteractiveElement as _, IntoElement, KeyDownEvent, ListAlignment, ListOffset, ListState,
    ParentElement as _, Render, SharedString, Styled as _, Subscription, Window,
    component::{
        ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _,
        button::{Button, ButtonVariants as _},
        checkbox::Checkbox,
        h_flex,
        input::{Input, InputEvent, InputState},
        scroll::ScrollableElement as _,
        v_flex,
    },
    div, list,
    prelude::FluentBuilder as _,
    px,
};
use std::{
    collections::HashSet,
    mem,
    path::{Path, PathBuf},
    sync::Arc,
};
use wgrs_backup::{Error, Import, ImportedTunnel};
use wgrs_common::dbus::NamedConfig;
use wgrs_core::TunnelName;
use zeroize::{Zeroize as _, Zeroizing};

/// The content of a file.
struct Source {
    file: String,
    bytes: Zeroizing<Vec<u8>>,
}

/// What a tunnel in `Importer::found` looks like in the list.
struct Row {
    checked: bool,
    /// The file is not called like the tunnel that it asks for.
    renamed: bool,
    summary: SharedString,
    commands: Commands,
    /// Why it cannot be imported.
    problem: Option<SharedString>,
    /// Why importing it failed.
    failure: Option<SharedString>,
    /// That it is not checked does not mean that the user refused it. It came from outside later than the
    /// others, or it was in a request that the service refused as a whole.
    postponed: bool,
}

impl Row {
    fn new(tunnel: &ImportedTunnel) -> Self {
        let parsed = wgrs_core::parse(&tunnel.config);
        let problem = parsed.first_error().map(|error| {
            // The same words as in the list, see `TunnelInfo::problem`.
            format::sentence(&format!("line {}: {}", error.line + 1, error.message)).into()
        });
        let interface = &parsed.config.interface;
        let address = interface.addresses.first().map(|address| address.to_string());
        let endpoint = parsed.config.peers.iter().find_map(|peer| peer.endpoint.clone());
        let summary: Vec<_> = address.into_iter().chain(endpoint).collect();
        let file = tunnel.file.rsplit(['/', '\\']).next().unwrap_or_default();
        Self {
            checked: problem.is_none(),
            renamed: file != format!("{}.conf", tunnel.wanted),
            summary: summary.join(" · ").into(),
            commands: Commands::new(&interface.hooks),
            problem,
            failure: None,
            postponed: false,
        }
    }
}

enum Loaded {
    Tunnels(Import, Vec<Row>),
    Locked(Arc<Source>),
    Unreadable(Unreadable),
}

struct Unreadable {
    file: SharedString,
    reason: SharedString,
}

fn load(path: &Path) -> Loaded {
    let file = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned();
    match wgrs_backup::read_file(path) {
        Ok(bytes) => {
            let source = Arc::new(Source { file, bytes });
            open(&source, None).unwrap_or(Loaded::Locked(source))
        }
        Err(error) => unreadable(&file, &error),
    }
}

/// `None` if this takes another passphrase.
fn open(source: &Source, passphrase: Option<&str>) -> Option<Loaded> {
    Some(match wgrs_backup::import(&source.bytes, &source.file, passphrase) {
        Ok(import) => {
            let rows = import.tunnels.iter().map(Row::new).collect();
            Loaded::Tunnels(import, rows)
        }
        Err(Error::PassphraseNeeded | Error::WrongPassphrase) => return None,
        Err(error) => unreadable(&source.file, &error),
    })
}

fn unreadable(file: &str, error: &Error) -> Loaded {
    let reason = format::sentence(&error.to_string()).into();
    Loaded::Unreadable(Unreadable { file: file.to_owned().into(), reason })
}

/// How a file got onto the page.
#[derive(Clone, Copy, PartialEq)]
enum Origin {
    /// The user chose it here in the file dialog.
    Chosen,
    /// The user typed its path here.
    Typed,
    /// Another process sent it, or it was dropped on the window.
    Outside,
    /// The same, but there was something on the page before.
    Added,
}

/// An encrypted file, kept until its passphrase is known.
struct Locked {
    source: Arc<Source>,
    origin: Origin,
}

/// Where the files come from, as long as there are none.
#[derive(PartialEq)]
enum Choosing {
    InDialog,
    /// The user types a path.
    ByHand {
        no_dialog: bool,
    },
}

pub struct Importer {
    store: Entity<Store>,
    choosing: Choosing,
    path: Entity<InputState>,
    /// Why the file at the typed path is of no use.
    path_error: Option<SharedString>,
    /// Its file dialog is open.
    asking: bool,
    /// Files being read, or one being decrypted.
    reading: usize,
    /// The first one is waiting for its passphrase.
    locked: Vec<Locked>,
    /// Another one for each file, so that none inherits the focus or the text.
    passphrase: Entity<InputState>,
    _passphrase_subscription: Subscription,
    wrong_passphrase: bool,
    found: Import,
    /// Belong to the tunnels in `found`.
    rows: Vec<Row>,
    names: Vec<TunnelName>,
    unreadable: Vec<Unreadable>,
    /// Existing tunnels that the user wants to have replaced.
    replace: HashSet<TunnelName>,
    storing: bool,
    /// Those of the last attempt that worked, if others did not.
    stored: Vec<SharedString>,
    failure: Option<Failure>,
    /// The messages, then `rows`, then `unreadable`.
    list: ListState,
    /// The button that goes on.
    confirm: FocusHandle,
    /// The preview around its controls. No key confirms anything from there.
    preview: FocusHandle,
    /// The user has chosen files on this page or imported some.
    used: bool,
    /// There are files here that the user did not choose on this page. They can appear while somebody is
    /// typing, so `confirm` does not get the focus by itself until the user has pressed it once.
    from_outside: bool,
    _subscriptions: [Subscription; 2],
}

impl EventEmitter<PageEvent> for Importer {}

impl Importer {
    pub fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let path = cx.new(|cx| InputState::new(window, cx).placeholder("~/Downloads/tunnel.conf"));
        let (passphrase, passphrase_subscription) = Self::passphrase_input(window, cx);
        let subscriptions = [
            // Tunnels that come and go decide about the names.
            cx.observe(&store, |this, _, cx| this.update_names(cx)),
            cx.subscribe(&path, |this, _, event: &InputEvent, cx| match event {
                InputEvent::Change if this.path_error.is_some() => {
                    this.path_error = None;
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => this.read_typed(cx),
                _ => {}
            }),
        ];
        Self {
            store,
            choosing: Choosing::InDialog,
            path,
            path_error: None,
            asking: false,
            reading: 0,
            locked: Vec::new(),
            passphrase,
            _passphrase_subscription: passphrase_subscription,
            wrong_passphrase: false,
            found: Import::default(),
            rows: Vec::new(),
            names: Vec::new(),
            unreadable: Vec::new(),
            replace: HashSet::new(),
            storing: false,
            stored: Vec::new(),
            failure: None,
            list: ListState::new(1, ListAlignment::Top, px(200.)),
            confirm: cx.focus_handle().tab_stop(true),
            preview: cx.focus_handle(),
            used: false,
            from_outside: false,
            _subscriptions: subscriptions,
        }
    }

    fn passphrase_input(window: &mut Window, cx: &mut Context<Self>) -> (Entity<InputState>, Subscription) {
        let input = cx.new(|cx| InputState::new(window, cx).masked(true).placeholder("Passphrase"));
        let subscription =
            cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change if this.wrong_passphrase => {
                    this.wrong_passphrase = false;
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => this.unlock(window, cx),
                _ => {}
            });
        (input, subscription)
    }

    /// Whether the page has to stay open for now.
    pub fn is_storing(&self) -> bool {
        self.storing
    }

    pub fn is_busy(&self) -> bool {
        self.storing || self.reading > 0
    }

    pub fn inputs(&self) -> [Entity<InputState>; 2] {
        [self.path.clone(), self.passphrase.clone()]
    }

    /// Puts the focus where the work is.
    pub fn enter(&self, window: &mut Window, cx: &mut Context<Self>) {
        let input = if let Some(file) = self.locked.first() {
            let is_typing = self.passphrase.focus_handle(cx).is_focused(window);
            if matches!(file.origin, Origin::Outside | Origin::Added) && !is_typing {
                return self.preview.focus(window, cx);
            }
            &self.passphrase
        } else if self.is_empty() && self.choosing != Choosing::InDialog {
            &self.path
        } else if self.from_outside && self.confirm_imports() {
            return self.preview.focus(window, cx);
        } else {
            return self.confirm.focus(window, cx);
        };
        input.update(cx, |input, cx| input.focus(window, cx));
    }

    /// To be called when the focus did not come to this page because of something that the user did here.
    /// Then the next key may be meant for something else, and it must not import anything.
    pub fn leave_confirm(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.confirm.is_focused(window) && self.confirm_imports() {
            self.preview.focus(window, cx);
        }
    }

    fn is_empty(&self) -> bool {
        self.rows.is_empty() && self.unreadable.is_empty() && self.reading == 0
    }

    /// Whether nothing was imported and nothing of what is here can be.
    fn is_useless(&self) -> bool {
        self.rows.iter().all(|row| row.problem.is_some())
            && self.stored.is_empty()
            && self.locked.is_empty()
            && self.reading == 0
    }

    /// Whether `confirm` is the button that imports, now or as soon as the files are read.
    fn confirm_imports(&self) -> bool {
        !self.is_empty() && !self.is_useless()
    }

    /// Whether the user has done anything on this page. Then a click or a key may be meant for that and not
    /// for files from outside.
    fn is_used(&self, cx: &App) -> bool {
        self.used || self.asking || !self.path.read(cx).value().is_empty()
    }

    /// To be called before opening the file dialog. False if it is open already.
    pub fn ask(&mut self, cx: &mut Context<Self>) -> bool {
        self.choosing = Choosing::InDialog;
        if self.is_useless() {
            // Starts again, so that there is a place to type a path if no dialog appears.
            self.found = Import::default();
            self.rows.clear();
            self.unreadable.clear();
            self.from_outside = false;
            self.update_names(cx);
        }
        cx.notify();
        !mem::replace(&mut self.asking, true)
    }

    /// Takes the answer of the file dialog. `None` if there is no such dialog on this system.
    pub fn answered(&mut self, files: Option<Vec<PathBuf>>, cx: &mut Context<Self>) {
        self.asking = false;
        match files {
            Some(files) if !files.is_empty() => self.read(files, Origin::Chosen, cx),
            // Cancelled, or a portal that could not open a dialog, which looks the same. So do not just
            // go away.
            Some(_) if self.choosing == Choosing::InDialog => self.choose_by_hand(false, cx),
            Some(_) => {}
            None => self.choose_by_hand(true, cx),
        }
    }

    fn choose_by_hand(&mut self, no_dialog: bool, cx: &mut Context<Self>) {
        self.choosing = Choosing::ByHand { no_dialog };
        cx.emit(PageEvent::Focus);
        cx.notify();
    }

    fn read_typed(&mut self, cx: &mut Context<Self>) {
        let path = self.path.read(cx).value();
        if !path.trim().is_empty() && self.reading == 0 {
            self.path_error = None;
            self.read(vec![page::typed_path(&path)], Origin::Typed, cx);
        }
    }

    /// Takes files that another process sent or that were dropped on the window.
    pub fn receive(&mut self, files: Vec<PathBuf>, cx: &mut Context<Self>) {
        self.from_outside = true;
        // A dialog that is open now would give the focus back to the button.
        self.confirm = cx.focus_handle().tab_stop(true);
        self.read(files, Origin::Outside, cx);
        cx.emit(PageEvent::Focus);
    }

    /// Adds the content of files to what is here already.
    fn read(&mut self, files: Vec<PathBuf>, origin: Origin, cx: &mut Context<Self>) {
        let loading =
            cx.background_spawn(async move { files.iter().map(|path| load(path)).collect::<Vec<_>>() });
        self.reading += 1;
        self.used |= matches!(origin, Origin::Chosen | Origin::Typed);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let loaded = loading.await;
            this.update(cx, |this, cx| {
                this.reading -= 1;
                let is_first = this.rows.is_empty() && this.unreadable.is_empty() && this.locked.is_empty();
                let origin = if origin == Origin::Outside && !is_first { Origin::Added } else { origin };
                for loaded in loaded {
                    this.add(loaded, origin, cx);
                }
                this.update_names(cx);
                cx.emit(PageEvent::Focus);
            })
        })
        .detach();
    }

    fn add(&mut self, loaded: Loaded, origin: Origin, cx: &App) {
        if origin == Origin::Typed && self.is_empty() {
            self.path_error = match &loaded {
                Loaded::Unreadable(unreadable) => Some(unreadable.reason.clone()),
                Loaded::Tunnels(import, rows) if rows.is_empty() => match &import.skipped[..] {
                    [only] => Some(format::sentence(&only.reason.to_string()).into()),
                    _ => None,
                },
                _ => None,
            };
            if self.path_error.is_some() {
                // The path can be corrected where it was typed.
                return;
            }
        }
        match loaded {
            Loaded::Tunnels(import, mut rows) => {
                // The rows may be out of sight, so a click that is meant for something else must not import
                // them. Not decided before now, because the user can start something while a file is read
                // or waits for its passphrase.
                if origin == Origin::Added || origin == Origin::Outside && self.is_used(cx) {
                    rows.iter_mut().for_each(|row| (row.checked, row.postponed) = (false, row.checked));
                }
                self.found.tunnels.extend(import.tunnels);
                self.rows.extend(rows);
                self.unreadable.extend(import.skipped.into_iter().map(|skipped| Unreadable {
                    reason: format::sentence(&skipped.reason.to_string()).into(),
                    file: skipped.file.into(),
                }));
            }
            Loaded::Locked(source) => self.locked.push(Locked { source, origin }),
            Loaded::Unreadable(unreadable) => self.unreadable.push(unreadable),
        }
    }

    fn unlock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let passphrase = Zeroizing::new(self.passphrase.read(cx).value().to_string());
        if passphrase.is_empty() || self.reading > 0 || self.locked.is_empty() {
            return;
        }
        let source = self.locked[0].source.clone();
        let opening = cx.background_spawn(async move { open(&source, Some(&passphrase)) });
        self.reading += 1;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let loaded = opening.await;
            this.update_in(cx, |this, window, cx| {
                this.reading -= 1;
                match loaded {
                    Some(loaded) => {
                        let file = this.locked.remove(0);
                        this.add(loaded, file.origin, cx);
                        this.forget_passphrase(window, cx);
                    }
                    None => {
                        this.wrong_passphrase = true;
                        this.passphrase.update(cx, |input, cx| input.select_all(window, cx));
                    }
                }
                this.update_names(cx);
                cx.emit(PageEvent::Focus);
            })
        })
        .detach();
    }

    fn skip_locked(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Locked { source, origin } = self.locked.remove(0);
        self.add(unreadable(&source.file, &Error::PassphraseNeeded), origin, cx);
        self.forget_passphrase(window, cx);
        self.update_names(cx);
        cx.emit(PageEvent::Focus);
    }

    fn forget_passphrase(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.wrong_passphrase = false;
        (self.passphrase, self._passphrase_subscription) = Self::passphrase_input(window, cx);
    }

    fn update_names(&mut self, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let exists = |name: &TunnelName| store.owner(name.as_str()).is_some();
        self.names = self.found.names(exists, |name| self.replace.contains(name));
        let items = 1 + self.rows.len() + self.unreadable.len();
        if self.list.item_count() == items {
            self.list.remeasure();
        } else {
            self.list.reset(items);
        }
        cx.notify();
    }

    /// Whether a tunnel on this computer already has the name that the file asks for.
    fn is_taken(&self, row: usize, cx: &App) -> bool {
        self.store.read(cx).owner(self.found.tunnels[row].wanted.as_str()).is_some()
    }

    /// The existing names among those that can be imported, each once.
    fn conflicts(&self, cx: &App) -> HashSet<TunnelName> {
        let rows =
            (0..self.rows.len()).filter(|&row| self.rows[row].problem.is_none() && self.is_taken(row, cx));
        rows.map(|row| self.found.tunnels[row].wanted.clone()).collect()
    }

    fn set_replace(
        &mut self,
        names: impl IntoIterator<Item = TunnelName>,
        replace: bool,
        cx: &mut Context<Self>,
    ) {
        for name in names {
            if replace {
                self.replace.insert(name);
            } else {
                self.replace.remove(&name);
            }
        }
        self.update_names(cx);
    }

    fn checked(&self) -> impl Iterator<Item = usize> {
        (0..self.rows.len()).filter(|&row| self.rows[row].checked)
    }

    fn store(&mut self, cx: &mut Context<Self>) {
        let chosen: Vec<_> = self.checked().collect();
        if chosen.is_empty() || self.storing || self.reading > 0 {
            return;
        }
        let names: Vec<SharedString> = chosen.iter().map(|&row| self.names[row].to_string().into()).collect();
        let store = self.store.read(cx);
        // Names that exist are only in there because the user wants to replace them.
        let replaced: Vec<_> = names.iter().filter_map(|name| store.owner(name)).cloned().collect();
        let overwrite = !replaced.is_empty();
        let mut request: Vec<_> = chosen
            .iter()
            .zip(&names)
            .map(|(&row, name)| {
                let config = self.found.tunnels[row].config.to_string();
                NamedConfig { name: name.to_string(), config }
            })
            .collect();
        let call = store.backend.call(cx, async move |manager| {
            let result = manager.import_tunnels(&request, overwrite).await;
            request.iter_mut().for_each(|tunnel| tunnel.config.zeroize());
            // So that the window can go straight to the result.
            let tunnels = manager.list_tunnels().await.ok();
            Ok((result?, tunnels))
        });
        self.storing = true;
        self.used = true;
        self.from_outside = false;
        self.failure = None;
        self.stored.clear();
        // More can arrive from now on, but the user has not seen that.
        let seen = (self.rows.len(), self.unreadable.len());
        self.update_names(cx);
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                this.storing = false;
                match result {
                    Ok((outcomes, tunnels)) => {
                        let mut errors = outcomes.into_iter().map(|outcome| outcome.error);
                        for &row in &chosen {
                            // An answer that is too short does not count as success.
                            let error = errors.next().unwrap_or_else(|| "No answer from the service".into());
                            this.rows[row].failure =
                                (!error.is_empty()).then(|| format::sentence(&error).into());
                        }
                        this.store.update(cx, |store, cx| {
                            match tunnels {
                                Some(tunnels) => store.replace(tunnels, cx),
                                None => store.refresh(cx),
                            }
                            for tunnel in replaced {
                                store.stored_for_later(&tunnel.name, tunnel.info.etag.clone(), cx);
                            }
                        });
                        this.finish(&chosen, names, seen, cx);
                    }
                    Err(failure) => {
                        chosen.iter().for_each(|&row| this.rows[row].postponed = true);
                        this.failure = Some(failure);
                        this.store.update(cx, |store, cx| store.refresh(cx));
                    }
                }
                this.update_names(cx);
                // To the message.
                this.list.scroll_to(ListOffset::default());
                cx.emit(PageEvent::Focus);
            })
        })
        .detach();
    }

    /// Takes the tunnels that are stored now out of the list. The page is done unless there is something
    /// left that was neither imported nor refused by the user, who saw the first `rows` and `unreadable`.
    fn finish(
        &mut self,
        chosen: &[usize],
        names: Vec<SharedString>,
        (rows, unreadable): (usize, usize),
        cx: &mut Context<Self>,
    ) {
        let with_problem = self.rows.iter().zip(&self.names).filter(|(row, _)| row.problem.is_some());
        let refused = with_problem
            .map(|(_, name)| name.to_string().into())
            .chain(self.unreadable.iter().map(|unreadable| unreadable.file.clone()))
            .collect();
        let failed = |row: usize| self.rows[row].failure.is_some();
        let keep: Vec<_> = (0..self.rows.len()).map(|row| !chosen.contains(&row) || failed(row)).collect();
        let is_open =
            |row: usize| row >= rows || self.rows[row].postponed || chosen.contains(&row) && failed(row);
        let done = !(0..self.rows.len()).any(|row| keep[row] && is_open(row))
            && self.unreadable.len() == unreadable
            && self.locked.is_empty()
            && self.reading == 0;
        self.stored =
            chosen.iter().zip(names).filter(|(row, _)| !keep[**row]).map(|(_, name)| name).collect();
        let mut kept = keep.iter();
        self.rows.retain(|_| *kept.next().expect("one per row"));
        let mut kept = keep.iter();
        self.found.tunnels.retain(|_| *kept.next().expect("one per row"));
        cx.emit(PageEvent::Imported { names: self.stored.clone(), refused, done });
    }

    /// What the last attempt stored, if the page stayed open after it.
    fn stored_message(&self, cx: &App) -> Option<Div> {
        let (tone, rest) = if self.rows.iter().any(|row| row.failure.is_some()) {
            (Tone::Warning, " The others could not be imported.")
        } else if !self.rows.is_empty() {
            (Tone::Neutral, " The others are still in this list.")
        } else {
            (Tone::Neutral, "")
        };
        let text = format!("Imported {}.{rest}", count(&self.stored));
        (!self.stored.is_empty()).then(|| banner(tone, text, None, cx))
    }

    fn choose_page(&self, cx: &mut Context<Self>) -> Div {
        let (muted, danger) = (cx.theme().muted_foreground, cx.theme().danger);
        let content = match self.choosing {
            Choosing::InDialog => v_flex()
                .gap_4()
                .child(
                    div()
                        .text_sm()
                        .text_color(muted)
                        .child("Choose WireGuard configs, zip files or a wgrs backup in the file dialog."),
                )
                .child(
                    h_flex().child(
                        Button::new("by-hand")
                            .track_focus(&self.confirm)
                            .outline()
                            .small()
                            .label("Type a path instead")
                            .on_click(cx.listener(|this, _, _, cx| this.choose_by_hand(false, cx))),
                    ),
                ),
            Choosing::ByHand { no_dialog } => v_flex()
                .gap_4()
                .when(no_dialog, |content| content.child(banner(Tone::Neutral, NO_DIALOG, None, cx)))
                .child(div().text_sm().child("Path of a WireGuard config, a zip file or a wgrs backup"))
                .child(
                    v_flex()
                        .gap_2()
                        .child(
                            Input::new(&self.path)
                                .aria_label("Path")
                                .when(self.path_error.is_some(), |input| input.border_color(danger)),
                        )
                        .children(
                            self.path_error
                                .clone()
                                .map(|error| div().text_sm().text_color(danger).child(error)),
                        ),
                ),
        };
        let actions = div().when(self.choosing != Choosing::InDialog, |actions| {
            actions
                .child(
                    Button::new("choose")
                        .label("Choose files…")
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(PageEvent::Import))),
                )
                .child(
                    Button::new("open")
                        .primary()
                        .label("Open")
                        .on_click(cx.listener(|this, _, _, cx| this.read_typed(cx))),
                )
        });
        let content =
            column().pt_6().child(v_flex().gap_4().children(self.stored_message(cx)).child(content));
        page("Import tunnels", true, content, cx).child(footer(actions, cx))
    }

    fn passphrase_page(&self, file: SharedString, cx: &mut Context<Self>) -> Div {
        let busy = self.reading > 0;
        let content = v_flex()
            .gap_3()
            .child(div().text_sm().child(format!("“{file}” is encrypted.")))
            .child(
                Input::new(&self.passphrase)
                    .mask_toggle()
                    .disabled(busy)
                    .aria_label("Passphrase")
                    .when(self.wrong_passphrase, |input| input.border_color(cx.theme().danger)),
            )
            .when(self.wrong_passphrase, |content| {
                content.child(div().text_sm().text_color(cx.theme().danger).child("Wrong passphrase."))
            });
        let actions = div()
            .when(self.locked.len() > 1 || !self.rows.is_empty(), |actions| {
                actions.child(
                    Button::new("skip")
                        .label("Skip this file")
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, window, cx| this.skip_locked(window, cx))),
                )
            })
            .child(
                Button::new("unlock")
                    .primary()
                    .label(if busy { "Opening…" } else { "Open" })
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, window, cx| this.unlock(window, cx))),
            );
        let content =
            column().pt_6().child(v_flex().gap_4().children(self.stored_message(cx)).child(content));
        page("Import tunnels", true, content.track_focus(&self.preview), cx).child(footer(actions, cx))
    }

    fn row(&self, row: usize, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let tunnel = &self.found.tunnels[row];
        let Row { checked, renamed, summary, commands, problem, failure, .. } = &self.rows[row];
        let name = &self.names[row];
        let wanted = tunnel.wanted.clone();
        let taken = problem.is_none() && self.is_taken(row, cx);
        let replaced = taken && self.replace.contains(&wanted);
        let note = |text: SharedString| div().text_sm().text_color(theme.muted_foreground).child(text);
        let error = |text: SharedString| div().text_sm().text_color(theme.danger).child(text);

        let source: Option<SharedString> = if *renamed || tunnel.file.contains('/') {
            Some(format!("From “{}”", tunnel.file).into())
        } else {
            None
        };
        let conflict = taken.then(|| {
            let text = match (replaced, name == &wanted) {
                (true, true) => format!("Replaces “{wanted}” on this computer."),
                // Two files want to replace the same tunnel.
                (true, false) => format!("Another file replaces “{wanted}”."),
                (false, _) => format!("“{wanted}” exists already."),
            };
            h_flex().flex_wrap().gap_x_3().gap_y_1().child(div().text_sm().child(text)).child(
                segmented(("replace", row), ["Keep both", "Replace"], Some(usize::from(replaced)), {
                    let this = cx.weak_entity();
                    move |choice, _, cx| {
                        let _ = this.update(cx, |this, cx| {
                            this.set_replace([wanted.clone()], choice == 1, cx);
                        });
                    }
                })
                .disabled(self.storing),
            )
        });
        let active =
            replaced && self.store.read(cx).owner(name.as_str()).is_some_and(|tunnel| tunnel.info.active);

        h_flex()
            .items_start()
            .gap_3()
            .py_3()
            .border_b_1()
            .border_color(theme.border)
            .child(
                Checkbox::new(("import", row))
                    .mt(px(2.))
                    .checked(*checked)
                    .disabled(problem.is_some() || self.storing)
                    .accessibility_label(format!("Import {name}"))
                    .on_click(cx.listener(move |this, &checked, _, cx| {
                        this.rows[row].checked = checked;
                        cx.notify();
                    })),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(
                        div()
                            .truncate()
                            .text_sm()
                            .font_medium()
                            .when(problem.is_some(), |name| name.text_color(theme.muted_foreground))
                            .child(name.to_string()),
                    )
                    .children(source.map(note))
                    .when(!summary.is_empty(), |details| details.child(note(summary.clone()).truncate()))
                    .children(conflict)
                    .when(active, |details| {
                        details.child(note(
                            "It is connected. The new config is used from the next connection.".into(),
                        ))
                    })
                    .when(!commands.is_empty() && problem.is_none(), |details| {
                        details.child(commands.view(cx))
                    })
                    .children(problem.clone().or(failure.clone()).map(error)),
            )
    }

    fn unreadable(&self, index: usize, cx: &App) -> Div {
        let Unreadable { file, reason } = &self.unreadable[index];
        v_flex()
            .gap_1()
            .py_3()
            .pl(px(28.))
            .border_b_1()
            .border_color(cx.theme().border)
            .child(div().text_sm().text_color(cx.theme().muted_foreground).child(file.clone()))
            .child(div().text_sm().text_color(cx.theme().danger).child(reason.clone()))
    }

    fn item(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let item = match index.checked_sub(1) {
            None => self.messages(cx),
            Some(row) if row < self.rows.len() => self.row(row, cx),
            Some(index) => match index - self.rows.len() {
                index if index < self.unreadable.len() => self.unreadable(index, cx),
                _ => div(),
            },
        };
        div().w_full().child(column().child(item)).into_any_element()
    }

    fn messages(&self, cx: &mut Context<Self>) -> Div {
        let failure = self.failure.as_ref().map(|failure| match failure {
            Failure::NotAuthorized(reason) => {
                let checked =
                    |harmless| self.checked().any(|row| self.rows[row].commands.is_empty() == harmless);
                let hint = if checked(true) && checked(false) {
                    " Uncheck the tunnels with commands to import the others."
                } else {
                    ""
                };
                banner(Tone::Neutral, format!("{reason}. Nothing was imported.{hint}"), None, cx)
            }
            Failure::Unreachable(_) => {
                let text = "The wgrs service does not answer. It is not known what was imported.";
                banner(Tone::Error, text, None, cx)
            }
            failure => banner(Tone::Error, failure.message(), None, cx),
        });
        let stored = self.stored_message(cx);
        let conflicts = self.conflicts(cx);
        let several = (conflicts.len() > 1).then(|| {
            let replaced = conflicts.iter().filter(|name| self.replace.contains(name)).count();
            let selected = match replaced {
                0 => Some(0),
                all if all == conflicts.len() => Some(1),
                _ => None,
            };
            let text = format!("{} tunnels exist already.", conflicts.len());
            let this = cx.weak_entity();
            let choice =
                segmented("replace-all", ["Keep both", "Replace"], selected, move |choice, _, cx| {
                    let _ = this.update(cx, |this, cx| this.set_replace(conflicts.clone(), choice == 1, cx));
                });
            h_flex()
                .flex_wrap()
                .gap_x_3()
                .gap_y_1()
                .child(div().text_sm().child(text))
                .child(choice.disabled(self.storing))
        });
        let possible = self.rows.iter().filter(|row| row.problem.is_none()).count();
        let all = (possible > 1).then(|| {
            let checked = self.checked().count();
            div().child(
                Checkbox::new("all")
                    .checked(checked == possible)
                    .disabled(self.storing)
                    .label(format!("{checked} of {possible} selected"))
                    .on_click(cx.listener(|this, &checked, _, cx| {
                        let possible = this.rows.iter_mut().filter(|row| row.problem.is_none());
                        possible.for_each(|row| row.checked = checked);
                        cx.notify();
                    })),
            )
        });
        let messages: Vec<_> = [failure, stored, several, all].into_iter().flatten().collect();
        v_flex().gap_3().when(!messages.is_empty(), |list| list.pt_4()).children(messages)
    }

    /// Rows out of sight cannot get the focus, so the keyboard has to be able to scroll.
    fn on_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let page = self.list.viewport_bounds().size.height;
        let distance = match event.keystroke.key.as_str() {
            "up" => px(-60.),
            "down" => px(60.),
            "pageup" => -page,
            "pagedown" => page,
            _ => return,
        };
        self.list.scroll_by(distance);
        cx.notify();
    }

    fn preview_page(&self, cx: &mut Context<Self>) -> Div {
        let checked: Vec<_> = self.checked().map(|row| self.names[row].to_string().into()).collect();
        let label: SharedString = if self.storing {
            "Importing…".into()
        } else if self.reading > 0 {
            "Reading…".into()
        } else if checked.is_empty() {
            "Import".into()
        } else {
            format!("Import {}", count(&checked)).into()
        };
        let content = div()
            .size_full()
            .relative()
            .track_focus(&self.preview)
            .child(
                list(self.list.clone(), cx.processor(|this, index, _, cx| this.item(index, cx))).size_full(),
            )
            .vertical_scrollbar(&self.list);
        let is_useless = self.is_useless();
        let actions = div()
            .child(
                Button::new("cancel")
                    .when(self.rows.is_empty() && !is_useless, |button| button.track_focus(&self.confirm))
                    .label(if self.rows.is_empty() || !self.stored.is_empty() { "Close" } else { "Cancel" })
                    .disabled(self.storing)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(PageEvent::Close))),
            )
            .when(is_useless, |actions| {
                actions.child(
                    Button::new("choose")
                        .primary()
                        .track_focus(&self.confirm)
                        .label("Choose files…")
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(PageEvent::Import))),
                )
            })
            .when(!self.rows.is_empty() && !is_useless, |actions| {
                actions.child(
                    Button::new("import")
                        .primary()
                        .track_focus(&self.confirm)
                        .label(label)
                        .disabled(self.storing || self.reading > 0 || checked.is_empty())
                        .on_click(cx.listener(|this, _, _, cx| this.store(cx))),
                )
            });
        page("Import tunnels", true, content, cx)
            .on_key_down(cx.listener(Self::on_key))
            .child(footer(actions, cx))
    }
}

/// The name of one, or how many there are.
pub fn count(names: &[SharedString]) -> String {
    match names {
        [only] => only.to_string(),
        _ => format!("{} tunnels", names.len()),
    }
}

impl Render for Importer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        match self.locked.first() {
            Some(file) => self.passphrase_page(file.source.file.clone().into(), cx),
            None if !self.rows.is_empty() || !self.unreadable.is_empty() => self.preview_page(cx),
            None if self.reading > 0 => {
                let content = column().pt_6().text_sm().child("Reading…").track_focus(&self.preview);
                page("Import tunnels", true, content, cx).track_focus(&self.confirm)
            }
            None => self.choose_page(cx),
        }
    }
}

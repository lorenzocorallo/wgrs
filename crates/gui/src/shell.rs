//! The window's root view: puts list and content next to each other, or one at a time in a small
//! window, decides what the content is, and covers all of it with pages like the import.

use crate::{
    actions::*,
    backend::Failure,
    cli::Request,
    details::{Details, DetailsEvent},
    dns::DnsPage,
    editor::{Editor, EditorEvent, Stored},
    export::Exporter,
    format, frame,
    import::{Importer, count},
    list::{ListEvent, TunnelList},
    motion,
    page::PageEvent,
    preferences::Preferences,
    selection::Selection,
    settings::SettingsPage,
    setup::Setup,
    state::{Notice, Status, Store},
    theme,
    widgets::{LIST_WIDTH, heading, is_narrow, message_page, revive, tunnel_mark},
};
use gpui_kit::{
    AnyElement, AnyView, App, AppContext as _, Context, Div, DragMoveEvent, Entity, EntityId, EventEmitter,
    ExternalPaths, FocusHandle, Focusable as _, InteractiveElement as _, IntoElement, Keystroke,
    ParentElement as _, PathPromptOptions, PlatformInput, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, StyleRefinement, Styled as _, Subscription, Task, Window,
    base::Root,
    component::{
        ActiveTheme as _, Disableable as _, Icon, IconName, StyledExt as _, WindowExt as _,
        button::{Button, ButtonVariant, ButtonVariants as _},
        dialog::DialogEntrance,
        h_flex,
        kbd::Kbd,
        notification::Notification,
        scroll::ScrollableElement as _,
        v_flex,
    },
    div, point,
    prelude::FluentBuilder as _,
    px,
};
use std::{mem, path::PathBuf, slice};

/// What to do once the user gave up the changes in the editor.
#[derive(Clone)]
enum Leave {
    /// Show the selected tunnels.
    Editor,
    /// Show these instead, because the user just selected them.
    Select(Selection),
    New,
    Window,
}

/// What a dialog is asking.
#[derive(Clone)]
enum Question {
    Discard(Leave),
    /// Closing the window although a call is running that nobody will hear the answer of.
    CloseEarly,
    Delete(Vec<SharedString>),
    /// Nothing, it only tells.
    Shortcuts,
}

#[derive(Clone)]
enum Page {
    Import(Entity<Importer>),
    Export(Entity<Exporter>),
    Settings(Entity<SettingsPage>),
    Setup(Entity<Setup>),
    Dns(Entity<DnsPage>),
}

impl Page {
    fn id(&self) -> EntityId {
        self.view().entity_id()
    }

    fn view(&self) -> AnyView {
        match self {
            Self::Import(page) => page.clone().into(),
            Self::Export(page) => page.clone().into(),
            Self::Settings(page) => page.clone().into(),
            Self::Setup(page) => page.clone().into(),
            Self::Dns(page) => page.clone().into(),
        }
    }

    fn enter(&self, window: &mut Window, cx: &mut App) {
        match self {
            Self::Import(page) => page.update(cx, |page, cx| page.enter(window, cx)),
            Self::Export(page) => page.update(cx, |page, cx| page.enter(window, cx)),
            Self::Settings(page) => page.update(cx, |page, cx| page.enter(window, cx)),
            Self::Setup(page) => page.update(cx, |page, cx| page.enter(window, cx)),
            Self::Dns(page) => page.update(cx, |page, cx| page.enter(window, cx)),
        }
    }

    fn moved(&self, window: &mut Window, cx: &mut App) {
        let inputs = match self {
            Self::Import(page) => page.read(cx).inputs().to_vec(),
            Self::Export(page) => page.read(cx).inputs().to_vec(),
            Self::Settings(_) | Self::Setup(_) | Self::Dns(_) => Vec::new(),
        };
        inputs.iter().for_each(|input| revive(input, window, cx));
    }
}

/// Identifies a message.
struct ByTitle;

pub struct Shell {
    preferences: Entity<Preferences>,
    store: Entity<Store>,
    list: Entity<TunnelList>,
    details: Entity<Details>,
    editor: Option<(Entity<Editor>, Subscription)>,
    /// They cover everything else, the last one on top.
    pages: Vec<(Page, Subscription)>,
    /// The page or editor that was opened last. It comes in with a short movement, but nothing does on the way back.
    entering: Option<EntityId>,
    /// What had the focus when a dialog or a page covered the editor.
    editing: Option<FocusHandle>,
    /// File dialogs that are open. They can outlive the page they were opened from.
    dialogs: usize,
    /// A config on its way to the editor. Selecting something else gives up on it.
    opening: Option<Task<()>>,
    /// In a small window: whether the content is shown and not the list.
    content_open: bool,
    /// Keeps shortcuts working when nothing else has the focus.
    focus: FocusHandle,
    question: Option<Question>,
    /// The focus belongs somewhere else than where it was before the question.
    refocus: bool,
    /// Messages that the user did not close yet, and the number of the last one.
    unread: Vec<(u64, Notice)>,
    last_notice: u64,
    /// The user wants to close the window, which waits for a tunnel that is down only for a moment.
    closing: bool,
    /// What had the focus in the window that this view is about to leave.
    focused: Option<FocusHandle>,
    _subscriptions: Vec<Subscription>,
    /// End with the window.
    _window_subscriptions: Vec<Subscription>,
}

impl Shell {
    pub fn new(
        preferences: Entity<Preferences>,
        request: Request,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let store = cx.new(|cx| Store::new(preferences.clone(), cx));
        let list = cx.new(|cx| TunnelList::new(store.clone(), window, cx));
        let details = cx.new(|cx| Details::new(store.clone(), cx));
        let subscriptions = vec![
            // Whether there are tunnels at all decides about the layout.
            cx.observe_in(&store, window, |this, _, window, cx| {
                if this.focus.is_focused(window) {
                    this.restore_focus(window, cx);
                }
                if this.closing && !this.store.read(cx).is_reconnecting() {
                    this.closing = false;
                    this.quit(window, cx);
                }
                cx.notify();
            }),
            cx.observe_in(&preferences, window, |this, _, window, cx| this.update_theme(window, cx)),
            cx.subscribe_in(&store, window, Self::on_notice),
            cx.subscribe_in(&preferences, window, |this, _, notice: &Notice, window, cx| {
                this.notify(notice.clone(), window, cx);
            }),
            cx.subscribe_in(&list, window, Self::on_list),
            cx.subscribe_in(&details, window, |this, _, event, window, cx| match event {
                DetailsEvent::Edit => this.edit(window, cx),
                DetailsEvent::Dns => this.open_dns(window, cx),
            }),
        ];
        // Messages are outside of this view, so only the application hears a key while one has the focus.
        let this = cx.weak_entity();
        App::on_action(cx, move |_: &CloseMessage, cx| {
            if !this.update(cx, |this, cx| this.close_message(cx)).unwrap_or(false) {
                cx.propagate();
            }
        });
        // Starting the tray is not worth waiting for.
        let tray = preferences.downgrade();
        window.on_next_frame(move |_, cx| {
            let _ = tray.update(cx, |preferences, cx| {
                if preferences.get().wants_tray() {
                    preferences.update_tray(cx);
                }
            });
        });
        let mut this = Self {
            preferences,
            store,
            list,
            details,
            editor: None,
            pages: Vec::new(),
            entering: None,
            editing: None,
            dialogs: 0,
            opening: None,
            content_open: false,
            focus: cx.focus_handle(),
            question: None,
            refocus: false,
            unread: Vec::new(),
            last_notice: 0,
            closing: false,
            focused: None,
            _subscriptions: subscriptions,
            _window_subscriptions: Vec::new(),
        };
        this.attach(window, cx);
        this.focus_list(window, cx);
        this.start_setup(window, cx);
        // On top of the setup, which goes on afterwards.
        this.accept(request, window, cx);
        this.entering = None;
        this
    }

    /// Listens to a window that this view is new in.
    fn attach(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            this.update(cx, |this, cx| this.may_leave(Leave::Window, window, cx)).unwrap_or(true)
        });
        self._window_subscriptions = vec![
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() {
                    this.store.update(cx, |store, cx| store.refresh(cx));
                }
            }),
            cx.observe_window_appearance(window, |this, window, cx| this.update_theme(window, cx)),
            cx.observe_window_bounds(window, |_, window, cx| theme::fit(window, cx)),
            cx.on_focus_lost(window, |this, window, cx| {
                this.restore_focus(window, cx);
                this.leave_confirm(window, cx);
            }),
        ];
        self.details.update(cx, |details, cx| details.attach(window, cx));
        self.update_theme(window, cx);
        theme::fit(window, cx);
    }

    fn update_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        theme::update(self.preferences.read(cx).get().theme, window, cx);
    }

    /// To be called before moving to another window.
    pub fn remember_focus(&mut self, window: &Window, cx: &App) {
        self.focused = window.focused(cx);
    }

    /// To be called in the new window. Dialogs and messages belong to a window, so they have to be
    /// opened again.
    pub fn moved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.attach(window, cx);
        self.entering = None;
        self.list.update(cx, |list, cx| list.moved(window, cx));
        if let Some((editor, _)) = &self.editor {
            editor.update(cx, |editor, cx| editor.moved(window, cx));
        }
        for (page, _) in &self.pages {
            page.moved(window, cx);
        }
        let focused = self.focused.take();
        match (self.question.take(), focused) {
            (None, Some(focused)) => focused.focus(window, cx),
            (question, _) => {
                self.restore_focus(window, cx);
                if let Some(question) = question {
                    // The toolkit knows the window only after this.
                    cx.defer_in(window, |this, window, cx| this.ask(question, window, cx));
                }
            }
        }
        self.leave_confirm(window, cx);
        let unread = mem::take(&mut self.unread);
        cx.defer_in(window, |this, window, cx| {
            for (_, notice) in unread {
                this.notify(notice, window, cx);
            }
        });
    }

    /// Whether an answer is on its way that somebody waits for in this window.
    pub fn is_busy(&self, cx: &App) -> bool {
        self.is_storing(cx)
            || self.opening.is_some()
            || self.dialogs > 0
            || self.store.read(cx).is_busy()
            || self.preferences.read(cx).is_storing()
            || self.pages.iter().any(|(page, _)| match page {
                Page::Import(importer) => importer.read(cx).is_busy(),
                Page::Export(exporter) => exporter.read(cx).is_busy(),
                Page::Settings(_) | Page::Setup(_) | Page::Dns(_) => false,
            })
    }

    /// Does what wgrs was started for.
    pub fn accept(&mut self, request: Request, window: &mut Window, cx: &mut Context<Self>) {
        if request.import || !request.files.is_empty() {
            self.import(request.files, window, cx);
        }
    }

    fn on_notice(&mut self, _: &Entity<Store>, notice: &Notice, window: &mut Window, cx: &mut Context<Self>) {
        // If the tunnel did not come back, the user has to see it.
        self.closing = false;
        let details_visible =
            self.pages.is_empty() && self.editor.is_none() && (self.content_open || !is_narrow(window));
        let shown_there =
            matches!(&notice.about[..], [name] if details_visible && self.details.read(cx).shows_only(name));
        if !shown_there {
            self.notify(notice.clone(), window, cx);
        }
    }

    fn notify(&mut self, notice: Notice, window: &mut Window, cx: &mut Context<Self>) {
        let notification = match notice.quiet {
            true => Notification::info(notice.text.clone()),
            false => Notification::error(notice.text.clone()),
        };
        self.last_notice += 1;
        let number = self.last_notice;
        let this = cx.weak_entity();
        let notification = notification
            .title(notice.title.clone())
            // The same thing failing again replaces the first message.
            .id1::<ByTitle>(notice.title.clone())
            .on_close(move |_, cx| {
                let _ = this.update(cx, |this, _| this.unread.retain(|(unread, _)| *unread != number));
            });
        let notification = if notice.stays() {
            // The toolkit's own button appears only below the mouse.
            // The button brings its own distance from the edge.
            notification.closable(false).pr_0().action(|_, _, cx| {
                Button::new("close")
                    .ghost()
                    .icon(IconName::Close)
                    .self_start()
                    .mt(px(-2.))
                    .tooltip_with_action("Close", &CloseMessage, Some("Shell"))
                    .on_click(cx.listener(|this, _, window, cx| this.dismiss(window, cx)))
            })
        } else {
            notification
        };
        self.unread.retain(|(_, unread)| unread.title != notice.title);
        self.unread.push((number, notice));
        window.push_notification(notification, cx);
    }

    fn on_list(
        &mut self,
        _: &Entity<TunnelList>,
        event: &ListEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            ListEvent::Selected { by_user } => {
                if *by_user && self.editor.is_some() {
                    let selection = self.list.read(cx).selection().clone();
                    if !self.may_leave(Leave::Select(selection), window, cx) {
                        let shown = self.details.read(cx).names().to_vec();
                        self.list.update(cx, |list, cx| list.restore(&shown, cx));
                        return;
                    }
                    self.close_editor(cx);
                }
                // The tunnel is gone. In a small window the page of another one would look the same.
                let is_gone = !by_user && self.details.read(cx).names() != self.list.read(cx).selected();
                if is_gone && mem::take(&mut self.content_open) {
                    let is_covered =
                        self.editor.is_some() || !self.pages.is_empty() || has_dialog(window, cx);
                    if is_narrow(window) && !is_covered {
                        self.focus_list(window, cx);
                    }
                }
                self.show_selected(cx);
            }
            ListEvent::Clicked => {
                self.content_open = true;
                if is_narrow(window) {
                    self.focus_content(window, cx);
                }
                cx.notify();
            }
            // For several the list itself has the buttons if it fills the window.
            ListEvent::Open if self.list.read(cx).selected().len() != 1 => {}
            ListEvent::Open => {
                self.content_open = true;
                self.focus_content(window, cx);
                cx.notify();
            }
        }
    }

    fn show_selected(&mut self, cx: &mut Context<Self>) {
        let names = self.list.read(cx).selected().to_vec();
        // Only the page of a single tunnel has a way back.
        self.content_open &= names.len() == 1;
        self.set_opening(None, cx);
        self.details.update(cx, |details, cx| details.show(names, cx));
        cx.notify();
    }

    fn focus_content(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.editor {
            Some((editor, _)) => editor.update(cx, |editor, cx| editor.enter(window, cx)),
            None => self.details.focus_handle(cx).focus(window, cx),
        }
    }

    fn focus_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.list.focus_handle(cx).focus(window, cx);
    }

    /// Closes the newest of the messages on the screen that stay until then.
    fn close_message(&mut self, cx: &mut Context<Self>) -> bool {
        let waiting = self.unread.len().saturating_sub(cx.theme().notification.max_items);
        let shown = &self.unread[waiting..];
        let Some(index) = shown.iter().rposition(|(_, notice)| notice.stays()) else { return false };
        let (_, notice) = self.unread.remove(waiting + index);
        let this = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = this.update_in(cx, |_, window, cx| {
                window.remove_notification1::<ByTitle>(notice.title, cx);
            });
        });
        true
    }

    /// What had the focus is gone. Shortcuts only work from somewhere inside this view.
    fn restore_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.refocus = has_dialog(window, cx);
        if self.refocus {
            // See `answered`.
        } else if let Some((page, _)) = self.pages.last() {
            page.enter(window, cx);
        } else if self.editor.is_some() {
            match self.editing.take() {
                Some(focused) => focused.focus(window, cx),
                None => self.focus_content(window, cx),
            }
        } else if self.store.read(cx).tunnels().is_empty() {
            self.focus.focus(window, cx);
        } else if is_narrow(window) && self.content_open {
            self.focus_content(window, cx);
        } else {
            self.focus_list(window, cx);
        }
    }

    /// To be called before something covers the editor.
    fn remember_editing(&mut self, window: &mut Window, cx: &mut App) {
        if self.editor.is_some() && self.pages.is_empty() && !has_dialog(window, cx) {
            self.editing = window.focused(cx);
        }
    }

    /// See [`Importer::leave_confirm`].
    fn leave_confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((Page::Import(importer), _)) = self.pages.last() {
            importer.update(cx, |importer, cx| importer.leave_confirm(window, cx));
        }
    }

    fn close_editor(&mut self, cx: &mut Context<Self>) {
        self.editor = None;
        self.editing = None;
        cx.notify();
    }

    /// Whether an answer is on its way that says if something was stored.
    fn is_storing(&self, cx: &App) -> bool {
        self.editor.as_ref().is_some_and(|(editor, _)| editor.read(cx).is_working())
            || self.pages.iter().any(|(page, _)| match page {
                Page::Import(importer) => importer.read(cx).is_storing(),
                _ => false,
            })
    }

    /// Whether the editor, or the window with everything in it, can go away right now. If there is a
    /// reason against it, asks and continues later.
    fn may_leave(&mut self, leave: Leave, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let closing = matches!(leave, Leave::Window);
        if closing && let Some(exporter) = self.writing(cx) {
            exporter.update(cx, |exporter, _| exporter.quit_when_written());
            return false;
        }
        if closing && self.is_storing(cx) {
            self.ask(Question::CloseEarly, window, cx);
            return false;
        }
        if let Some((editor, _)) = &self.editor {
            if editor.read(cx).is_working() {
                // Discarding is not possible any more. The editor shows that it is busy.
                return false;
            }
            if editor.read(cx).is_dirty(cx) {
                self.ask(Question::Discard(leave), window, cx);
                return false;
            }
        }
        // Whoever asks a second time does not want to wait.
        if closing && !self.closing && self.store.read(cx).is_reconnecting() {
            self.closing = true;
            return false;
        }
        true
    }

    /// The toolkit delivers answers to the window that read their receiver while drawing. Without this,
    /// one for something below a page would get lost after a move.
    fn keep_reachable(&self, cx: &App) {
        if let Some((editor, _)) = &self.editor {
            editor.read(cx);
        }
        for (page, _) in &self.pages {
            if let Page::Export(exporter) = page {
                exporter.read(cx);
            }
        }
    }

    fn writing(&self, cx: &App) -> Option<Entity<Exporter>> {
        self.pages.iter().find_map(|(page, _)| match page {
            Page::Export(exporter) if exporter.read(cx).is_writing() => Some(exporter.clone()),
            _ => None,
        })
    }

    fn ask(&mut self, question: Question, window: &mut Window, cx: &mut Context<Self>) {
        if has_dialog(window, cx) {
            return;
        }
        self.remember_editing(window, cx);
        self.question = Some(question.clone());
        match question {
            Question::Discard(leave) => self.ask_to_discard(leave, window, cx),
            Question::CloseEarly => self.ask_to_close_early(window, cx),
            Question::Delete(names) => self.ask_to_delete(names, window, cx),
            Question::Shortcuts => self.show_shortcuts(window, cx),
        }
    }

    /// For the dialogs to call when they close.
    fn answered(&self, cx: &Context<Self>) -> impl Fn(&mut Window, &mut App) + Clone + 'static {
        let this = cx.weak_entity();
        move |window, cx| {
            let _ = this.update(cx, |this, cx| {
                this.question = None;
                if this.refocus {
                    // After the dialog, which gives the focus back to what had it.
                    cx.defer_in(window, |this, window, cx| this.restore_focus(window, cx));
                } else if this.pages.is_empty() {
                    this.editing = None;
                }
            });
        }
    }

    fn ask_to_discard(&mut self, leave: Leave, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        let answered = self.answered(cx);
        let Some((editor, _)) = &self.editor else { return };
        let is_new = editor.read(cx).is_new();
        // What was clicked may have taken the focus, for example the list. A space would then connect a tunnel.
        if self.pages.is_empty()
            && let Some(text) = editor.read(cx).typing_elsewhere(window, cx)
        {
            self.editing = Some(text);
            self.refocus = true;
        }
        let (title, text) = match is_new {
            true => ("Discard this tunnel?", "It is not saved yet. Its config and keys will be lost."),
            false => ("Discard your changes?", "What you changed in this config will be lost."),
        };
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let (this, leave, answered) = (this.clone(), leave.clone(), answered.clone());
            alert
                .entrance(DialogEntrance::FadeSlide)
                .centered()
                .bg(cx.theme().popover)
                .title(title)
                .description(text)
                .confirm()
                .ok_text("Discard")
                .ok_variant(ButtonVariant::Danger)
                .cancel_text("Keep editing")
                .on_close(move |_, window, cx| answered(window, cx))
                .on_ok(move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| this.leave(leave.clone(), window, cx));
                    true
                })
        });
    }

    fn ask_to_close_early(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        let answered = self.answered(cx);
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let (this, answered) = (this.clone(), answered.clone());
            alert
                .entrance(DialogEntrance::FadeSlide)
                .centered()
                .bg(cx.theme().popover)
                .title("Close while saving?")
                .description("The service is still saving. If you close the window now, you will not see whether it worked.")
                .confirm()
                .ok_text("Close")
                .cancel_text("Wait")
                .on_close(move |_, window, cx| answered(window, cx))
                .on_ok(move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| {
                        if this.is_storing(cx) {
                            window.remove_window();
                        } else {
                            // The answer came in the meantime, and it may leave changes behind.
                            cx.defer_in(window, |this, window, cx| this.quit(window, cx));
                        }
                    });
                    true
                })
        });
    }

    fn leave(&mut self, leave: Leave, window: &mut Window, cx: &mut Context<Self>) {
        self.close_editor(cx);
        match leave {
            Leave::Editor => self.after_editor(None, window, cx),
            Leave::Select(selection) => {
                self.list.update(cx, |list, cx| list.select(selection, window, cx));
                self.focus_list(window, cx);
            }
            Leave::New => self.new_tunnel(window, cx),
            Leave::Window => self.quit(window, cx),
        }
    }

    /// Goes to the details of `name`, or back to where the editor was opened.
    fn after_editor(&mut self, name: Option<SharedString>, window: &mut Window, cx: &mut Context<Self>) {
        self.close_editor(cx);
        if let Some(name) = name {
            self.content_open = true;
            self.list.update(cx, |list, cx| list.select(Selection::only(name), window, cx));
        }
        self.show_selected(cx);
        if self.pages.is_empty() {
            self.restore_focus(window, cx);
        }
    }

    fn open_editor(&mut self, stored: Option<Stored>, window: &mut Window, cx: &mut Context<Self>) {
        let editor = cx.new(|cx| Editor::new(stored, self.store.clone(), window, cx));
        let subscription = cx.subscribe_in(&editor, window, |this, _, event, window, cx| match event {
            EditorEvent::Close => this.back(window, cx),
            EditorEvent::Saved { name, failure } => {
                // The user may have hidden a tunnel with this name that is gone by now.
                this.unhide(slice::from_ref(name), cx);
                this.after_editor(Some(name.clone()), window, cx);
                if let Some(failure) = failure {
                    let title = format!("Could not reconnect {name}");
                    this.notify(Notice::new(title, failure), window, cx);
                }
            }
        });
        self.editor = Some((editor, subscription));
        self.restore_focus(window, cx);
        cx.notify();
    }

    fn new_tunnel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.store.read(cx).status, Status::Ready) && self.may_leave(Leave::New, window, cx) {
            self.opening = None;
            self.open_editor(None, window, cx);
        }
    }

    fn edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let [name] = self.list.read(cx).selected() else { return };
        let name = name.clone();
        let store = self.store.read(cx);
        if self.editor.is_some() || self.opening.is_some() || store.is_deleting(&name) {
            return;
        }
        let read = Stored::read(name.clone(), &store.backend, cx);
        let opening = cx.spawn_in(window, async move |this, cx| {
            let result = read.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.set_opening(None, cx);
                match result {
                    Ok(stored) => this.open_editor(Some(stored), window, cx),
                    Err(failure) => {
                        this.notify(Notice::new(format!("Could not open {name}"), &failure), window, cx);
                        if let Failure::Other(_) = failure {
                            // Maybe it is gone.
                            this.store.update(cx, |store, cx| store.refresh(cx));
                        }
                    }
                }
            });
        });
        self.set_opening(Some(opening), cx);
    }

    fn set_opening(&mut self, opening: Option<Task<()>>, cx: &mut Context<Self>) {
        let is_opening = opening.is_some();
        self.opening = opening;
        self.details.update(cx, |details, cx| {
            details.opening = is_opening;
            cx.notify();
        });
    }

    fn delete_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut names = self.list.read(cx).selected().to_vec();
        names.retain(|name| !self.store.read(cx).is_deleting(name));
        if !names.is_empty() && self.editor.is_none() {
            self.ask(Question::Delete(names), window, cx);
        }
    }

    fn ask_to_delete(&mut self, names: Vec<SharedString>, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let connected = names.iter().filter(|name| store.get(name).is_some_and(|tunnel| tunnel.info.active));
        let connected = connected.count();
        let title = match &names[..] {
            [name] => format!("Delete {name}?"),
            _ => format!("Delete {} tunnels?", names.len()),
        };
        let what =
            if names.len() == 1 { "Its config and private key" } else { "Their configs and private keys" };
        let mut text = format!("{what} will be gone for good.");
        match connected {
            0 => {}
            1 if names.len() == 1 => text += " It is connected and will be disconnected.",
            1 => text += " One of them is connected and will be disconnected.",
            count => text += &format!(" {count} of them are connected and will be disconnected."),
        }
        // At the end, because a small window cuts off what does not fit.
        let list = (names.len() > 1).then(|| SharedString::from(format::names(&names)));
        let store = self.store.clone();
        let answered = self.answered(cx);
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let store = store.clone();
            let names = names.clone();
            let answered = answered.clone();
            let color = cx.theme().foreground;
            let description = v_flex()
                .gap_3()
                .child(text.clone())
                .children(list.clone().map(|names| div().text_color(color).child(names)));
            alert
                .entrance(DialogEntrance::FadeSlide)
                .centered()
                .bg(cx.theme().popover)
                .title(title.clone())
                .description(description)
                .confirm()
                .ok_text("Delete")
                .ok_variant(ButtonVariant::Danger)
                .on_close(move |_, window, cx| answered(window, cx))
                .on_ok(move |_, _, cx| {
                    store.update(cx, |store, cx| store.delete(names.clone(), cx));
                    true
                })
        });
    }

    fn show_shortcuts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let answered = self.answered(cx);
        let scroll = ScrollHandle::new();
        // Gets the focus first, so that the keyboard can scroll in a small window.
        let focus = cx.focus_handle().tab_stop(true);
        window.open_dialog(cx, move |dialog, window, cx| {
            let answered = answered.clone();
            let is_wide = !is_narrow(window);
            let group = |(title, shortcuts): &(&'static str, &[Shortcut])| {
                let rows = shortcuts.iter().map(|(what, keys)| {
                    let keys = keys.iter().filter_map(|key| Keystroke::parse(key).ok()).map(Kbd::new);
                    h_flex()
                        .justify_between()
                        .gap_4()
                        .h(px(28.))
                        .child(
                            div().min_w_0().truncate().text_color(cx.theme().sidebar_foreground).child(*what),
                        )
                        .child(h_flex().flex_none().gap_1().children(keys))
                });
                v_flex().text_sm().child(heading(*title, cx).pb_1()).children(rows)
            };
            let [list, tunnels, app] = SHORTCUTS.each_ref().map(group);
            let content = match is_wide {
                true => h_flex()
                    .items_start()
                    .gap_10()
                    .child(list.flex_1().min_w_0())
                    .child(v_flex().flex_1().min_w_0().gap_5().child(tunnels).child(app)),
                false => v_flex().gap_5().child(list).child(tunnels).child(app),
            };
            let area = div()
                .id("shortcuts")
                .track_focus(&focus)
                // What the dialog needs around it. With more, the dialog would scroll instead.
                .max_h(frame::content_size(window).height - px(120.))
                .overflow_y_scroll()
                .track_scroll(&scroll)
                .on_key_down({
                    let scroll = scroll.clone();
                    move |event, window, _| {
                        let page = scroll.bounds().size.height;
                        let end = scroll.max_offset().y;
                        let distance = match event.keystroke.key.as_str() {
                            "up" => px(-60.),
                            "down" => px(60.),
                            "pageup" => -page,
                            "pagedown" => page,
                            "home" => -end,
                            "end" => end,
                            _ => return,
                        };
                        let offset = scroll.offset();
                        let y = (offset.y - distance).clamp(-end, px(0.));
                        scroll.set_offset(point(offset.x, y));
                        window.refresh();
                    }
                })
                .child(content.px_4().pt_2().pb_2());
            dialog
                .entrance(DialogEntrance::FadeSlide)
                .centered()
                .bg(cx.theme().popover)
                .title("Keyboard shortcuts")
                .w(if is_wide { px(600.) } else { px(360.) })
                .on_close(move |_, window, cx| answered(window, cx))
                // The scrollbar goes next to the text, not over it.
                .child(div().relative().mx(px(-16.)).child(area).vertical_scrollbar(&scroll))
        });
    }

    fn open_page<V: EventEmitter<PageEvent> + Render>(
        &mut self,
        view: &Entity<V>,
        page: Page,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let subscription = cx.subscribe_in(view, window, Self::on_page);
        self.set_opening(None, cx);
        self.remember_editing(window, cx);
        self.entering = Some(page.id());
        self.pages.push((page, subscription));
        self.restore_focus(window, cx);
        cx.notify();
    }

    fn close_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((Page::Setup(_), _)) = self.pages.pop() {
            // The list chose its first tunnel when an import in the setup had just begun.
            self.list.update(cx, |list, cx| list.select(Selection::default(), window, cx));
        }
        self.entering = None;
        self.restore_focus(window, cx);
        cx.notify();
    }

    fn on_page<V: EventEmitter<PageEvent> + Render>(
        &mut self,
        page: &Entity<V>,
        event: &PageEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_on_top = self.pages.last().is_some_and(|(top, _)| top.id() == page.entity_id());
        match event {
            PageEvent::Focus if is_on_top => self.restore_focus(window, cx),
            PageEvent::Focus => {}
            PageEvent::Close => self.close_page(window, cx),
            PageEvent::Quit => self.quit(window, cx),
            PageEvent::Import => self.import(Vec::new(), window, cx),
            PageEvent::Dns => self.open_dns(window, cx),
            PageEvent::Imported { names, refused, done } => {
                // Whoever imports a tunnel wants to see it.
                self.unhide(names, cx);
                if !done {
                    return;
                }
                self.close_page(window, cx);
                if self.pages.is_empty() && self.editor.is_none() {
                    self.list.update(cx, |list, cx| {
                        let mut selection = Selection::default();
                        selection.select_all(names);
                        list.select(selection, window, cx);
                    });
                }
                if refused.is_empty() && matches!(self.pages.last(), Some((Page::Setup(_), _))) {
                    // It lists them, and the message would be over its buttons.
                    return;
                }
                let shown: Vec<_> = names.iter().take(5).map(SharedString::as_str).collect();
                let more = if names.len() > shown.len() { ", …" } else { "" };
                let text = format!("{}{more}", shown.join(", "));
                let title = match names.len() {
                    1 => "Imported".to_owned(),
                    count => format!("Imported {count} tunnels"),
                };
                let mut notice =
                    Notice { title: title.into(), text: text.into(), about: Vec::new(), quiet: true };
                if !refused.is_empty() {
                    let text =
                        format!("Imported {}. Not imported: {}.", count(names), format::names(refused));
                    notice = Notice {
                        title: "Not everything was imported".into(),
                        text: text.into(),
                        quiet: false,
                        ..notice
                    };
                }
                self.notify(notice, window, cx);
            }
        }
    }

    /// Shows what is in the files, or lets the user choose some if there are none.
    fn import(&mut self, files: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let importer = if let Some((Page::Import(importer), _)) = self.pages.last() {
            importer.clone()
        } else {
            let importer = cx.new(|cx| Importer::new(self.store.clone(), window, cx));
            self.open_page(&importer, Page::Import(importer.clone()), window, cx);
            importer
        };
        if files.is_empty() {
            self.choose_files(&importer, cx);
        } else {
            importer.update(cx, |importer, cx| importer.receive(files, cx));
        }
    }

    fn choose_files(&mut self, importer: &Entity<Importer>, cx: &mut Context<Self>) {
        if !importer.update(cx, |importer, cx| importer.ask(cx)) {
            return;
        }
        let answer = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Import".into()),
        });
        let importer = importer.entity_id();
        self.dialogs += 1;
        cx.spawn(async move |this, cx| {
            let files = answer.await.ok().and_then(Result::ok).map(Option::unwrap_or_default);
            this.update_in(cx, |this, window, cx| {
                this.dialogs -= 1;
                let page = this.pages.iter().map(|(page, _)| page).find(|page| page.id() == importer);
                if let Some(Page::Import(importer)) = page {
                    importer.clone().update(cx, |importer, cx| importer.answered(files, cx));
                } else if let Some(files) = files.filter(|files| !files.is_empty()) {
                    // The page is gone, but what was chosen must not get lost.
                    this.import(files, window, cx);
                }
            })
        })
        .detach();
    }

    /// Without names, exports everything.
    fn export(&mut self, names: Option<Vec<SharedString>>, window: &mut Window, cx: &mut Context<Self>) {
        let nothing = match &names {
            Some(names) => names.is_empty(),
            None => self.store.read(cx).all().is_empty(),
        };
        if !nothing {
            let exporter = cx.new(|cx| Exporter::new(names, self.store.clone(), window, cx));
            self.open_page(&exporter, Page::Export(exporter.clone()), window, cx);
        }
    }

    fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let settings = cx.new(|cx| SettingsPage::new(self.store.clone(), self.preferences.clone(), cx));
        self.open_page(&settings, Page::Settings(settings.clone()), window, cx);
    }

    fn open_dns(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dns = cx.new(|cx| DnsPage::new(self.store.clone(), window, cx));
        self.open_page(&dns, Page::Dns(dns.clone()), window, cx);
    }

    fn start_setup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.preferences.read(cx).get().setup_done {
            let setup = cx.new(|cx| Setup::new(self.store.clone(), self.preferences.clone(), cx));
            self.open_page(&setup, Page::Setup(setup.clone()), window, cx);
        }
    }

    /// To be called for tunnels that the user just stored.
    fn unhide(&mut self, names: &[SharedString], cx: &mut Context<Self>) {
        let names = names.iter().map(|name| name.to_string()).collect();
        self.preferences.update(cx, |preferences, cx| preferences.show(names, cx));
        // So that they can be selected right away.
        self.store.update(cx, |store, cx| store.update_shown(cx));
    }

    fn hide_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let names = self.list.read(cx).selected().to_vec();
        if names.is_empty() || self.editor.is_some() {
            return;
        }
        self.preferences.update(cx, |preferences, cx| {
            names.iter().for_each(|name| preferences.hide(name.to_string(), cx));
        });
        let (title, text) = match &names[..] {
            [only] => (format!("{only} is hidden"), "You can show it again in the settings."),
            _ => (format!("{} tunnels are hidden", names.len()), "You can show them again in the settings."),
        };
        let notice = Notice { title: title.into(), text: text.into(), about: Vec::new(), quiet: true };
        self.notify(notice, window, cx);
    }

    fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((page, _)) = self.pages.last() {
            match page.clone() {
                Page::Setup(setup) => setup.update(cx, |setup, cx| setup.back(window, cx)),
                Page::Import(importer) if importer.read(cx).is_storing() => {}
                Page::Export(exporter) if exporter.read(cx).is_writing() => {}
                _ => self.close_page(window, cx),
            }
            return;
        }
        if self.editor.is_some() {
            if self.may_leave(Leave::Editor, window, cx) {
                self.after_editor(None, window, cx);
            }
            return;
        }
        self.content_open = false;
        self.focus_list(window, cx);
        cx.notify();
    }

    pub fn quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.may_leave(Leave::Window, window, cx) {
            window.remove_window();
        }
    }

    fn appear(&self, id: EntityId, view: impl IntoElement) -> AnyElement {
        if self.entering == Some(id) {
            motion::arrive(("page", id), div().size_full().child(view)).into_any_element()
        } else {
            view.into_any_element()
        }
    }

    /// Shown instead of everything else when there is nothing to list.
    fn placeholder(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let store = self.store.read(cx);
        let page = match &store.status {
            Status::Loading { late: true } => {
                let text = "The wgrs service takes longer than usual.".to_owned();
                message_page(tunnel_mark(cx), "Looking for your tunnels…", text, None, cx)
            }
            Status::Failed(failure) => {
                let (title, text) = failure.explain_no_list();
                let busy = store.is_listing();
                let retry = Button::new("retry")
                    .label(if busy { "Trying…" } else { "Retry" })
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.store.update(cx, |store, cx| store.refresh(cx));
                        cx.notify();
                    }));
                let mark = Icon::new(IconName::CircleAlert).size_8().text_color(cx.theme().muted_foreground);
                message_page(mark, title, text, Some(retry.into_any_element()), cx)
            }
            Status::Ready if store.tunnels().is_empty() => {
                let (title, text) = if store.all().is_empty() {
                    ("No tunnels yet", "Create one, or import WireGuard configs or a backup.".to_owned())
                } else {
                    let connected = match store.hidden_connected() {
                        0 => String::new(),
                        1 => " 1 of them is connected.".into(),
                        count => format!(" {count} of them are connected."),
                    };
                    let text = format!("You can show them again in the settings.{connected}");
                    ("All tunnels are hidden", text)
                };
                let actions = h_flex()
                    .flex_wrap()
                    .justify_center()
                    .gap_2()
                    .child(
                        Button::new("new-first")
                            .primary()
                            .label("New tunnel")
                            .on_click(cx.listener(|this, _, window, cx| this.new_tunnel(window, cx))),
                    )
                    .child(
                        Button::new("import-first")
                            .label("Import…")
                            .on_click(cx.listener(|this, _, window, cx| this.import(Vec::new(), window, cx))),
                    )
                    .child(
                        Button::new("settings-first")
                            .ghost()
                            .label("Settings")
                            .on_click(cx.listener(|this, _, window, cx| this.open_settings(window, cx))),
                    );
                message_page(tunnel_mark(cx), title, text, Some(actions.into_any_element()), cx)
            }
            _ => return None,
        };
        Some(page.into_any_element())
    }
}

fn has_dialog(window: &mut Window, cx: &mut App) -> bool {
    // The toolkit panics if it is asked before the window is complete.
    window.root::<Root>().flatten().is_some() && window.has_active_dialog(cx)
}

/// Covers the window while files are dragged over it.
fn drop_hint(window: &Window, cx: &App) -> Div {
    let theme = cx.theme();
    h_flex()
        .absolute()
        .inset_0()
        .justify_center()
        .map(|hint| frame::round_bottom(hint, true, window, cx))
        .border_2()
        .border_color(theme.primary)
        .bg(theme.background.opacity(0.85))
        .text_base()
        .font_semibold()
        .child("Drop the files to open them")
        .invisible()
        .drag_over::<ExternalPaths>(|hint, _, _, _| hint.visible())
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let narrow = is_narrow(window);
        let full = StyleRefinement::default().size_full();
        let content = match &self.editor {
            Some((editor, _)) => self.appear(editor.entity_id(), editor.clone().cached(full.clone())),
            None => self.details.clone().cached(full.clone()).into_any_element(),
        };
        let list = self.list.clone().cached(full.clone());
        let placeholder = if self.editor.is_none() { self.placeholder(cx) } else { None };
        let only_editor = self.editor.is_some() && self.store.read(cx).tunnels().is_empty();

        let shell = h_flex()
            .size_full()
            .text_color(cx.theme().foreground)
            .key_context("Shell")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &Back, window, cx| this.back(window, cx)))
            .on_action(cx.listener(|this, _: &Quit, window, cx| this.quit(window, cx)))
            .on_action(cx.listener(|this, _: &ShowShortcuts, window, cx| {
                this.ask(Question::Shortcuts, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ImportFiles, window, cx| this.import(Vec::new(), window, cx)))
            .relative()
            .on_drag_move(|event: &DragMoveEvent<ExternalPaths>, window, cx| {
                // After a key the toolkit takes nothing for hovered until the mouse moves, and it does not
                // count this as a move. The files would be ignored.
                if window.last_input_was_keyboard() {
                    let moved = PlatformInput::MouseMove(event.event.clone());
                    window.defer(cx, |window, cx| {
                        window.dispatch_event(moved, cx);
                    });
                }
            })
            .on_drop(cx.listener(|this, files: &ExternalPaths, window, cx| {
                this.import(files.paths().to_vec(), window, cx);
            }));
        // What is below a page must not react to the keyboard.
        if let Some((page, _)) = self.pages.last() {
            self.keep_reachable(cx);
            return shell
                .child(self.appear(page.id(), page.view().cached(full)))
                .child(drop_hint(window, cx));
        }
        shell
            .on_action(cx.listener(|this, _: &NewTunnel, window, cx| this.new_tunnel(window, cx)))
            .on_action(cx.listener(|this, _: &BackUp, window, cx| this.export(None, window, cx)))
            .on_action(cx.listener(|this, _: &OpenSettings, window, cx| this.open_settings(window, cx)))
            .on_action(cx.listener(|this, _: &EditTunnel, window, cx| this.edit(window, cx)))
            .on_action(cx.listener(|this, _: &ExportSelected, window, cx| {
                let names = this.list.read(cx).selected().to_vec();
                this.export(Some(names), window, cx);
            }))
            .on_action(cx.listener(|this, _: &HideSelected, window, cx| this.hide_selected(window, cx)))
            .on_action(cx.listener(|this, _: &DeleteSelected, window, cx| this.delete_selected(window, cx)))
            .on_action(cx.listener(|this, _: &Save, window, cx| {
                if let Some((editor, _)) = &this.editor {
                    editor.update(cx, |editor, cx| editor.save(false, false, window, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &FocusFilter, window, cx| {
                if this.editor.is_none() {
                    this.content_open = false;
                    this.list.update(cx, |list, cx| list.focus_filter(window, cx));
                    cx.notify();
                }
            }))
            .map(|shell| {
                if let Some(placeholder) = placeholder {
                    shell.child(placeholder)
                } else if only_editor || (narrow && (self.content_open || self.editor.is_some())) {
                    shell.child(content)
                } else if narrow {
                    shell.child(list)
                } else {
                    shell
                        .child(
                            div()
                                .flex_none()
                                .w(LIST_WIDTH)
                                .h_full()
                                .border_r_1()
                                .border_color(cx.theme().border)
                                .child(list),
                        )
                        .child(div().flex_1().min_w_0().h_full().child(content))
                }
            })
            .child(drop_hint(window, cx))
    }
}

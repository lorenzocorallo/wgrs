//! The window's root view: puts list and content next to each other, or one at a time in a small
//! window, and decides what the content is.

use crate::{
    actions::*,
    backend::Failure,
    details::{Details, DetailsEvent},
    editor::{Editor, EditorEvent, Stored},
    list::{ListEvent, TunnelList},
    selection::Selection,
    state::{Notice, Status, Store},
    theme,
    widgets::{LIST_WIDTH, is_narrow, message_page},
};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable as _, InteractiveElement as _,
    IntoElement, Keystroke, ParentElement as _, Render, SharedString, StyleRefinement, Styled as _,
    Subscription, Task, Window,
    component::{
        ActiveTheme as _, Disableable as _, IconName, WindowExt as _,
        button::{Button, ButtonVariant, ButtonVariants as _},
        h_flex,
        kbd::Kbd,
        notification::Notification,
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    px,
};
use std::collections::BTreeSet;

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

pub struct Shell {
    store: Entity<Store>,
    list: Entity<TunnelList>,
    details: Entity<Details>,
    editor: Option<(Entity<Editor>, Subscription)>,
    /// A config on its way to the editor. Selecting something else gives up on it.
    opening: Option<Task<()>>,
    /// In a small window: whether the content is shown and not the list.
    content_open: bool,
    /// Keeps shortcuts working when nothing else has the focus.
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl Shell {
    pub fn new(hidden: BTreeSet<String>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let store = cx.new(|cx| Store::new(hidden, cx));
        let list = cx.new(|cx| TunnelList::new(store.clone(), window, cx));
        let details = cx.new(|cx| Details::new(store.clone(), window, cx));
        let mut subscriptions = vec![
            // Whether there are tunnels at all decides about the layout.
            cx.observe_in(&store, window, |this, _, window, cx| {
                if this.focus.is_focused(window) {
                    this.restore_focus(window, cx);
                }
                cx.notify();
            }),
            cx.subscribe_in(&store, window, Self::on_notice),
            cx.subscribe_in(&list, window, Self::on_list),
            cx.subscribe_in(&details, window, |this, _, event, window, cx| match event {
                DetailsEvent::Edit => this.edit(window, cx),
            }),
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() {
                    this.store.update(cx, |store, cx| store.refresh(cx));
                }
            }),
        ];
        subscriptions.push(cx.observe_window_bounds(window, |_, window, cx| theme::fit(window, cx)));
        theme::fit(window, cx);
        let lost = cx.on_focus_lost(window, |this, window, cx| this.restore_focus(window, cx));
        subscriptions.push(lost);
        let this = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            this.update(cx, |this, cx| this.may_leave(Leave::Window, window, cx)).unwrap_or(true)
        });
        list.focus_handle(cx).focus(window, cx);
        Self {
            store,
            list,
            details,
            editor: None,
            opening: None,
            content_open: false,
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        }
    }

    fn on_notice(&mut self, _: &Entity<Store>, notice: &Notice, window: &mut Window, cx: &mut Context<Self>) {
        let details_visible = self.editor.is_none() && (self.content_open || !is_narrow(window));
        let shown_there =
            matches!(&notice.about[..], [name] if details_visible && self.details.read(cx).shows_only(name));
        if !shown_there {
            notify(notice, window, cx);
        }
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
                self.show_selected(cx);
            }
            ListEvent::Clicked => {
                self.content_open = true;
                if is_narrow(window) {
                    self.focus_content(window, cx);
                }
                cx.notify();
            }
            ListEvent::Open => {
                self.content_open = true;
                self.focus_content(window, cx);
                cx.notify();
            }
        }
    }

    fn show_selected(&mut self, cx: &mut Context<Self>) {
        let names = self.list.read(cx).selected().to_vec();
        if self.editor.is_none() {
            // An empty page would have no way back.
            self.content_open &= !names.is_empty();
        }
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

    /// What had the focus is gone. Shortcuts only work from somewhere inside this view.
    fn restore_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.has_active_dialog(cx) {
            // It gives the focus back when it closes, and if that is too late, this runs again.
        } else if self.editor.is_some() {
            self.focus_content(window, cx);
        } else if self.store.read(cx).tunnels().is_empty() {
            self.focus.focus(window, cx);
        } else if is_narrow(window) && self.content_open {
            self.focus_content(window, cx);
        } else {
            self.focus_list(window, cx);
        }
    }

    fn close_editor(&mut self, cx: &mut Context<Self>) {
        self.editor = None;
        cx.notify();
    }

    /// Whether the editor can go away right now. If there is a reason against it, asks and continues
    /// later.
    fn may_leave(&mut self, leave: Leave, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some((editor, _)) = &self.editor else { return true };
        if editor.read(cx).is_working() {
            // Discarding is not possible any more, and the editor shows that it is busy. The window can
            // still be closed, because the service may never answer.
            if matches!(leave, Leave::Window) {
                self.ask_to_close_early(window, cx);
            }
            return false;
        }
        if !editor.read(cx).is_dirty(cx) {
            return true;
        }
        self.ask_to_discard(leave, window, cx);
        false
    }

    fn ask_to_discard(&mut self, leave: Leave, window: &mut Window, cx: &mut Context<Self>) {
        if window.has_active_dialog(cx) {
            return;
        }
        let this = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (this, leave) = (this.clone(), leave.clone());
            alert
                .title("Discard your changes?")
                .description("Everything that is not saved will be lost.")
                .confirm()
                .ok_text("Discard")
                .ok_variant(ButtonVariant::Danger)
                .cancel_text("Keep editing")
                .on_ok(move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| this.leave(leave.clone(), window, cx));
                    true
                })
        });
    }

    fn ask_to_close_early(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.has_active_dialog(cx) {
            return;
        }
        let this = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let this = this.clone();
            alert
                .title("Close while saving?")
                .description(
                    "The service is still working on it. If you close the window now, you will not see \
                     whether your changes were saved.",
                )
                .confirm()
                .ok_text("Close")
                .ok_variant(ButtonVariant::Danger)
                .cancel_text("Wait")
                .on_ok(move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| {
                        if this.editor.as_ref().is_some_and(|(editor, _)| editor.read(cx).is_working()) {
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
            Leave::Window => window.remove_window(),
        }
    }

    /// Goes back to the details, of `name` if given.
    fn after_editor(&mut self, name: Option<SharedString>, window: &mut Window, cx: &mut Context<Self>) {
        self.close_editor(cx);
        if let Some(name) = name {
            self.list.update(cx, |list, cx| list.select(Selection::only(name), window, cx));
        }
        self.show_selected(cx);
        self.restore_focus(window, cx);
    }

    fn open_editor(&mut self, stored: Option<Stored>, window: &mut Window, cx: &mut Context<Self>) {
        let editor = cx.new(|cx| Editor::new(stored, self.store.clone(), window, cx));
        let subscription = cx.subscribe_in(&editor, window, |this, _, event, window, cx| match event {
            EditorEvent::Close => this.back(window, cx),
            EditorEvent::Saved { name, failure } => {
                this.after_editor(Some(name.clone()), window, cx);
                if let Some(failure) = failure {
                    let title = format!("Could not reconnect {name}");
                    notify(&Notice::new(title, failure), window, cx);
                }
            }
        });
        editor.update(cx, |editor, cx| editor.enter(window, cx));
        self.editor = Some((editor, subscription));
        self.content_open = true;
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
                        notify(&Notice::new(format!("Could not open {name}"), &failure), window, cx);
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
        if names.is_empty() || self.editor.is_some() || window.has_active_dialog(cx) {
            return;
        }
        let store = self.store.read(cx);
        let connected = names.iter().filter(|name| store.get(name).is_some_and(|tunnel| tunnel.info.active));
        let connected = connected.count();
        let title = match &names[..] {
            [name] => format!("Delete {name}?"),
            _ => format!("Delete {} tunnels?", names.len()),
        };
        let mut text = match names.len() {
            1 => "Its config and private key are deleted from this computer.".to_owned(),
            2..=6 => format!(
                "{}. Their configs and private keys are deleted from this computer.",
                names.join(", ")
            ),
            _ => "Their configs and private keys are deleted from this computer.".to_owned(),
        };
        match connected {
            0 => {}
            1 if names.len() == 1 => text += " It is connected and will be disconnected.",
            1 => text += " One of them is connected and will be disconnected.",
            count => text += &format!(" {count} of them are connected and will be disconnected."),
        }
        let store = self.store.clone();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let store = store.clone();
            let names = names.clone();
            alert
                .title(title.clone())
                .description(text.clone())
                .confirm()
                .ok_text("Delete")
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, _, cx| {
                    store.update(cx, |store, cx| store.delete(names.clone(), cx));
                    true
                })
        });
    }

    fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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

    fn quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.may_leave(Leave::Window, window, cx) {
            window.remove_window();
        }
    }

    /// Shown instead of everything else when there is nothing to list.
    fn placeholder(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let store = self.store.read(cx);
        let page = match &store.status {
            Status::Failed(failure) => {
                let (title, text) = match failure {
                    Failure::NotInstalled => (
                        "The wgrs service is not installed",
                        "wgrs needs its system service, wgrsd, to manage tunnels. \
                         Install the wgrs package again, then retry."
                            .to_owned(),
                    ),
                    Failure::NotAuthorized => (
                        "You are not allowed to see the tunnels",
                        "Ask an administrator for access, or use wgrs from a local session.".to_owned(),
                    ),
                    Failure::Unreachable(detail) => (
                        "The wgrs service does not answer",
                        format!("Check it with “systemctl status wgrsd”, then retry. ({detail})"),
                    ),
                    other => ("Could not list the tunnels", other.message()),
                };
                let busy = store.is_listing();
                let retry = Button::new("retry")
                    .label(if busy { "Trying…" } else { "Retry" })
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.store.update(cx, |store, cx| store.refresh(cx));
                        cx.notify();
                    }));
                message_page(IconName::CircleAlert, title, text, Some(retry.into_any_element()), cx)
            }
            Status::Ready if store.tunnels().is_empty() => {
                let new = Button::new("new-first")
                    .primary()
                    .label("New tunnel")
                    .on_click(cx.listener(|this, _, window, cx| this.new_tunnel(window, cx)));
                message_page(
                    IconName::Network,
                    "No tunnels yet",
                    "Create one, or put a WireGuard config into /etc/wireguard.",
                    Some(new.into_any_element()),
                    cx,
                )
            }
            _ => return None,
        };
        Some(page.into_any_element())
    }
}

fn notify(notice: &Notice, window: &mut Window, cx: &mut App) {
    struct ByTitle;
    let notification = match notice.quiet {
        true => Notification::info(notice.text.clone()),
        false => Notification::error(notice.text.clone()),
    };
    // The same thing failing again replaces the first message.
    let notification = notification.title(notice.title.clone()).id1::<ByTitle>(notice.title.clone());
    let notification = if notice.stays() {
        // The toolkit's own button appears only below the mouse.
        notification.closable(false).action(|_, _, cx| {
            Button::new("close")
                .ghost()
                .icon(IconName::Close)
                .tooltip("Close")
                .on_click(cx.listener(|this, _, window, cx| this.dismiss(window, cx)))
        })
    } else {
        notification
    };
    window.push_notification(notification, cx);
}

fn show_shortcuts(window: &mut Window, cx: &mut App) {
    if window.has_active_dialog(cx) {
        return;
    }
    window.open_dialog(cx, |dialog, _, cx| {
        let rows = SHORTCUTS.iter().map(|(what, keys)| {
            let keys = keys.iter().filter_map(|key| Keystroke::parse(key).ok()).map(Kbd::new);
            h_flex()
                .justify_between()
                .py_1()
                .text_sm()
                .child(div().text_color(cx.theme().muted_foreground).child(*what))
                .child(h_flex().gap_1().children(keys))
        });
        dialog.title("Keyboard shortcuts").w(px(360.)).child(v_flex().children(rows))
    });
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let narrow = is_narrow(window);
        let full = StyleRefinement::default().size_full();
        let content = match &self.editor {
            Some((editor, _)) => editor.clone().cached(full.clone()).into_any_element(),
            None => self.details.clone().cached(full.clone()).into_any_element(),
        };
        let list = self.list.clone().cached(full);
        let placeholder = if self.editor.is_none() { self.placeholder(cx) } else { None };
        let only_editor = self.editor.is_some() && self.store.read(cx).tunnels().is_empty();

        h_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .key_context("Shell")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &NewTunnel, window, cx| this.new_tunnel(window, cx)))
            .on_action(cx.listener(|this, _: &EditTunnel, window, cx| this.edit(window, cx)))
            .on_action(cx.listener(|this, _: &DeleteSelected, window, cx| this.delete_selected(window, cx)))
            .on_action(cx.listener(|this, _: &Save, window, cx| {
                if let Some((editor, _)) = &this.editor {
                    editor.update(cx, |editor, cx| editor.save(false, false, window, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &Back, window, cx| this.back(window, cx)))
            .on_action(cx.listener(|this, _: &Quit, window, cx| this.quit(window, cx)))
            .on_action(cx.listener(|_, _: &ShowShortcuts, window, cx| show_shortcuts(window, cx)))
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
                } else if only_editor || (narrow && self.content_open) {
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
    }
}

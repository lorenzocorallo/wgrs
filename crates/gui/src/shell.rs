//! The window's root view: puts list and content next to each other, or one at a time in a small
//! window, and decides what the content is.

use crate::{
    actions::*,
    backend::Failure,
    details::Details,
    list::{ListEvent, TunnelList},
    state::{Notice, Status, Store},
    widgets::{LIST_WIDTH, is_narrow, message_page},
};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable as _, InteractiveElement as _,
    IntoElement, Keystroke, ParentElement as _, Render, StyleRefinement, Styled as _, Subscription, Window,
    component::{
        ActiveTheme as _, Disableable as _, IconName, WindowExt as _,
        button::{Button, ButtonVariant},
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

pub struct Shell {
    store: Entity<Store>,
    list: Entity<TunnelList>,
    details: Entity<Details>,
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
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() {
                    this.store.update(cx, |store, cx| store.refresh(cx));
                }
            }),
        ];
        let lost = cx.on_focus_lost(window, |this, window, cx| this.restore_focus(window, cx));
        subscriptions.push(lost);
        list.focus_handle(cx).focus(window, cx);
        Self {
            store,
            list,
            details,
            content_open: false,
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        }
    }

    fn on_notice(&mut self, _: &Entity<Store>, notice: &Notice, window: &mut Window, cx: &mut Context<Self>) {
        let details_visible = self.content_open || !is_narrow(window);
        let shown_there = notice
            .about
            .as_ref()
            .is_some_and(|name| details_visible && self.details.read(cx).shows_only(name));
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
            ListEvent::Selected => {
                let names = self.list.read(cx).selected().to_vec();
                self.details.update(cx, |details, cx| details.show(names, cx));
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

    fn focus_content(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.details.focus_handle(cx).focus(window, cx);
    }

    fn focus_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.list.focus_handle(cx).focus(window, cx);
    }

    /// What had the focus is gone. Shortcuts only work from somewhere inside this view.
    fn restore_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.store.read(cx).tunnels().is_empty() {
            self.focus.focus(window, cx);
        } else if is_narrow(window) && self.content_open {
            self.focus_content(window, cx);
        } else {
            self.focus_list(window, cx);
        }
    }

    fn delete_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut names = self.list.read(cx).selected().to_vec();
        names.retain(|name| !self.store.read(cx).is_deleting(name));
        if names.is_empty() || window.has_active_dialog(cx) {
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
        self.content_open = false;
        self.focus_list(window, cx);
        cx.notify();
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
            Status::Ready if store.tunnels().is_empty() => message_page(
                IconName::Network,
                "No tunnels yet",
                "Put a WireGuard config into /etc/wireguard.",
                None,
                cx,
            ),
            _ => return None,
        };
        Some(page.into_any_element())
    }
}

fn notify(notice: &Notice, window: &mut Window, cx: &mut App) {
    struct ByTitle;
    let notification = if notice.quiet {
        Notification::info(notice.text.clone())
    } else {
        // Errors stay until they are read.
        Notification::error(notice.text.clone()).autohide(false)
    };
    // The same thing failing again replaces the first message.
    window
        .push_notification(notification.title(notice.title.clone()).id1::<ByTitle>(notice.title.clone()), cx);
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
        let content = self.details.clone().cached(full.clone());
        let list = self.list.clone().cached(full);
        let placeholder = self.placeholder(cx);

        h_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .key_context("Shell")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &DeleteSelected, window, cx| this.delete_selected(window, cx)))
            .on_action(cx.listener(|this, _: &Back, window, cx| this.back(window, cx)))
            .on_action(cx.listener(|_, _: &Quit, window, _| window.remove_window()))
            .on_action(cx.listener(|_, _: &ShowShortcuts, window, cx| show_shortcuts(window, cx)))
            .on_action(cx.listener(|this, _: &FocusFilter, window, cx| {
                this.content_open = false;
                this.list.update(cx, |list, cx| list.focus_filter(window, cx));
                cx.notify();
            }))
            .map(|shell| {
                if let Some(placeholder) = placeholder {
                    shell.child(placeholder)
                } else if narrow && self.content_open {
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

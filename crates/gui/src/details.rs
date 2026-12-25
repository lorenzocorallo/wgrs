//! The content pane for the selected tunnels: one with all its details, or several with what can be
//! done with them together.

use crate::{
    actions::*,
    backend::{Failure, READ_TIMEOUT, within},
    format,
    list::{more_button, more_menu, switch_buttons},
    state::{Phase, Store, Tunnel},
    traffic::Traffic,
    widgets::{Tone, banner, content_width, is_narrow, message_page, phase_color, status_dot},
};
use futures::{
    channel::oneshot,
    future::{Either, select},
};
use gpui_kit::{
    Anchor, AnyElement, App, Context, Div, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ListAlignment, ListState, ParentElement as _, Pixels, Render,
    SharedString, Styled as _, Subscription, Task, Window,
    component::{
        ActiveTheme as _, Disableable as _, IconName, Sizable as _, StyledExt as _,
        button::{Button, ButtonVariants as _},
        clipboard::Clipboard,
        h_flex,
        menu::DropdownMenu as _,
        scroll::ScrollableElement as _,
        switch::Switch,
        v_flex,
    },
    div, list,
    prelude::FluentBuilder as _,
    px,
};
use std::{
    rc::Rc,
    time::{Duration, Instant},
};
use wgrs_common::dbus::{PeerInfo, TunnelStats};

/// Longer lines would be hard to follow from label to value.
const MAX_WIDTH: Pixels = px(900.);
/// List items before the peers.
const SECTIONS: usize = 2;
/// A peer can have thousands of ranges. Nobody reads them here.
const MAX_RANGES: usize = 48;

pub enum DetailsEvent {
    Edit,
}

/// Everything about a tunnel that this view shows, to tell whether it has to change.
struct Shown {
    tunnel: Rc<Tunnel>,
    phase: Phase,
    autostart: bool,
    failure: Option<SharedString>,
    needs_reconnect: bool,
}

impl PartialEq for Shown {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.tunnel, &other.tunnel)
            && (self.phase, self.autostart, &self.failure, self.needs_reconnect)
                == (other.phase, other.autostart, &other.failure, other.needs_reconnect)
    }
}

pub struct Details {
    store: Entity<Store>,
    names: Vec<SharedString>,
    shown: Vec<Shown>,
    /// The config is being fetched for the editor.
    pub opening: bool,
    traffic: Option<Traffic>,
    traffic_failure: Option<Failure>,
    counting: Option<Task<()>>,
    /// Whether the last reading was drawn. The editor or the list can cover this view.
    drawn: bool,
    list: ListState,
    /// The connect button, which is where the keyboard focus enters.
    focus: FocusHandle,
    _store: Subscription,
    _visibility: Option<Subscription>,
}

impl EventEmitter<DetailsEvent> for Details {}

impl Focusable for Details {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Details {
    pub fn new(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        Self {
            _store: cx.observe(&store, |this, _, cx| this.update(cx)),
            _visibility: None,
            store,
            names: Vec::new(),
            shown: Vec::new(),
            opening: false,
            traffic: None,
            traffic_failure: None,
            counting: None,
            drawn: false,
            list: ListState::new(0, ListAlignment::Top, px(200.)),
            focus: cx.focus_handle().tab_stop(true),
        }
    }

    /// Listens to a window that this view is new in.
    pub fn attach(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let on_change =
            |this: &mut Self, _, window: &mut Window, cx: &mut Context<Self>| this.count(window, cx);
        self._visibility = Some(cx.observe_window_visibility(window, on_change));
        // It waits for the frames of the last window.
        self.counting = None;
    }

    pub fn show(&mut self, names: Vec<SharedString>, cx: &mut Context<Self>) {
        if self.names != names {
            self.names = names;
            self.counting = None;
            self.traffic = None;
            self.traffic_failure = None;
            self.list.reset(0);
            self.update(cx);
        }
    }

    pub fn names(&self) -> &[SharedString] {
        &self.names
    }

    pub fn shows_only(&self, name: &str) -> bool {
        matches!(&self.names[..], [only] if only == name)
    }

    fn update(&mut self, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let shown: Vec<_> = self
            .names
            .iter()
            .filter_map(|name| store.get(name))
            .map(|tunnel| Shown {
                tunnel: tunnel.clone(),
                phase: store.phase(tunnel),
                autostart: store.autostart(tunnel),
                failure: store.failure(&tunnel.name).cloned(),
                needs_reconnect: store.needs_reconnect(tunnel),
            })
            .collect();
        if shown == self.shown {
            return;
        }
        self.shown = shown;
        if let [only] = &self.shown[..] {
            let items = SECTIONS + only.tunnel.info.peers.len();
            if self.list.item_count() == items {
                self.list.remeasure();
            } else {
                self.list.reset(items);
            }
        }
        cx.notify();
    }

    /// Reads the counters once per second for as long as there is a connected tunnel to look at.
    /// Every render calls this, so it starts when such a tunnel appears.
    fn count(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let connected = matches!(&self.shown[..], [only] if only.phase == Phase::Connected);
        if !connected {
            self.traffic = None;
            self.traffic_failure = None;
        }
        if !connected || !window.is_visible() {
            self.counting = None;
            return;
        }
        if self.counting.is_some() {
            return;
        }
        self.counting = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                let started = Instant::now();
                let Ok(call) = this.update(cx, |this, cx| {
                    this.store.read(cx).backend.call(cx, async |manager| manager.stats().await)
                }) else {
                    return;
                };
                // Every timer wakes the process up, so the one that paces the readings also notices
                // a late answer, and only that needs another one.
                let second = cx.background_executor().timer(Duration::from_secs(1));
                let (result, pause) = match select(call, second).await {
                    Either::Left((result, second)) => (result, second),
                    Either::Right(((), call)) => {
                        let timeout = cx.background_executor().timer(READ_TIMEOUT);
                        (within(timeout, call).await, Task::ready(()))
                    }
                };
                // Do not insist on a service that is in trouble.
                let pause = match result {
                    Ok(_) => pause,
                    Err(_) => cx.background_executor().timer(Duration::from_secs(10)),
                };
                if this.update(cx, |this, cx| this.counted(result, started, cx)).is_err() {
                    return;
                }
                // Not every compositor tells that a window is hidden, but none of them draws it
                // then. Waiting for the frame stops the counting in that case, too.
                let (drawn, frame) = oneshot::channel();
                let _ = cx.update(|window, _| {
                    window.on_next_frame(move |_, _| {
                        let _ = drawn.send(());
                    })
                });
                let _ = frame.await;
                pause.await;
                let go_on = this.update(cx, |this, _| {
                    if !this.drawn {
                        // The next render starts it again.
                        this.counting = None;
                    }
                    this.drawn
                });
                if !go_on.unwrap_or(false) {
                    return;
                }
            }
        }));
    }

    fn counted(&mut self, result: Result<Vec<TunnelStats>, Failure>, at: Instant, cx: &mut Context<Self>) {
        match result {
            Ok(stats) => {
                let stats = stats.into_iter().find(|stats| self.shows_only(&stats.name));
                self.traffic = stats.map(|stats| Traffic::new(stats, at, self.traffic.as_ref()));
                self.traffic_failure = None;
            }
            Err(failure) => {
                self.traffic = None;
                self.traffic_failure = Some(failure);
            }
        }
        self.drawn = false;
        cx.notify();
    }

    fn header(&self, only: &Shown, window: &Window, cx: &mut Context<Self>) -> Div {
        let name = only.tunnel.name.clone();
        let phase = only.phase;
        let store = self.store.clone();
        let connect = Button::new("connect")
            .track_focus(&self.focus)
            .label(match phase {
                Phase::Connecting => "Cancel",
                _ if phase.is_on() => "Disconnect",
                _ => "Connect",
            })
            .when(!phase.is_on(), |button| button.primary())
            .disabled(matches!(phase, Phase::Disconnecting | Phase::Deleting))
            .on_click({
                let name = name.clone();
                move |_, _, cx| {
                    store.update(cx, |store, cx| store.set_active([name.clone()], !phase.is_on(), cx))
                }
            });
        let busy = self.opening || phase == Phase::Deleting;

        h_flex()
            .flex_none()
            .max_w(MAX_WIDTH)
            .flex_wrap()
            .gap_x_4()
            .gap_y_3()
            .px_5()
            .pt_5()
            .pb_4()
            .when(is_narrow(window), |header| {
                header.pl_3().child(
                    Button::new("back")
                        .ghost()
                        .icon(IconName::ArrowLeft)
                        .tooltip_with_action("Back", &Back, None)
                        .on_click(|_, window, cx| window.dispatch_action(Box::new(Back), cx)),
                )
            })
            .child(
                v_flex()
                    .flex_1()
                    .min_w(px(140.))
                    .gap_0p5()
                    .child(div().truncate().text_lg().font_semibold().child(name))
                    .child(
                        h_flex()
                            .gap_2()
                            .text_sm()
                            .text_color(phase_color(phase, cx))
                            .child(status_dot(phase, cx))
                            .child(phase.label()),
                    ),
            )
            .child(
                h_flex()
                    .flex_none()
                    .gap_2()
                    .child(connect)
                    .child(
                        Button::new("edit")
                            .label(if self.opening { "Opening…" } else { "Edit" })
                            .disabled(busy)
                            .tooltip_with_action("Edit the config", &EditTunnel, None)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(DetailsEvent::Edit))),
                    )
                    .child(
                        more_button().disabled(busy).dropdown_menu_with_anchor(Anchor::TopRight, more_menu),
                    ),
            )
    }

    fn item(&self, index: usize, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let [only] = &self.shown[..] else { return div().into_any_element() };
        let stacked = content_width(window) < px(440.);
        let item = match index {
            0 => {
                let traffic = (only.phase == Phase::Connected).then(|| self.traffic(cx));
                let parts: Vec<_> = self.banners(only, cx).into_iter().chain(traffic).collect();
                let has_parts = !parts.is_empty();
                v_flex().gap_4().children(parts).when(has_parts, |parts| parts.pb_5())
            }
            1 => self.interface(only, stacked, cx),
            _ => match only.tunnel.info.peers.get(index - SECTIONS) {
                Some(peer) => self.peer(index - SECTIONS, peer, stacked, cx),
                None => return div().into_any_element(),
            },
        };
        div().px_5().w_full().max_w(MAX_WIDTH).child(item.w_full()).into_any_element()
    }

    fn banners(&self, only: &Shown, cx: &mut Context<Self>) -> Vec<Div> {
        let info = &only.tunnel.info;
        let problem = (!info.problem.is_empty()).then(|| {
            let edit = Button::new("fix")
                .outline()
                .small()
                .label("Edit")
                .disabled(self.opening)
                .on_click(cx.listener(|_, _, _, cx| cx.emit(DetailsEvent::Edit)));
            banner(Tone::Warning, format::sentence(&info.problem), Some(edit.into_any_element()), cx)
        });
        let changes = only.needs_reconnect.then(|| {
            let (store, name) = (self.store.clone(), only.tunnel.name.clone());
            let reconnect =
                Button::new("reconnect").outline().small().label("Reconnect").on_click(move |_, _, cx| {
                    store.update(cx, |store, cx| store.reconnect(name.clone(), cx))
                });
            banner(Tone::Neutral, "Reconnect to apply the changes.", Some(reconnect.into_any_element()), cx)
        });
        let failure = only.failure.clone().map(|failure| {
            let text = v_flex()
                .child(div().font_medium().child("Could not connect"))
                .child(div().text_color(cx.theme().muted_foreground).child(failure));
            banner(Tone::Error, text, None, cx)
        });
        let traffic = self.traffic_failure.as_ref().map(|failure| {
            banner(Tone::Error, format!("Cannot read the counters. {}", failure.message()), None, cx)
        });
        [problem, changes, failure, traffic].into_iter().flatten().collect()
    }

    fn traffic(&self, cx: &App) -> Div {
        let traffic = self.traffic.as_ref();
        let rate = traffic.and_then(|traffic| traffic.rate);
        let missing = || "–".to_owned();
        let cell = |label: &'static str, value: String, detail: String| {
            v_flex()
                .flex_1()
                .min_w(px(130.))
                .gap_0p5()
                .px_3()
                .py_2()
                .child(div().text_xs().text_color(cx.theme().muted_foreground).child(label))
                .child(div().text_base().font_medium().child(value))
                .child(div().text_xs().text_color(cx.theme().muted_foreground).child(detail))
        };
        let total = |count: Option<u64>| match count {
            Some(count) => format!("{} in total", format::bytes(count)),
            None => " ".into(),
        };
        h_flex()
            .flex_wrap()
            .rounded(cx.theme().radius_lg)
            .border_1()
            .border_color(cx.theme().border)
            .child(cell(
                "Receiving",
                rate.map_or_else(missing, |rate| format::rate(rate.received)),
                total(traffic.map(|traffic| traffic.total.received)),
            ))
            .child(cell(
                "Sending",
                rate.map_or_else(missing, |rate| format::rate(rate.sent)),
                total(traffic.map(|traffic| traffic.total.sent)),
            ))
            .child(cell(
                "Last handshake",
                traffic.map_or_else(missing, |traffic| format::age(traffic.last_handshake)),
                match traffic {
                    Some(traffic) if traffic.last_handshake == 0 => "No peer has answered yet".into(),
                    _ => " ".into(),
                },
            ))
    }

    fn interface(&self, only: &Shown, stacked: bool, cx: &App) -> Div {
        let info = &only.tunnel.info;
        let port = match (info.listen_port, &self.traffic) {
            (0, Some(traffic)) if traffic.listen_port != 0 => format!("{} (automatic)", traffic.listen_port),
            (0, _) => "Automatic".into(),
            (port, _) => port.to_string(),
        };
        let mtu = if info.mtu == 0 { "Automatic".into() } else { info.mtu.to_string() };
        let store = self.store.clone();
        let name = only.tunnel.name.clone();
        let autostart = Switch::new("autostart")
            .small()
            .checked(only.autostart)
            .color(cx.theme().success)
            .accessibility_label("Connect at boot")
            .on_click(move |&on, _, cx| {
                store.update(cx, |store, cx| store.set_autostart(name.clone(), on, cx))
            });
        let peers = match info.peers.len() {
            0 => "No peers".into(),
            1 => "Peer".into(),
            count => format!("{count} peers"),
        };

        v_flex()
            .child(title("Interface", cx))
            .child(
                card(cx)
                    .when(!info.public_key.is_empty(), |card| {
                        card.child(row("Public key", key(&info.public_key, "interface-key", cx), stacked, cx))
                    })
                    .child(row("Addresses", items(&info.addresses, "None", cx), stacked, cx))
                    .child(row("DNS", items(&info.dns, "Unchanged", cx), stacked, cx))
                    .child(row("Listen port", div().child(port), stacked, cx))
                    .child(row("MTU", div().child(mtu), stacked, cx))
                    .when(info.has_hooks, |card| {
                        let text = div().child("Runs commands as root when it connects or disconnects");
                        card.child(row("Commands", text.text_color(cx.theme().warning), stacked, cx))
                    })
                    .child(row("Connect at boot", div().child(autostart), stacked, cx)),
            )
            .child(title(peers, cx).mt_5())
    }

    fn peer(&self, index: usize, peer: &PeerInfo, stacked: bool, cx: &App) -> Div {
        let stats = self.traffic.as_ref().and_then(|traffic| traffic.peer(&peer.public_key));
        let endpoint = match stats {
            // The address in use, where the config has a name or nothing at all.
            Some(stats) if !stats.endpoint.is_empty() && stats.endpoint != peer.endpoint => {
                let configured = Some(&peer.endpoint).filter(|endpoint| !endpoint.is_empty());
                mono(
                    configured.map_or_else(
                        || stats.endpoint.clone(),
                        |configured| format!("{configured} ({})", stats.endpoint),
                    ),
                    cx,
                )
            }
            _ if peer.endpoint.is_empty() => div().child("Waits for the peer to connect"),
            _ => mono(peer.endpoint.clone(), cx),
        };
        let shown = &peer.allowed_ips[..peer.allowed_ips.len().min(MAX_RANGES)];
        let more = peer.allowed_ips.len() - shown.len();
        let mut allowed = shown.join(", ");
        if more > 0 {
            allowed += &format!(" and {more} more");
        }

        let card = card(cx)
            .mb_3()
            .child(row("Public key", key(&peer.public_key, ("peer-key", index), cx), stacked, cx))
            .child(row("Endpoint", endpoint, stacked, cx))
            .child(row("Allowed IPs", items(&[allowed], "None", cx), stacked, cx))
            .when(peer.persistent_keepalive > 0, |card| {
                let text = format!("Every {} s", peer.persistent_keepalive);
                card.child(row("Keepalive", div().child(text), stacked, cx))
            })
            .when(peer.has_preshared_key, |card| {
                card.child(row("Preshared key", div().child("Set"), stacked, cx))
            })
            .when_some(stats, |card, stats| {
                let transfer =
                    format!("{} received, {} sent", format::bytes(stats.received), format::bytes(stats.sent));
                card.child(row("Handshake", div().child(format::age(stats.last_handshake)), stacked, cx))
                    .child(row("Transfer", div().child(transfer), stacked, cx))
            });
        div().child(card)
    }

    fn several(&self, cx: &App) -> Div {
        let connected = self.shown.iter().filter(|shown| shown.tunnel.info.active).count();
        let text = match connected {
            0 => "None of them is connected.".into(),
            count if count == self.shown.len() => "All of them are connected.".into(),
            1 => "1 of them is connected.".into(),
            count => format!("{count} of them are connected."),
        };
        let actions = h_flex()
            .gap_2()
            .children(switch_buttons(self.names.clone(), &self.store, cx))
            .child(more_button().dropdown_menu_with_anchor(Anchor::TopRight, more_menu));
        let title = format!("{} tunnels selected", self.shown.len());
        message_page(IconName::Network, title, text, Some(actions.into_any_element()), cx)
    }
}

fn title(text: impl Into<SharedString>, cx: &App) -> Div {
    div().pb_2().text_sm().font_semibold().text_color(cx.theme().muted_foreground).child(text.into())
}

fn card(cx: &App) -> Div {
    v_flex().w_full().px_3().py_1p5().rounded(cx.theme().radius_lg).border_1().border_color(cx.theme().border)
}

fn row(label: &'static str, value: Div, stacked: bool, cx: &App) -> Div {
    div()
        .flex()
        .w_full()
        .py_1p5()
        .text_sm()
        .line_height(px(20.))
        .map(|row| if stacked { row.flex_col() } else { row.items_start().gap_4() })
        .child(div().flex_none().w(px(112.)).text_color(cx.theme().muted_foreground).child(label))
        .child(value.min_w_0().when(!stacked, |value| value.flex_1()))
}

fn mono(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .font_family(cx.theme().mono_font_family.clone())
        .text_size(cx.theme().mono_font_size)
        .child(text.into())
}

fn key(key: &str, id: impl Into<gpui_kit::ElementId>, cx: &App) -> Div {
    h_flex()
        .gap_1()
        .child(mono(key.to_owned(), cx).truncate())
        .child(div().flex_none().my(px(-2.)).child(Clipboard::new(id).value(key.to_owned()).tooltip("Copy")))
}

fn items(items: &[String], none: &'static str, cx: &App) -> Div {
    let text = items.join(", ");
    if text.is_empty() { div().child(none) } else { mono(text, cx) }
}

impl Render for Details {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.drawn = true;
        self.count(window, cx);
        let pane = v_flex().size_full().bg(cx.theme().background).key_context("Details");
        match &self.shown[..] {
            [] => pane,
            [only] => pane.child(self.header(only, window, cx)).child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .child(
                        list(
                            self.list.clone(),
                            cx.processor(|this, index, window, cx| this.item(index, window, cx)),
                        )
                        .size_full(),
                    )
                    .vertical_scrollbar(&self.list),
            ),
            _ => pane.child(self.several(cx)),
        }
    }
}

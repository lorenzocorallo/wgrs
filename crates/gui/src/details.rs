//! The content pane for the selected tunnels: one with all its details, or several with what can be
//! done with them together.

use crate::{
    actions::*,
    backend::{Failure, READ_TIMEOUT, within},
    format,
    list::{more_button, more_menu, switch_buttons},
    motion,
    state::{Phase, Store, Tunnel},
    theme::live,
    traffic::{Traffic, chart},
    widgets::{
        Copy, Switch, Tone, banner, content_width, heading, is_narrow, mono, panel, phase_color, status_dot,
        tabular,
    },
};
use futures::{
    channel::oneshot,
    future::{Either, select},
};
use gpui_kit::{
    Anchor, AnyElement, App, Context, Div, ElementId, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ListAlignment, ListState, ParentElement as _, Pixels, Render, Role,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task, UniformListScrollHandle,
    Window,
    component::{
        ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _,
        button::{Button, ButtonVariants as _},
        h_flex,
        menu::DropdownMenu as _,
        scroll::ScrollableElement as _,
        v_flex,
    },
    div, list,
    prelude::FluentBuilder as _,
    px, transparent_black, uniform_list,
};
use std::{
    collections::{HashMap, HashSet},
    mem,
    ops::Range,
    rc::Rc,
    time::{Duration, Instant},
};
use wgrs_common::dbus::{PeerInfo, PeerStats, TunnelStats};

/// Longer lines would be hard to follow from label to value.
const MAX_WIDTH: Pixels = px(880.);
/// List items before the peers.
const SECTIONS: usize = 2;
const LABEL: Pixels = px(128.);
/// For the short key of a peer, when there is room for it.
const KEY: Pixels = px(96.);
const HANDSHAKE: Pixels = px(96.);
const BYTES: Pixels = px(84.);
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
    /// Of all connected tunnels, so that choosing another one shows its last minute, too.
    traffic: HashMap<String, Traffic>,
    traffic_failure: Option<Failure>,
    counting: Option<Task<()>>,
    /// Whether the last reading was drawn. The editor or the list can cover this view.
    drawn: bool,
    /// Counts what happened to the tunnel that is shown, so that each time it connects is a new one.
    changes: usize,
    /// It connected while somebody was looking.
    arrived: Option<usize>,
    /// The peers that show everything about them, by public key.
    open_peers: HashSet<String>,
    list: ListState,
    several_scroll: UniformListScrollHandle,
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
            traffic: HashMap::new(),
            traffic_failure: None,
            counting: None,
            drawn: false,
            changes: 0,
            arrived: None,
            open_peers: HashSet::new(),
            list: ListState::new(0, ListAlignment::Top, px(200.)),
            several_scroll: UniformListScrollHandle::new(),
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
            self.traffic_failure = None;
            self.arrived = None;
            self.open_peers.clear();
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
        if let ([before], [now]) = (&self.shown[..], &shown[..])
            && before.tunnel.name == now.tunnel.name
            && before.phase != now.phase
        {
            self.changes += 1;
            self.arrived = (now.phase == Phase::Connected).then_some(self.changes);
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
                let mut before = mem::take(&mut self.traffic);
                let read = stats.into_iter().map(|stats| {
                    let before = before.remove(&stats.name);
                    (stats.name.clone(), Traffic::new(stats, at, before))
                });
                self.traffic = read.collect();
                self.traffic_failure = None;
            }
            Err(failure) => {
                self.traffic.clear();
                self.traffic_failure = Some(failure);
            }
        }
        self.drawn = false;
        cx.notify();
    }

    /// The name with the state below it, and what can be done.
    fn header(
        &self,
        name: impl Into<SharedString>,
        state: Div,
        actions: impl IntoIterator<Item = AnyElement>,
        window: &Window,
        cx: &App,
    ) -> Div {
        let narrow = is_narrow(window);
        let top = self.list.logical_scroll_top();
        let is_scrolled = top.item_ix > 0 || top.offset_in_item > px(0.);
        // Only where something is on its way below it.
        let edge = if is_scrolled && self.shown.len() == 1 { cx.theme().border } else { transparent_black() };
        div().flex_none().border_b_1().border_color(edge).child(
            h_flex()
                .max_w(MAX_WIDTH + margin(window) * 2.)
                .flex_wrap()
                .items_start()
                .gap_x_4()
                .gap_y_3()
                .px(margin(window))
                .pt_3()
                .pb_4()
                .when(narrow, |header| {
                    header.gap_x_2().child(
                        Button::new("back")
                            .ghost()
                            .ml(px(-8.))
                            .icon(IconName::ArrowLeft)
                            .tooltip_with_action("Back", &Back, None)
                            .on_click(|_, window, cx| window.dispatch_action(Box::new(Back), cx)),
                    )
                })
                .child(
                    v_flex()
                        .flex_1()
                        .min_w(px(140.))
                        // As high as the buttons, so that it is on one line with them and the filter.
                        .child(
                            div()
                                .h_8()
                                .line_height(px(32.))
                                .truncate()
                                .text_xl()
                                .font_semibold()
                                .child(name.into()),
                        )
                        .child(state.h_5().text_sm()),
                )
                .child(h_flex().flex_none().gap_2().children(actions)),
        )
    }

    fn state(&self, only: &Shown, cx: &App) -> Div {
        let color = phase_color(only.phase, cx);
        h_flex()
            .gap_2()
            .text_color(color)
            .child(
                status_dot(only.phase, cx)
                    .children(self.arrived.map(|change| motion::pulse(("connected", change), live(cx)))),
            )
            .child(only.phase.label())
    }

    fn actions(&self, only: &Shown, cx: &mut Context<Self>) -> [AnyElement; 3] {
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
            .on_click(move |_, _, cx| {
                store.update(cx, |store, cx| store.set_active([name.clone()], !phase.is_on(), cx))
            });
        let busy = self.opening || phase == Phase::Deleting;
        let edit = Button::new("edit")
            .ghost()
            .label(if self.opening { "Opening…" } else { "Edit" })
            .disabled(busy)
            .tooltip_with_action("Edit the config", &EditTunnel, None)
            .on_click(cx.listener(|_, _, _, cx| cx.emit(DetailsEvent::Edit)));
        let more = more_button().disabled(busy).dropdown_menu_with_anchor(Anchor::TopRight, more_menu);
        [edit.into_any_element(), more.into_any_element(), connect.into_any_element()]
    }

    fn item(&self, index: usize, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let [only] = &self.shown[..] else { return div().into_any_element() };
        let width = content_width(window).min(MAX_WIDTH + margin(window) * 2.) - margin(window) * 2.;
        let item = match index {
            0 => {
                let traffic = (only.phase == Phase::Connected).then(|| self.traffic(only, width, cx));
                let banners = self.banners(only, cx).into_iter().map(IntoElement::into_any_element);
                let parts: Vec<_> = banners.chain(traffic).collect();
                let has_parts = !parts.is_empty();
                v_flex().gap_3().children(parts).when(has_parts, |parts| parts.pb_5())
            }
            1 => self.interface(only, width, cx),
            _ => match &only.tunnel.info.peers[..] {
                [peer] => div().pb_6().child(self.peer(index - SECTIONS, peer, only, width, false, cx)),
                peers => match peers.get(index - SECTIONS) {
                    Some(peer) => self.peer_row(index - SECTIONS, peer, only, width, cx),
                    None => return div().into_any_element(),
                },
            },
        };
        let item = item.w_full().max_w(MAX_WIDTH);
        div().px(margin(window)).w_full().child(item).into_any_element()
    }

    fn banners(&self, only: &Shown, cx: &mut Context<Self>) -> Vec<Div> {
        let info = &only.tunnel.info;
        let problem = (!info.problem.is_empty()).then(|| {
            let edit = Button::new("fix")
                .small()
                .label("Edit")
                .disabled(self.opening)
                .on_click(cx.listener(|_, _, _, cx| cx.emit(DetailsEvent::Edit)));
            banner(Tone::Warning, format::sentence(&info.problem), Some(edit.into_any_element()), cx)
        });
        let changes = only.needs_reconnect.then(|| {
            let (store, name) = (self.store.clone(), only.tunnel.name.clone());
            let reconnect = Button::new("reconnect")
                .small()
                .label("Reconnect")
                .on_click(move |_, _, cx| store.update(cx, |store, cx| store.reconnect(name.clone(), cx)));
            banner(Tone::Neutral, "Reconnect to apply the changes.", Some(reconnect.into_any_element()), cx)
        });
        let failure = only.failure.clone().map(|failure| {
            let text = v_flex()
                .child(div().font_medium().child("Could not connect"))
                .child(div().text_color(cx.theme().sidebar_foreground).child(failure));
            banner(Tone::Error, text, None, cx)
        });
        let traffic = self.traffic_failure.as_ref().map(|failure| {
            banner(Tone::Error, format!("Cannot read the counters. {}", failure.message()), None, cx)
        });
        [problem, changes, failure, traffic].into_iter().flatten().collect()
    }

    fn traffic(&self, only: &Shown, width: Pixels, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let traffic = self.traffic.get(only.tunnel.name.as_str());
        let quiet = |text: String| div().text_xs().text_color(theme.muted_foreground).child(text);
        let rate = |label: &'static str, mark: Div, rate: Option<f64>, total: Option<u64>| {
            let (number, unit) = rate
                .map(format::rate)
                .unwrap_or_else(|| "– ".into())
                .split_once(' ')
                .map_or_else(Default::default, |(number, unit)| (number.to_owned(), unit.to_owned()));
            v_flex()
                .flex_1()
                .min_w(px(128.))
                .child(
                    h_flex()
                        .gap_2()
                        .child(mark)
                        .child(div().text_sm().text_color(theme.sidebar_foreground).child(label)),
                )
                .child(
                    h_flex()
                        .items_baseline()
                        .gap_1()
                        .child(
                            div()
                                .text_size(px(24.))
                                .line_height(px(32.))
                                .font_medium()
                                .font_features(tabular())
                                .child(number),
                        )
                        .child(div().text_sm().text_color(theme.muted_foreground).child(unit)),
                )
                .child(
                    quiet(
                        total.map_or_else(String::new, |total| format!("{} in total", format::bytes(total))),
                    )
                    .h_4(),
                )
        };
        let handshake = match traffic {
            Some(Traffic { last_handshake: 0, .. }) => "None yet".into(),
            Some(traffic) => format::age(traffic.last_handshake),
            None => String::new(),
        };
        let numbers = h_flex()
            .flex_wrap()
            .items_start()
            .gap_x_4()
            .gap_y_3()
            .px_4()
            .pt(px(14.))
            .child(rate(
                "Receiving",
                div().w_2().h_2().rounded(px(2.)).bg(live(cx)),
                traffic.and_then(|traffic| traffic.rate).map(|rate| rate.received),
                traffic.map(|traffic| traffic.total.received),
            ))
            .child(rate(
                "Sending",
                div().w_2().h(px(2.)).rounded(px(1.)).bg(theme.chart_2),
                traffic.and_then(|traffic| traffic.rate).map(|rate| rate.sent),
                traffic.map(|traffic| traffic.total.sent),
            ))
            .child(
                v_flex()
                    .when(width >= px(460.), |last| last.items_end())
                    .child(div().text_sm().text_color(theme.sidebar_foreground).child("Last handshake"))
                    .child(
                        div()
                            .text_sm()
                            .line_height(px(32.))
                            .font_features(tabular())
                            .text_color(theme.muted_foreground)
                            .child(handshake),
                    ),
            );
        let panel = panel(cx)
            .overflow_hidden()
            .child(numbers)
            .child(div().pt_3().w_full().h(px(108.)).child(chart(traffic, cx)));
        match self.arrived {
            Some(change) => motion::arrive(("traffic", change), panel).into_any_element(),
            None => panel.into_any_element(),
        }
    }

    fn interface(&self, only: &Shown, width: Pixels, cx: &App) -> Div {
        let info = &only.tunnel.info;
        let store = self.store.clone();
        let name = only.tunnel.name.clone();
        let autostart =
            Switch::new("autostart", "Connect at boot", only.autostart).on_change(move |on, _, cx| {
                store.update(cx, |store, cx| store.set_autostart(name.clone(), on, cx))
            });
        let field = |label, value: AnyElement| field(label, value, width, cx);

        let own = v_flex()
            .child(heading("Interface", cx).pb_1())
            .when(!info.addresses.is_empty(), |own| {
                own.child(field("Addresses", values("address", &info.addresses, cx)))
            })
            .when(!info.dns.is_empty(), |own| own.child(field("DNS", values("dns", &info.dns, cx))))
            .when(!info.public_key.is_empty(), |own| {
                own.child(field("Public key", key("interface-key", &info.public_key, cx)))
            })
            .when(info.listen_port != 0, |own| {
                own.child(field("Listen port", info.listen_port.to_string().into_any_element()))
            })
            .when(info.mtu != 0, |own| own.child(field("MTU", info.mtu.to_string().into_any_element())))
            .when(info.has_hooks, |own| {
                let text = div().child("Runs commands as root when it connects or disconnects");
                own.child(field("Commands", text.text_color(cx.theme().warning).into_any_element()))
            })
            .child(field("Connect at boot", h_flex().h_5().child(autostart).into_any_element()));

        let count = info.peers.len();
        let has_stats = only.phase == Phase::Connected;
        let peers = match count {
            0 => heading("No peers", cx).pb_6(),
            1 => heading("Peer", cx).pb_1(),
            _ => {
                let name = |text: &'static str| div().flex_none().text_right().child(text);
                let columns = h_flex()
                    .flex_1()
                    .gap_3()
                    .justify_end()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(name("Handshake").w(HANDSHAKE))
                    .when(width >= px(520.), |columns| {
                        columns.child(name("Received").w(BYTES)).child(name("Sent").w(BYTES))
                    });
                h_flex()
                    .h_8()
                    .child(heading(format!("{count} peers"), cx).flex_none())
                    .when(has_stats, |row| row.child(columns))
            }
        };
        own.child(peers.mt_6())
    }

    /// One of several: what tells it apart, and whether it is there. A click shows the rest.
    fn peer_row(
        &self,
        index: usize,
        peer: &PeerInfo,
        only: &Shown,
        width: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = cx.theme();
        let is_open = self.open_peers.contains(&peer.public_key);
        let stats = self.stats(peer, only);
        let endpoint = match stats {
            Some(stats) if peer.endpoint.is_empty() => &stats.endpoint,
            _ => &peer.endpoint,
        };
        let ranges = match &peer.allowed_ips[..] {
            [] => String::new(),
            [only] => only.clone(),
            [first, rest @ ..] => format!("{first} +{}", rest.len()),
        };
        // The endpoint is what people know, and a peer that comes to us has a range instead.
        let (first, second) = if endpoint.is_empty() { (&ranges, "") } else { (endpoint, &ranges[..]) };
        let number = |text: String, width: Pixels| {
            div().flex_none().w(width).text_right().font_features(tabular()).child(text)
        };
        let (key, hover, ring) = (peer.public_key.clone(), theme.list_hover, theme.ring);
        let arrow = if is_open { IconName::ChevronDown } else { IconName::ChevronRight };
        let row = h_flex()
            .id(("peer", index))
            .role(Role::Button)
            .aria_label(format!("Peer {first}"))
            .aria_expanded(is_open)
            .tab_index(0)
            .h(px(36.))
            // What it contains lines up with the rest of the page.
            .mx(px(-8.))
            .px(px(7.))
            .gap_3()
            .rounded(theme.radius)
            .border_1()
            .border_color(transparent_black())
            .cursor_pointer()
            .hover(move |row| row.bg(hover))
            .focus_visible(move |row| row.border_color(ring))
            .text_sm()
            .text_color(theme.muted_foreground)
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_2()
                    .child(Icon::new(arrow).size(px(14.)).flex_none())
                    .child(mono(first.clone(), cx).flex_1().min_w_0().truncate().text_color(theme.foreground))
                    .when(width >= px(640.) && !second.is_empty(), |row| {
                        row.child(mono(second.to_owned(), cx).flex_1().min_w_0().truncate())
                    })
                    .when(width >= px(780.), |row| {
                        row.child(mono(short_key(&peer.public_key), cx).flex_none().w(KEY))
                    }),
            )
            .when_some(stats, |row, stats| {
                row.child(number(format::age(stats.last_handshake), HANDSHAKE)).when(
                    width >= px(520.),
                    |row| {
                        row.child(number(format::bytes(stats.received), BYTES))
                            .child(number(format::bytes(stats.sent), BYTES))
                    },
                )
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.open_peers.remove(&key) {
                    this.open_peers.insert(key.clone());
                }
                this.list.remeasure_items(SECTIONS + index..SECTIONS + index + 1);
                cx.notify();
            }));
        div().child(row).when(is_open, |item| {
            item.child(div().pl(px(22.)).pb_3().child(self.peer(
                index,
                peer,
                only,
                width - px(22.),
                width >= px(520.),
                cx,
            )))
        })
    }

    fn stats(&self, peer: &PeerInfo, only: &Shown) -> Option<&PeerStats> {
        let traffic = self.traffic.get(only.tunnel.name.as_str()).filter(|_| only.phase == Phase::Connected);
        traffic.and_then(|traffic| traffic.peer(&peer.public_key))
    }

    /// `counted` means that the numbers are already somewhere else.
    fn peer(
        &self,
        index: usize,
        peer: &PeerInfo,
        only: &Shown,
        width: Pixels,
        counted: bool,
        cx: &App,
    ) -> Div {
        let quiet = |text: String| div().text_color(cx.theme().muted_foreground).child(text);
        let copy = |name: &'static str, value: &str| {
            Copy::new((name, index), value.to_owned(), mono(value.to_owned(), cx)).into_any_element()
        };
        let stats = self.stats(peer, only);
        // The address in use, where the config has a name or nothing at all.
        let in_use =
            stats.map(|stats| &stats.endpoint).filter(|used| !used.is_empty() && **used != peer.endpoint);
        let endpoint = match (&peer.endpoint, in_use) {
            (configured, None) if configured.is_empty() => {
                quiet("Waits for the peer to connect".into()).into_any_element()
            }
            (configured, None) => copy("endpoint", configured),
            (configured, Some(used)) if configured.is_empty() => copy("endpoint-used", used),
            (configured, Some(used)) => v_flex()
                .items_start()
                .child(copy("endpoint", configured))
                .child(copy("endpoint-used", used))
                .into_any_element(),
        };
        let shown = &peer.allowed_ips[..peer.allowed_ips.len().min(MAX_RANGES)];
        let mut allowed = shown.join(", ");
        if shown.len() < peer.allowed_ips.len() {
            allowed += &format!(" and {} more", peer.allowed_ips.len() - shown.len());
        }
        let field = |label, value: AnyElement| field(label, value, width, cx);

        v_flex()
            .child(field("Endpoint", endpoint))
            .when(!allowed.is_empty(), |peer_fields| {
                let all = Copy::new(("allowed", index), peer.allowed_ips.join(", "), mono(allowed, cx));
                peer_fields.child(field("Allowed IPs", all.into_any_element()))
            })
            .child(field("Public key", key(("peer-key", index), &peer.public_key, cx)))
            .when(peer.persistent_keepalive > 0, |fields| {
                let text = format!("Every {} s", peer.persistent_keepalive);
                fields.child(field("Keepalive", text.into_any_element()))
            })
            .when(peer.has_preshared_key, |fields| {
                fields.child(field("Preshared key", "Set".into_any_element()))
            })
            .when_some(stats.filter(|_| !counted && only.tunnel.info.peers.len() > 1), |fields, stats| {
                let transfer =
                    format!("{} received, {} sent", format::bytes(stats.received), format::bytes(stats.sent));
                fields.child(field("Transfer", transfer.into_any_element()))
            })
    }

    fn several_state(&self, cx: &App) -> Div {
        let connected = self.shown.iter().filter(|shown| shown.phase == Phase::Connected).count();
        let text = match connected {
            0 => "None connected".into(),
            count if count == self.shown.len() => "All connected".into(),
            count => format!("{count} connected"),
        };
        div().text_color(cx.theme().muted_foreground).child(text)
    }

    fn several(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let margin = margin(window);
        let row = move |shown: &Shown, cx: &App| {
            let tunnel = &shown.tunnel;
            let text = match &shown.failure {
                Some(_) if !shown.phase.is_busy() => {
                    div().text_color(cx.theme().danger).child("Could not connect")
                }
                _ => div().text_color(phase_color(shown.phase, cx)).child(shown.phase.label()),
            };
            h_flex()
                .h(px(36.))
                .px(margin)
                .gap_3()
                .text_sm()
                .child(status_dot(shown.phase, cx))
                .child(div().flex_1().min_w_0().truncate().child(tunnel.name.clone()))
                .when(margin > px(16.), |row| {
                    let summary = tunnel.summary.clone();
                    row.child(
                        mono(summary, cx)
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(cx.theme().muted_foreground),
                    )
                })
                .child(text.flex_none().w(px(128.)).text_right())
                .into_any_element()
        };
        let rows = uniform_list(
            "selected",
            self.shown.len(),
            cx.processor(move |this, range: Range<usize>, _, cx| {
                this.shown[range].iter().map(|shown| row(shown, cx)).collect()
            }),
        );
        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .max_w(MAX_WIDTH + margin * 2.)
            .relative()
            .child(rows.track_scroll(&self.several_scroll).size_full())
            .vertical_scrollbar(&self.several_scroll)
    }
}

/// Between the content and the edges of its pane.
fn margin(window: &Window) -> Pixels {
    if is_narrow(window) { px(16.) } else { px(24.) }
}

/// The same place in every line, so that a column of them can be read downwards.
fn field(label: &'static str, value: AnyElement, width: Pixels, cx: &App) -> Div {
    let stacked = width < px(400.);
    div()
        .flex()
        .w_full()
        .py(px(5.))
        .text_sm()
        .line_height(px(20.))
        .map(|field| if stacked { field.flex_col() } else { field.items_start() })
        .child(div().flex_none().w(LABEL).text_color(cx.theme().muted_foreground).child(label))
        .child(
            div()
                .flex()
                .min_w_0()
                .map(|cell| if stacked { cell.w_full() } else { cell.flex_1() })
                .child(value),
        )
}

fn values(id: &'static str, values: &[String], cx: &App) -> AnyElement {
    let copy =
        |(index, value): (usize, &String)| Copy::new((id, index), value.clone(), mono(value.clone(), cx));
    h_flex()
        .w_full()
        .flex_wrap()
        .gap_x_3()
        .children(values.iter().take(MAX_RANGES).enumerate().map(copy))
        .into_any_element()
}

fn key(id: impl Into<ElementId>, key: &str, cx: &App) -> AnyElement {
    Copy::new(id, key.to_owned(), mono(key.to_owned(), cx).truncate()).into_any_element()
}

/// Enough to tell two peers apart. The rest is one click away.
fn short_key(key: &str) -> String {
    format!("{}…", key.chars().take(8).collect::<String>())
}

impl Render for Details {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.drawn = true;
        self.count(window, cx);
        let pane = v_flex().size_full().key_context("Details");
        match &self.shown[..] {
            [] => pane,
            [only] => {
                let name = only.tunnel.name.clone();
                pane.child(self.header(name, self.state(only, cx), self.actions(only, cx), window, cx)).child(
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
                )
            }
            several => {
                let title = format!("{} tunnels selected", several.len());
                let more = more_button().dropdown_menu_with_anchor(Anchor::TopRight, more_menu);
                let actions = switch_buttons(self.names.clone(), &self.store, cx);
                let actions = actions.map(IntoElement::into_any_element);
                let actions = [more.into_any_element()].into_iter().chain(actions);
                pane.child(self.header(title, self.several_state(cx), actions, window, cx))
                    .child(self.several(window, cx))
            }
        }
    }
}

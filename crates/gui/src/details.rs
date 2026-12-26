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
        Copy, Switch, Tone, banner, content_width, heading, is_narrow, margin, mono, panel, phase_color,
        status_dot, tabular,
    },
};
use futures::{
    channel::oneshot,
    future::{Either, select},
};
use gpui_kit::{
    Anchor, AnyElement, App, Context, Div, ElementId, Entity, EventEmitter, FocusHandle, Focusable, Hsla,
    InteractiveElement as _, IntoElement, ListAlignment, ListOffset, ListState, ParentElement as _, Pixels,
    Render, Role, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task,
    UniformListScrollHandle, Window,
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
use wgrs_common::dbus::{PeerInfo, PeerStats, SET_UP_DNS, TunnelStats};

/// Longer lines would be hard to follow from label to value. In a larger window the column is in the middle.
const MAX_WIDTH: Pixels = px(944.);
/// List items before the peers.
const SECTIONS: usize = 2;
const LABEL: Pixels = px(128.);
const ROW: Pixels = px(36.);
/// So much below and above the window is laid out as well.
const OVERDRAW: Pixels = px(200.);
/// Of the columns of peers, with the space before them.
const KEY: Pixels = px(96.);
const HANDSHAKE: Pixels = px(108.);
const BYTES: Pixels = px(96.);
/// The least for the name of a peer.
const PEER: Pixels = px(200.);
/// Tab comes to the rows of peers after everything above them, and then to what the open ones contain.
const ROWS_TAB: isize = 1;
const PEER_TAB: isize = 2;
/// Without a handshake for this long, the kernel stops using the session.
const SILENCE: Duration = Duration::from_secs(180);
/// A peer can have thousands of ranges. Nobody reads them here.
const MAX_RANGES: usize = 48;

pub enum DetailsEvent {
    Edit,
    /// The user wants to know how to set up DNS.
    Dns,
}

/// What there is room for in the rows of peers. The numbers matter more than what a click shows as well.
#[derive(Clone, Copy)]
struct Columns {
    handshake: bool,
    bytes: bool,
    ranges: bool,
    key: bool,
}

impl Columns {
    fn new(width: Pixels, connected: bool) -> Self {
        let mut room = width - PEER;
        let mut fits = |wanted: bool, width: Pixels| {
            let fits = wanted && room >= width;
            if fits {
                room -= width;
            }
            fits
        };
        Self {
            handshake: fits(connected, HANDSHAKE),
            bytes: fits(connected, BYTES * 2.),
            ranges: fits(true, PEER),
            key: fits(true, KEY),
        }
    }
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
    /// The peer that the keyboard is at.
    cursor: usize,
    peers_focus: FocusHandle,
    list: ListState,
    several_scroll: UniformListScrollHandle,
    /// The connect button, which is where the keyboard focus enters.
    focus: FocusHandle,
    _store: Subscription,
    _window: Option<[Subscription; 2]>,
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
            _window: None,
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
            cursor: 0,
            peers_focus: cx.focus_handle().tab_index(ROWS_TAB).tab_stop(true),
            list: ListState::new(0, ListAlignment::Top, OVERDRAW),
            several_scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle().tab_stop(true),
        }
    }

    /// Listens to a window that this view is new in.
    pub fn attach(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let on_change =
            |this: &mut Self, _, window: &mut Window, cx: &mut Context<Self>| this.count(window, cx);
        let visibility = cx.observe_window_visibility(window, on_change);
        // They can be below the edge of the window when Tab gets there.
        let peers = cx.on_focus(&self.peers_focus, window, |this, window, cx| {
            if window.last_input_was_keyboard() {
                this.reveal_cursor();
                cx.notify();
            }
        });
        self._window = Some([visibility, peers]);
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
            self.cursor = 0;
            self.list.reset(0);
            // It can be right already, if one of several was just removed. The list needs its rows anyway.
            self.shown.clear();
            self.update(cx);
            cx.notify();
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
        let names: HashSet<_> = self.names.iter().collect();
        // What was counted belongs to one connection. The numbers go only after the panel around them.
        self.traffic.retain(|name, _| match store.get(name).map(|tunnel| store.phase(tunnel)) {
            Some(Phase::Disconnected) => self.names.iter().any(|shown| shown == name),
            phase => phase.is_some_and(|phase| phase != Phase::Connecting),
        });
        let tunnels = store.tunnels().iter().filter(|tunnel| names.contains(&tunnel.name));
        let shown: Vec<_> = tunnels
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
            if before.phase == Phase::Disconnected {
                self.traffic.remove(now.tunnel.name.as_str());
            }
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

    /// How many rows of peers there are. A single peer has none, it is always open.
    fn peer_rows(&self) -> usize {
        match &self.shown[..] {
            [only] => Some(only.tunnel.info.peers.len()).filter(|count| *count > 1).unwrap_or(0),
            _ => 0,
        }
    }

    /// Moves through the peers, or the page where there are none to choose from.
    fn step(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let rows = self.peer_rows();
        if rows == 0 {
            self.list.scroll_by(ROW * by.clamp(-1000, 1000) as f32);
        } else {
            if self.peers_focus.is_focused(window) {
                self.cursor = self.cursor.saturating_add_signed(by).min(rows - 1);
            }
            self.peers_focus.focus(window, cx);
            if self.cursor == 0 {
                // With what is above.
                self.list.scroll_to(ListOffset::default());
            }
            self.reveal_cursor();
        }
        cx.notify();
    }

    fn reveal_cursor(&self) {
        let item = SECTIONS + self.cursor;
        let laid_out = self.list.viewport_bounds().bottom() + OVERDRAW;
        if self.list.bounds_for_item(item).is_some_and(|row| row.top() < laid_out) {
            self.list.scroll_to_reveal_item(item);
        } else {
            // That adds up heights, and those of the rows in between are not known.
            self.list.scroll_to(ListOffset { item_ix: item, offset_in_item: px(0.) });
        }
    }

    fn toggle_peer(&mut self, index: usize, cx: &mut Context<Self>) {
        let [only] = &self.shown[..] else { return };
        let Some(peer) = only.tunnel.info.peers.get(index) else { return };
        if !self.open_peers.remove(&peer.public_key) {
            self.open_peers.insert(peer.public_key.clone());
        }
        self.list.remeasure_items(SECTIONS + index..SECTIONS + index + 1);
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
                    let is_new = self.arrived.is_some() && self.shows_only(&stats.name);
                    (stats.name.clone(), Traffic::new(stats, at, before, is_new))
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
        [main, rest @ ..]: [AnyElement; 3],
        window: &Window,
        cx: &App,
    ) -> Div {
        let narrow = is_narrow(window);
        let is_scrolled = self.list.scroll_px_offset_for_scrollbar().y < px(0.);
        // Only where something is on its way below it.
        let edge = if is_scrolled && self.shown.len() == 1 { cx.theme().border } else { transparent_black() };
        div().flex_none().border_b_1().border_color(edge).child(
            h_flex()
                .max_w(MAX_WIDTH + margin(window) * 2.)
                .mx_auto()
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
                // Below the name the first one is where the eye starts.
                .child(h_flex().flex_none().gap_2().map(|actions| match narrow {
                    true => actions.child(main).children(rest),
                    false => actions.children(rest).child(main),
                })),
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
        // Then the next step is to repair it, although wg-quick may be of another opinion.
        let is_broken = !only.tunnel.info.problem.is_empty();
        let store = self.store.clone();
        let connect = Button::new("connect")
            .track_focus(&self.focus)
            // For all three words, so that the buttons next to it stay where they are.
            .w(px(96.))
            .label(match phase {
                Phase::Connecting => "Cancel",
                _ if phase.is_on() => "Disconnect",
                _ => "Connect",
            })
            .when(!phase.is_on() && !is_broken, |button| button.primary())
            .disabled(matches!(phase, Phase::Disconnecting | Phase::Deleting))
            .on_click(move |_, _, cx| {
                store.update(cx, |store, cx| store.set_active([name.clone()], !phase.is_on(), cx))
            });
        let busy = self.opening || phase == Phase::Deleting;
        let edit = Button::new("edit")
            .map(|button| if is_broken { button.primary() } else { button.ghost() })
            .label(if self.opening { "Opening…" } else { "Edit" })
            .disabled(busy)
            .tooltip_with_action("Edit the config", &EditTunnel, None)
            .on_click(cx.listener(|_, _, _, cx| cx.emit(DetailsEvent::Edit)));
        let more = more_button().disabled(busy).dropdown_menu_with_anchor(Anchor::TopRight, more_menu);
        [connect.into_any_element(), edit.into_any_element(), more.into_any_element()]
    }

    fn item(&self, index: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let [only] = &self.shown[..] else { return div().into_any_element() };
        let width = content_width(window).min(MAX_WIDTH + margin(window) * 2.) - margin(window) * 2.;
        let item = match index {
            0 => {
                let banners = self.banners(only, cx);
                let has_banners = !banners.is_empty();
                v_flex()
                    .child(v_flex().gap_3().children(banners).when(has_banners, |banners| banners.pb_5()))
                    .children(self.traffic(only, width, window, cx))
            }
            1 => self.interface(only, width, cx),
            _ => match &only.tunnel.info.peers[..] {
                [peer] => div().pb_6().child(self.peer(index - SECTIONS, peer, only, width, false, cx)),
                peers => match peers.get(index - SECTIONS) {
                    Some(peer) => self.peer_row(index - SECTIONS, peer, only, width, window, cx),
                    None => return div().into_any_element(),
                },
            },
        };
        let item = item.w_full().max_w(MAX_WIDTH).mx_auto();
        div().px(margin(window)).w_full().child(item).into_any_element()
    }

    fn banners(&self, only: &Shown, cx: &Context<Self>) -> Vec<Div> {
        let problem = &only.tunnel.info.problem;
        let problem =
            (!problem.is_empty()).then(|| banner(Tone::Warning, wgrs_common::sentence(problem), None, cx));
        let changes = only.needs_reconnect.then(|| {
            let (store, name) = (self.store.clone(), only.tunnel.name.clone());
            let reconnect = Button::new("reconnect")
                .small()
                .label("Reconnect")
                .on_click(move |_, _, cx| store.update(cx, |store, cx| store.reconnect(name.clone(), cx)));
            banner(Tone::Neutral, "Reconnect to apply the changes.", Some(reconnect.into_any_element()), cx)
        });
        let failure = only.failure.clone().map(|failure| {
            let set_up = failure.contains(SET_UP_DNS).then(|| {
                Button::new("dns")
                    .small()
                    .label("Show how")
                    .accessibility_label("Show how to set up DNS")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(DetailsEvent::Dns)))
                    .into_any_element()
            });
            let text = v_flex()
                .child(div().font_medium().child("Could not connect"))
                .child(div().text_color(cx.theme().sidebar_foreground).child(failure));
            banner(Tone::Error, text, set_up, cx)
        });
        let traffic = self.traffic_failure.as_ref().map(|failure| {
            banner(Tone::Error, format!("Cannot read the counters. {}", failure.message()), None, cx)
        });
        [problem, changes, failure, traffic].into_iter().flatten().collect()
    }

    /// Opens as soon as the user wants a connection, so that nothing moves in the moment it is there.
    fn traffic(&self, only: &Shown, width: Pixels, window: &mut Window, cx: &mut App) -> Option<Div> {
        const CELL: Pixels = px(112.);
        const NUMBERS: Pixels = px(68.);
        const GAP: Pixels = px(16.);
        const CHART: Pixels = px(96.);

        let is_open = !matches!(only.phase, Phase::Disconnected | Phase::Deleting);
        let id = ElementId::Name(format!("traffic {}", only.tunnel.name).into());
        let open = motion::open(id, is_open, window, cx);
        if open == 0. {
            return None;
        }
        let theme = cx.theme();
        let is_connected = only.phase == Phase::Connected;
        let traffic = self.traffic.get(only.tunnel.name.as_str());
        let rate = traffic.and_then(|traffic| traffic.rate);
        // The number is what people look for, and the unit only explains it.
        let cell = |label: Div, value: Option<String>, detail: String| {
            let value = value.unwrap_or_else(|| "–".into());
            let (number, unit) = value.split_once(' ').unwrap_or((&value, ""));
            let number = div()
                .text_size(px(24.))
                .line_height(px(32.))
                .font_medium()
                .font_features(tabular())
                .when(!is_connected, |number| number.text_color(theme.muted_foreground))
                .child(number.to_owned());
            v_flex()
                .flex_1()
                .min_w(CELL)
                .h(NUMBERS)
                .child(label.gap_2().text_sm().text_color(theme.sidebar_foreground))
                .child(
                    h_flex()
                        .items_baseline()
                        .gap_1()
                        .child(number)
                        .child(div().text_sm().text_color(theme.muted_foreground).child(unit.to_owned())),
                )
                .child(div().h_4().text_xs().text_color(theme.muted_foreground).child(detail))
        };
        let total = |count: Option<u64>| {
            count.map(|count| format!("{} in total", format::bytes(count))).unwrap_or_default()
        };
        let mark = |color: Hsla| if is_connected { color } else { theme.muted_foreground };
        let no_answer = traffic.is_some_and(|traffic| traffic.last_handshake == 0);
        let has_peers = !only.tunnel.info.peers.is_empty();
        let numbers = h_flex()
            .flex_wrap()
            .items_start()
            .gap_x(GAP)
            .gap_y_3()
            .child(cell(
                // The same marks as in the chart.
                h_flex().child(div().size_2().rounded(px(2.)).bg(mark(live(cx)))).child("Receiving"),
                rate.map(|rate| format::rate(rate.received)),
                total(traffic.map(|traffic| traffic.total.received)),
            ))
            .child(cell(
                h_flex().child(div().w_2().h(px(2.)).rounded_full().bg(mark(theme.chart_2))).child("Sending"),
                rate.map(|rate| format::rate(rate.sent)),
                total(traffic.map(|traffic| traffic.total.sent)),
            ))
            .child(cell(
                h_flex().child("Last handshake"),
                traffic.filter(|_| !no_answer).map(|traffic| format::age(traffic.last_handshake)),
                if no_answer && has_peers { "No answer yet".into() } else { String::new() },
            ));
        // How many of the three are next to each other. The height has to be known to grow to it.
        let columns = ((width - GAP) / (CELL + GAP)).clamp(1., 3.) as usize;
        let lines = 3_usize.div_ceil(columns) as f32;
        let height = px(14.) + (NUMBERS + px(12.)) * lines + CHART;
        let panel = panel(cx)
            .h(height)
            .flex()
            .flex_col()
            .justify_between()
            .child(div().px(GAP).pt(px(14.)).child(numbers))
            .child(div().w_full().h(CHART).child(chart(traffic, is_connected, cx)));
        Some(
            div()
                .h((height + px(20.)) * open)
                .when(open < 1., |all| all.overflow_hidden().opacity(open))
                .child(panel),
        )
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
                own.child(field("Public key", key("interface-key", &info.public_key, cx).into_any_element()))
            })
            .when(info.listen_port != 0, |own| {
                own.child(field("Listen port", info.listen_port.to_string().into_any_element()))
            })
            .when(info.mtu != 0, |own| own.child(field("MTU", info.mtu.to_string().into_any_element())))
            .when(info.has_hooks, |own| {
                let text = div().min_w_0().child("Runs commands as root when it connects or disconnects");
                own.child(field("Commands", text.text_color(cx.theme().warning).into_any_element()))
            })
            .child(field("Connect at boot", h_flex().h_5().child(autostart).into_any_element()));

        let count = info.peers.len();
        let peers = match count {
            0 => heading("No peers", cx).pb_6(),
            1 => heading("Peer", cx).pb_1(),
            _ => {
                let columns = Columns::new(width, only.phase == Phase::Connected);
                let name = |text: &'static str| div().flex_none().text_right().child(text);
                h_flex()
                    .h_8()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(heading(format!("{count} peers"), cx).flex_1())
                    .when(columns.handshake, |row| row.child(name("Handshake").w(HANDSHAKE)))
                    .when(columns.bytes, |row| {
                        row.child(name("Received").w(BYTES)).child(name("Sent").w(BYTES))
                    })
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
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = cx.theme();
        let is_open = self.open_peers.contains(&peer.public_key);
        let has_cursor =
            self.cursor == index && self.peers_focus.is_focused(window) && window.last_input_was_keyboard();
        let columns = Columns::new(width, only.phase == Phase::Connected);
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
        let is_silent = stats.is_some_and(|stats| format::elapsed(stats.last_handshake) > SILENCE);
        let color = if is_silent { theme.muted_foreground } else { theme.foreground };
        let number = |width: Pixels, text: Option<String>| {
            let cell = div().flex_none().w(width).text_right().font_features(tabular());
            cell.children(text)
        };
        let hover = theme.list_hover;
        let arrow = if is_open { IconName::ChevronDown } else { IconName::ChevronRight };
        let row = h_flex()
            .id(("peer", index))
            .role(Role::Button)
            .aria_label(format!("Peer {first}"))
            .aria_expanded(is_open)
            .h(ROW)
            // What it contains lines up with the rest of the page.
            .mx(px(-8.))
            .px(px(7.))
            .rounded(theme.radius)
            .border_1()
            .border_color(if has_cursor { theme.ring } else { transparent_black() })
            .hover(move |row| row.bg(hover))
            .text_sm()
            .text_color(theme.muted_foreground)
            .child(Icon::new(arrow).size(px(14.)).mr_2().flex_none())
            .child(mono(first.clone(), cx).flex_1().min_w_0().truncate().text_color(color))
            .when(columns.ranges, |row| {
                row.child(mono(second.to_owned(), cx).flex_1().min_w_0().pl_3().truncate())
            })
            .when(columns.key, |row| {
                row.child(mono(short_key(&peer.public_key), cx).flex_none().w(KEY).pl_3())
            })
            .when(columns.handshake, |row| {
                row.child(number(HANDSHAKE, stats.map(|stats| format::age(stats.last_handshake))))
            })
            .when(columns.bytes, |row| {
                row.child(number(BYTES, stats.map(|stats| format::bytes(stats.received))))
                    .child(number(BYTES, stats.map(|stats| format::bytes(stats.sent))))
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                this.cursor = index;
                this.peers_focus.focus(window, cx);
                this.toggle_peer(index, cx);
            }));
        div().child(row).when(is_open, |item| {
            let below = px(22.);
            let peer = self.peer(index, peer, only, width - below, !columns.bytes, cx);
            item.child(peer.pl(below).pb_3())
        })
    }

    fn stats(&self, peer: &PeerInfo, only: &Shown) -> Option<&PeerStats> {
        let traffic = self.traffic.get(only.tunnel.name.as_str()).filter(|_| only.phase == Phase::Connected);
        traffic.and_then(|traffic| traffic.peer(&peer.public_key))
    }

    /// `counters` is whether what was received and sent is not on the screen yet.
    fn peer(
        &self,
        index: usize,
        peer: &PeerInfo,
        only: &Shown,
        width: Pixels,
        counters: bool,
        cx: &App,
    ) -> Div {
        let quiet = |text: String| div().text_color(cx.theme().muted_foreground).child(text);
        let copy = |name: &'static str, value: &str| {
            Copy::new((name, index), value.to_owned(), mono(value.to_owned(), cx)).tab_index(PEER_TAB)
        };
        let stats = self.stats(peer, only);
        // The address in use, where the config has a name or nothing at all.
        let in_use =
            stats.map(|stats| &stats.endpoint).filter(|used| !used.is_empty() && **used != peer.endpoint);
        let endpoint = match (&peer.endpoint, in_use) {
            (configured, None) if configured.is_empty() => {
                quiet("Waits for the peer to connect".into()).into_any_element()
            }
            (configured, None) => copy("endpoint", configured).into_any_element(),
            (configured, Some(used)) if configured.is_empty() => {
                copy("endpoint-used", used).into_any_element()
            }
            (configured, Some(used)) => v_flex()
                .items_start()
                .child(copy("endpoint", configured))
                .child(h_flex().max_w_full().child(copy("endpoint-used", used)).child(quiet("in use".into())))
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
                let all = Copy::new(("allowed", index), peer.allowed_ips.join(", "), mono(allowed, cx))
                    .tab_index(PEER_TAB);
                peer_fields.child(field("Allowed IPs", all.into_any_element()))
            })
            .child(field(
                "Public key",
                key(("peer-key", index), &peer.public_key, cx).tab_index(PEER_TAB).into_any_element(),
            ))
            .when(peer.persistent_keepalive > 0, |fields| {
                let text = format!("Every {} s", peer.persistent_keepalive);
                fields.child(field("Keepalive", text.into_any_element()))
            })
            .when(peer.has_preshared_key, |fields| {
                fields.child(field("Preshared key", "Set".into_any_element()))
            })
            .when_some(stats.filter(|_| counters), |fields, stats| {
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
        h_flex().text_color(cx.theme().muted_foreground).child(text)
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
                .w_full()
                .h(ROW)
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
            .mx_auto()
            .relative()
            .child(rows.track_scroll(&self.several_scroll).size_full())
            .vertical_scrollbar(&self.several_scroll)
    }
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

fn key(id: impl Into<ElementId>, key: &str, cx: &App) -> Copy {
    Copy::new(id, key.to_owned(), mono(key.to_owned(), cx).truncate())
}

/// Enough to tell two peers apart. The rest is one click away.
fn short_key(key: &str) -> String {
    format!("{}…", key.chars().take(8).collect::<String>())
}

impl Render for Details {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.drawn = true;
        self.count(window, cx);
        let pane = v_flex()
            .size_full()
            .key_context("Details")
            .on_action(cx.listener(|this, _: &SelectPrevious, window, cx| this.step(-1, window, cx)))
            .on_action(cx.listener(|this, _: &SelectNext, window, cx| this.step(1, window, cx)))
            .on_action(cx.listener(|this, _: &PreviousPage, window, cx| this.step(-10, window, cx)))
            .on_action(cx.listener(|this, _: &NextPage, window, cx| this.step(10, window, cx)))
            .on_action(cx.listener(|this, _: &SelectFirst, window, cx| this.step(isize::MIN, window, cx)))
            .on_action(cx.listener(|this, _: &SelectLast, window, cx| this.step(isize::MAX, window, cx)))
            .on_action(cx.listener(|this, _: &Open, window, cx| {
                this.toggle_peer(this.cursor, cx);
                // How high it is now is only known after it was drawn.
                cx.on_next_frame(window, |_, window, cx| {
                    cx.on_next_frame(window, |this, _, cx| {
                        this.reveal_cursor();
                        cx.notify();
                    });
                });
            }));
        match &self.shown[..] {
            [] => pane,
            [only] => {
                let name = only.tunnel.name.clone();
                pane.child(self.header(name, self.state(only, cx), self.actions(only, cx), window, cx)).child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .relative()
                        .when(self.peer_rows() > 0, |rows| rows.track_focus(&self.peers_focus))
                        // Not for what is in a row and wants the key itself.
                        .when(self.peers_focus.is_focused(window), |rows| rows.key_context("Peers"))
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
                let phases: Vec<_> = several.iter().map(|shown| shown.phase).collect();
                let [connect, disconnect] = switch_buttons(&self.names, &phases, &self.store);
                let actions =
                    [connect.into_any_element(), disconnect.into_any_element(), more.into_any_element()];
                pane.child(self.header(title, self.several_state(cx), actions, window, cx))
                    .child(self.several(window, cx))
            }
        }
    }
}

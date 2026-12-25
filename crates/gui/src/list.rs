//! The list of tunnels with its filter and selection.

use crate::{
    actions::*,
    frame,
    selection::Selection,
    state::{Phase, Status, Store, Tunnel},
    widgets::{Switch, is_narrow, revive, tabular},
};
use gpui_kit::{
    Anchor, AnyElement, App, AppContext as _, ClickEvent, Context, Entity, EventEmitter, FocusHandle,
    Focusable, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, Pixels, Render,
    ScrollStrategy, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription,
    UniformListScrollHandle, Window,
    component::{
        ActiveTheme as _, Disableable as _, IconName, Sizable as _, StyledExt as _,
        button::{Button, ButtonVariants as _},
        h_flex,
        input::{Input, InputEvent, InputState},
        menu::{DropdownMenu as _, PopupMenu, PopupMenuItem},
        scroll::ScrollableElement as _,
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    px, uniform_list,
};
use std::{collections::HashSet, ops::Range, rc::Rc};

const ROW: Pixels = px(48.);

pub enum ListEvent {
    /// The selection changed: because the user chose something, or because a tunnel is gone or
    /// there was no selection yet.
    Selected { by_user: bool },
    /// The selection should be shown if the window is small.
    Clicked,
    /// The same, and the keyboard focus should go there.
    Open,
}

pub struct TunnelList {
    store: Entity<Store>,
    filter: Entity<InputState>,
    /// What passes the filter, and the names of the same rows.
    rows: Vec<Rc<Tunnel>>,
    names: Vec<SharedString>,
    selection: Selection,
    /// The names in `selection`, in list order.
    selected: Vec<SharedString>,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
    _subscriptions: [Subscription; 2],
}

impl EventEmitter<ListEvent> for TunnelList {}

impl Focusable for TunnelList {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl TunnelList {
    pub fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter"));
        let subscriptions = [
            cx.observe(&store, |this, _, cx| this.update_rows(false, cx)),
            cx.subscribe_in(&filter, window, Self::on_filter),
        ];
        Self {
            store,
            filter,
            rows: Vec::new(),
            names: Vec::new(),
            selection: Selection::default(),
            selected: Vec::new(),
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle().tab_stop(true),
            _subscriptions: subscriptions,
        }
    }

    /// The selected tunnels, in list order. All of them are visible: what the list highlights is also
    /// what the details show and what every action applies to.
    pub fn selected(&self) -> &[SharedString] {
        &self.selected
    }

    pub fn selection(&self) -> &Selection {
        &self.selection
    }

    /// Shows these tunnels, also if the filter does not.
    pub fn select(&mut self, selection: Selection, window: &mut Window, cx: &mut Context<Self>) {
        self.selection = selection;
        let store = self.store.read(cx);
        let filtered_out =
            |name: &SharedString| store.get(name).is_some_and(|tunnel| !self.matches(tunnel, cx));
        if self.selection.names().iter().any(filtered_out) {
            self.filter.update(cx, |filter, cx| filter.set_value("", window, cx));
        }
        self.update_rows(true, cx);
    }

    /// Selects what the content shows again, after a click that led nowhere.
    pub fn restore(&mut self, names: &[SharedString], cx: &mut Context<Self>) {
        self.selection = Selection::default();
        self.selection.select_all(names);
        self.selected = names.to_vec();
        cx.notify();
    }

    pub fn focus_filter(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.filter.update(cx, |filter, cx| {
            filter.focus(window, cx);
            filter.select_all(window, cx);
        });
    }

    /// See [`revive`].
    pub fn moved(&self, window: &mut Window, cx: &mut Context<Self>) {
        revive(&self.filter, window, cx);
    }

    fn matches(&self, tunnel: &Tunnel, cx: &App) -> bool {
        tunnel.search.contains(&self.filter.read(cx).value().trim().to_lowercase())
    }

    fn update_rows(&mut self, by_user: bool, cx: &mut Context<Self>) {
        let query = self.filter.read(cx).value().trim().to_lowercase();
        let store = self.store.read(cx);
        self.rows = store.tunnels().iter().filter(|tunnel| tunnel.search.contains(&query)).cloned().collect();
        self.names = self.rows.iter().map(|tunnel| tunnel.name.clone()).collect();

        if let Some((old, new)) = &store.renaming
            && self.selection.contains(old)
            && store.get(old).is_none()
            && store.get(new).is_some()
        {
            self.selection = Selection::only(new.clone());
        }
        self.settle(by_user, cx);
    }

    /// Keeps the selection to the rows, and tells about it.
    fn settle(&mut self, by_user: bool, cx: &mut Context<Self>) {
        let visible: HashSet<_> = self.names.iter().map(SharedString::as_str).collect();
        self.selection.retain(|name| visible.contains(name));
        if self.selection.names().is_empty() {
            let is_filtered = self.rows.len() < self.store.read(cx).tunnels().len();
            let connected = self.rows.iter().find(|tunnel| tunnel.info.active && !is_filtered);
            let first = connected.or(self.rows.first());
            self.selection = first.map(|tunnel| Selection::only(tunnel.name.clone())).unwrap_or_default();
        }
        let selected: Vec<_> =
            self.names.iter().filter(|name| self.selection.contains(name)).cloned().collect();
        if by_user || self.selected != selected {
            self.selected = selected;
            self.reveal_cursor();
            cx.emit(ListEvent::Selected { by_user });
        }
        cx.notify();
    }

    fn on_filter(
        &mut self,
        _: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Change => {
                self.update_rows(false, cx);
                self.reveal_cursor();
            }
            InputEvent::PressEnter { .. } if !self.rows.is_empty() => self.focus.focus(window, cx),
            _ => {}
        }
    }

    fn clear_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.filter.update(cx, |filter, cx| filter.set_value("", window, cx));
        self.update_rows(false, cx);
        self.reveal_cursor();
        self.focus.focus(window, cx);
    }

    fn reveal_cursor(&self) {
        let row = self.selection.cursor().and_then(|name| self.names.iter().position(|row| row == name));
        if let Some(row) = row {
            self.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
        }
    }

    fn step(&mut self, by: isize, extend: bool, cx: &mut Context<Self>) {
        if self.selection.step(by, extend, &self.names) {
            self.settle(true, cx);
        }
    }

    fn click(&mut self, name: SharedString, event: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        let modifiers = event.modifiers();
        if modifiers.shift {
            self.selection.extend_to(name, &self.names);
        } else if modifiers.control {
            self.selection.toggle(name);
        } else {
            self.selection = Selection::only(name);
            cx.emit(ListEvent::Clicked);
        }
        self.settle(true, cx);
    }

    /// Connects everything that is selected, or disconnects it if all of it is on already.
    pub fn toggle_selected(&mut self, cx: &mut Context<Self>) {
        let names = self.selected.clone();
        self.store.update(cx, |store, cx| {
            let any_off = names
                .iter()
                .filter(|name| !store.is_deleting(name))
                .any(|name| store.get(name).is_some_and(|tunnel| !store.phase(tunnel).is_on()));
            store.set_active(names, any_off, cx);
        });
    }

    fn row(&self, row: usize, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let tunnel = &self.rows[row];
        let name = tunnel.name.clone();
        let store = self.store.read(cx);
        let phase = store.phase(tunnel);
        let selected = self.selection.contains(&name);
        let has_cursor = self.selection.cursor() == Some(&name)
            && self.focus.is_focused(window)
            && window.last_input_was_keyboard();
        let theme = cx.theme();

        let (summary, color) = if phase.is_busy() {
            (phase.label().into(), theme.muted_foreground)
        } else if store.failure(&name).is_some() {
            ("Could not connect".into(), theme.danger)
        } else if !tunnel.info.problem.is_empty() {
            ("Config has a problem".into(), theme.warning)
        } else {
            (tunnel.summary.clone(), theme.muted_foreground)
        };
        let store = self.store.clone();
        let switched = name.clone();
        let switch = Switch::tunnel("active", format!("Connect {name}"), phase).tab_stop(false).on_change(
            move |on, _, cx| store.update(cx, |store, cx| store.set_active([switched.clone()], on, cx)),
        );

        let row = h_flex()
            .id(name.clone())
            .size_full()
            .pl(px(11.))
            .rounded(theme.radius)
            .border_1()
            .border_color(gpui_kit::transparent_black())
            .map(|row| match selected {
                true => row.bg(theme.sidebar_accent),
                false => row.hover(|row| row.bg(theme.list_hover)),
            })
            .when(has_cursor, |row| row.border_color(theme.ring))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    // What is connected is what matters.
                    .text_color(if phase.is_on() { theme.foreground } else { theme.sidebar_foreground })
                    .child(div().truncate().text_sm().line_height(px(18.)).font_medium().child(name.clone()))
                    .child(
                        div()
                            .truncate()
                            .text_xs()
                            .line_height(px(16.))
                            .text_color(color)
                            .font_features(tabular())
                            .child(summary),
                    ),
            )
            .child(
                // The whole end of the row belongs to the switch, so that a near miss does not
                // select the row.
                div()
                    .h_full()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(switch.h_full().pl_4().pr(px(11.))),
            )
            .on_click(
                cx.listener(move |this, event, window, cx| this.click(name.clone(), event, window, cx)),
            );
        div().h(ROW).w_full().px_2().child(row).into_any_element()
    }

    fn body(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.rows.is_empty() {
            let query = self.filter.read(cx).value();
            if query.trim().is_empty() || !matches!(self.store.read(cx).status, Status::Ready) {
                return div().flex_1().into_any_element();
            }
            return v_flex()
                .flex_1()
                .items_center()
                .gap_3()
                .px_4()
                .pt_8()
                .child(
                    div()
                        .text_sm()
                        .text_center()
                        .text_color(cx.theme().muted_foreground)
                        .child(format!("Nothing matches “{}”.", query.trim())),
                )
                .child(
                    Button::new("clear-filter")
                        .small()
                        .label("Clear filter")
                        .on_click(cx.listener(|this, _, window, cx| this.clear_filter(window, cx))),
                )
                .into_any_element();
        }
        div()
            .flex_1()
            .min_h_0()
            .relative()
            .child(
                uniform_list(
                    "tunnels",
                    self.rows.len(),
                    cx.processor(|this, range: Range<usize>, window, cx| {
                        range.map(|row| this.row(row, window, cx)).collect()
                    }),
                )
                .track_scroll(&self.scroll)
                .size_full()
                .pb_2(),
            )
            .vertical_scrollbar(&self.scroll)
            .into_any_element()
    }

    fn footer(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let footer = h_flex()
            .flex_none()
            .h(px(44.))
            .pl(px(20.))
            .pr_3()
            .gap_1()
            .border_t_1()
            .border_color(cx.theme().border)
            .text_xs()
            .text_color(cx.theme().muted_foreground);

        let selected = self.selected.len();
        if selected > 1 && is_narrow(window) {
            let store = self.store.read(cx);
            let rows = self.rows.iter().filter(|tunnel| self.selection.contains(&tunnel.name));
            let phases: Vec<_> = rows.map(|tunnel| store.phase(tunnel)).collect();
            let buttons = switch_buttons(&self.selected, &phases, &self.store);
            return footer
                .child(div().flex_1().child(format!("{selected} selected")))
                .children(buttons.map(|button| button.small()))
                .child(more_button().small().dropdown_menu_with_anchor(Anchor::BottomRight, more_menu))
                .into_any_element();
        }

        let store = self.store.read(cx);
        let total = store.tunnels().len();
        let connected = store.tunnels().iter().filter(|tunnel| tunnel.info.active).count();
        let any_on = !store.switched_on().is_empty();
        let text = match (connected, store.hidden_connected()) {
            (0, 1) => div().child("1 hidden tunnel connected"),
            (0, hidden @ 2..) => div().child(format!("{hidden} hidden tunnels connected")),
            (0, 0) if total == 0 => div(),
            (0, 0) if any_on => div().child("Connecting…"),
            (0, 0) => div().child("None connected"),
            (count, hidden) => v_flex()
                .line_height(px(16.))
                .child(div().truncate().child(format!("{count} connected")))
                .when(hidden > 0, |text| text.child(format!("and {hidden} hidden"))),
        };
        // Quieter than the names above.
        let color = cx.theme().sidebar_foreground;
        footer
            .child(text.flex_1().min_w_0())
            .when(any_on, |footer| {
                footer.child(
                    Button::new("disconnect-all")
                        .ghost()
                        .small()
                        .text_color(color)
                        .label("Disconnect all")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.store
                                .update(cx, |store, cx| store.set_active(store.switched_on(), false, cx));
                        })),
                )
            })
            .child(
                Button::new("shortcuts")
                    .ghost()
                    .small()
                    .text_color(color)
                    .icon(gpui_kit::assets::IconName::Keyboard)
                    .accessibility_label("Keyboard shortcuts")
                    .tooltip_with_action("Keyboard shortcuts", &ShowShortcuts, None)
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(ShowShortcuts), cx)),
            )
            .child(
                Button::new("settings")
                    .ghost()
                    .small()
                    .text_color(color)
                    .icon(IconName::Settings)
                    .accessibility_label("Settings")
                    .tooltip_with_action("Settings", &OpenSettings, None)
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(OpenSettings), cx)),
            )
            .into_any_element()
    }
}

/// For several tunnels at once. The primary one does the same as the space bar.
pub fn switch_buttons(names: &[SharedString], phases: &[Phase], store: &Entity<Store>) -> [Button; 2] {
    let any_on = phases.iter().any(|phase| phase.is_on());
    let any_off = phases.iter().any(|phase| !phase.is_on() && *phase != Phase::Deleting);
    let set = |active: bool| {
        let (names, store) = (names.to_vec(), store.clone());
        move |event: &ClickEvent, window: &mut Window, cx: &mut App| {
            store.update(cx, |store, cx| store.set_active(names.clone(), active, cx));
            if matches!(event, ClickEvent::Keyboard(_)) {
                // The button may have nothing left to do and would keep the focus. The shell gives it back.
                window.blur(cx);
            }
        }
    };
    [
        Button::new("connect")
            .when(any_off, |button| button.primary())
            .label("Connect")
            .disabled(!any_off)
            .on_click(set(true)),
        Button::new("disconnect")
            .when(any_on && !any_off, |button| button.primary())
            .label("Disconnect")
            .disabled(!any_on)
            .on_click(set(false)),
    ]
}

pub fn more_button() -> Button {
    Button::new("more").ghost().icon(IconName::Ellipsis).accessibility_label("More").tooltip("More")
}

/// What else can be done with the selected tunnels.
pub fn more_menu(menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>) -> PopupMenu {
    menu.menu("Export…", Box::new(ExportSelected))
        .menu("Hide", Box::new(HideSelected))
        .separator()
        .item(PopupMenuItem::new("Delete…").action(Box::new(DeleteSelected)).danger())
}

impl Render for TunnelList {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .bg(cx.theme().sidebar)
            .map(|list| frame::round_bottom(list, is_narrow(window), window, cx))
            .child(
                h_flex()
                    .flex_none()
                    .gap_2()
                    .p_3()
                    .on_action(cx.listener(|this, _: &FocusList, window, cx| this.focus.focus(window, cx)))
                    .on_action(cx.listener(|this, _: &Back, window, cx| this.clear_filter(window, cx)))
                    .key_context("Filter")
                    .child(
                        Input::new(&self.filter)
                            .flex_1()
                            .cleanable(true)
                            .prefix(gpui_kit::component::Icon::new(IconName::Search).small()),
                    )
                    .child(
                        Button::new("add")
                            .icon(IconName::Plus)
                            .accessibility_label("Add tunnels")
                            .tooltip("Add tunnels")
                            .dropdown_menu_with_anchor(Anchor::TopRight, |menu, _, _| {
                                menu.menu("New tunnel", Box::new(NewTunnel))
                                    .menu("Import…", Box::new(ImportFiles))
                                    .separator()
                                    .menu("Back up all tunnels…", Box::new(BackUp))
                            }),
                    ),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .track_focus(&self.focus)
                    .key_context("TunnelList")
                    .on_action(cx.listener(|this, _: &SelectPrevious, _, cx| this.step(-1, false, cx)))
                    .on_action(cx.listener(|this, _: &SelectNext, _, cx| this.step(1, false, cx)))
                    .on_action(cx.listener(|this, _: &ExtendPrevious, _, cx| this.step(-1, true, cx)))
                    .on_action(cx.listener(|this, _: &ExtendNext, _, cx| this.step(1, true, cx)))
                    .on_action(cx.listener(|this, _: &PreviousPage, _, cx| this.step(-10, false, cx)))
                    .on_action(cx.listener(|this, _: &NextPage, _, cx| this.step(10, false, cx)))
                    .on_action(cx.listener(|this, _: &SelectFirst, _, cx| this.step(isize::MIN, false, cx)))
                    .on_action(cx.listener(|this, _: &SelectLast, _, cx| this.step(isize::MAX, false, cx)))
                    .on_action(cx.listener(|this, _: &SelectAll, _, cx| {
                        this.selection.select_all(&this.names);
                        this.settle(true, cx);
                    }))
                    .on_action(cx.listener(|this, _: &Back, window, cx| {
                        if this.filter.read(cx).value().is_empty() {
                            cx.propagate();
                        } else {
                            this.clear_filter(window, cx);
                        }
                    }))
                    .on_action(cx.listener(|this, _: &Toggle, _, cx| this.toggle_selected(cx)))
                    .on_action(cx.listener(|_, _: &Open, _, cx| cx.emit(ListEvent::Open)))
                    .child(self.body(cx)),
            )
            .child(self.footer(window, cx))
    }
}

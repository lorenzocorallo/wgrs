//! Small pieces that several views share.

use crate::{frame, motion, state::Phase, theme::live};
use gpui_kit::{
    AnyElement, App, Axis, ClipboardItem, Div, ElementId, Entity, FontFeatures, Hsla,
    InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent, ParentElement as _, Pixels,
    RenderOnce, Role, SharedString, StatefulInteractiveElement as _, StyleRefinement, Styled, Svg, Window,
    base::{Checkbox, CheckboxState, Radio, RadioGroup, Switch as BaseSwitch, spring},
    component::{ActiveTheme as _, Icon, IconName, StyledExt as _, h_flex, input::InputState, v_flex},
    div,
    prelude::FluentBuilder as _,
    px, svg, transparent_black,
};
use std::{
    rc::Rc,
    sync::{Arc, LazyLock},
    time::Duration,
};

pub const LIST_WIDTH: Pixels = px(288.);

/// Whether there is only room for one of list and content.
pub fn is_narrow(window: &Window) -> bool {
    frame::content_size(window).width < px(640.)
}

pub fn content_width(window: &Window) -> Pixels {
    let width = frame::content_size(window).width;
    if is_narrow(window) { width } else { width - LIST_WIDTH }
}

/// Between the content and the edges of its pane.
pub fn margin(window: &Window) -> Pixels {
    if is_narrow(window) { px(16.) } else { px(24.) }
}

/// For words about the state.
pub fn phase_color(phase: Phase, cx: &App) -> Hsla {
    match phase {
        Phase::Connected => cx.theme().success,
        Phase::Connecting | Phase::Disconnecting | Phase::Deleting => cx.theme().sidebar_foreground,
        Phase::Disconnected => cx.theme().muted_foreground,
    }
}

/// Filled when connected, a circle when not and a turning ring in between, so that it does not depend on colour
/// alone.
pub fn status_dot(phase: Phase, cx: &App) -> Div {
    let dot = div().relative().flex_none().size(px(8.)).rounded_full();
    match phase {
        Phase::Connected => dot.bg(live(cx)),
        Phase::Disconnected => dot.border(px(1.5)).border_color(cx.theme().muted_foreground),
        // Larger than the dot, but it takes no more room.
        _ => dot.child(motion::ring(phase_color(phase, cx)).absolute().top(px(-2.)).left(px(-2.))),
    }
}

type OnSwitch = Rc<dyn Fn(bool, &mut Window, &mut App)>;

/// On or off. Green says that a tunnel is connected, so a switch for a setting does without.
#[derive(IntoElement)]
pub struct Switch {
    base: BaseSwitch,
    id: ElementId,
    on: bool,
    tunnel: Option<Phase>,
    disabled: bool,
    on_change: Option<OnSwitch>,
}

impl Switch {
    /// `label` is what screen readers say.
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>, on: bool) -> Self {
        let id = id.into();
        let base = BaseSwitch::new(id.clone()).accessibility_label(label);
        Self { base, id, on, tunnel: None, disabled: false, on_change: None }
    }

    /// For a tunnel. It takes the colour only when it is there.
    pub fn tunnel(id: impl Into<ElementId>, label: impl Into<SharedString>, phase: Phase) -> Self {
        Self {
            tunnel: Some(phase),
            disabled: phase == Phase::Deleting,
            ..Self::new(id, label, phase.is_on())
        }
    }

    /// For where something else does the same with the keyboard. It is not in the Tab order, and a click leaves
    /// the focus where it is.
    pub fn without_focus(mut self) -> Self {
        let keep = |_: &MouseDownEvent, window: &mut Window, _: &mut App| window.prevent_default();
        self.base = self.base.tab_stop(false).on_mouse_down(MouseButton::Left, keep);
        self
    }

    pub fn on_change(mut self, on_change: impl Fn(bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_change = Some(Rc::new(on_change));
        self
    }
}

/// Of the element that can be clicked, which may be larger than what is seen.
impl Styled for Switch {
    fn style(&mut self) -> &mut StyleRefinement {
        self.base.style()
    }
}

impl RenderOnce for Switch {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        const TRACK: Pixels = px(32.);
        const KNOB: Pixels = px(14.);
        const INSET: Pixels = px(3.);

        let Self { base, id, on, tunnel, disabled, on_change } = self;
        let part = |name: &'static str| ElementId::NamedChild(Arc::new(id.clone()), name.into());
        let pressed = window.use_keyed_state(part("pressed"), cx, |_, _| false);
        let is_pressed = *pressed.read(cx) && !disabled;
        let press = move |is_pressed: bool| {
            let pressed = pressed.clone();
            move |_: &mut Window, cx: &mut App| {
                pressed.update(cx, |pressed, cx| {
                    if *pressed != is_pressed {
                        *pressed = is_pressed;
                        cx.notify();
                    }
                })
            }
        };
        let (down, up, out) = (press(true), press(false), press(false));

        // The knob gives way a little below the finger, towards where it is about to go.
        let width =
            spring(part("width"), if is_pressed { KNOB + px(3.) } else { KNOB }, motion::FOLLOW, window, cx);
        let gap = spring(part("gap"), if on { px(1.) } else { px(0.) }, motion::FOLLOW, window, cx);
        let filled = match tunnel {
            Some(Phase::Connecting) => 0.45,
            _ if on => 1.,
            _ => 0.,
        };
        let filled = motion::fade(part("filled"), filled, window, cx);
        let focus = window.use_keyed_state(part("focus"), cx, |_, cx| cx.focus_handle()).read(cx).clone();
        let focused = focus.is_focused(window) && window.last_input_was_keyboard();
        let theme = cx.theme();
        let (color, knob) = match tunnel {
            Some(_) => (live(cx), theme.switch_thumb),
            None => (theme.foreground, theme.background),
        };
        let resting = if theme.is_dark() { theme.sidebar_foreground } else { theme.switch_thumb };
        let left = (TRACK - INSET * 2. - width) * f32::from(gap);
        let ring = theme.ring;

        base.track_focus(&focus)
            .flex()
            .flex_none()
            .items_center()
            .checked(on)
            .disabled(disabled)
            .when_some(on_change, |base, on_change| {
                base.on_change(move |on, _, window, cx| on_change(on, window, cx))
            })
            .child(
                div()
                    .relative()
                    .flex_none()
                    .w(TRACK)
                    .h(KNOB + INSET * 2.)
                    .rounded_full()
                    .bg(theme.switch)
                    .when(disabled, |track| track.opacity(0.5))
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| down(window, cx))
                    .on_mouse_up(MouseButton::Left, move |_, window, cx| up(window, cx))
                    .on_mouse_up_out(MouseButton::Left, move |_, window, cx| out(window, cx))
                    .child(div().absolute().inset_0().rounded_full().bg(color).opacity(filled))
                    .child(
                        div()
                            .absolute()
                            .top(INSET)
                            .left(INSET + left)
                            .w(width)
                            .h(KNOB)
                            .rounded_full()
                            .bg(if on { knob } else { resting }),
                    )
                    .when(focused, |track| {
                        let around = div().absolute().inset(px(-3.)).rounded_full();
                        track.child(around.border(px(1.5)).border_color(ring))
                    }),
            )
    }
}

/// A value that a click copies. The sign for it shows below the pointer, and is a check mark for a moment.
#[derive(IntoElement)]
pub struct Copy {
    id: ElementId,
    value: SharedString,
    shown: AnyElement,
    tab_index: isize,
    has_icon: bool,
}

impl Copy {
    pub fn new(id: impl Into<ElementId>, value: impl Into<SharedString>, shown: impl IntoElement) -> Self {
        Self {
            id: id.into(),
            value: value.into(),
            shown: shown.into_any_element(),
            tab_index: 0,
            has_icon: false,
        }
    }

    /// Shows what it is for without the mouse over it, on the right.
    pub fn with_icon(mut self) -> Self {
        self.has_icon = true;
        self
    }

    pub fn tab_index(mut self, tab_index: isize) -> Self {
        self.tab_index = tab_index;
        self
    }
}

impl RenderOnce for Copy {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self { id, value, shown, tab_index, has_icon } = self;
        // The number of the last click, while its check mark is on the screen.
        let copied = window.use_keyed_state(id.clone(), cx, |_, _| (0_usize, false));
        let (count, is_copied) = *copied.read(cx);
        let theme = cx.theme();
        let group = SharedString::from(format!("copy {id}"));
        let icon = if is_copied {
            motion::tick(("tick", count), theme.foreground).into_any_element()
        } else {
            Icon::new(IconName::Copy).size(px(14.)).text_color(theme.muted_foreground).into_any_element()
        };
        let (hover, active, ring) = (theme.accent, theme.muted, theme.ring);

        h_flex()
            .id(id)
            .group(group.clone())
            .role(Role::Button)
            .aria_label(format!("Copy {value}"))
            .min_w_0()
            // The text stays where it would be without all this.
            .mx(px(-6.))
            .my(px(-1.))
            .pl(px(5.))
            .pr(px(5.))
            .gap_1p5()
            .rounded(px(6.))
            .cursor_pointer()
            .tab_index(tab_index)
            .hover(move |row| row.bg(hover))
            .active(move |row| row.bg(active))
            .focus_visible(move |row| row.bg(hover).border_color(ring))
            .border_1()
            .border_color(transparent_black())
            .child(div().min_w_0().when(has_icon, |shown| shown.flex_1()).child(shown))
            .child(
                div()
                    .flex_none()
                    .size(px(14.))
                    .when(!is_copied && !has_icon, |icon| {
                        icon.invisible().group_hover(group, |icon| icon.visible())
                    })
                    .child(icon),
            )
            .on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(value.to_string()));
                let count = copied.update(cx, |copied, cx| {
                    *copied = (copied.0 + 1, true);
                    cx.notify();
                    copied.0
                });
                let copied = copied.downgrade();
                cx.spawn(async move |cx| {
                    cx.background_executor().timer(Duration::from_millis(1400)).await;
                    let _ = copied.update(cx, |copied, cx| {
                        // Unless it was clicked again.
                        if copied.0 == count {
                            copied.1 = false;
                            cx.notify();
                        }
                    });
                })
                .detach();
            })
    }
}

#[derive(Clone, Copy)]
pub enum Tone {
    Neutral,
    Warning,
    Error,
}

/// A message inside a view, with an optional action.
pub fn banner(tone: Tone, text: impl IntoElement, action: Option<AnyElement>, cx: &App) -> Div {
    let theme = cx.theme();
    let (icon, color) = match tone {
        Tone::Neutral => (IconName::Info, theme.muted_foreground),
        Tone::Warning => (IconName::TriangleAlert, theme.warning),
        Tone::Error => (IconName::CircleAlert, theme.danger),
    };
    h_flex()
        .w_full()
        .items_start()
        .gap_2()
        .px_3()
        .py(px(10.))
        .rounded(theme.radius)
        .bg(color.opacity(0.1))
        .child(Icon::new(icon).size_4().mt(px(2.)).flex_none().text_color(color))
        .child(
            h_flex()
                .flex_1()
                .min_w_0()
                .flex_wrap()
                .items_start()
                .gap_2()
                // Without this much room the action goes below.
                .child(div().flex_1().min_w(px(150.)).text_sm().line_height(px(20.)).child(text))
                // A button is higher than a line of text, and belongs to the first one.
                .children(action.map(|action| div().flex_none().my(px(-2.)).child(action))),
        )
}

/// For text that has to look like what it is. Many fonts for programmers turn `!=` or `->` into one sign.
pub fn literal() -> FontFeatures {
    static FEATURES: LazyLock<FontFeatures> =
        LazyLock::new(|| FontFeatures(Arc::new(["calt", "liga", "clig"].map(|tag| (tag.into(), 0)).into())));
    FEATURES.clone()
}

/// For numbers that change or stand below each other, and for addresses: all digits get the same width, and the
/// points between them keep their distance.
pub fn tabular() -> FontFeatures {
    static FEATURES: LazyLock<FontFeatures> =
        LazyLock::new(|| FontFeatures(Arc::new(vec![("tnum".into(), 1), ("kern".into(), 0)])));
    FEATURES.clone()
}

/// Keys, addresses and everything else that has to be read letter by letter.
pub fn mono(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .font_family(cx.theme().mono_font_family.clone())
        .text_size(cx.theme().mono_font_size)
        .child(text.into())
}

/// The name of a part of a page.
pub fn heading(text: impl Into<SharedString>, cx: &App) -> Div {
    div().text_sm().font_medium().text_color(cx.theme().foreground).child(text.into())
}

/// A surface for what belongs together. It is flat and never inside of another one. What it contains may have a
/// radius of at most its own minus the padding.
pub fn panel(cx: &App) -> Div {
    div().w_full().rounded(cx.theme().radius_lg).bg(cx.theme().group_box)
}

/// The sign of wgrs: the way through.
pub fn tunnel_mark(cx: &App) -> Svg {
    svg().path("wgrs/tunnel.svg").flex_none().size(px(48.)).text_color(cx.theme().muted_foreground)
}

/// A page that has nothing to show but what to do next.
pub fn message_page(
    mark: impl IntoElement,
    title: impl Into<SharedString>,
    text: impl Into<SharedString>,
    action: Option<AnyElement>,
    cx: &App,
) -> Div {
    v_flex()
        .size_full()
        .items_center()
        .justify_center()
        .p_6()
        .child(mark)
        .child(div().mt_4().text_base().font_semibold().text_center().child(title.into()))
        .child(
            div()
                .mt_1()
                .max_w(px(360.))
                .text_sm()
                .line_height(px(20.))
                .text_center()
                .text_color(cx.theme().muted_foreground)
                .child(text.into()),
        )
        .children(action.map(|action| div().mt_5().child(action)))
}

/// Whether something is part of a choice. There can be hundreds of them, so they leave the colour of wgrs to the
/// button that goes on. `label` is what screen readers say, and `checked` is `None` for a part of several.
pub fn check(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    checked: Option<bool>,
    disabled: bool,
    on_change: impl Fn(bool, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Checkbox {
    let theme = cx.theme();
    let ring = theme.ring;
    let icon = match checked {
        Some(false) => None,
        Some(true) => Some(IconName::Check),
        None => Some(IconName::Minus),
    };
    let square =
        h_flex().flex_none().size(px(16.)).justify_center().rounded(px(5.)).map(|square| match icon {
            Some(icon) => {
                square.bg(theme.foreground).child(Icon::new(icon).size(px(12.)).text_color(theme.background))
            }
            None => square.border(px(1.5)).border_color(theme.muted_foreground),
        });
    Checkbox::new(id)
        .checked(checked == Some(true))
        .indeterminate(checked.is_none())
        .disabled(disabled)
        .accessibility_label(label)
        .flex()
        .flex_none()
        .items_center()
        // The ring takes no room.
        .m(px(-3.5))
        .p(px(2.))
        .rounded(px(8.))
        .border(px(1.5))
        .border_color(transparent_black())
        .when(disabled, |check| check.opacity(0.5))
        .focus_visible(move |check| check.border_color(ring))
        .on_change(move |state, _, window, cx| on_change(state == CheckboxState::Checked, window, cx))
        .child(square)
}

/// One of a few options, side by side. `selected` is `None` where several things differ in it. For the keyboard it
/// is a single stop, and the arrows choose.
pub fn segmented<const N: usize>(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    options: [&'static str; N],
    selected: Option<usize>,
    disabled: bool,
    on_select: impl Fn(usize, &mut Window, &mut App) + 'static,
    cx: &App,
) -> RadioGroup {
    let theme = cx.theme();
    let on_select = Rc::new(on_select);
    let (raised, line) = match theme.is_dark() {
        true => (theme.switch, transparent_black()),
        false => (theme.background, theme.input),
    };
    let (text, quiet, ring) = (theme.foreground, theme.sidebar_foreground, theme.ring);
    let options = options.into_iter().enumerate().map(|(index, option)| {
        let is_selected = selected == Some(index);
        let on_select = on_select.clone();
        Radio::new(index)
            .checked(is_selected)
            .disabled(disabled)
            .accessibility_label(option)
            .on_change(move |_, _, window, cx| on_select(index, window, cx))
            .flex()
            .items_center()
            .h(px(24.))
            .px(px(9.))
            .rounded(theme.radius - px(2.))
            .border_1()
            .border_color(if is_selected { line } else { transparent_black() })
            .when(is_selected, |option| option.bg(raised))
            .text_color(if is_selected { text } else { quiet })
            .hover(move |option| option.text_color(text))
            .focus_visible(move |option| option.border_color(ring))
            .child(option)
    });
    RadioGroup::new(id)
        .axis(Axis::Horizontal)
        .aria_label(label)
        .flex()
        .flex_none()
        .p(px(2.))
        .rounded(theme.radius)
        .bg(theme.muted)
        .text_sm()
        .line_height(px(20.))
        .whitespace_nowrap()
        .when(disabled, |group| group.opacity(0.5))
        .children(options)
}

/// For a control in a row that can be clicked as a whole. A click on it is not one on the row.
pub fn own_click(control: impl IntoElement) -> Div {
    div().flex_none().on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()).child(control)
}

/// Inputs learn about the focus from the window they were created in, and show no caret without it.
/// Focusing them from here makes up for that.
pub fn revive(input: &Entity<InputState>, window: &mut Window, cx: &mut App) {
    input.update(cx, |input, cx| input.focus(window, cx));
}

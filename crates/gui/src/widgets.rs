//! Small pieces that several views share.

use crate::{frame, state::Phase};
use gpui_kit::{
    AnyElement, App, Div, ElementId, Entity, FontFeatures, Hsla, IntoElement, ParentElement as _, Pixels,
    SharedString, Styled as _, Window,
    component::{
        ActiveTheme as _, Icon, IconName, StyledExt as _,
        button::{Toggle, ToggleGroup, ToggleVariants as _},
        h_flex,
        input::InputState,
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    px,
};
use std::sync::{Arc, LazyLock};

pub const LIST_WIDTH: Pixels = px(288.);

/// Whether there is only room for one of list and content.
pub fn is_narrow(window: &Window) -> bool {
    frame::content_size(window).width < px(640.)
}

pub fn content_width(window: &Window) -> Pixels {
    let width = frame::content_size(window).width;
    if is_narrow(window) { width } else { width - LIST_WIDTH }
}

pub fn phase_color(phase: Phase, cx: &App) -> Hsla {
    match phase {
        Phase::Connected => cx.theme().success,
        Phase::Connecting => cx.theme().link,
        Phase::Disconnected | Phase::Disconnecting | Phase::Deleting => cx.theme().muted_foreground,
    }
}

/// Filled when connected, a ring otherwise, so that it does not depend on colour alone.
pub fn status_dot(phase: Phase, cx: &App) -> Div {
    let color = phase_color(phase, cx);
    div().flex_none().size(px(8.)).rounded_full().map(|dot| match phase {
        Phase::Connected => dot.bg(color),
        Phase::Disconnected => dot.border_1().border_color(color.opacity(0.7)),
        _ => dot.border_2().border_color(color),
    })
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
        .py_2()
        .rounded(theme.radius)
        .border_1()
        .border_color(color.opacity(0.35))
        .bg(color.opacity(0.08))
        .child(Icon::new(icon).size_4().mt(px(2.)).flex_none().text_color(color))
        .child(div().flex_1().min_w_0().text_sm().line_height(px(20.)).child(text))
        .children(action.map(|action| div().flex_none().child(action)))
}

/// For text that has to look like what it is. Many fonts for programmers turn `!=` or `->` into one sign.
pub fn literal() -> FontFeatures {
    static FEATURES: LazyLock<FontFeatures> =
        LazyLock::new(|| FontFeatures(Arc::new(["calt", "liga", "clig"].map(|tag| (tag.into(), 0)).into())));
    FEATURES.clone()
}

/// A page that has nothing to show but what to do next.
pub fn message_page(
    icon: IconName,
    title: impl Into<SharedString>,
    text: impl Into<SharedString>,
    action: Option<AnyElement>,
    cx: &App,
) -> Div {
    v_flex()
        .size_full()
        .items_center()
        .justify_center()
        .gap_2()
        .p_6()
        .child(Icon::new(icon).size_8().mb_2().text_color(cx.theme().muted_foreground))
        .child(div().text_base().font_semibold().text_center().child(title.into()))
        .child(
            div()
                .max_w(px(380.))
                .text_sm()
                .text_center()
                .text_color(cx.theme().muted_foreground)
                .child(text.into()),
        )
        .children(action.map(|action| div().mt_3().child(action)))
}

/// One of a few options, side by side.
pub fn segmented<const N: usize>(
    id: impl Into<ElementId>,
    options: [&'static str; N],
    selected: Option<usize>,
    on_select: impl Fn(usize, &mut Window, &mut App) + 'static,
) -> ToggleGroup {
    let options = options.into_iter().enumerate();
    ToggleGroup::new(id)
        .segmented()
        .single()
        .outline()
        .children(
            options.map(|(index, label)| Toggle::new(index).label(label).checked(selected == Some(index))),
        )
        // Clicking the selected one again would clear the group, which is not an option here.
        .on_click(move |checked, window, cx| {
            if let Some(index) = checked.iter().position(|checked| *checked) {
                on_select(index, window, cx);
            }
        })
}

/// Inputs learn about the focus from the window they were created in, and show no caret without it.
/// Focusing them from here makes up for that.
pub fn revive(input: &Entity<InputState>, window: &mut Window, cx: &mut App) {
    input.update(cx, |input, cx| input.focus(window, cx));
}

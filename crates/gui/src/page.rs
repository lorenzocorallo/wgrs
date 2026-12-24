//! What pages have in common: they cover the window until they are closed, with a title above.

use crate::actions::Back;
use gpui_kit::{
    App, Div, IntoElement, ParentElement as _, Pixels, SharedString, Styled as _,
    component::{
        ActiveTheme as _, IconName, StyledExt as _,
        button::{Button, ButtonVariants as _},
        h_flex, v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    px,
};
/// Wide enough for keys and addresses, narrow enough to connect a row with its button.
const COLUMN: Pixels = px(640.);

pub fn page(title: impl Into<SharedString>, closable: bool, content: impl IntoElement, cx: &App) -> Div {
    let header = h_flex()
        .h_full()
        .gap_2()
        .when(closable, |header| {
            header.child(
                Button::new("back")
                    .ghost()
                    // The arrow lines up with the text below.
                    .ml(px(-8.))
                    .icon(IconName::ArrowLeft)
                    .tooltip_with_action("Back", &Back, None)
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(Back), cx)),
            )
        })
        .child(div().flex_1().min_w_0().truncate().font_semibold().child(title.into()));
    v_flex()
        .size_full()
        .bg(cx.theme().background)
        .child(
            div()
                .flex_none()
                .h(px(56.))
                .border_b_1()
                .border_color(cx.theme().border)
                .child(column().h_full().child(header)),
        )
        .child(div().flex_1().min_h_0().w_full().child(content))
}

pub fn column() -> Div {
    div().w_full().max_w(COLUMN).mx_auto().px_5()
}

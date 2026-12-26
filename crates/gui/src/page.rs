//! What import, export, settings and setup have in common: they cover the window until they are closed. The way
//! back is always in the same corner. What asks for something is a narrow column with its buttons right below,
//! and a list has them in a bar that stays in sight.

use crate::{actions::Back, frame, widgets::margin};
use gpui_kit::{
    AnyElement, App, Div, InteractiveElement as _, IntoElement, ParentElement as _, Pixels, ScrollHandle,
    SharedString, StatefulInteractiveElement as _, Styled as _, Window,
    component::{
        ActiveTheme as _, IconName, StyledExt as _,
        button::{Button, ButtonVariants as _},
        h_flex,
        scroll::ScrollableElement as _,
        v_flex,
    },
    div, px, transparent_black,
};
use std::{
    env,
    path::{Path, PathBuf},
};

/// Wide enough for keys and addresses, narrow enough to connect a row with its button.
pub const LIST: Pixels = px(640.);
/// For one question, or a few choices.
pub const FORM: Pixels = px(440.);

pub const NO_DIALOG: &str = "There is no file dialog on this system. Install a desktop portal for files, \
                             such as xdg-desktop-portal-gtk, or type a path here.";

pub enum PageEvent {
    Close,
    /// The work goes on elsewhere on the page, and the focus should follow.
    Focus,
    /// The user wanted to quit, and now it is possible.
    Quit,
    /// The user wants to choose files to import.
    Import,
    /// The user wants to know how to set up DNS.
    Dns,
    /// These tunnels were stored. If that was all, the page is `done`.
    Imported {
        names: Vec<SharedString>,
        /// What the user saw but could not import.
        refused: Vec<SharedString>,
        done: bool,
    },
}

/// Without room to spare, the title moves up into the header, and the buttons stay in sight at the bottom.
pub fn is_low(window: &Window) -> bool {
    frame::content_size(window).height < px(520.)
}

fn header(title: Option<SharedString>, width: Pixels, edge: bool, window: &Window, cx: &App) -> Div {
    // The title lines up with the column below, unless that is where the arrow is.
    let left = (frame::content_size(window).width - width) / 2.;
    let left = left.max(margin(window)).max(px(52.));
    div()
        .relative()
        .flex_none()
        .h(if is_low(window) { px(48.) } else { px(56.) })
        .border_b_1()
        .border_color(if edge { cx.theme().border } else { transparent_black() })
        .child(
            Button::new("back")
                .ghost()
                .absolute()
                .top(if is_low(window) { px(8.) } else { px(12.) })
                .left_3()
                .icon(IconName::ArrowLeft)
                .tooltip_with_action("Back", &Back, None)
                .on_click(|_, window, cx| window.dispatch_action(Box::new(Back), cx)),
        )
        .children(title.map(|title| {
            h_flex()
                .h_full()
                .pl(left)
                .pr(margin(window))
                .child(div().min_w_0().truncate().text_xl().font_semibold().child(title))
        }))
}

/// A page with a list, which scrolls by itself. `scrolled` says that a part of it is out of sight above.
pub fn list_page(
    title: impl Into<SharedString>,
    content: impl IntoElement,
    actions: Div,
    scrolled: bool,
    window: &Window,
    cx: &App,
) -> Div {
    v_flex()
        .size_full()
        .child(header(Some(title.into()), LIST, scrolled, window, cx))
        .child(div().flex_1().min_h_0().w_full().child(content))
        .child(footer(actions, LIST, window, cx))
}

/// A page that asks for something.
pub fn form(
    title: impl Into<SharedString>,
    content: impl IntoElement,
    actions: Option<Div>,
    scroll: &ScrollHandle,
    window: &Window,
    cx: &App,
) -> Div {
    let title = title.into();
    let low = is_low(window);
    let (above, title) = if low { (Some(title), None) } else { (None, Some(title)) };
    let (footer_actions, actions) = if low { (actions, None) } else { (None, actions) };
    let area = div().id("form").size_full().overflow_y_scroll().track_scroll(scroll);
    v_flex()
        .size_full()
        .child(header(above, FORM, low, window, cx))
        .child(
            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .relative()
                .child(
                    area.child(
                        column(FORM, window)
                            .pt(if low { px(16.) } else { frame::content_size(window).height * 0.05 })
                            .pb_6()
                            .children(title.map(|title| {
                                div().pb_2().text_xl().line_height(px(28.)).font_semibold().child(title)
                            }))
                            .child(content)
                            .children(actions.map(|actions| buttons(actions).pt_6())),
                    ),
                )
                .vertical_scrollbar(scroll),
        )
        .children(footer_actions.map(|actions| footer(actions, FORM, window, cx)))
}

pub fn buttons(content: Div) -> Div {
    content.flex().flex_wrap().items_center().justify_end().gap_2()
}

/// The bar at the bottom of a page. Its content lines up with the column above.
pub fn footer(content: Div, width: Pixels, window: &Window, cx: &App) -> Div {
    div().flex_none().w_full().border_t_1().border_color(cx.theme().border).child(
        column(width, window).py(if is_low(window) { px(8.) } else { px(12.) }).child(buttons(content)),
    )
}

pub fn column(width: Pixels, window: &Window) -> Div {
    let margin = margin(window);
    div().w_full().max_w(width + margin * 2.).mx_auto().px(margin)
}

/// A few sentences below a title.
pub fn text(text: impl Into<SharedString>, cx: &App) -> Div {
    div().text_sm().line_height(px(20.)).text_color(cx.theme().sidebar_foreground).child(text.into())
}

/// An input with its name above and what is wrong with it below.
pub fn field(
    label: impl Into<SharedString>,
    input: impl IntoElement,
    error: Option<SharedString>,
    cx: &App,
) -> Div {
    v_flex().gap_1p5().child(div().text_sm().font_medium().child(label.into())).child(input).children(
        error.map(|error| div().text_sm().line_height(px(20.)).text_color(cx.theme().danger).child(error)),
    )
}

/// A setting with its explanation on the left and its control on the right.
pub fn setting(
    label: impl Into<SharedString>,
    text: impl Into<SharedString>,
    control: AnyElement,
    cx: &App,
) -> Div {
    h_flex()
        .gap_6()
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .text_sm()
                .line_height(px(20.))
                .child(div().font_medium().child(label.into()))
                .child(div().text_color(cx.theme().muted_foreground).child(text.into())),
        )
        .child(div().flex_none().child(control))
}

/// A path as people type it: `~` works, and everything else starts in the home directory, too.
pub fn typed_path(text: &str) -> PathBuf {
    let text = text.trim();
    let home = env::home_dir().unwrap_or_default();
    match text.strip_prefix('~') {
        Some("") => home,
        Some(rest) if rest.starts_with('/') => home.join(&rest[1..]),
        _ => home.join(text),
    }
}

/// For display, with `~` for the home directory.
pub fn shown_path(path: &Path) -> String {
    match env::home_dir().and_then(|home| path.strip_prefix(home).ok().map(Path::to_owned)) {
        Some(rest) => Path::new("~").join(rest).display().to_string(),
        None => path.display().to_string(),
    }
}

//! What import, export, settings and setup have in common: they cover the window until they are
//! closed, with a title above and the actions below.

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
use std::{
    env,
    path::{Path, PathBuf},
};

/// Wide enough for keys and addresses, narrow enough to connect a row with its button.
const COLUMN: Pixels = px(640.);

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
    /// These tunnels were stored. If that was all, the page is `done`.
    Imported {
        names: Vec<SharedString>,
        /// What the user saw but could not import.
        refused: Vec<SharedString>,
        done: bool,
    },
    RunSetup,
}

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

/// The bar at the bottom of a page. Its content lines up with the column above.
pub fn footer(content: Div, cx: &App) -> Div {
    div()
        .flex_none()
        .w_full()
        .border_t_1()
        .border_color(cx.theme().border)
        .child(column().py_3().child(content.flex().flex_wrap().items_center().justify_end().gap_2()))
}

pub fn column() -> Div {
    div().w_full().max_w(COLUMN).mx_auto().px_5()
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

//! The title bar, for desktops that leave it to the window, as GNOME does. The toolkit adds the shadow, the
//! hairline around the window and the edges to resize it. Elsewhere there is nothing of all this.

use crate::shell::Shell;
use gpui_kit::{
    App, Bounds, Context, Decorations, DispatchPhase, Div, Entity, IntoElement, MouseButton, MouseDownEvent,
    MouseExitEvent, MouseMoveEvent, ParentElement as _, Pixels, PlatformInput, Point, Render, ResizeEdge,
    Size, Styled, Window, WindowButton, WindowButtonLayout, canvas,
    component::{
        ActiveTheme as _, IconName, Sizable as _, StyledExt as _, TitleBar, WindowExt as _,
        button::{Button, ButtonVariants as _},
        h_flex, v_flex, window_corner_radii, window_paddings,
    },
    div, point,
    prelude::FluentBuilder as _,
    px, size,
};
use std::mem;

const TITLE_BAR: Pixels = px(36.);
const HAIRLINE: Pixels = px(1.);
/// As far as the toolkit shows the pointer for resizing.
const GRIP: Pixels = px(4.);

/// Whether the compositor draws no title bar. A window that fills the screen has none anywhere.
fn has_title_bar(window: &Window) -> bool {
    matches!(window.window_decorations(), Decorations::Client { .. }) && !window.is_fullscreen()
}

/// What the frame, with its shadow, takes from the size of the window.
pub fn extent(window: &Window) -> Size<Pixels> {
    let Decorations::Client { tiling } = window.window_decorations() else { return Size::default() };
    let shadow = window_paddings(window);
    let line = |tiled: bool| if tiled { px(0.) } else { HAIRLINE };
    let bar = if has_title_bar(window) { TITLE_BAR } else { px(0.) };
    size(
        shadow.left + shadow.right + line(tiling.left) + line(tiling.right),
        shadow.top + shadow.bottom + line(tiling.top) + line(tiling.bottom) + bar,
    )
}

/// The size that the frame leaves for what is in it.
pub fn content_size(window: &Window) -> Size<Pixels> {
    window.viewport_size() - extent(window)
}

/// For what paints into the lower corners of the window, because the toolkit only clips to rectangles. The
/// plain background needs no painting at all, the toolkit does that. `to_the_right` is whether the view
/// reaches the right edge.
pub fn round_bottom<E: Styled>(view: E, to_the_right: bool, window: &Window, cx: &App) -> E {
    let radii = window_corner_radii(window, cx);
    view.rounded_bl(radii.bottom_left).rounded_br(if to_the_right { radii.bottom_right } else { px(0.) })
}

/// The window without its shadow.
fn outline(window: &Window) -> Bounds<Pixels> {
    let shadow = window_paddings(window);
    let end = Point::default() + window.viewport_size().into();
    Bounds::from_corners(point(shadow.left, shadow.top), end - point(shadow.right, shadow.bottom))
}

/// Where a press resizes the window. The toolkit shows the pointer for it, but hears only of presses that
/// nothing else wants, and at the edges are scrollbars.
fn edge_at(position: Point<Pixels>, window: &Window) -> Option<ResizeEdge> {
    let Decorations::Client { tiling } = window.window_decorations() else { return None };
    let outline = outline(window);
    if !outline.dilate(GRIP).contains(&position) {
        return None;
    }
    let left = !tiling.left && position.x < outline.left() + GRIP;
    let right = !tiling.right && position.x > outline.right() - GRIP;
    let top = !tiling.top && position.y < outline.top() + GRIP;
    let bottom = !tiling.bottom && position.y > outline.bottom() - GRIP;
    match (left, right, top, bottom) {
        (true, _, true, _) => Some(ResizeEdge::TopLeft),
        (_, true, true, _) => Some(ResizeEdge::TopRight),
        (true, _, _, true) => Some(ResizeEdge::BottomLeft),
        (_, true, _, true) => Some(ResizeEdge::BottomRight),
        (true, ..) => Some(ResizeEdge::Left),
        (_, true, ..) => Some(ResizeEdge::Right),
        (_, _, true, _) => Some(ResizeEdge::Top),
        (_, _, _, true) => Some(ResizeEdge::Bottom),
        _ => None,
    }
}

/// Dialogs cover the title bar, too, but the window should still move.
fn is_on_covered_title_bar(position: Point<Pixels>, window: &mut Window, cx: &mut App) -> bool {
    let outline = outline(window);
    has_title_bar(window)
        && outline.contains(&position)
        && position.y < outline.top() + TITLE_BAR
        && window.has_active_dialog(cx)
}

/// Not listeners of an element, because those do not hear of what happens over a scrollbar or a dialog.
fn pointer() -> impl IntoElement {
    let paint = |_, _, window: &mut Window, _: &mut App| {
        window.on_mouse_event(|event: &MouseDownEvent, phase, window, cx| {
            if phase != DispatchPhase::Capture || event.button != MouseButton::Left {
                return;
            }
            if let Some(edge) = edge_at(event.position, window) {
                cx.stop_propagation();
                window.start_window_resize(edge);
            } else if is_on_covered_title_bar(event.position, window, cx) {
                cx.stop_propagation();
                window.start_window_move();
            }
        });
        // The toolkit goes on with the last place of the pointer after it left, and what was there stays
        // highlighted.
        window.on_mouse_event(|event: &MouseExitEvent, phase, window, cx| {
            // While the keyboard is in use nothing is highlighted, and this would hide the focus.
            let shows = event.pressed_button.is_none() && !window.last_input_was_keyboard();
            if phase == DispatchPhase::Bubble && shows {
                window.defer(cx, |window, cx| {
                    let position = point(px(-100.), px(-100.));
                    let outside =
                        MouseMoveEvent { position, modifiers: window.modifiers(), ..Default::default() };
                    window.dispatch_event(PlatformInput::MouseMove(outside), cx);
                });
            }
        });
    };
    canvas(|_, _, _| {}, paint).absolute()
}

pub struct Frame {
    shell: Entity<Shell>,
    /// The size of the window when it last floated.
    floating: Option<Size<Pixels>>,
    was_tiled: bool,
}

impl Frame {
    pub fn new(shell: Entity<Shell>) -> Self {
        Self { shell, floating: None, was_tiled: false }
    }

    pub fn shell(&self) -> &Entity<Shell> {
        &self.shell
    }

    /// After the window filled a half of the screen, GNOME sends no size or an old one. The toolkit would keep
    /// that, also after it was maximised later.
    fn restore_size(&mut self, window: &mut Window) {
        let Decorations::Client { tiling } = window.window_decorations() else { return };
        let was_tiled = mem::replace(&mut self.was_tiled, tiling.is_tiled());
        let size = window.viewport_size();
        match self.floating {
            _ if self.was_tiled => {}
            Some(floating) if was_tiled && floating != size => window.resize(floating),
            _ => self.floating = Some(size),
        }
    }

    fn title_bar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let (line, background) = (theme.title_bar_border, theme.title_bar);
        let text = if window.is_window_active() { theme.foreground } else { theme.muted_foreground };
        let layout = cx.button_layout().unwrap_or_else(WindowButtonLayout::linux_default);
        div()
            .relative()
            .flex_none()
            .child(
                TitleBar::new()
                    .window_controls(false)
                    .h(TITLE_BAR)
                    .px_1()
                    .bg(background)
                    .border_color(line)
                    .text_color(text)
                    .child(self.buttons(&layout.left, window, cx))
                    .child(self.buttons(&layout.right, window, cx)),
            )
            // Not in the bar, where it would only be in the middle of what the buttons leave.
            .child(
                h_flex()
                    .absolute()
                    .inset_0()
                    .justify_center()
                    .text_sm()
                    .font_semibold()
                    .text_color(text)
                    .child("wgrs"),
            )
    }

    /// Not reachable with Tab, as in other title bars: the desktop has keys for all of this.
    fn buttons(&self, buttons: &[Option<WindowButton>], window: &Window, cx: &mut Context<Self>) -> Div {
        let can = window.window_controls();
        let maximized = window.is_maximized();
        let is_active = window.is_window_active();
        h_flex().gap_1().when(!is_active, |buttons| buttons.opacity(0.5)).children(
            buttons.iter().flatten().filter_map(|button| {
                let (id, icon, label) = match button {
                    WindowButton::Minimize if can.minimize => {
                        ("minimize", IconName::WindowMinimize, "Minimize")
                    }
                    WindowButton::Maximize if !can.maximize => return None,
                    WindowButton::Maximize if maximized => ("maximize", IconName::WindowRestore, "Restore"),
                    WindowButton::Maximize => ("maximize", IconName::WindowMaximize, "Maximize"),
                    WindowButton::Close => ("close", IconName::WindowClose, "Close"),
                    WindowButton::Minimize => return None,
                };
                let button = *button;
                Some(
                    Button::new(id)
                        .ghost()
                        .small()
                        .icon(icon)
                        .accessibility_label(label)
                        .tab_stop(false)
                        .on_click(cx.listener(move |this, _, window, cx| match button {
                            WindowButton::Minimize => window.minimize_window(),
                            WindowButton::Maximize => window.zoom_window(),
                            WindowButton::Close => this.shell.update(cx, |shell, cx| shell.quit(window, cx)),
                        })),
                )
            }),
        )
    }
}

impl Render for Frame {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.restore_size(window);
        v_flex()
            .size_full()
            .child(pointer())
            .when(has_title_bar(window), |frame| frame.child(self.title_bar(window, cx)))
            .child(div().flex_1().min_h_0().w_full().child(self.shell.clone()))
    }
}

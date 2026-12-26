//! The settings page, and the choices that the setup shows as well.

use crate::{
    cli::VERSION,
    page::{PageEvent, form, setting},
    preferences::Preferences,
    state::{Phase, Store},
    widgets::{Switch, heading, phase_color, status_dot},
};
use gpui_kit::{
    AnyElement, App, Axis, Context, Div, Entity, EventEmitter, FocusHandle, Hsla, InteractiveElement as _,
    IntoElement, ParentElement as _, Pixels, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window,
    base::{Radio, RadioGroup},
    component::{ActiveTheme as _, Sizable as _, button::Button, h_flex, v_flex},
    div, px, relative, rgb, transparent_black,
};
use wgrs_common::settings::Theme;

const THEMES: [(Theme, &str); 3] =
    [(Theme::Dark, "Dark"), (Theme::Light, "Light"), (Theme::System, "System")];

/// The colours of a theme that is not in use right now, for its picture.
struct Paint {
    list: Hsla,
    content: Hsla,
    line: Hsla,
    text: Hsla,
}

impl Paint {
    fn dark() -> Self {
        let [list, content, line, text] = [0x0d0e11, 0x1a1c20, 0x2b2d32, 0x63666d].map(|hex| rgb(hex).into());
        Self { list, content, line, text }
    }

    fn light() -> Self {
        let [list, content, line, text] = [0xeceef1, 0xffffff, 0xdcdee2, 0xa3a7ae].map(|hex| rgb(hex).into());
        Self { list, content, line, text }
    }
}

/// Of the parts, because clipping would only make rectangles.
const PICTURE_RADIUS: Pixels = px(6.5);

/// The window of wgrs, very small.
fn picture(paint: &Paint, cx: &App) -> Div {
    let bar = |width: f32, color| div().h(px(3.)).w(relative(width)).rounded_full().bg(color);
    let list = v_flex()
        .w(relative(0.36))
        .h_full()
        .p(px(7.))
        .gap(px(6.))
        .rounded_l(PICTURE_RADIUS)
        .bg(paint.list)
        .child(bar(0.8, paint.text))
        .child(bar(0.6, paint.line))
        .child(bar(0.7, paint.line))
        .child(bar(0.5, paint.line));
    let content = v_flex()
        .flex_1()
        .p(px(7.))
        .gap(px(6.))
        .rounded_r(PICTURE_RADIUS)
        .bg(paint.content)
        .child(bar(0.5, paint.text))
        .child(bar(0.9, paint.line))
        .child(bar(0.75, paint.line))
        .child(div().mt_auto().h(px(7.)).w(px(20.)).rounded(px(2.)).bg(cx.theme().primary));
    h_flex().items_stretch().size_full().child(list).child(content)
}

pub fn theme_choice(preferences: &Entity<Preferences>, cx: &App) -> AnyElement {
    let current = preferences.read(cx).get().theme;
    let theme = cx.theme();
    let (selected, quiet, ring) = (theme.foreground, theme.sidebar_foreground, theme.ring);
    let tiles = THEMES.map(|(choice, label)| {
        let preferences = preferences.clone();
        let is_selected = choice == current;
        let picture = match choice {
            Theme::Dark => picture(&Paint::dark(), cx),
            Theme::Light => picture(&Paint::light(), cx),
            // The left half of one and the right half of the other.
            Theme::System => {
                let half = || div().relative().h_full().w(relative(0.5)).overflow_hidden();
                let whole = || div().absolute().top_0().h_full().w(relative(2.));
                h_flex()
                    .size_full()
                    .child(half().child(whole().left_0().child(picture(&Paint::dark(), cx))))
                    .child(half().child(whole().right_0().child(picture(&Paint::light(), cx))))
            }
        };
        Radio::new(label)
            .checked(is_selected)
            .accessibility_label(label)
            .on_change(move |_, _, _, cx| {
                preferences.update(cx, |preferences, cx| {
                    preferences.change(move |settings| settings.theme = choice, cx);
                });
            })
            .group("theme")
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(6.))
            .text_color(if is_selected { selected } else { quiet })
            .child(
                div()
                    .w_full()
                    .h(px(76.))
                    .p(px(3.))
                    .rounded(theme.radius_lg)
                    .border(px(1.5))
                    .border_color(if is_selected { selected } else { transparent_black() })
                    .child(
                        div()
                            .size_full()
                            .rounded(PICTURE_RADIUS + px(1.))
                            .border_1()
                            .border_color(theme.border)
                            .child(picture),
                    ),
            )
            .child(label)
            // The line that shows the focus takes no room.
            .p(px(3.))
            .rounded(theme.radius_lg + px(4.))
            .border_1()
            .border_color(transparent_black())
            .focus_visible(move |tile| tile.border_color(ring))
    });
    RadioGroup::new("theme")
        .axis(Axis::Horizontal)
        .aria_label("Theme")
        .flex()
        .gap_1()
        .mx(px(-8.5))
        .text_sm()
        .line_height(px(20.))
        .children(tiles)
        .into_any_element()
}

pub fn tray_choice(preferences: &Entity<Preferences>, cx: &App) -> Div {
    let on = preferences.read(cx).get().tray;
    let preferences = preferences.clone();
    let switch = Switch::new("tray", "Tray icon", on).on_change(move |on, _, cx| {
        preferences.update(cx, |preferences, cx| {
            preferences.change(move |settings| settings.tray = on, cx);
        });
    });
    let text = "Connect from the panel, without this window.";
    setting("Tray icon", text, switch.into_any_element(), cx)
}

pub struct SettingsPage {
    store: Entity<Store>,
    preferences: Entity<Preferences>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    _subscriptions: [Subscription; 2],
}

impl EventEmitter<PageEvent> for SettingsPage {}

impl SettingsPage {
    pub fn new(store: Entity<Store>, preferences: Entity<Preferences>, cx: &mut Context<Self>) -> Self {
        let subscriptions =
            [cx.observe(&store, |_, _, cx| cx.notify()), cx.observe(&preferences, |_, _, cx| cx.notify())];
        Self {
            store,
            preferences,
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            _subscriptions: subscriptions,
        }
    }

    pub fn enter(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
    }

    /// Nothing, unless there are some.
    fn hidden(&self, cx: &App) -> Option<Div> {
        let store = self.store.read(cx);
        let hidden: Vec<_> = store.all().iter().filter(|tunnel| store.get(&tunnel.name).is_none()).collect();
        let theme = cx.theme();
        let rows = hidden.iter().map(|tunnel| {
            let preferences = self.preferences.clone();
            let name = tunnel.name.clone();
            let phase = store.phase(tunnel);
            let (summary, color) = match phase {
                Phase::Disconnected => (tunnel.summary.clone(), theme.muted_foreground),
                _ => (phase.label().into(), phase_color(phase, cx)),
            };
            h_flex()
                .h(px(48.))
                .gap_3()
                .child(status_dot(phase, cx))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().truncate().line_height(px(20.)).child(name.clone()))
                        .child(
                            div().truncate().text_xs().line_height(px(16.)).text_color(color).child(summary),
                        ),
                )
                .child(
                    Button::new(SharedString::from(format!("show-{name}")))
                        .small()
                        .label("Show")
                        .accessibility_label(format!("Show {name}"))
                        .on_click(move |_, _, cx| {
                            preferences
                                .update(cx, |preferences, cx| preferences.show(vec![name.to_string()], cx));
                        }),
                )
        });
        let text = "They keep working, but are not in your list.";
        (!hidden.is_empty()).then(|| {
            v_flex()
                .text_sm()
                .child(heading("Hidden tunnels", cx).line_height(px(20.)))
                .child(div().pb_1().line_height(px(20.)).text_color(theme.muted_foreground).child(text))
                .children(rows)
        })
    }
}

impl Render for SettingsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let version = format!("wgrs {VERSION}, free software (GPL-3.0-only)");
        let content = v_flex()
            .gap_8()
            .pt_3()
            .child(
                v_flex()
                    .gap_2()
                    .child(heading("Theme", cx).line_height(px(20.)))
                    .child(theme_choice(&self.preferences, cx)),
            )
            .child(tray_choice(&self.preferences, cx))
            .child(setting(
                "DNS for tunnels",
                "What this computer needs for tunnels with a DNS setting.",
                Button::new("dns")
                    .small()
                    .label("Check…")
                    .accessibility_label("Check DNS for tunnels")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(PageEvent::Dns)))
                    .into_any_element(),
                cx,
            ))
            .children(self.hidden(cx))
            .child(div().text_xs().text_color(cx.theme().muted_foreground).child(version));
        form("Settings", content, None, &self.scroll, window, cx).track_focus(&self.focus)
    }
}

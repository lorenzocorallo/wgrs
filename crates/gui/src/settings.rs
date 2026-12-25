//! The settings page, and the choices that the setup shows as well.

use crate::{
    page::{PageEvent, column, page},
    preferences::Preferences,
    state::{Phase, Store},
    widgets::{phase_color, segmented, status_dot},
};
use gpui_kit::{
    AnyElement, App, Context, Div, Entity, EventEmitter, FocusHandle, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, Styled as _, Subscription, Window,
    component::{
        ActiveTheme as _, Sizable as _, StyledExt as _, button::Button, h_flex,
        scroll::ScrollableElement as _, switch::Switch, v_flex,
    },
    div, px,
};
use wgrs_common::settings::Theme;

const THEMES: [Theme; 3] = [Theme::Dark, Theme::Light, Theme::System];

pub fn theme_choice(preferences: &Entity<Preferences>, cx: &App) -> AnyElement {
    let current = preferences.read(cx).get().theme;
    let selected = THEMES.iter().position(|theme| *theme == current);
    let preferences = preferences.clone();
    segmented("theme", ["Dark", "Light", "System"], selected, move |choice, _, cx| {
        preferences.update(cx, |preferences, cx| {
            preferences.change(move |settings| settings.theme = THEMES[choice], cx);
        });
    })
    .into_any_element()
}

pub fn tray_switch(preferences: &Entity<Preferences>, cx: &App) -> AnyElement {
    let on = preferences.read(cx).get().tray;
    let preferences = preferences.clone();
    Switch::new("tray")
        .checked(on)
        .color(cx.theme().success)
        .accessibility_label("Tray icon")
        .on_click(move |&on, _, cx| {
            preferences.update(cx, |preferences, cx| {
                preferences.change(move |settings| settings.tray = on, cx);
            });
        })
        .into_any_element()
}

/// A setting with its explanation on the left and its control on the right.
pub fn setting(
    label: impl Into<SharedString>,
    text: impl Into<SharedString>,
    control: AnyElement,
    cx: &App,
) -> Div {
    h_flex()
        .flex_wrap()
        .justify_between()
        .gap_x_6()
        .gap_y_2()
        .py_3()
        .border_b_1()
        .border_color(cx.theme().border)
        .child(
            v_flex()
                .flex_1()
                .min_w(px(180.))
                .child(div().text_sm().font_medium().child(label.into()))
                .child(div().text_sm().text_color(cx.theme().muted_foreground).child(text.into())),
        )
        .child(div().flex_none().child(control))
}

pub struct SettingsPage {
    store: Entity<Store>,
    preferences: Entity<Preferences>,
    focus: FocusHandle,
    _subscriptions: [Subscription; 2],
}

impl EventEmitter<PageEvent> for SettingsPage {}

impl SettingsPage {
    pub fn new(store: Entity<Store>, preferences: Entity<Preferences>, cx: &mut Context<Self>) -> Self {
        let subscriptions =
            [cx.observe(&store, |_, _, cx| cx.notify()), cx.observe(&preferences, |_, _, cx| cx.notify())];
        Self { store, preferences, focus: cx.focus_handle(), _subscriptions: subscriptions }
    }

    pub fn enter(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
    }

    fn hidden(&self, cx: &mut Context<Self>) -> Div {
        let store = self.store.read(cx);
        let hidden: Vec<_> = store.all().iter().filter(|tunnel| store.get(&tunnel.name).is_none()).collect();
        let theme = cx.theme();
        let content = v_flex()
            .py_3()
            .gap_1()
            .border_b_1()
            .border_color(theme.border)
            .child(div().text_sm().font_medium().child("Hidden tunnels"));
        if hidden.is_empty() {
            let text = "None. A hidden tunnel stays on this computer, but not in your list.";
            return content.child(div().text_sm().text_color(theme.muted_foreground).child(text));
        }
        content.children(hidden.into_iter().map(|tunnel| {
            let preferences = self.preferences.clone();
            let name = tunnel.name.clone();
            let phase = store.phase(tunnel);
            let (summary, color) = match phase {
                Phase::Disconnected => (tunnel.summary.clone(), theme.muted_foreground),
                _ => (phase.label().into(), phase_color(phase, cx)),
            };
            h_flex()
                .gap_3()
                .py_1()
                .child(status_dot(phase, cx))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().truncate().text_sm().child(name.clone()))
                        .child(div().truncate().text_xs().text_color(color).child(summary)),
                )
                .child(
                    Button::new(SharedString::from(format!("show-{name}")))
                        .outline()
                        .small()
                        .label("Show")
                        .accessibility_label(format!("Show {name}"))
                        .on_click(move |_, _, cx| {
                            preferences
                                .update(cx, |preferences, cx| preferences.show(vec![name.to_string()], cx));
                        }),
                )
        }))
    }
}

impl Render for SettingsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let setup = Button::new("setup")
            .outline()
            .small()
            .label("Run setup")
            .on_click(cx.listener(|_, _, _, cx| cx.emit(PageEvent::RunSetup)))
            .into_any_element();
        let version =
            format!("wgrs {}, free software under the GPL-3.0-only licence", env!("CARGO_PKG_VERSION"));
        let content = v_flex()
            .child(setting(
                "Theme",
                "“System” follows the setting of your desktop.",
                theme_choice(&self.preferences, cx),
                cx,
            ))
            .child(setting(
                "Tray icon",
                "Connect and disconnect from the panel, without this window.",
                tray_switch(&self.preferences, cx),
                cx,
            ))
            .child(self.hidden(cx))
            .child(setting("Setup", "Go through the first steps again.", setup, cx))
            .child(div().py_4().text_xs().text_color(cx.theme().muted_foreground).child(version));
        let content =
            div().id("settings").size_full().overflow_y_scrollbar().child(column().py_2().child(content));
        page("Settings", true, content, cx).track_focus(&self.focus)
    }
}

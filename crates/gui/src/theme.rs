//! Colours, fonts, icons and the few toolkit defaults that differ from ours.

use crate::frame;
use gpui_kit::{
    Anchor, App, AssetSource, SharedString, Window, WindowAppearance,
    assets::{Assets, icon_assets},
    base::input::CursorBlink,
    component::{Theme, ThemeConfig, ThemeMode, ThemeSet},
    px,
};
use std::{borrow::Cow, process::Command, rc::Rc, thread};
use wgrs_common::settings;

icon_assets!(MoreIcons, [Keyboard]);

/// The icons that the toolkit's components need, and the few others that we use.
pub struct Icons;

impl AssetSource for Icons {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        match MoreIcons.load(path)? {
            Some(icon) => Ok(Some(icon)),
            None => Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> anyhow::Result<Vec<SharedString>> {
        Ok([MoreIcons.list(path)?, Assets.list(path)?].concat())
    }
}

/// The user's fonts, from fontconfig, which the toolkit does not consult.
pub struct Fonts {
    text: Option<SharedString>,
    mono: Option<SharedString>,
}

impl Fonts {
    /// Asks in the background, so that it costs nothing while the GPU driver loads.
    pub fn detect() -> thread::JoinHandle<Self> {
        thread::spawn(|| {
            let mono = thread::spawn(|| family("monospace"));
            Self { text: family("sans-serif"), mono: mono.join().ok().flatten() }
        })
    }
}

fn family(generic: &str) -> Option<SharedString> {
    let output = Command::new("fc-match").args(["--format", "%{family[0]}", generic]).output().ok()?;
    let name = String::from_utf8(output.stdout).ok()?;
    (output.status.success() && !name.is_empty()).then(|| name.into())
}

pub fn install(choice: settings::Theme, fonts: Fonts, cx: &mut App) {
    let set: ThemeSet = serde_json::from_str(include_str!("theme.json")).expect("the bundled theme is valid");
    for mut config in set.themes {
        config.font_family = fonts.text.clone();
        config.mono_font_family = fonts.mono.clone();
        let config: Rc<ThemeConfig> = Rc::new(config);
        let theme = Theme::global_mut(cx);
        if config.mode.is_dark() {
            theme.dark_theme = config;
        } else {
            theme.light_theme = config;
        }
    }
    Theme::change(mode(choice, cx.window_appearance()), None, cx);
    Theme::update(cx, |theme| {
        // A blinking caret would wake the GPU twice a second for as long as a field has focus.
        theme.cursor_blink = CursorBlink::steady();
        // Out of the way of the buttons, which are at the top or, on pages, in a bar at the bottom.
        theme.notification.placement = Anchor::BottomRight;
        theme.notification.margins.bottom = px(64.);
    });
}

fn mode(choice: settings::Theme, system: WindowAppearance) -> ThemeMode {
    match choice {
        settings::Theme::Dark => ThemeMode::Dark,
        settings::Theme::Light => ThemeMode::Light,
        settings::Theme::System => system.into(),
    }
}

/// Keeps messages inside a narrow window, and lets them cover no more than about half of a low one.
/// Those that have to wait appear when a newer one is closed.
pub fn fit(window: &Window, cx: &mut App) {
    let settings = &Theme::global(cx).notification;
    let size = frame::content_size(window);
    let width = px(340.).min(size.width - settings.margins.left - settings.margins.right);
    let count = ((size.height / px(200.)) as usize).clamp(1, 3);
    if (settings.width, settings.max_items) != (width, count) {
        Theme::update(cx, |theme| {
            theme.notification.width = width;
            theme.notification.max_items = count;
        });
    }
}

/// Changes to what the user or, if they chose that, the desktop wants.
pub fn update(choice: settings::Theme, window: &mut Window, cx: &mut App) {
    // The window knows better than the application, at least on Linux.
    let mode = mode(choice, window.appearance());
    if Theme::global(cx).mode != mode {
        Theme::change(mode, Some(window), cx);
    }
}

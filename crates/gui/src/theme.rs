//! Colours, fonts, icons and the few toolkit defaults that differ from ours.

use crate::{frame, motion};
use gpui_kit::{
    Anchor, App, AssetSource, Hsla, SharedString, Window, WindowAppearance,
    assets::{Assets, icon_assets},
    base::{TooltipDefaults, input::CursorBlink},
    component::{Theme, ThemeConfig, ThemeMode, ThemeSet},
    px,
};
use std::{borrow::Cow, rc::Rc, time::Duration};
use wgrs_common::settings;

icon_assets!(MoreIcons, [CircleSlash, File, FileLock, Keyboard]);

/// Drawn for wgrs.
const OWN_ICONS: [(&str, &[u8]); 2] = [
    ("wgrs/ring.svg", include_bytes!("icons/ring.svg")),
    ("wgrs/tunnel.svg", include_bytes!("icons/tunnel.svg")),
];

/// The icons that the toolkit's components need, and the few others that we use.
pub struct Icons;

impl AssetSource for Icons {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        if let Some((_, icon)) = OWN_ICONS.iter().find(|(name, _)| *name == path) {
            return Ok(Some(Cow::Borrowed(icon)));
        }
        match MoreIcons.load(path)? {
            Some(icon) => Ok(Some(icon)),
            None => Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> anyhow::Result<Vec<SharedString>> {
        Ok([MoreIcons.list(path)?, Assets.list(path)?].concat())
    }
}

/// They come with wgrs, so that it looks the same everywhere. For other scripts the toolkit takes a font of the
/// system. See `assets/fonts/build.py`.
fn add_fonts(cx: &App) {
    let fonts: [&[u8]; 4] = [
        include_bytes!("../../../assets/fonts/wgrsSans-Regular.ttf"),
        include_bytes!("../../../assets/fonts/wgrsSans-Medium.ttf"),
        include_bytes!("../../../assets/fonts/wgrsSans-SemiBold.ttf"),
        include_bytes!("../../../assets/fonts/wgrsMono-Regular.ttf"),
    ];
    cx.text_system().add_fonts(fonts.map(Cow::Borrowed).to_vec()).expect("the bundled fonts are valid");
}

pub fn install(choice: settings::Theme, cx: &mut App) {
    add_fonts(cx);
    let set: ThemeSet = serde_json::from_str(include_str!("theme.json")).expect("the bundled theme is valid");
    for config in set.themes {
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
        theme.motion = motion::tokens();
        // A blinking caret would wake the GPU twice a second for as long as a field has focus.
        theme.cursor_blink = CursorBlink::steady();
        // One thin line shows the focus, and not a glow around it as well.
        theme.focus_ring = false;
        // Out of the way of the buttons, which are at the top or, on pages, in a bar at the bottom.
        theme.notification.placement = Anchor::BottomRight;
        theme.notification.margins.bottom = px(64.);
    });
    // Long enough to reach the next button, which then shows its own at once. The keyboard can bring another page,
    // and until this is over the tooltip stays on top of it.
    TooltipDefaults::global(cx).with_grace_period(Duration::from_millis(50)).install(cx);
}

/// What says "connected" without words: the switch, the dot, the chart. The green for text is darker in the
/// light theme.
pub fn live(cx: &App) -> Hsla {
    Theme::global(cx).chart_1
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

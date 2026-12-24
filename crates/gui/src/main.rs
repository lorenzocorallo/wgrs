//! The wgrs window. See docs/ARCHITECTURE.md.

mod actions;
mod backend;
mod config_text;
mod details;
mod editor;
mod format;
mod held_key;
mod list;
mod selection;
mod shell;
mod state;
mod syntax;
mod theme;
mod traffic;
mod widgets;

use gpui_kit::{AppContext as _, WindowDecorations, WindowOptions, px, size};
use wgrs_common::settings::{self, Settings};

fn main() {
    let fonts = theme::Fonts::detect();
    let settings = Settings::load();
    gpui_kit::application().with_assets(theme::Icons).run(move |cx| {
        gpui_kit::init(cx);
        theme::install(settings.theme, fonts.join().expect("looking up fonts does not panic"), cx);
        actions::bind_keys(cx);
        held_key::install(cx);

        let options = WindowOptions {
            titlebar: None,
            app_id: Some(wgrs_common::APP_ID.into()),
            window_decorations: Some(WindowDecorations::Server),
            window_min_size: Some(size(px(320.), px(280.))),
            ..Default::default()
        };
        let window = gpui_kit::open_window(options, cx, move |window, cx| {
            window.set_window_title("wgrs");
            if settings.theme == settings::Theme::System {
                theme::follow_system(window, cx);
            }
            cx.new(|cx| shell::Shell::new(settings.hidden, window, cx))
        });
        cx.spawn(async move |_| {
            if let Err(error) = window.await {
                eprintln!("wgrs: could not open a window: {error}");
                std::process::exit(1);
            }
        })
        .detach();
    });
}

//! The wgrs window. See docs/ARCHITECTURE.md.

mod actions;
mod backend;
mod config_text;
mod details;
mod editor;
mod export;
mod format;
mod held_key;
mod import;
mod list;
mod page;
mod preferences;
mod selection;
mod settings;
mod setup;
mod shell;
mod state;
mod syntax;
mod theme;
mod traffic;
mod tray;
mod widgets;

use gpui_kit::{AppContext as _, WindowDecorations, WindowOptions, px, size};
use preferences::Preferences;
use shell::Shell;
use std::{
    env,
    os::unix::net::UnixStream,
    path::PathBuf,
    process::{self, ExitCode},
};
use wgrs_common::{APP_ID, settings::Settings};

fn main() -> ExitCode {
    if let Err(error) = find_display() {
        eprintln!("wgrs: {error}");
        return ExitCode::FAILURE;
    }

    let fonts = theme::Fonts::detect();
    let settings = Settings::load();
    gpui_kit::application().with_assets(theme::Icons).run(move |cx| {
        gpui_kit::init(cx);
        theme::install(settings.theme, fonts.join().expect("looking up fonts does not panic"), cx);
        actions::bind_keys(cx);
        held_key::install(cx);

        let options = WindowOptions {
            titlebar: None,
            app_id: Some(APP_ID.into()),
            window_decorations: Some(WindowDecorations::Server),
            window_min_size: Some(size(px(320.), px(280.))),
            ..Default::default()
        };
        let window = gpui_kit::open_window(options, cx, move |window, cx| {
            window.set_window_title("wgrs");
            let preferences = cx.new(|cx| Preferences::new(settings, cx));
            cx.new(|cx| Shell::new(preferences, window, cx))
        });
        cx.spawn(async move |_| {
            if let Err(error) = window.await {
                eprintln!("wgrs: could not open a window: {error}");
                process::exit(1);
            }
        })
        .detach();
    });
    ExitCode::SUCCESS
}

/// The toolkit panics if it cannot connect.
fn find_display() -> Result<(), String> {
    if env::var_os("WAYLAND_SOCKET").is_some() {
        return Ok(());
    }
    let Some(display) = env::var_os("WAYLAND_DISPLAY").filter(|display| !display.is_empty()) else {
        return Err("there is no Wayland display (WAYLAND_DISPLAY is not set)".into());
    };
    let socket = PathBuf::from(env::var_os("XDG_RUNTIME_DIR").unwrap_or_default()).join(&display);
    UnixStream::connect(&socket)
        .map(drop)
        .map_err(|error| format!("cannot connect to the Wayland display {}: {error}", socket.display()))
}

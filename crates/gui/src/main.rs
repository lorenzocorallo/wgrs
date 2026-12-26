//! The wgrs window. See docs/ARCHITECTURE.md.

mod actions;
mod backend;
mod cli;
mod commands;
mod config_text;
mod details;
mod dns;
mod drivers;
mod editor;
mod export;
mod format;
mod frame;
mod held_key;
mod import;
mod instance;
mod list;
mod motion;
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
mod window;

use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
use std::{env, os::unix::net::UnixStream, path::PathBuf, process::ExitCode};
use wgrs_common::settings::Settings;

fn main() -> ExitCode {
    let command = match cli::parse(env::args_os().skip(1)) {
        Ok(command) => command,
        Err(error) => {
            eprintln!("wgrs: {error}");
            return ExitCode::from(2);
        }
    };
    let request = match command.run() {
        Ok(request) => request,
        Err(done) => return done,
    };
    drivers::only_vulkan();
    // The window handles private keys and passphrases, which a crash must not write to the disk.
    let core = Rlimit { current: Some(0), ..getrlimit(Resource::Core) };
    setrlimit(Resource::Core, core).expect("everybody may lower a limit");
    // All this comes before the toolkit, which loads the GPU driver.
    let primary = match zbus::block_on(instance::claim(&request)) {
        Ok(Some(primary)) => primary,
        Ok(None) => return ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("wgrs: {error}");
            return ExitCode::FAILURE;
        }
    };
    if let Err(error) = find_display() {
        eprintln!("wgrs: {error}");
        return ExitCode::FAILURE;
    }

    let settings = Settings::load();
    gpui_kit::application().with_assets(theme::Icons).run(move |cx| {
        gpui_kit::init(cx);
        theme::install(settings.theme, cx);
        motion::heed_desktop(cx);
        actions::bind_keys(cx);
        held_key::install(cx);
        window::run(request, settings, primary, cx);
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

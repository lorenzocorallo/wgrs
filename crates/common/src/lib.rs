//! What the wgrs processes share. See `docs/ARCHITECTURE.md` for how they fit together.

pub mod dbus;
pub mod links;
pub mod settings;

/// Wayland app id, desktop file name, icon name, and the GUI's name on the session bus.
pub const APP_ID: &str = "io.github.lorenzocorallo.wgrs";

/// Messages of the daemon, the parser and `wg` are fragments, with names in `this` or `that' style, and
/// those of the system end with a number that helps nobody.
pub fn sentence(message: &str) -> String {
    let message = message.split(" (os error ").next().unwrap_or_default().replace('`', "'");
    let mut chars = message.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

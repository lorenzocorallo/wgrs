//! What the wgrs processes share. See `docs/ARCHITECTURE.md` for how they fit together.

pub mod dbus;
pub mod links;
pub mod settings;

/// Wayland app id, desktop file name, icon name, and the GUI's name on the session bus.
pub const APP_ID: &str = "io.github.lorenzocorallo.wgrs";

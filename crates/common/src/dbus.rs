//! The contract between the unprivileged processes and `wgrsd`.
//!
//! The daemon authorises every call through polkit, per caller. Calls that may need a password
//! carry the standard "allow interactive authorization" flag, so the daemon only opens a prompt
//! for something the user just did, never for background refreshes.

use serde::{Deserialize, Serialize};
use zbus::zvariant::Type;

/// Name on the system bus.
pub const SERVICE: &str = "io.github.lorenzocorallo.Wgrs1";
pub const PATH: &str = "/io/github/lorenzocorallo/Wgrs1";

/// Ends the message about a tunnel that did not connect because the system is not ready for its `DNS` setting.
/// The window then offers its instructions.
pub const SET_UP_DNS: &str = "set up DNS for tunnels";

/// polkit actions, from harmless to dangerous.
pub mod actions {
    /// List tunnels and read traffic counters. No secrets.
    pub const STATUS: &str = "io.github.lorenzocorallo.wgrs.status";
    /// Connect and disconnect existing tunnels.
    pub const CONTROL: &str = "io.github.lorenzocorallo.wgrs.control";
    /// Read configs including private keys; create, change and delete tunnels.
    pub const MANAGE: &str = "io.github.lorenzocorallo.wgrs.manage";
    /// Store commands that `wg-quick` will run as root.
    pub const HOOKS: &str = "io.github.lorenzocorallo.wgrs.hooks";
}

/// A stored tunnel. Contains nothing secret.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct TunnelInfo {
    pub name: String,
    /// The interface is up; see [`crate::links::active`].
    pub active: bool,
    /// Connects at boot.
    pub autostart: bool,
    /// The config runs commands as root.
    pub has_hooks: bool,
    /// Why the file does not pass the checks of wgrs, or empty. The other fields are then best effort,
    /// and it cannot be saved as it is. Connecting may still work, because `wg-quick` accepts more.
    pub problem: String,
    /// Identifies this exact file content; see [`SaveRequest::etag`]. Empty when it cannot be read.
    pub etag: String,
    /// Empty when the config has no private key.
    pub public_key: String,
    pub addresses: Vec<String>,
    pub dns: Vec<String>,
    /// 0 when not set.
    pub listen_port: u16,
    /// 0 when not set.
    pub mtu: u32,
    pub peers: Vec<PeerInfo>,
    /// Why it did not come up when something else than wgrs started it last, for example at boot. Empty
    /// when it is active, and after wgrs tried to connect it, disconnected it or changed its config. An
    /// attempt through wgrs that fails is only reported to the caller, see [`Outcome::error`].
    pub failure: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct PeerInfo {
    pub public_key: String,
    /// Empty when not set.
    pub endpoint: String,
    pub allowed_ips: Vec<String>,
    /// Seconds, 0 when off.
    pub persistent_keepalive: u16,
    pub has_preshared_key: bool,
}

/// Live counters of an active tunnel.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct TunnelStats {
    pub name: String,
    pub listen_port: u16,
    pub peers: Vec<PeerStats>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct PeerStats {
    pub public_key: String,
    /// The address in use right now, or empty.
    pub endpoint: String,
    /// Unix seconds, 0 when there was none.
    pub last_handshake: u64,
    pub received: u64,
    pub sent: u64,
}

/// A tunnel's name and full config text, including its private key.
#[derive(Clone, Default, Serialize, Deserialize, Type)]
pub struct NamedConfig {
    pub name: String,
    pub config: String,
}

#[derive(Clone, Default, Serialize, Deserialize, Type)]
pub struct SaveRequest {
    pub name: String,
    pub config: String,
    /// The tunnel being edited: equal to `name` for a plain edit, different for a rename, and
    /// empty to create a tunnel, which fails if `name` exists.
    pub replaces: String,
    /// The `etag` that `replaces` had when it was read. A mismatch is [`Error::Conflict`].
    pub etag: String,
    /// Reconnect if the tunnel is active, so that the change takes effect now. Required to rename
    /// an active tunnel.
    pub reconnect: bool,
}

/// [`Outcome::error`] of an attempt to connect that ended because of another request, for example to
/// disconnect. The user wanted that, so it is not worth a message.
pub const CANCELLED: &str = "the attempt to connect was cancelled";

/// What happened to one item of a batch.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct Outcome {
    pub name: String,
    /// Empty on success, otherwise a message for the user.
    pub error: String,
}

impl std::fmt::Debug for NamedConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NamedConfig").field("name", &self.name).finish_non_exhaustive()
    }
}

impl std::fmt::Debug for SaveRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SaveRequest")
            .field("name", &self.name)
            .field("replaces", &self.replaces)
            .finish_non_exhaustive()
    }
}

/// Every failure carries a message that can be shown to the user as is.
#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "io.github.lorenzocorallo.Wgrs1.Error")]
pub enum Error {
    #[zbus(error)]
    ZBus(zbus::Error),
    /// Denied by polkit, or the user dismissed the password prompt.
    NotAuthorized(String),
    InvalidName(String),
    InvalidConfig(String),
    NotFound(String),
    /// The target name is taken.
    Exists(String),
    /// The file changed since it was read.
    Conflict(String),
    /// systemd, WireGuard or the file system reported a failure.
    Failed(String),
}

#[zbus::proxy(
    interface = "io.github.lorenzocorallo.Wgrs1",
    default_service = "io.github.lorenzocorallo.Wgrs1",
    default_path = "/io/github/lorenzocorallo/Wgrs1",
    gen_blocking = false
)]
pub trait Manager {
    /// All tunnels in `/etc/wireguard`, sorted by name without regard to case. Needs [`actions::STATUS`].
    async fn list_tunnels(&self) -> Result<Vec<TunnelInfo>, Error>;

    /// Counters of all active tunnels. Needs [`actions::STATUS`].
    async fn stats(&self) -> Result<Vec<TunnelStats>, Error>;

    /// Connects or disconnects tunnels and waits for the result, one outcome per name.
    /// Disconnecting a tunnel cancels a connection attempt in progress. Needs [`actions::CONTROL`].
    #[zbus(allow_interactive_auth)]
    async fn set_active(&self, names: &[String], active: bool) -> Result<Vec<Outcome>, Error>;

    /// Full config texts. Fails as a whole if any name is unknown. Needs [`actions::MANAGE`].
    #[zbus(allow_interactive_auth)]
    async fn read_configs(&self, names: &[String]) -> Result<Vec<NamedConfig>, Error>;

    /// Creates, changes or renames a tunnel and returns its new etag. Needs [`actions::MANAGE`],
    /// and [`actions::HOOKS`] if the config has hooks that the replaced one does not.
    ///
    /// If reconnecting fails the result is [`Error::Failed`] and the new config stays stored.
    ///
    /// On disconnect `wg-quick` reads the file again, and if that says `SaveConfig = true` it
    /// replaces it with the live state, which would undo the change. So a reconnect checks the etag,
    /// stops the tunnel and only then writes the file. Without `reconnect`, storing a config with
    /// `SaveConfig = true` for an active tunnel is refused with [`Error::Failed`].
    #[zbus(allow_interactive_auth)]
    async fn save_tunnel(&self, request: &SaveRequest) -> Result<String, Error>;

    /// Stores many tunnels after a single authorisation. Existing names are only replaced with
    /// `overwrite`. Permissions as for [`Self::save_tunnel`].
    #[zbus(allow_interactive_auth)]
    async fn import_tunnels(&self, tunnels: &[NamedConfig], overwrite: bool) -> Result<Vec<Outcome>, Error>;

    /// Disconnects and deletes tunnels. Needs [`actions::MANAGE`].
    #[zbus(allow_interactive_auth)]
    async fn delete_tunnels(&self, names: &[String]) -> Result<Vec<Outcome>, Error>;

    /// Whether a tunnel connects at boot. Needs [`actions::MANAGE`].
    #[zbus(allow_interactive_auth)]
    async fn set_autostart(&self, name: &str, enabled: bool) -> Result<(), Error>;

    /// The set of stored tunnels, or something about one, changed. Not sent for connects and
    /// disconnects, which every process sees by itself through [`crate::links`].
    #[zbus(signal)]
    fn tunnels_changed(&self) -> zbus::Result<()>;
}

/// Name of the tray agent on the session bus, held while it runs.
pub const TRAY_SERVICE: &str = "io.github.lorenzocorallo.wgrs.Tray";
pub const TRAY_PATH: &str = "/io/github/lorenzocorallo/wgrs/Tray";

#[zbus::proxy(
    interface = "io.github.lorenzocorallo.wgrs.Tray",
    default_service = "io.github.lorenzocorallo.wgrs.Tray",
    default_path = "/io/github/lorenzocorallo/wgrs/Tray",
    gen_blocking = false
)]
pub trait Tray {
    /// To be called after changing the settings. The agent reads them again, and exits if
    /// [`crate::settings::Settings::wants_tray`] no longer holds. It answers first.
    ///
    /// Fails if no agent runs; the bus does not start one.
    async fn reload(&self) -> zbus::Result<()>;
}

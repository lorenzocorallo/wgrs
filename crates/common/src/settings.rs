//! Per-user preferences, shared by the GUI and the tray agent.

use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, env, fs, io, io::Write as _, path::PathBuf};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub theme: Theme,
    /// Show the tray icon, starting with the session.
    pub tray: bool,
    /// The setup wizard was completed.
    pub setup_done: bool,
    /// Tunnels that exist on this machine but that the user does not want to see.
    pub hidden: BTreeSet<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    #[default]
    Dark,
    Light,
    System,
}

impl Default for Settings {
    fn default() -> Self {
        Self { theme: Theme::Dark, tray: true, setup_done: false, hidden: BTreeSet::new() }
    }
}

impl Settings {
    /// `$XDG_CONFIG_HOME/wgrs/settings.json`
    pub fn path() -> Option<PathBuf> {
        let config = env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| env::home_dir().map(|home| home.join(".config")))?;
        Some(config.join("wgrs/settings.json"))
    }

    /// Falls back to the defaults when the file is missing or unreadable.
    pub fn load() -> Self {
        Self::path()
            .and_then(|path| fs::read(path).ok())
            .and_then(|json| serde_json::from_slice(&json).ok())
            .unwrap_or_default()
    }

    /// Replaces the file atomically.
    pub fn save(&self) -> io::Result<()> {
        let path = Self::path().ok_or_else(|| io::Error::other("no home directory"))?;
        let dir = path.parent().expect("the path has a directory");
        fs::create_dir_all(dir)?;
        let temporary = dir.join(format!(".settings.{}.tmp", std::process::id()));
        let result = fs::File::create(&temporary).and_then(|mut file| {
            file.write_all(&serde_json::to_vec_pretty(self)?)?;
            file.sync_all()?;
            fs::rename(&temporary, &path)
        });
        if result.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        result
    }
}

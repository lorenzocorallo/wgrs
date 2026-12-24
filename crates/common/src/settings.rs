//! Per-user preferences, shared by the GUI and the tray agent.

use serde::{Deserialize, Serialize};
use serde_json::Value;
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

    /// Whether the tray agent should run. Without the setup, wgrs may be installed but not used.
    pub fn wants_tray(&self) -> bool {
        self.tray && self.setup_done
    }

    /// Settings that are missing or that this version does not understand have their defaults.
    pub fn load() -> Self {
        Self::path().and_then(|path| fs::read(path).ok()).map(|json| Self::parse(&json)).unwrap_or_default()
    }

    fn parse(json: &[u8]) -> Self {
        let mut settings = Self::default();
        let Ok(Value::Object(stored)) = serde_json::from_slice(json) else { return settings };
        // One value at a time, so that a single bad one does not reset all others.
        for (key, value) in stored {
            let Ok(Value::Object(mut merged)) = serde_json::to_value(&settings) else { continue };
            merged.insert(key, value);
            if let Ok(valid) = serde_json::from_value(Value::Object(merged)) {
                settings = valid;
            }
        }
        settings
    }

    /// Applies `change` to the stored settings and returns the result. The window and the tray may
    /// do this at the same time, so the current state is read again under a lock.
    pub fn update(change: impl FnOnce(&mut Self)) -> io::Result<Self> {
        let path = Self::path().ok_or_else(|| io::Error::other("no home directory"))?;
        let dir = path.parent().expect("the path has a directory");
        fs::create_dir_all(dir)?;
        let lock = fs::File::open(dir)?;
        lock.lock()?;

        let mut settings = Self::load();
        change(&mut settings);
        let temporary = dir.join(".settings.json.tmp");
        let mut file = fs::File::create(&temporary)?;
        file.write_all(&serde_json::to_vec_pretty(&settings)?)?;
        file.sync_all()?;
        fs::rename(&temporary, &path)?;
        Ok(settings)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bad_value_does_not_reset_the_others() {
        let settings = Settings::parse(br#"{"theme":"sepia","tray":false,"hidden":["work"],"future":1}"#);
        let expected = Settings { tray: false, hidden: ["work".to_owned()].into(), ..Settings::default() };
        assert_eq!(settings, expected);
    }
}

//! Persistent settings. Same JSON keys as ytmdesktop, without its secrets:
//! companion tokens are stored as hashes and the Last.fm session lives in the OS keychain.
use std::{fs, path::PathBuf, sync::Mutex};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::watch;

macro_rules! section {
    ($name:ident { $($(#[$meta:meta])* $field:ident : $ty:ty = $default:expr),* $(,)? }) => {
        #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
        #[serde(rename_all = "camelCase", default)]
        pub struct $name { $($(#[$meta])* pub $field: $ty),* }
        impl Default for $name {
            fn default() -> Self { Self { $($field: $default),* } }
        }
    };
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Config {
    pub general: General,
    pub appearance: Appearance,
    pub playback: Playback,
    pub integrations: Integrations,
    pub shortcuts: Shortcuts,
    pub state: SavedState,
    pub lastfm: LastFm,
    pub developer: Developer,
}

section!(General {
    hide_to_tray_on_close: bool = false,
    show_notification_on_song_change: bool = false,
    start_on_boot: bool = false,
    start_minimized: bool = false,
});
section!(Appearance {
    always_show_volume_slider: bool = false,
    #[serde(rename = "customCSSEnabled")] custom_css_enabled: bool = false,
    #[serde(rename = "customCSSPath")] custom_css_path: Option<PathBuf> = None,
    zoom: u16 = 100,
    /// 0 auto, 1 white, 2 black
    tray_icon_style: u8 = 0,
});
section!(Playback {
    continue_where_you_left_off: bool = true,
    continue_where_you_left_off_paused: bool = true,
    progress_in_taskbar: bool = false,
    ratio_volume: bool = false,
    block_ads: bool = true,
});
section!(Integrations {
    companion_server_enabled: bool = false,
    companion_server_auth_tokens: Vec<CompanionToken> = Vec::new(),
    #[serde(rename = "companionServerCORSWildcardEnabled")] companion_server_cors_wildcard_enabled: bool = true,
    discord_presence_enabled: bool = false,
    #[serde(rename = "lastFMEnabled")] last_fm_enabled: bool = false,
});
section!(Shortcuts {
    play_pause: String = String::new(),
    next: String = String::new(),
    previous: String = String::new(),
    thumbs_up: String = String::new(),
    thumbs_down: String = String::new(),
    volume_up: String = String::new(),
    volume_down: String = String::new(),
    volume_mute: String = String::new(),
    toggle_shuffle: String = String::new(),
    toggle_repeat: String = String::new(),
});
section!(SavedState {
    last_url: String = "https://music.youtube.com/".into(),
    last_playlist_id: String = String::new(),
    last_video_id: String = String::new(),
    window_bounds: Option<Bounds> = None,
    window_maximized: bool = false,
    miniplayer_window_bounds: Option<Bounds> = None,
});
section!(LastFm { scrobble_percent: u8 = 50 });
section!(Developer { enable_dev_tools: bool = false });

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompanionToken {
    pub id: String,
    pub app_id: String,
    pub app_name: String,
    pub app_version: String,
    /// SHA-256 of the token, hex. The token itself is shown to the client once.
    pub hash: String,
}

/// Logical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Bounds {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

pub struct ConfigStore {
    path: PathBuf,
    tx: watch::Sender<Config>,
    /// Serialises read-modify-write-persist.
    write: Mutex<()>,
}

impl ConfigStore {
    pub fn load(path: PathBuf) -> Result<Self> {
        let config = match fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice(&bytes) {
                Ok(config) => config,
                Err(error) => {
                    // Keep the unreadable file so nothing the user set is lost.
                    let backup = path.with_extension("json.invalid");
                    fs::rename(&path, &backup).context("keep unreadable config")?;
                    log::error!("config unreadable ({error}), kept as {}", backup.display());
                    Config::default()
                }
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Config::default(),
            Err(error) => return Err(error).context("read config"),
        };
        Ok(Self { path, tx: watch::channel(config).0, write: Mutex::new(()) })
    }

    pub fn get(&self) -> Config {
        self.tx.borrow().clone()
    }

    pub fn subscribe(&self) -> watch::Receiver<Config> {
        self.tx.subscribe()
    }

    /// Change the config, persist it, then notify subscribers. No-op changes do neither.
    pub fn update(&self, change: impl FnOnce(&mut Config)) -> Result<()> {
        let _guard = self.write.lock().unwrap();
        let mut next = self.get();
        change(&mut next);
        if next == *self.tx.borrow() {
            return Ok(());
        }
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir)?;
        }
        let tmp = self.path.with_extension("json.tmp");
        fs::write(&tmp, serde_json::to_vec_pretty(&next)?)?;
        fs::rename(&tmp, &self.path)?;
        self.tx.send_replace(next);
        Ok(())
    }

    /// Set one dotted key from a settings page. Only existing, user-editable keys are accepted.
    pub fn set_key(&self, key: &str, value: Value) -> Result<()> {
        let (section, field) = key.split_once('.').context("key must be section.field")?;
        if matches!(section, "state") || key == "integrations.companionServerAuthTokens" {
            bail!("{key} is not editable");
        }
        if key == "appearance.zoom" && !value.as_u64().is_some_and(|z| (30..=300).contains(&z)) {
            bail!("zoom must be between 30 and 300");
        }
        if key == "lastfm.scrobblePercent" && !value.as_u64().is_some_and(|p| (50..=95).contains(&p)) {
            bail!("scrobble percent must be between 50 and 95");
        }
        let mut tree = serde_json::to_value(self.get())?;
        *tree.get_mut(section).and_then(|s| s.get_mut(field)).with_context(|| format!("unknown key {key}"))? = value;
        let next: Config = serde_json::from_value(tree)?;
        let (section, field) = (section.to_owned(), field.to_owned());
        self.update(move |config| {
            // Re-apply on the current value so a concurrent update to another key survives.
            let mut current = serde_json::to_value(&*config).expect("config serialises");
            let wanted = serde_json::to_value(&next).expect("config serialises");
            current[&section][&field] = wanted[&section][&field].clone();
            *config = serde_json::from_value(current).expect("validated above");
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn store(dir: &tempfile::TempDir) -> ConfigStore {
        ConfigStore::load(dir.path().join("config.json")).unwrap()
    }

    #[test]
    fn set_key_persists_and_notifies() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(&dir);
        let rx = s.subscribe();
        s.set_key("appearance.customCSSEnabled", json!(true)).unwrap();
        assert!(rx.has_changed().unwrap());
        assert!(store(&dir).get().appearance.custom_css_enabled);
    }

    #[test]
    fn set_key_rejects_unknown_protected_and_invalid() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(&dir);
        for (key, value) in [
            ("general.nope", json!(true)),
            ("general", json!({})),
            ("state.lastUrl", json!("https://evil.example")),
            ("integrations.companionServerAuthTokens", json!([])),
            ("appearance.zoom", json!(5)),
            ("general.startOnBoot", json!("yes")),
        ] {
            assert!(s.set_key(key, value).is_err(), "{key}");
        }
        assert_eq!(s.get(), Config::default());
    }

    #[test]
    fn unreadable_config_is_kept_aside() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("config.json"), "{broken").unwrap();
        assert_eq!(store(&dir).get(), Config::default());
        assert!(dir.path().join("config.json.invalid").exists());
    }

    #[test]
    fn missing_keys_take_defaults() {
        let c: Config = serde_json::from_value(json!({"general": {"startOnBoot": true}})).unwrap();
        assert!(c.general.start_on_boot && c.playback.continue_where_you_left_off);
    }
}

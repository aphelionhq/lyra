//! Shared application state. Managed by Tauri, reached with `app.state::<AppState>()`.
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, watch};

use crate::{config::ConfigStore, player::PlayerState};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Playlist {
    pub id: String,
    pub title: String,
}

/// One-off happenings. Continuous player state goes through `AppState::player`.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    NewPlayback,
    PlaylistCreated(Playlist),
    PlaylistDeleted(String),
}

/// Values the settings page shows that do not survive a restart.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Memory {
    /// One-shot: lets one new companion app ask for access. Cleared after a grant.
    pub companion_server_auth_window_enabled: bool,
    pub companion_server_error: Option<String>,
    pub discord_presence_connection_failed: bool,
    /// Config keys of shortcuts the OS refused, e.g. "playPause".
    pub shortcuts_failed: Vec<String>,
    pub last_fm_signed_in: bool,
    pub last_fm_status: Option<String>,
    /// YouTube Music page state: "loading", "ready" or "error: ...".
    pub ytm_status: String,
}

pub struct AppState {
    pub config: ConfigStore,
    pub player: watch::Sender<PlayerState>,
    pub events: broadcast::Sender<Event>,
    pub memory: watch::Sender<Memory>,
    pub companion: crate::companion::Companion,
    pub ytm: crate::ytm::Ytm,
    pub quitting: Mutex<bool>,
}

impl AppState {
    pub fn new(config: ConfigStore) -> Self {
        Self {
            config,
            player: watch::channel(PlayerState::default()).0,
            events: broadcast::channel(64).0,
            memory: watch::channel(Memory::default()).0,
            companion: Default::default(),
            ytm: Default::default(),
            quitting: Mutex::new(false),
        }
    }
}

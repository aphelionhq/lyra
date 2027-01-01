//! Commands for Lyra's own windows, and the events that keep those windows current.
use serde_json::{Value, json};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_dialog::DialogExt;

use crate::{
    config::Config,
    player::PlayerState,
    state::{AppState, Memory},
    ytm,
};

type Result<T> = std::result::Result<T, String>;

/// What the pages may see: everything but the companion token hashes.
fn visible(config: &Config) -> Value {
    let mut value = serde_json::to_value(config).expect("config serialises");
    value["integrations"].as_object_mut().expect("section").remove("companionServerAuthTokens");
    value
}

/// Forward changes to the windows as `config`, `memory` and `player` events.
pub fn start(app: &AppHandle) {
    let state = app.state::<AppState>();
    let (mut config, mut memory, mut player) = (state.config.subscribe(), state.memory.subscribe(), state.player.subscribe());
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            let sent = tokio::select! {
                Ok(()) = config.changed() => app.emit("config", visible(&config.borrow_and_update())),
                Ok(()) = memory.changed() => app.emit("memory", memory.borrow_and_update().clone()),
                Ok(()) = player.changed() => app.emit_to("miniplayer", "player", player.borrow_and_update().clone()),
                else => break,
            };
            if let Err(error) = sent {
                log::warn!("window event: {error}");
            }
        }
    });
}

#[tauri::command]
pub fn config_get(state: State<AppState>) -> Value {
    visible(&state.config.get())
}

#[tauri::command]
pub fn config_set(state: State<AppState>, key: String, value: Value) -> Result<()> {
    state.config.set_key(&key, value).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn memory_get(state: State<AppState>) -> Memory {
    state.memory.borrow().clone()
}

/// The only session value a page may change is the companion authorisation window.
#[tauri::command]
pub fn memory_set(state: State<AppState>, companion_server_auth_window_enabled: bool) {
    state.memory.send_modify(|m| m.companion_server_auth_window_enabled = companion_server_auth_window_enabled);
}

#[tauri::command]
pub fn player_get(state: State<AppState>) -> PlayerState {
    state.player.borrow().clone()
}

#[tauri::command]
pub fn player_command(app: AppHandle, command: String, value: Option<Value>) -> Result<()> {
    ytm::execute(&app, &command, value).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn pick_css(app: AppHandle) -> Result<()> {
    let Some(file) = app.dialog().file().add_filter("CSS", &["css"]).blocking_pick_file() else { return Ok(()) };
    let path = file.into_path().map_err(|e| e.to_string())?;
    app.state::<AppState>().config.update(|c| c.appearance.custom_css_path = Some(path)).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn app_info(app: AppHandle) -> Value {
    json!({
        "version": app.package_info().version.to_string(),
        "os": std::env::consts::OS,
        "webview": tauri::webview_version().unwrap_or_default(),
        "lastFmAvailable": crate::lastfm::available(),
    })
}

#[tauri::command]
pub fn restart(app: AppHandle) {
    app.restart();
}

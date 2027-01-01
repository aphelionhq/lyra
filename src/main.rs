#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod commands;
mod companion;
mod config;
mod desktop;
mod discord;
mod lastfm;
mod notifications;
mod player;
mod state;
mod updates;
mod ytm;

use tauri::{Manager, RunEvent};

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info,tao=error")).init();
    tauri::Builder::default()
        // Must be first: a second launch hands over to the running app and exits.
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| desktop::second_launch(app, &args)))
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_autostart::init(tauri_plugin_autostart::MacosLauncher::LaunchAgent, None))
        .invoke_handler(tauri::generate_handler![
            ytm::ytm_event,
            desktop::open_window,
            commands::config_get,
            commands::config_set,
            commands::memory_get,
            commands::memory_set,
            commands::player_get,
            commands::player_command,
            commands::pick_css,
            commands::app_info,
            commands::restart,
            companion::companion_pending,
            companion::companion_decide,
            companion::companion_tokens,
            companion::companion_revoke,
            lastfm::lastfm_authenticate,
            lastfm::lastfm_sign_out,
            updates::check_update,
        ])
        .setup(|app| {
            let path = app.path().app_config_dir()?.join("config.json");
            app.manage(state::AppState::new(config::ConfigStore::load(path)?));
            let app = app.handle();
            ytm::create_window(app)?;
            desktop::start(app)?;
            commands::start(app);
            companion::start(app);
            discord::start(app);
            lastfm::start(app);
            notifications::start(app);
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("build Lyra")
        .run(|app, event| {
            #[cfg(target_os = "macos")]
            if let RunEvent::Reopen { .. } = event {
                desktop::show_main(app);
            }
        });
}

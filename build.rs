fn main() {
    // Listing the commands makes each one opt-in through capabilities/, so the
    // remote YouTube Music page can only call the ones granted to it.
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(tauri_build::AppManifest::new().commands(&[
        "ytm_event",
        "open_window",
        "config_get",
        "config_set",
        "memory_get",
        "memory_set",
        "player_get",
        "player_command",
        "companion_pending",
        "companion_decide",
        "companion_tokens",
        "companion_revoke",
        "lastfm_authenticate",
        "lastfm_sign_out",
        "pick_css",
        "check_update",
        "app_info",
        "restart",
    ])))
    .expect("tauri build");
}

//! Desktop windows, tray, native menus and system integrations.
use std::time::Duration;

use serde_json::{Value, json};
use tauri::{
    AppHandle, LogicalPosition, LogicalSize, Manager, Theme, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent,
    image::Image,
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    window::{ProgressBarState, ProgressBarStatus},
};
use tauri_plugin_autostart::ManagerExt;
use tauri_plugin_deep_link::DeepLinkExt;
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};
use tokio::sync::{oneshot, watch};

use crate::{
    config::{Bounds, Shortcuts},
    player::{PlayerState, VideoState},
    state::AppState,
    ytm,
};

pub fn start(app: &AppHandle) -> anyhow::Result<()> {
    let state = app.state::<AppState>();
    let main = app.get_webview_window("main").ok_or_else(|| anyhow::anyhow!("missing main window"))?;
    let initial = state.config.get();
    track_bounds(&main);

    let tray_menu = Menu::new(app)?;
    tray_menu.append(&MenuItem::new(app, "Lyra", false, None::<&str>)?)?;
    tray_menu.append(&PredefinedMenuItem::separator(app)?)?;
    for (id, text) in [
        ("show", "Show / hide window"),
        ("playPause", "Play / pause"),
        ("previous", "Previous"),
        ("next", "Next"),
        ("toggleLike", "Like"),
        ("toggleDislike", "Dislike"),
        ("miniplayer", "Miniplayer"),
        ("signIn", "Sign in to YouTube Music"),
        ("settings", "Settings"),
    ] {
        tray_menu.append(&MenuItem::with_id(app, id, text, true, None::<&str>)?)?;
    }
    tray_menu.append(&PredefinedMenuItem::separator(app)?)?;
    tray_menu.append(&MenuItem::with_id(app, "quit", "Quit Lyra", true, None::<&str>)?)?;
    let tray = TrayIconBuilder::with_id("lyra")
        .icon_templated(tray_icon(initial.appearance.tray_icon_style, main.theme().ok()))
        .menu(&tray_menu)
        .tooltip("Lyra")
        .show_menu_on_left_click(false)
        .on_tray_icon_event(|tray, event| {
            if matches!(event, TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. }) {
                show_main(tray.app_handle());
            }
        })
        .build(app)?;
    app.on_menu_event(|app, event| menu_action(app, event.id().as_ref()));
    #[cfg(target_os = "macos")]
    mac_menu(app)?;

    #[cfg(not(target_os = "macos"))]
    {
        let app = app.clone();
        main.on_window_event(move |event| {
            if let WindowEvent::ThemeChanged(theme) = event
                && let Some(tray) = app.tray_by_id("lyra")
            {
                let style = app.state::<AppState>().config.get().appearance.tray_icon_style;
                if style == 0
                    && let Err(error) = tray.set_icon(Some(tray_icon(style, Some(*theme))))
                {
                    log::warn!("tray theme: {error}");
                }
            }
        });
    }

    let mut config = state.config.subscribe();
    let mut player = state.player.subscribe();
    let app_handle = app.clone();
    tauri::async_runtime::spawn(async move {
        let (mut shortcuts, mut autostart, mut style, mut progress) = (None, None, initial.appearance.tray_icon_style, None);
        loop {
            let current = config.borrow_and_update().clone();
            if shortcuts.as_ref() != Some(&current.shortcuts) {
                register_shortcuts(&app_handle, &current.shortcuts);
                shortcuts = Some(current.shortcuts);
            }
            if autostart != Some(current.general.start_on_boot) {
                autostart = Some(current.general.start_on_boot);
                let launch = app_handle.autolaunch();
                let wanted = current.general.start_on_boot;
                if let Err(error) = launch.is_enabled().and_then(|enabled| {
                    if enabled == wanted {
                        Ok(())
                    } else if wanted {
                        launch.enable()
                    } else {
                        launch.disable()
                    }
                }) {
                    log::warn!("start on boot: {error}");
                }
            }
            if style != current.appearance.tray_icon_style {
                style = current.appearance.tray_icon_style;
                if !cfg!(target_os = "macos")
                    && let Err(error) = tray.set_icon(Some(tray_icon(style, main.theme().ok())))
                {
                    log::warn!("tray icon: {error}");
                }
            }
            let enabled = current.playback.progress_in_taskbar;
            let next = if enabled { playback_progress(true, &player.borrow_and_update()) } else { None };
            if progress != Some(next) {
                progress = Some(next);
                let (status, progress) = match next {
                    Some((true, percent)) => (ProgressBarStatus::Normal, Some(percent)),
                    Some((false, percent)) => (ProgressBarStatus::Paused, Some(percent)),
                    None => (ProgressBarStatus::None, None),
                };
                if let Err(error) = main.set_progress_bar(ProgressBarState { status: Some(status), progress }) {
                    log::warn!("taskbar progress: {error}");
                }
            }
            tokio::select! {
                Ok(()) = config.changed() => {},
                Ok(()) = player.changed(), if enabled => {},
                else => break,
            }
        }
    });

    let handle = app.clone();
    app.deep_link().on_open_url(move |event| dispatch_links(&handle, event.urls()));
    match app.deep_link().get_current() {
        Ok(Some(urls)) => dispatch_links(app, urls),
        Ok(None) => (),
        Err(error) => log::warn!("startup deep link: {error}"),
    }
    Ok(())
}

fn playback_progress(enabled: bool, player: &PlayerState) -> Option<(bool, u64)> {
    let duration = player.video_details.as_ref()?.duration_seconds;
    if !enabled || duration == 0 || !player.video_progress.is_finite() {
        return None;
    }
    let percent = (100. * player.video_progress / f64::from(duration)).clamp(0., 100.);
    Some((player.track_state == VideoState::Playing, percent.round() as u64))
}

fn tray_icon(style: u8, theme: Option<Theme>) -> Image<'static> {
    let ink = if cfg!(target_os = "macos") || style == 2 || (style == 0 && theme == Some(Theme::Light)) { 0 } else { 255 };
    let mut pixels = Vec::with_capacity(44 * 44 * 4);
    for y in 0..44 {
        for x in 0..44 {
            let mut samples = 0;
            for dy in [0.125, 0.375, 0.625, 0.875] {
                for dx in [0.125, 0.375, 0.625, 0.875] {
                    let x = f64::from(x) + dx - 22.;
                    let y = f64::from(y) + dy - 22.;
                    let ring = (15.5..=19.).contains(&x.hypot(y));
                    let play = (-5.0..=9.).contains(&x) && y.abs() <= (9. - x) * 0.62;
                    samples += u16::from(ring || play);
                }
            }
            pixels.extend([ink, ink, ink, (samples * 255 / 16) as u8]);
        }
    }
    Image::new_owned(pixels, 44, 44)
}

fn focus(window: &WebviewWindow) -> tauri::Result<()> {
    window.unminimize()?;
    window.show()?;
    window.set_focus()
}

pub fn show_main(app: &AppHandle) {
    if let Some(mini) = app.get_webview_window("miniplayer")
        && let Err(error) = mini.close()
    {
        log::warn!("close miniplayer: {error}");
    }
    if let Some(window) = app.get_webview_window("main")
        && let Err(error) = focus(&window)
    {
        log::warn!("show main window: {error}");
    }
}

fn player_action(app: &AppHandle, command: &str, value: Option<Value>) {
    if let Err(error) = ytm::execute(app, command, value) {
        log::warn!("player command {command}: {error}");
    }
}

/// `lyra --next` and the other tray actions control the running app. A plain launch shows it.
pub fn second_launch(app: &AppHandle, args: &[String]) {
    match args.iter().skip(1).find_map(|arg| arg.strip_prefix("--")) {
        Some(action) => menu_action(app, action),
        None => show_main(app),
    }
}

fn menu_action(app: &AppHandle, id: &str) {
    let result = match id {
        "show" => {
            if app.get_webview_window("miniplayer").is_some() {
                show_main(app);
            } else if let Some(main) = app.get_webview_window("main") {
                if main.is_visible().unwrap_or(false) && !main.is_minimized().unwrap_or(false) {
                    if let Err(error) = main.hide() {
                        log::warn!("hide main window: {error}");
                    }
                } else {
                    show_main(app);
                }
            }
            Ok(())
        }
        "settings" | "miniplayer" => show_window(app, id),
        "quit" => {
            let state = app.state::<AppState>();
            if let Ok(mut quitting) = state.quitting.lock() {
                *quitting = true;
            }
            for label in ["main", "miniplayer"] {
                if let Some(window) = app.get_webview_window(label) {
                    save_bounds(&window);
                }
            }
            app.exit(0);
            Ok(())
        }
        "back" | "forward" | "reload" => app
            .get_webview_window("main")
            .map_or(Ok(()), |main| match id {
                "back" => main.eval("history.back()"),
                "forward" => main.eval("history.forward()"),
                _ => main.reload(),
            })
            .map_err(Into::into),
        "signIn" => ytm::sign_in(app),
        "playPause" | "previous" | "next" | "toggleLike" | "toggleDislike" => {
            player_action(app, id, None);
            Ok(())
        }
        _ => Ok(()),
    };
    if let Err(error) = result {
        log::warn!("menu action {id}: {error}");
    }
}

#[cfg(target_os = "macos")]
fn mac_menu(app: &AppHandle) -> tauri::Result<()> {
    use tauri::menu::SubmenuBuilder;

    let settings = MenuItem::with_id(app, "settings", "Settings…", true, Some("Cmd+,"))?;
    let sign_in = MenuItem::with_id(app, "signIn", "Sign In to YouTube Music", true, None::<&str>)?;
    let mini = MenuItem::with_id(app, "miniplayer", "Miniplayer", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit Lyra", true, Some("Cmd+Q"))?;
    let app_menu = SubmenuBuilder::new(app, "Lyra")
        .about(None)
        .separator()
        .items(&[&sign_in, &settings, &mini])
        .separator()
        .services()
        .separator()
        .hide()
        .hide_others()
        .show_all()
        .separator()
        .item(&quit)
        .build()?;
    let edit = SubmenuBuilder::new(app, "Edit").undo().redo().separator().cut().copy().paste().select_all().build()?;
    let back = MenuItem::with_id(app, "back", "Back", true, Some("Cmd+["))?;
    let forward = MenuItem::with_id(app, "forward", "Forward", true, Some("Cmd+]"))?;
    let reload = MenuItem::with_id(app, "reload", "Reload", true, Some("Cmd+R"))?;
    let view = SubmenuBuilder::new(app, "View").items(&[&back, &forward, &reload]).build()?;
    app.set_menu(Menu::with_items(app, &[&app_menu, &edit, &view])?)?;
    Ok(())
}

#[tauri::command]
pub async fn open_window(app: AppHandle, name: String) -> Result<(), String> {
    let handle = app.clone();
    let (tx, rx) = oneshot::channel();
    app.run_on_main_thread(move || {
        let _ = tx.send(show_window(&handle, &name).map_err(|error| {
            log::warn!("open desktop window: {error}");
            error.to_string()
        }));
    })
    .map_err(|error| error.to_string())?;
    rx.await.map_err(|error| error.to_string())?
}

fn show_window(app: &AppHandle, name: &str) -> anyhow::Result<()> {
    let (title, size, min) = match name {
        "settings" => ("Lyra Settings", (760., 620.), (380., 340.)),
        "miniplayer" => ("Lyra Miniplayer", (320., 440.), (270., 340.)),
        _ => anyhow::bail!("unknown desktop window"),
    };
    if let Some(window) = app.get_webview_window(name) {
        return Ok(focus(&window)?);
    }
    let config = app.state::<AppState>().config.get();
    let mini = name == "miniplayer";
    let window = WebviewWindowBuilder::new(app, name, WebviewUrl::App(format!("{name}.html").into()))
        .title(title)
        .inner_size(size.0, size.1)
        .min_inner_size(min.0, min.1)
        .resizable(true)
        .center()
        .visible(false)
        .devtools(config.developer.enable_dev_tools)
        .decorations(!mini)
        .always_on_top(mini)
        .maximizable(!mini)
        .minimizable(!mini)
        .build()?;
    if mini {
        restore_bounds(&window, config.state.miniplayer_window_bounds, min);
        track_bounds(&window);
    }
    focus(&window)?;
    if mini && let Some(main) = app.get_webview_window("main") {
        main.hide()?;
    }
    Ok(())
}

fn restore_bounds(window: &WebviewWindow, bounds: Option<Bounds>, min: (f64, f64)) {
    let Some(bounds) = bounds.filter(|b| [b.x, b.y, b.width, b.height].into_iter().all(f64::is_finite)) else { return };
    let result = (|| -> tauri::Result<()> {
        let monitors = window.available_monitors()?;
        let monitor = monitors.iter().find(|m| {
            let area = m.work_area();
            let pos = area.position.to_logical::<f64>(m.scale_factor());
            let size = area.size.to_logical::<f64>(m.scale_factor());
            bounds.x >= pos.x && bounds.x < pos.x + size.width - 48. && bounds.y >= pos.y && bounds.y < pos.y + size.height - 48.
        });
        let primary = window.primary_monitor()?;
        let screen = monitor.or(primary.as_ref());
        let (max_w, max_h) = screen.map_or((4096., 4096.), |m| {
            let size = m.work_area().size.to_logical::<f64>(m.scale_factor());
            (size.width.max(min.0), size.height.max(min.1))
        });
        window.set_size(LogicalSize::new(bounds.width.clamp(min.0, max_w), bounds.height.clamp(min.1, max_h)))?;
        if monitor.is_some() {
            window.set_position(LogicalPosition::new(bounds.x, bounds.y))?;
        } else {
            window.center()?;
        }
        Ok(())
    })();
    if let Err(error) = result {
        log::warn!("restore {} bounds: {error}", window.label());
    }
}

fn window_snapshot(window: &WebviewWindow) -> tauri::Result<Option<(Option<Bounds>, bool)>> {
    if window.is_minimized()? || window.is_fullscreen()? {
        return Ok(None);
    }
    if window.label() == "main" && window.is_maximized()? {
        return Ok(Some((None, true)));
    }
    let scale = window.scale_factor()?;
    let pos = window.outer_position()?.to_logical::<f64>(scale);
    let size = window.inner_size()?.to_logical::<f64>(scale);
    Ok(Some((Some(Bounds { x: pos.x, y: pos.y, width: size.width, height: size.height }), false)))
}

fn save_bounds(window: &WebviewWindow) {
    let result = (|| -> anyhow::Result<()> {
        if let Some((bounds, maximized)) = window_snapshot(window)? {
            window.state::<AppState>().config.update(|config| {
                if window.label() == "main" {
                    config.state.window_maximized = maximized;
                    if bounds.is_some() {
                        config.state.window_bounds = bounds;
                    }
                } else {
                    config.state.miniplayer_window_bounds = bounds;
                }
            })?;
        }
        Ok(())
    })();
    if let Err(error) = result {
        log::warn!("save {} bounds: {error}", window.label());
    }
}

fn track_bounds(window: &WebviewWindow) {
    let (tx, mut rx) = watch::channel(());
    let handle = window.clone();
    tauri::async_runtime::spawn(async move {
        while rx.changed().await.is_ok() {
            loop {
                match tokio::time::timeout(Duration::from_millis(300), rx.changed()).await {
                    Ok(Ok(())) => continue,
                    Ok(Err(_)) => return,
                    Err(_) => break,
                }
            }
            save_bounds(&handle);
        }
    });
    let window_handle = window.clone();
    window.on_window_event(move |event| match event {
        WindowEvent::Moved(_) | WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
            tx.send_replace(());
        }
        WindowEvent::CloseRequested { api, .. } => {
            let state = window_handle.state::<AppState>();
            save_bounds(&window_handle);
            if state.quitting.lock().is_ok_and(|quitting| *quitting) {
                return;
            }
            if window_handle.label() == "miniplayer" {
                if let Some(main) = window_handle.app_handle().get_webview_window("main")
                    && let Err(error) = focus(&main)
                {
                    log::warn!("restore main window: {error}");
                }
            } else {
                api.prevent_close();
                if cfg!(target_os = "macos") || state.config.get().general.hide_to_tray_on_close {
                    if let Err(error) = window_handle.hide() {
                        log::warn!("hide main window: {error}");
                    }
                } else {
                    menu_action(window_handle.app_handle(), "quit");
                }
            }
        }
        _ => (),
    });
}

fn accelerator(input: &str) -> Option<Shortcut> {
    let normalized = input
        .split('+')
        .map(|key| {
            match key.trim().to_ascii_lowercase().as_str() {
                "meta" | "win" => "Super",
                "return" => "Enter",
                "plus" => "Equal",
                "numsub" => "NumpadSubtract",
                "numdec" => "NumpadDecimal",
                "nummult" => "NumpadMultiply",
                "numdiv" => "NumpadDivide",
                "medianexttrack" => "MediaTrackNext",
                "mediaprevioustrack" => "MediaTrackPrevious",
                other => return other.to_owned(),
            }
            .to_owned()
        })
        .collect::<Vec<_>>()
        .join("+");
    if normalized.rsplit('+').next() == Some("Equal") && !normalized.split('+').any(|part| part == "shift") {
        format!("Shift+{normalized}").parse().ok()
    } else {
        normalized.parse().ok()
    }
}

fn register_shortcuts(app: &AppHandle, shortcuts: &Shortcuts) {
    let global = app.global_shortcut();
    if let Err(error) = global.unregister_all() {
        log::warn!("unregister shortcuts: {error}");
    }
    let mut failed = Vec::new();
    for (key, input, command) in [
        ("playPause", &shortcuts.play_pause, "playPause"),
        ("next", &shortcuts.next, "next"),
        ("previous", &shortcuts.previous, "previous"),
        ("thumbsUp", &shortcuts.thumbs_up, "toggleLike"),
        ("thumbsDown", &shortcuts.thumbs_down, "toggleDislike"),
        ("volumeUp", &shortcuts.volume_up, "volumeUp"),
        ("volumeDown", &shortcuts.volume_down, "volumeDown"),
        ("volumeMute", &shortcuts.volume_mute, "toggleMute"),
        ("toggleShuffle", &shortcuts.toggle_shuffle, "shuffle"),
        ("toggleRepeat", &shortcuts.toggle_repeat, "cycleRepeatMode"),
    ] {
        if input.is_empty() {
            continue;
        }
        let registered = accelerator(input).is_some_and(|shortcut| {
            if global.is_registered(shortcut) {
                return false;
            }
            global
                .on_shortcut(shortcut, move |app, _, event| {
                    if event.state() == ShortcutState::Pressed {
                        player_action(app, command, None);
                    }
                })
                .is_ok()
        });
        if !registered {
            log::warn!("could not register shortcut {key}");
            failed.push(key.to_owned());
        }
    }
    app.state::<AppState>().memory.send_if_modified(|memory| {
        if memory.shortcuts_failed == failed {
            return false;
        }
        memory.shortcuts_failed = failed;
        true
    });
}

fn parse_deep_link(input: &str) -> Option<Value> {
    let (scheme, body) = input.split_once("://")?;
    if !matches!(scheme, "lyra" | "ytmd") {
        return None;
    }
    let mut parts = body.strip_prefix("play/")?.split('/');
    let video = parts.next()?;
    let id_chars = |id: &str| id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'));
    if video.len() != 11 || !id_chars(video) {
        return None;
    }
    let mut endpoint = json!({ "videoId": video });
    if let Some(playlist) = parts.next() {
        if !(1..=128).contains(&playlist.len()) || !id_chars(playlist) || parts.next().is_some() {
            return None;
        }
        endpoint["playlistId"] = json!(playlist);
    }
    Some(json!({ "watchEndpoint": endpoint }))
}

fn dispatch_links(app: &AppHandle, urls: Vec<url::Url>) {
    let Some(value) = urls.iter().rev().find_map(|url| parse_deep_link(url.as_str())) else {
        return;
    };
    let app = app.clone();
    let mut memory = app.state::<AppState>().memory.subscribe();
    tauri::async_runtime::spawn(async move {
        match tokio::time::timeout(Duration::from_secs(20), memory.wait_for(|m| m.ytm_status == "ready")).await {
            Ok(Ok(_)) => {
                show_main(&app);
                player_action(&app, "navigate", Some(value));
            }
            _ => log::warn!("deep link timed out waiting for YouTube Music"),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_play_links_with_valid_ids() {
        assert_eq!(parse_deep_link("ytmd://play/abc-DEF_012"), Some(json!({"watchEndpoint": {"videoId": "abc-DEF_012"}})));
        assert_eq!(
            parse_deep_link("lyra://play/abc-DEF_012/RD_22"),
            Some(json!({"watchEndpoint": {"videoId": "abc-DEF_012", "playlistId": "RD_22"}}))
        );
        for invalid in [
            "https://play/abc-DEF_012",
            "lyra://pause/abc-DEF_012",
            "lyra://play/short",
            "lyra://play/abc-DEF_012/RD/a",
            "lyra://play/abc-DEF_012/",
            "lyra://play/abc-DEF_012?x",
            "lyra://play/abc-DEF_012#x",
            "lyra://play/abc-DEF_012/%41",
            "lyra://user@play/abc-DEF_012",
            "lyra://play:7/abc-DEF_012",
        ] {
            assert!(parse_deep_link(invalid).is_none(), "{invalid}");
        }
    }

    #[test]
    fn supports_electron_accelerators() {
        for (electron, native) in [
            ("CommandOrControl+K", "CmdOrCtrl+K"),
            ("MediaPlayPause", "MediaPlayPause"),
            ("MediaPreviousTrack", "MediaTrackPrevious"),
            ("Meta+NumSub", "Super+NumpadSubtract"),
            ("Ctrl+Plus", "Ctrl+Shift+Equal"),
        ] {
            assert_eq!(accelerator(electron), native.parse().ok(), "{electron}");
            assert!(accelerator(electron).is_some());
        }
        assert!(accelerator("Ctrl+NeverAKey").is_none());
    }

    #[test]
    fn progress_is_clamped_and_disabled_without_duration() {
        let mut player = PlayerState::default();
        assert_eq!(playback_progress(true, &player), None);
        player.video_details = Some(crate::player::VideoDetails { duration_seconds: 200, ..Default::default() });
        player.video_progress = 55.;
        assert_eq!(playback_progress(true, &player), Some((false, 28)));
        player.track_state = VideoState::Playing;
        player.video_progress = 300.;
        assert_eq!(playback_progress(true, &player), Some((true, 100)));
        assert_eq!(playback_progress(false, &player), None);
    }
}

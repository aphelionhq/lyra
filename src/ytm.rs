//! Native YouTube Music window and its remote player bridge.
use std::{
    collections::HashMap,
    io::Read,
    path::Path,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use serde_json::{Value, json};
use tauri::{
    AppHandle, Manager, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
    webview::{NewWindowResponse, PageLoadEvent, PermissionResponse},
};
use tauri_plugin_opener::OpenerExt;
use tokio::sync::{mpsc, oneshot, watch};

use crate::{
    config::Bounds,
    player,
    state::{AppState, Event, Playlist},
};

const HOME: &str = "https://music.youtube.com/";
const LOGIN: &str = "https://accounts.google.com/ServiceLogin?ltmpl=music&service=youtube&continue=https%3A%2F%2Fwww.youtube.com%2Fsignin%3Faction_handle_signin%3Dtrue%26app%3Ddesktop%26next%3Dhttps%253A%252F%252Fmusic.youtube.com%252F";
const MIN: (f64, f64) = (320.0, 240.0);
const HOOK: &str = include_str!("../inject/hook.js");
const ADBLOCK: &str = include_str!("../inject/adblock.js");
const REMOTE: &str = include_str!("../inject/remote.js");
const EXTRAS: &str = include_str!("../inject/extras.js");
const SIGN_IN: &str = include_str!("../inject/signin.js");
const GOOGLE_DOMAINS: &str = "\
google.com google.ad google.ae google.com.af google.com.ag google.al google.am google.co.ao google.com.ar google.as google.at \
google.com.au google.az google.ba google.com.bd google.be google.bf google.bg google.com.bh google.bi google.bj google.com.bn \
google.com.bo google.com.br google.bs google.bt google.co.bw google.by google.com.bz google.ca google.cd google.cf google.cg \
google.ch google.ci google.co.ck google.cl google.cm google.cn google.com.co google.co.cr google.com.cu google.cv \
google.com.cy google.cz google.de google.dj google.dk google.dm google.com.do google.dz google.com.ec google.ee google.com.eg \
google.es google.com.et google.fi google.com.fj google.fm google.fr google.ga google.ge google.gg google.com.gh google.com.gi \
google.gl google.gm google.gr google.com.gt google.gy google.com.hk google.hn google.hr google.ht google.hu google.co.id \
google.ie google.co.il google.im google.co.in google.iq google.is google.it google.je google.com.jm google.jo google.co.jp \
google.co.ke google.com.kh google.ki google.kg google.co.kr google.com.kw google.kz google.la google.com.lb google.li \
google.lk google.co.ls google.lt google.lu google.lv google.com.ly google.co.ma google.md google.me google.mg google.mk \
google.ml google.com.mm google.mn google.com.mt google.mu google.mv google.mw google.com.mx google.com.my google.co.mz \
google.com.na google.com.ng google.com.ni google.ne google.nl google.no google.com.np google.nr google.nu google.co.nz \
google.com.om google.com.pa google.com.pe google.com.pg google.com.ph google.com.pk google.pl google.pn google.com.pr \
google.ps google.pt google.com.py google.com.qa google.ro google.ru google.rw google.com.sa google.com.sb google.sc google.se \
google.com.sg google.sh google.si google.sk google.com.sl google.sn google.so google.sm google.sr google.st google.com.sv \
google.td google.tg google.co.th google.com.tj google.tl google.tm google.tn google.to google.com.tr google.tt google.com.tw \
google.co.tz google.com.ua google.co.ug google.co.uk google.com.uy google.co.uz google.com.vc google.co.ve google.co.vi \
google.com.vn google.vu google.ws google.rs google.co.za google.co.zm google.co.zw google.cat";

type PlaylistReply = std::result::Result<Vec<Playlist>, &'static str>;

#[derive(Default)]
pub struct Ytm {
    requests: Mutex<HashMap<String, oneshot::Sender<PlaylistReply>>>,
    pages: watch::Sender<Option<Url>>,
    refresh: watch::Sender<u64>,
}

fn https_host(url: &Url) -> Option<&str> {
    (url.scheme() == "https" && url.port().is_none() && url.username().is_empty() && url.password().is_none())
        .then(|| url.host_str())
        .flatten()
}

fn is_music(url: &Url) -> bool {
    https_host(url) == Some("music.youtube.com")
}
fn is_premium(url: &Url) -> bool {
    matches!(https_host(url), Some("www.youtube.com" | "youtube.com")) && matches!(url.path(), "/premium" | "/musicpremium")
}

fn allowed_navigation(url: &Url) -> bool {
    match https_host(url) {
        Some("music.youtube.com" | "consent.youtube.com" | "accounts.youtube.com") => true,
        Some("www.youtube.com" | "youtube.com") => is_premium(url) || matches!(url.path(), "/signin" | "/signin_prompt"),
        Some(host) => host.split_once('.').is_some_and(|(prefix, domain)| {
            matches!(prefix, "accounts" | "myaccount") && GOOGLE_DOMAINS.split_ascii_whitespace().any(|allowed| domain == allowed)
        }),
        None => false,
    }
}

/// Whether the main page left YouTube Music. Google adds its own pages to a sign-in, such as
/// a check of the recovery phone, and the sign-in is lost when one of them is interrupted.
fn left_app(signing_in: bool, url: &Url) -> bool {
    let google = || {
        https_host(url).is_some_and(|host| {
            GOOGLE_DOMAINS
                .split_ascii_whitespace()
                .chain(["youtube.com"])
                .any(|domain| host.strip_suffix(domain).is_some_and(|prefix| prefix.is_empty() || prefix.ends_with('.')))
        })
    };
    !allowed_navigation(url) && !(signing_in && google())
}

/// Pages and the iframes inside them, such as the captcha of the Google sign-in.
fn allowed_frame(url: &Url) -> bool {
    allowed_navigation(url) || allowed_external(url) || matches!(url.as_str(), "about:blank" | "about:srcdoc")
}

fn allowed_external(url: &Url) -> bool {
    https_host(url).is_some_and(|host| {
        ["google.com", "youtube.com", "googleusercontent.com", "ggpht.com"]
            .iter()
            .any(|domain| host == *domain || host.strip_suffix(domain).is_some_and(|prefix| prefix.ends_with('.')))
    })
}

fn open_external(app: &AppHandle, url: &Url) {
    if allowed_external(url) {
        log_result(app.opener().open_url(url.as_str(), None::<&str>), "open link in browser");
    }
}

fn sane_bounds(app: &AppHandle, b: Bounds) -> bool {
    b.x.is_finite()
        && b.y.is_finite()
        && (MIN.0..=8192.0).contains(&b.width)
        && (MIN.1..=8192.0).contains(&b.height)
        && app.available_monitors().is_ok_and(|monitors| {
            monitors.iter().any(|monitor| {
                let work = monitor.work_area();
                let scale = monitor.scale_factor();
                let x = f64::from(work.position.x) / scale;
                let y = f64::from(work.position.y) / scale;
                let width = f64::from(work.size.width) / scale;
                let height = f64::from(work.size.height) / scale;
                let overlap = (b.x + b.width).min(x + width) - b.x.max(x);
                overlap >= 96.0 && b.y >= y - 8.0 && b.y + 48.0 <= y + height
            })
        })
}

/// The page to open again. The last song wins, because the last page may be one browsed while it played.
fn last_page(config: &crate::config::Config) -> Option<Url> {
    let state = &config.state;
    if state.last_video_id.is_empty() {
        return Url::parse(&state.last_url).ok().filter(is_music);
    }
    let mut params = vec![("v", &state.last_video_id)];
    if !state.last_playlist_id.is_empty() {
        params.push(("list", &state.last_playlist_id));
    }
    Url::parse_with_params("https://music.youtube.com/watch", params).ok()
}

pub fn create_window(app: &AppHandle) -> Result<WebviewWindow> {
    let state = app.state::<AppState>();
    let config = state.config.get();
    let restored = config.playback.continue_where_you_left_off.then(|| last_page(&config)).flatten();
    let paused = restored.as_ref().is_some_and(|url| url.as_str() != HOME) && config.playback.continue_where_you_left_off_paused;
    let url = restored.unwrap_or(Url::parse(HOME)?);
    let pause_url = serde_json::to_string(&paused.then(|| url.as_str()))?;
    let block_ads = config.playback.block_ads;
    status(&state, "loading");
    let popup_app = app.clone();
    let premium_redirected = AtomicBool::new(false);
    let recovered_redirect = AtomicBool::new(false);
    let signing_in = AtomicBool::new(false);
    let mut builder = WebviewWindowBuilder::new(app, "main", WebviewUrl::External(url))
        .title("Lyra")
        .decorations(true)
        .inner_size(1280.0, 720.0)
        .min_inner_size(MIN.0, MIN.1)
        .maximized(config.state.window_maximized)
        .visible(!config.general.start_minimized)
        .devtools(config.developer.enable_dev_tools)
        .on_permission_request(|_, _| PermissionResponse::Deny)
        .on_download(|_, _| false)
        .initialization_script(SIGN_IN)
        .initialization_script(format!("{HOOK}\n{ADBLOCK}\n{REMOTE}\n{EXTRAS}\nstart({pause_url}, {block_ads});\n}})();"))
        // This also runs for iframes, and cannot tell them apart. Main frame pages outside
        // the allowlist are caught in on_page_load.
        .on_navigation(allowed_frame)
        .on_new_window(move |url, _| {
            open_external(&popup_app, &url);
            NewWindowResponse::Deny
        })
        .on_document_title_changed(|_, _| {})
        .on_page_load(move |window, page| {
            let state = window.state::<AppState>();
            let url = page.url();
            match page.event() {
                PageLoadEvent::Started if left_app(signing_in.load(Ordering::Relaxed), url) => {
                    status(&state, "error: blocked YouTube Music navigation");
                    // Without the query, which can hold sign-in tokens.
                    log::warn!(
                        "YouTube Music: left the allowed pages at {:?}{:?}, going back",
                        url.host_str().unwrap_or_default(),
                        url.path()
                    );
                    open_external(window.app_handle(), url);
                    if !recovered_redirect.swap(true, Ordering::Relaxed)
                        && let Ok(home) = Url::parse(HOME)
                    {
                        log_result(window.navigate(home), "return to YouTube Music");
                    }
                }
                PageLoadEvent::Started => {
                    if https_host(url).is_some_and(|host| host.starts_with("accounts.")) {
                        signing_in.store(true, Ordering::Relaxed);
                    }
                    status(&state, "loading");
                }
                PageLoadEvent::Finished if is_music(url) => {
                    signing_in.store(false, Ordering::Relaxed);
                    premium_redirected.store(false, Ordering::Relaxed);
                    recovered_redirect.store(false, Ordering::Relaxed);
                    #[cfg(target_os = "macos")]
                    log_result(window.with_webview(|webview| free_old_pages(webview.inner())), "free old pages");
                    queue_url(&state, url.clone());
                    state.ytm.refresh.send_modify(|counter| *counter = counter.wrapping_add(1));
                }
                PageLoadEvent::Finished if allowed_navigation(url) => {
                    if is_premium(url) && !premium_redirected.swap(true, Ordering::Relaxed) {
                        if let Ok(login) = Url::parse(LOGIN) {
                            log_result(window.navigate(login), "open YouTube sign-in");
                        }
                    } else {
                        status(&state, "ready");
                    }
                }
                PageLoadEvent::Finished => {}
            }
        });
    #[cfg(target_os = "macos")]
    {
        builder = builder.user_agent(
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15",
        );
    }
    if let Some(bounds) = config.state.window_bounds.filter(|&bounds| sane_bounds(app, bounds)) {
        builder = builder.inner_size(bounds.width, bounds.height).position(bounds.x, bounds.y);
    }
    let window = builder.build()?;
    if config.general.start_minimized {
        window.show()?;
        window.minimize()?;
    }
    log_result(window.set_zoom(zoom(config.appearance.zoom)), "set initial zoom");
    tauri::async_runtime::spawn(follow_config(window.clone()));
    tauri::async_runtime::spawn(save_urls(app.clone()));
    Ok(window)
}

/// WebKit keeps the processes of earlier pages, such as the sign-in, for a fast way back.
/// Each holds hundreds of MB and YouTube Music moves between its own pages without them.
#[cfg(target_os = "macos")]
fn free_old_pages(webview: *mut std::ffi::c_void) {
    use objc2::{msg_send, rc::Retained, runtime::AnyObject, sel};
    // SAFETY: Tauri runs this on the main thread with its live WKWebView. Both methods are
    // private and take no arguments, so they are called only when this macOS has them.
    unsafe {
        let Some(webview) = webview.cast::<AnyObject>().as_ref() else { return };
        let configuration: Retained<AnyObject> = msg_send![webview, configuration];
        let pool: Retained<AnyObject> = msg_send![&configuration, processPool];
        if msg_send![webview, respondsToSelector: sel!(_clearBackForwardCache)] {
            let _: () = msg_send![webview, _clearBackForwardCache];
        }
        if msg_send![&pool, respondsToSelector: sel!(_clearWebProcessCache)] {
            let _: () = msg_send![&pool, _clearWebProcessCache];
        }
    }
}

fn zoom(percent: u16) -> f64 {
    f64::from(percent.clamp(30, 300)) / 100.0
}
fn log_result<T, E>(result: std::result::Result<T, E>, action: &str) {
    if result.is_err() {
        log::warn!("YouTube Music: could not {action}");
    }
}
fn status(state: &AppState, value: &str) {
    state.memory.send_if_modified(|memory| replace(&mut memory.ytm_status, value.to_owned()));
}
fn replace<T: PartialEq>(current: &mut T, next: T) -> bool {
    if *current == next {
        return false;
    }
    *current = next;
    true
}
fn queue_url(state: &AppState, url: Url) {
    if url.as_str().len() <= 8192 {
        state.ytm.pages.send_if_modified(|page| replace(page, Some(url)));
    }
}

async fn save_urls(app: AppHandle) {
    let state = app.state::<AppState>();
    let mut pages = state.ytm.pages.subscribe();
    loop {
        let url = pages.borrow_and_update().clone();
        if let Some(url) = url {
            tokio::select! {
                next = pages.changed() => { if next.is_err() { break; } continue; },
                _ = tokio::time::sleep(Duration::from_millis(500)) => {
                    log_result(state.config.update(|cfg| cfg.state.last_url = url.into()), "save last URL");
                }
            }
        }
        if pages.changed().await.is_err() {
            break;
        }
    }
}

fn watch_css(path: &Path, changes: mpsc::Sender<()>) -> notify::Result<RecommendedWatcher> {
    let parent = path.parent().filter(|path| !path.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let file = path.file_name().map(ToOwned::to_owned);
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| match event {
        Ok(event)
            if !event.kind.is_access() && (event.paths.is_empty() || event.paths.iter().any(|p| p.file_name() == file.as_deref())) =>
        {
            let _ = changes.try_send(());
        }
        Err(_) => log::warn!("YouTube Music: custom CSS watcher failed"),
        _ => {}
    })?;
    watcher.watch(parent, RecursiveMode::NonRecursive)?;
    Ok(watcher)
}

fn read_css(path: &Path) -> std::io::Result<String> {
    const MAX: u64 = 1024 * 1024;
    if !path.metadata()?.is_file() {
        return Err(std::io::Error::other("custom CSS is not a regular file"));
    }
    let mut css = String::new();
    std::fs::File::open(path)?.take(MAX + 1).read_to_string(&mut css)?;
    if css.len() as u64 > MAX {
        return Err(std::io::Error::other("custom CSS exceeds one MiB"));
    }
    Ok(css)
}

async fn follow_config(window: WebviewWindow) {
    let state = window.state::<AppState>();
    let (mut config, mut refresh) = (state.config.subscribe(), state.ytm.refresh.subscribe());
    let (changes, mut changed) = mpsc::channel(1);
    let mut path = None;
    let mut watcher = None;
    let mut css = None;
    let mut previous: Option<(u16, bool, bool, bool)> = None;
    let mut reload = false;
    let mut force = true;
    loop {
        let config_value = config.borrow_and_update().clone();
        let appearance = config_value.appearance;
        let next_path = appearance.custom_css_enabled.then_some(appearance.custom_css_path).flatten();
        if path != next_path {
            drop(watcher.take());
            path = next_path;
            if let Some(path) = &path {
                match watch_css(path, changes.clone()) {
                    Ok(new) => watcher = Some(new),
                    Err(_) => log::warn!("YouTube Music: could not watch custom CSS"),
                }
            }
            reload = true;
        }
        if reload {
            css = match path.as_deref().map(read_css) {
                Some(Ok(css)) => Some(css),
                Some(Err(error)) if error.kind() != std::io::ErrorKind::NotFound => {
                    log::warn!("YouTube Music: could not read custom CSS");
                    None
                }
                _ => None,
            };
        }
        let next =
            (appearance.zoom, appearance.always_show_volume_slider, config_value.playback.ratio_volume, config_value.playback.block_ads);
        if force || previous.is_none_or(|(percent, ..)| percent != next.0) {
            log_result(window.set_zoom(zoom(next.0)), "apply zoom");
        }
        if force || reload || previous != Some(next) {
            let options = json!({"volumeSlider":next.1,"ratio":next.2,"blockAds":next.3,"css":css});
            log_result(eval(&window, "configure", &options), "apply player appearance");
        }
        previous = Some(next);
        reload = false;
        force = false;
        tokio::select! {
            result = config.changed() => if result.is_err() { break; },
            result = refresh.changed() => { if result.is_err() { break; } force = true; },
            Some(()) = changed.recv() => {
                tokio::time::sleep(Duration::from_millis(100)).await;
                while changed.try_recv().is_ok() {}
                reload = true;
            }
        }
    }
}

fn eval(window: &WebviewWindow, method: &str, arguments: &Value) -> Result<()> {
    window.eval(format!(
        "if (window === window.top && location.origin === 'https://music.youtube.com') globalThis.__lyra?.{method}({});",
        serde_json::to_string(arguments)?
    ))?;
    Ok(())
}

fn index(value: &Value) -> Option<u32> {
    value.as_u64().and_then(|n| n.try_into().ok())
}

fn target(value: &Value) -> Result<Value> {
    ensure!(value.is_object(), "expected a watch target");
    let mut output = serde_json::Map::new();
    for name in ["videoId", "playlistId"] {
        if !value[name].is_null() && value[name] != "" {
            let id = player::id(&value[name]).context("invalid video or playlist ID")?;
            output.insert(name.into(), json!(id));
        }
    }
    ensure!(!output.is_empty(), "video or playlist ID required");
    if !value["index"].is_null() {
        output.insert("index".into(), json!(index(&value["index"]).context("invalid queue index")?));
    }
    Ok(Value::Object(output))
}

fn command_args(command: &str, value: Value) -> Result<Value> {
    let (command, value) = match command {
        "playPause" | "play" | "pause" | "next" | "previous" | "toggleLike" | "toggleDislike" | "volumeUp" | "volumeDown" | "mute"
        | "unmute" | "toggleMute" | "cycleRepeatMode" | "shuffle" => (command, Value::Null),
        "setVolume" => (command, json!(value.as_f64().context("invalid volume")?.clamp(0.0, 100.0).trunc() as u8)),
        "seekTo" => (command, json!(value.as_f64().filter(|time| *time >= 0.0).context("invalid playback position")?)),
        "playQueueIndex" | "queueRemove" => (command, json!(index(&value).context("invalid queue index")?)),
        "queueMove" => (
            command,
            json!({"fromIndex": index(&value["fromIndex"]).context("invalid source index")?, "toIndex": index(&value["toIndex"]).context("invalid destination index")?}),
        ),
        "repeatMode" => (
            command,
            json!(match (value.as_str(), value.as_i64()) {
                (Some("NONE"), _) | (_, Some(0)) => "NONE",
                (Some("ALL"), _) | (_, Some(1)) => "ALL",
                (Some("ONE"), _) | (_, Some(2)) => "ONE",
                _ => bail!("invalid repeat mode"),
            }),
        ),
        "queueAdd" => {
            let value = target(&value)?;
            ensure!(
                value["videoId"].is_null() != value["playlistId"].is_null() && !value["index"].is_null(),
                "expected a single queue target and an index"
            );
            (command, value)
        }
        "changeVideo" => ("navigate", json!({"watchEndpoint": target(&value)?})),
        "navigate" => {
            let endpoint = if let Some(watch) = value.get("watchEndpoint") {
                json!({"watchEndpoint": target(watch)?})
            } else if let Some(browse) = value.get("browseEndpoint") {
                json!({"browseEndpoint":{"browseId": player::id(&browse["browseId"]).context("invalid browse ID")?}})
            } else {
                bail!("unsupported navigation endpoint");
            };
            (command, endpoint)
        }
        _ => bail!("unknown player command"),
    };
    Ok(json!([command, value]))
}

/// Run one remote-control command in the page (names as in ytmdesktop's remote.ts).
pub fn execute(app: &AppHandle, command: &str, value: Option<Value>) -> Result<()> {
    let args = command_args(command, value.unwrap_or(Value::Null))?;
    let window = app.get_webview_window("main").context("YouTube Music window unavailable")?;
    ensure!(is_music(&window.url()?), "YouTube Music is not loaded");
    eval(&window, "execute", &args)
}

/// Open the Google sign-in, which returns to YouTube Music.
pub fn sign_in(app: &AppHandle) -> Result<()> {
    Ok(app.get_webview_window("main").context("YouTube Music window unavailable")?.navigate(Url::parse(LOGIN)?)?)
}

struct PendingPlaylist<'a> {
    ytm: &'a Ytm,
    id: String,
}
impl Drop for PendingPlaylist<'_> {
    fn drop(&mut self) {
        if let Ok(mut requests) = self.ytm.requests.lock() {
            requests.remove(&self.id);
        }
    }
}

pub async fn playlists(app: &AppHandle) -> Result<Vec<Playlist>> {
    let window = app.get_webview_window("main").context("YouTube Music window unavailable")?;
    ensure!(is_music(&window.url()?), "YouTube Music is not loaded");
    let state = app.state::<AppState>();
    let id = format!("{:032x}", rand::random::<u128>());
    let (send, receive) = oneshot::channel();
    {
        let mut requests = state.ytm.requests.lock().map_err(|_| anyhow::anyhow!("playlist request unavailable"))?;
        ensure!(requests.len() < 32 && !requests.contains_key(&id), "too many playlist requests");
        requests.insert(id.clone(), send);
    }
    let pending = PendingPlaylist { ytm: &state.ytm, id };
    eval(&window, "playlists", &json!(pending.id))?;
    tokio::time::timeout(Duration::from_secs(5), receive)
        .await
        .context("YouTube Music playlist request timed out")??
        .map_err(anyhow::Error::msg)
}

fn parse_playlist(value: &Value) -> Option<Playlist> {
    Some(Playlist { id: player::id(&value["id"])?.into(), title: player::text(&value["title"], 4096)?.into() })
}

fn apply_event(webview: &WebviewWindow, name: &str, args: Value) -> Result<()> {
    ensure!(webview.label() == "main", "unexpected player event sender");
    let url = webview.url()?;
    ensure!(is_music(&url), "unexpected player event origin");
    let array = args.as_array().filter(|array| array.len() <= 5).context("invalid player arguments")?;
    let count = |n| -> Result<()> {
        ensure!(array.len() == n, "invalid player arguments");
        Ok(())
    };
    let state = webview.state::<AppState>();
    match name {
        "document" | "ready" | "navigation" => {
            count(1)?;
            let page_url = player::text(&args[0], 8192).and_then(|s| Url::parse(s).ok()).filter(is_music).context("invalid page URL")?;
            if page_url != url {
                return Ok(());
            }
            queue_url(&state, url);
            if name != "navigation" {
                if name == "ready" {
                    status(&state, "ready");
                }
                state.ytm.refresh.send_modify(|counter| *counter = counter.wrapping_add(1));
            }
        }
        "error" => {
            match array.first().and_then(Value::as_str) {
                Some("hook") => {
                    log::warn!("YouTube Music: player hook not ready");
                    status(&state, "error: YouTube Music player hook not ready");
                }
                Some("script") => {
                    // Text from the page: shortened, and escaped so that it cannot forge log lines.
                    let detail: String = args.get(1).and_then(Value::as_str).unwrap_or_default().chars().take(300).collect();
                    log::warn!("YouTube Music: injected player operation failed: {detail:?}");
                }
                _ => bail!("invalid player error"),
            }
        }
        "updateVideoProgress" => {
            count(1)?;
            let value = args[0].as_f64().filter(|value| (0.0..=f64::from(u32::MAX)).contains(value)).context("invalid progress")?;
            state.player.send_if_modified(|p| replace(&mut p.video_progress, value));
        }
        "updateVideoState" => {
            count(1)?;
            let value = player::video_state(&args[0]).context("invalid player state")?;
            state.player.send_if_modified(|p| replace(&mut p.track_state, value));
        }
        "updateVideoDetails" => {
            count(5)?;
            ensure!(args[2].is_null() || args[2].is_object(), "invalid album");
            ensure!(args[3].is_null() || player::text(&args[3], 32).is_some(), "invalid like status");
            let details = player::video_details(&args[0], &args[2], &args[3]).context("invalid video details")?;
            let playlist = player::id(&args[1]).map(str::to_owned);
            ensure!(args[1].is_null() || playlist.is_some(), "invalid playlist ID");
            let full = args[4].as_bool().context("invalid metadata flag")?;
            let id = details.id.clone();
            let mut title = None;
            state.player.send_if_modified(|p| {
                let old_title = p.video_details.as_ref().filter(|_| p.has_full_metadata).map(|v| (&v.title, &v.author));
                let new_title = full.then_some((&details.title, &details.author));
                if old_title != new_title {
                    title = Some(new_title.map_or_else(|| "Lyra".into(), |(title, author)| format!("{title} - {author} | Lyra")));
                }
                replace(&mut p.video_details, Some(details))
                    | replace(&mut p.playlist_id, playlist.clone())
                    | replace(&mut p.has_full_metadata, full)
            });
            if let Some(title) = title {
                log_result(webview.set_title(&title), "set title");
            }
            if state.config.get().state.last_video_id != id {
                log_result(
                    state.config.update(|cfg| {
                        cfg.state.last_video_id = id;
                        cfg.state.last_playlist_id = playlist.unwrap_or_default();
                    }),
                    "save last track",
                );
            }
        }
        "updateFromStore" => {
            count(5)?;
            ensure!(args[0].is_null() || args[0].is_object(), "invalid player queue");
            ensure!(args[1].is_null() || player::text(&args[1], 32).is_some(), "invalid like status");
            let volume = if args[2].is_null() {
                None
            } else {
                Some(args[2].as_f64().filter(|n| (0.0..=100.0).contains(n)).context("invalid player volume")?.round() as u8)
            };
            let flag = |index: usize| {
                args.get(index)
                    .filter(|value| !value.is_null())
                    .map(|value| value.as_bool().context("invalid player flag"))
                    .transpose()
                    .map(|value| value.unwrap_or(false))
            };
            let (muted, ad) = (flag(3)?, flag(4)?);
            let queue = player::queue(&args[0]);
            state.player.send_if_modified(|p| player::apply_store(p, queue, &args[1], volume, muted, ad));
        }
        "playerSignal" => {
            count(1)?;
            ensure!(args[0].as_str() == Some("NEW_PLAYBACK"), "invalid player signal");
            let _ = state.events.send(Event::NewPlayback);
        }
        "playlistCreated" => {
            count(1)?;
            let _ = state.events.send(Event::PlaylistCreated(parse_playlist(&args[0]).context("invalid playlist")?));
        }
        "playlistDeleted" => {
            count(1)?;
            let id = player::id(&args[0]).context("invalid playlist ID")?;
            let _ = state.events.send(Event::PlaylistDeleted(id.into()));
        }
        "playlists" => {
            count(2)?;
            let id = player::id(&args[0]).filter(|id| id.len() == 32).context("invalid request ID")?;
            let response = if args[1].is_null() {
                Err("YouTube Music could not list playlists")
            } else {
                let values = args[1].as_array().filter(|values| values.len() <= 2048).context("invalid playlists response")?;
                Ok(values.iter().filter_map(parse_playlist).collect())
            };
            let mut requests = state.ytm.requests.lock().map_err(|_| anyhow::anyhow!("playlist request unavailable"))?;
            if let Some(reply) = requests.remove(id) {
                let _ = reply.send(response);
            }
        }
        _ => bail!("unknown player event"),
    }
    Ok(())
}

#[tauri::command]
pub fn ytm_event(webview: WebviewWindow, name: String, args: Value) -> std::result::Result<(), String> {
    apply_event(&webview, &name, args).map_err(|_| "rejected player event".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restores_the_last_song_over_the_last_page() {
        let mut config = crate::config::Config::default();
        config.state.last_url = HOME.into();
        assert_eq!(last_page(&config).unwrap().as_str(), HOME);
        config.state.last_video_id = "dCfYh10G1BA".into();
        assert_eq!(last_page(&config).unwrap().as_str(), "https://music.youtube.com/watch?v=dCfYh10G1BA");
        config.state.last_playlist_id = "RDAMVMdQw4w9WgXcQ".into();
        assert_eq!(last_page(&config).unwrap().as_str(), "https://music.youtube.com/watch?v=dCfYh10G1BA&list=RDAMVMdQw4w9WgXcQ");
        config.state = Default::default();
        config.state.last_url = "https://evil.test/".into();
        assert_eq!(last_page(&config), None);
    }

    #[test]
    fn a_sign_in_may_pass_through_other_google_pages() {
        for url in ["https://gds.google.com/web/recoveryoptions", "https://www.google.co.id/accounts/SetSID", "https://www.youtube.com/"] {
            let url = Url::parse(url).unwrap();
            assert!(!left_app(true, &url), "{url}");
            assert!(left_app(false, &url), "{url}");
        }
        for url in ["https://evil.test/", "https://google.com.evil.test/", "https://notgoogle.com/", "http://www.google.com/"] {
            assert!(left_app(true, &Url::parse(url).unwrap()), "{url}");
        }
    }

    #[test]
    fn navigation_has_exact_hosts_and_paths() {
        for allowed in [
            HOME,
            "https://accounts.youtube.com/",
            "https://consent.youtube.com/",
            "https://accounts.google.co.uk/",
            "https://myaccount.google.cat/",
            "https://youtube.com/premium",
            "https://www.youtube.com/signin_prompt",
        ] {
            assert!(allowed_navigation(&Url::parse(allowed).expect("test URL")), "{allowed}");
        }
        for denied in [
            "https://notaccounts.google.com/",
            "https://music.youtube.com.evil.test/",
            "https://youtube.com/premium/",
            "https://www.youtube.com/watch?v=test",
            "https://music.youtube.com:8443/",
            "http://music.youtube.com/",
            "https://username@music.youtube.com/",
        ] {
            assert!(!allowed_navigation(&Url::parse(denied).expect("test URL")), "{denied}");
        }
        for frame in ["https://www.google.com/recaptcha/api2/anchor", "about:blank", "about:srcdoc", HOME] {
            assert!(allowed_frame(&Url::parse(frame).expect("test URL")), "{frame}");
        }
        for frame in ["https://googleads.g.doubleclick.net/pagead", "data:text/html,x", "http://www.google.com/"] {
            assert!(!allowed_frame(&Url::parse(frame).expect("test URL")), "{frame}");
        }
        assert!(allowed_external(&Url::parse("https://a.b.ggpht.com/image").expect("test URL")));
        assert!(!allowed_external(&Url::parse("https://evilyoutube.com/").expect("test URL")));
        assert!(!allowed_external(&Url::parse("https://accounts.google.co.uk/").expect("test URL")));
    }

    #[test]
    fn command_args_validate_and_normalize() {
        assert_eq!(command_args("setVolume", json!(115)).expect("volume"), json!(["setVolume", 100]));
        assert_eq!(command_args("setVolume", json!(-2)).expect("volume"), json!(["setVolume", 0]));
        assert_eq!(
            command_args("changeVideo", json!({"videoId":"a-b_C", "playlistId": "RD1"})).expect("target"),
            json!(["navigate",{"watchEndpoint":{"videoId":"a-b_C","playlistId":"RD1"}}])
        );
        // The companion schema turns null into "", as ytmdesktop does.
        assert_eq!(
            command_args("changeVideo", json!({"videoId":"a-b_C","playlistId":""})).unwrap(),
            json!(["navigate",{"watchEndpoint":{"videoId":"a-b_C"}}])
        );
        assert!(command_args("changeVideo", json!({"videoId":"","playlistId":""})).is_err());
        for (command, args) in [
            ("changeVideo", json!({})),
            ("navigate", json!({"urlEndpoint":{"url":"https://evil.test/"}})),
            ("navigate", json!({"watchEndpoint":{"videoId":"\"; alert(1)"}})),
            ("queueMove", json!({"fromIndex":-1,"toIndex":0})),
            ("repeatMode", json!("NEW")),
            ("toString", Value::Null),
        ] {
            assert!(command_args(command, args).is_err(), "{command}");
        }
    }

    #[test]
    fn css_can_disappear_and_be_replaced() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let path = dir.path().join("custom.css");
        assert!(read_css(&path).is_err());
        std::fs::write(&path, "body { color: red; }").expect("write stylesheet");
        assert_eq!(read_css(&path).expect("read stylesheet"), "body { color: red; }");
        std::fs::write(&path, vec![b' '; 1024 * 1024 + 1]).expect("write oversized stylesheet");
        assert!(read_css(&path).is_err());
    }

    #[tokio::test]
    async fn css_watcher_sees_atomic_replacement() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let path = dir.path().join("custom.css");
        std::fs::write(&path, "body { color: red; }").expect("write stylesheet");
        let (tx, mut rx) = mpsc::channel(1);
        let _watcher = watch_css(&path, tx).expect("watch stylesheet directory");
        let replacement = tempfile::NamedTempFile::new_in(dir.path()).expect("replacement file");
        std::fs::write(replacement.path(), "body { color: blue; }").expect("write replacement");
        replacement.persist(&path).expect("replace stylesheet");
        assert_eq!(tokio::time::timeout(Duration::from_secs(5), rx.recv()).await.expect("file notification"), Some(()));
        assert_eq!(read_css(&path).expect("read replacement"), "body { color: blue; }");
    }
}

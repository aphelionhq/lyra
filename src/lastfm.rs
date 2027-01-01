//! Last.fm scrobbling. The session key lives in the OS keychain.
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use md5::{Digest, Md5};
use serde_json::Value;
use tauri::{AppHandle, Manager};
use tauri_plugin_opener::OpenerExt;
use tokio::{
    sync::{Mutex, watch},
    task::spawn_blocking,
    time::{Instant, sleep, timeout},
};

use crate::{
    config::Config,
    player::{PlayerState, VideoDetails, VideoState},
    state::{AppState, Event, Memory},
};

const ENDPOINT: &str = "https://ws.audioscrobbler.com/2.0/";
const AUTH_LIMIT: Duration = Duration::from_secs(180);
const UNAVAILABLE: &str = "Last.fm API credentials are not configured";
const NO_KEYCHAIN: &str = "A native keychain is not enabled in this build";
const DISABLED: &str = "Last.fm was disabled";

type Params = BTreeMap<&'static str, String>;

fn credentials() -> Option<(String, String)> {
    fn get(name: &str, built: Option<&str>) -> Option<String> {
        std::env::var(name)
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| built.filter(|s| !s.trim().is_empty()).map(str::to_owned))
            .map(|s| s.trim().to_owned())
    }
    Some((
        get("LYRA_LASTFM_API_KEY", option_env!("LYRA_LASTFM_API_KEY"))?,
        get("LYRA_LASTFM_API_SECRET", option_env!("LYRA_LASTFM_API_SECRET"))?,
    ))
}

/// True when this build or environment has Last.fm API credentials.
pub fn available() -> bool {
    credentials().is_some()
}

fn signature(params: &Params, secret: &str) -> String {
    let mut hash = Md5::new();
    for (key, value) in params {
        hash.update(key);
        hash.update(value);
    }
    hash.update(secret);
    format!("{:x}", hash.finalize())
}

#[derive(Debug)]
enum ApiError {
    Code(u64),
    Failed(&'static str),
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Code(code) => write!(f, "Last.fm API error {code}"),
            Self::Failed(message) => f.write_str(message),
        }
    }
}

struct Client {
    http: reqwest::Client,
    key: String,
    secret: String,
    suspended: Arc<AtomicBool>,
}

impl Client {
    fn new(app: &AppHandle, suspended: Arc<AtomicBool>) -> Result<Self, String> {
        let (key, secret) = credentials().ok_or(UNAVAILABLE)?;
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(format!("Lyra/{} (https://github.com/aphelionhq/ytm-desktop)", app.package_info().version))
            .build()
            .map_err(|_| "Could not initialize the Last.fm HTTP client")?;
        Ok(Self { http, key, secret, suspended })
    }

    async fn call(&self, method: &str, mut params: Params, session: Option<&str>) -> Result<Value, ApiError> {
        params.insert("method", method.into());
        params.insert("api_key", self.key.clone());
        if let Some(session) = session {
            params.insert("sk", session.into());
        }
        params.insert("api_sig", signature(&params, &self.secret));
        params.insert("format", "json".into());
        let mut last_error = ApiError::Failed("Last.fm request failed");
        for attempt in 0..5 {
            if self.suspended.load(Ordering::Relaxed) {
                return Err(ApiError::Code(26));
            }
            let response = self.http.post(ENDPOINT).form(&params).send().await.map_err(|_| ApiError::Failed("Last.fm request failed"))?;
            let status = response.status();
            let retry_after =
                response.headers().get(reqwest::header::RETRY_AFTER).and_then(|h| h.to_str().ok()).and_then(|s| s.parse::<u64>().ok());
            let body = response.json::<Value>().await;
            let code = body.as_ref().ok().and_then(|v| v["error"].as_u64()).filter(|code| *code != 0);
            if code == Some(26) {
                self.suspended.store(true, Ordering::Relaxed);
            }
            if let Some(code @ (9 | 14 | 26)) = code {
                return Err(ApiError::Code(code));
            }
            if status.as_u16() == 429 || status.is_server_error() || matches!(code, Some(8 | 11 | 16 | 29)) {
                last_error = code.map_or(ApiError::Failed("Last.fm service is temporarily unavailable"), ApiError::Code);
                if attempt < 4 {
                    let fallback = (1000 << attempt) + rand::random_range(0..200);
                    sleep(Duration::from_millis(retry_after.map_or(fallback, |s| s.min(60) * 1000))).await;
                }
                continue;
            }
            if let Some(code) = code {
                return Err(ApiError::Code(code));
            }
            if !status.is_success() {
                return Err(ApiError::Failed("Last.fm returned an HTTP error"));
            }
            return body.map_err(|_| ApiError::Failed("Last.fm returned invalid JSON"));
        }
        Err(last_error)
    }
}

struct Control {
    revision: watch::Sender<u64>,
    operations: Arc<Mutex<()>>,
    suspended: Arc<AtomicBool>,
    signing_out: Arc<AtomicBool>,
    session_rejected: Arc<AtomicBool>,
}

fn status(memory: &watch::Sender<Memory>, signed_in: bool, message: Option<&str>) {
    memory.send_if_modified(|m| {
        if m.last_fm_signed_in == signed_in && m.last_fm_status.as_deref() == message {
            return false;
        }
        m.last_fm_signed_in = signed_in;
        m.last_fm_status = message.map(str::to_owned);
        true
    });
}

fn keychain_available() -> bool {
    use keyring::credential::CredentialPersistence::UntilDelete;
    matches!(keyring::default::default_credential_builder().persistence(), UntilDelete)
}

async fn keychain<T: Send + 'static>(operation: impl FnOnce(keyring::Entry) -> keyring::Result<T> + Send + 'static) -> Result<T, String> {
    if !keychain_available() {
        return Err(NO_KEYCHAIN.into());
    }
    spawn_blocking(move || operation(keyring::Entry::new("dev.aphelion.lyra", "lastfm")?))
        .await
        .map_err(|_| "Last.fm keychain task failed".to_owned())?
        .map_err(|_| "Could not access the Last.fm keychain entry".to_owned())
}

async fn read_session() -> Result<Option<String>, String> {
    keychain(|entry| match entry.get_password() {
        Ok(key) => Ok(Some(key)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(error) => Err(error),
    })
    .await
}

async fn delete_session() -> Result<(), String> {
    keychain(|entry| match entry.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(error) => Err(error),
    })
    .await
}

async fn disabled(config: &mut watch::Receiver<Config>) {
    while config.borrow_and_update().integrations.last_fm_enabled {
        if config.changed().await.is_err() {
            return;
        }
    }
}

async fn authorize(app: &AppHandle, client: &Client) -> Result<String, String> {
    let response = client.call("auth.getToken", Params::new(), None).await.map_err(|e| e.to_string())?;
    let token = response["token"].as_str().filter(|s| !s.is_empty()).ok_or("Last.fm did not return an authorization token")?;
    let mut url = url::Url::parse("https://www.last.fm/api/auth/").map_err(|_| "Invalid Last.fm authorization URL")?;
    url.query_pairs_mut().append_pair("api_key", &client.key).append_pair("token", token);
    app.opener().open_url(url.as_str(), None::<&str>).map_err(|_| "Could not open the Last.fm authorization page")?;
    loop {
        sleep(Duration::from_secs(3)).await;
        match client.call("auth.getSession", Params::from([("token", token.to_owned())]), None).await {
            Ok(data) => {
                return data["session"]["key"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .ok_or_else(|| "Last.fm did not return a session key".into());
            }
            Err(ApiError::Code(14)) => {}
            Err(error) => return Err(error.to_string()),
        }
    }
}

#[tauri::command]
pub async fn lastfm_authenticate(app: AppHandle) -> Result<(), String> {
    let state = app.state::<AppState>();
    let control = app.state::<Control>();
    let mut config = state.config.subscribe();
    let mut revision = control.revision.subscribe();
    let _guard = control.operations.try_lock().map_err(|_| "A Last.fm account operation is already in progress")?;
    if control.signing_out.load(Ordering::Acquire) {
        return Err("Last.fm sign-out is already in progress".into());
    }
    if !config.borrow().integrations.last_fm_enabled {
        return Err(DISABLED.into());
    }
    if state.memory.borrow().last_fm_signed_in {
        return Ok(());
    }
    let result: Result<(), String> = async {
        if !keychain_available() {
            return Err(NO_KEYCHAIN.into());
        }
        let client = Client::new(&app, control.suspended.clone())?;
        status(&state.memory, false, Some("Approve Lyra in your browser to sign in"));
        let key = tokio::select! {
            biased;
            _ = disabled(&mut config) => return Err(DISABLED.into()),
            _ = revision.changed() => return Err("Last.fm sign-in was canceled".into()),
            result = timeout(AUTH_LIMIT, authorize(&app, &client)) => result.map_err(|_| "Last.fm authorization timed out")??,
        };
        keychain(move |entry| entry.set_password(&key)).await?;
        if revision.has_changed().unwrap_or(true) {
            return Err("Last.fm sign-in was canceled".into());
        }
        control.session_rejected.store(false, Ordering::Release);
        control.revision.send_modify(|r| *r = r.wrapping_add(1));
        if !config.borrow().integrations.last_fm_enabled {
            return Err(DISABLED.into());
        }
        status(&state.memory, true, None);
        Ok(())
    }
    .await;
    if let Err(error) = &result {
        log::warn!("Last.fm sign-in: {error}");
        if control.signing_out.load(Ordering::Acquire) {
            return result;
        } else if config.borrow().integrations.last_fm_enabled {
            status(&state.memory, false, Some(error));
        } else {
            status(&state.memory, false, None);
        }
    }
    result
}

#[tauri::command]
pub fn lastfm_sign_out(app: AppHandle) -> Result<(), String> {
    let control = app.state::<Control>();
    if control.signing_out.swap(true, Ordering::AcqRel) {
        return Ok(());
    }
    control.revision.send_modify(|r| *r = r.wrapping_add(1));
    status(&app.state::<AppState>().memory, false, Some("Signing out of Last.fm"));
    tauri::async_runtime::spawn(async move {
        let control = app.state::<Control>();
        let _guard = control.operations.lock().await;
        finish_sign_out(&app.state::<AppState>().memory, &control).await;
    });
    Ok(())
}

async fn finish_sign_out(memory: &watch::Sender<Memory>, control: &Control) {
    control.session_rejected.store(true, Ordering::Release);
    let error = delete_session().await.err();
    if let Some(error) = &error {
        log::warn!("Last.fm sign-out: {error}");
    }
    status(memory, false, error.as_deref().or(Some("Signed out of Last.fm")));
    control.signing_out.store(false, Ordering::Release);
    control.revision.send_modify(|r| *r = r.wrapping_add(1));
}

#[derive(Default)]
struct Playback {
    id: String,
    elapsed: Duration,
    playing_since: Option<Instant>,
    started_at: Option<u64>,
    scrobbled: bool,
}

fn eligible(state: &PlayerState) -> Option<&VideoDetails> {
    let song = state.video_details.as_ref()?;
    (state.has_full_metadata
        && song.duration_seconds >= 30
        && !song.id.is_empty()
        && !song.author.trim().is_empty()
        && !song.title.trim().is_empty())
    .then_some(song)
}

fn required(song: &VideoDetails, percent: u8) -> Duration {
    let secs = (u64::from(song.duration_seconds) * u64::from(percent.clamp(50, 100)) + 50) / 100;
    Duration::from_secs(secs.min(240))
}

fn is_playing(state: &PlayerState) -> bool {
    state.track_state == VideoState::Playing && !state.ad_playing
}

fn should_scrobble(state: &PlayerState, playback: &Playback, now: Instant, percent: u8) -> bool {
    eligible(state).is_some_and(|song| {
        song.id == playback.id
            && is_playing(state)
            && !playback.scrobbled
            && playback.elapsed + playback.playing_since.map_or(Duration::ZERO, |start| now.saturating_duration_since(start))
                >= required(song, percent)
    })
}

impl Playback {
    fn update(&mut self, state: &PlayerState, now: Instant, timestamp: u64) -> bool {
        let id = state.video_details.as_ref().map_or("", |song| song.id.as_str());
        if self.id != id {
            *self = Self { id: id.to_owned(), ..Self::default() };
        }
        if eligible(state).is_some() && is_playing(state) {
            self.playing_since.get_or_insert(now);
            if self.started_at.is_none() {
                self.started_at = Some(timestamp);
                return true;
            }
        } else if let Some(start) = self.playing_since.take() {
            self.elapsed += now.saturating_duration_since(start);
        }
        false
    }
}

fn track_params(song: &VideoDetails) -> Params {
    let mut params =
        Params::from([("artist", song.author.clone()), ("track", song.title.clone()), ("duration", song.duration_seconds.to_string())]);
    if let Some(album) = &song.album {
        params.insert("album", album.clone());
    }
    params
}

pub fn start(app: &AppHandle) {
    let state = app.state::<AppState>();
    let (mut config, mut player) = (state.config.subscribe(), state.player.subscribe());
    let control = Control {
        revision: watch::channel(0).0,
        operations: Arc::new(Mutex::new(())),
        suspended: Arc::new(AtomicBool::new(false)),
        signing_out: Arc::new(AtomicBool::new(false)),
        session_rejected: Arc::new(AtomicBool::new(false)),
    };
    let mut revision = control.revision.subscribe();
    app.manage(control);
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let control = app.state::<Control>();
        let memory = &app.state::<AppState>().memory;
        loop {
            if config.wait_for(|c| c.integrations.last_fm_enabled).await.is_err() {
                return;
            }
            revision.borrow_and_update();
            let result = tokio::select! {
                biased;
                _ = disabled(&mut config) => { status(memory, false, None); continue; }
                result = enabled(&app, &mut player, &mut revision) => result,
            };
            match result {
                Ok(()) => continue,
                Err(ApiError::Code(9)) => {
                    let _guard = control.operations.lock().await;
                    if !revision.has_changed().unwrap_or(true) {
                        finish_sign_out(memory, &control).await;
                    }
                    continue;
                }
                Err(error) => {
                    log::warn!("Last.fm: {error}");
                    if control.operations.try_lock().is_ok() {
                        let signed_in = matches!(error, ApiError::Code(26)) && memory.borrow().last_fm_signed_in;
                        status(memory, signed_in, Some(&error.to_string()));
                    }
                }
            }
            tokio::select! {
                _ = disabled(&mut config) => status(memory, false, None),
                _ = revision.changed() => {},
            }
        }
    });
}

async fn enabled(app: &AppHandle, player: &mut watch::Receiver<PlayerState>, revision: &mut watch::Receiver<u64>) -> Result<(), ApiError> {
    let control = app.state::<Control>();
    let state = app.state::<AppState>();
    let client = Client::new(app, control.suspended.clone()).map_err(|_| ApiError::Failed(UNAVAILABLE))?;
    if control.suspended.load(Ordering::Relaxed) {
        return Err(ApiError::Code(26));
    }
    if !keychain_available() {
        return Err(ApiError::Failed(NO_KEYCHAIN));
    }
    let session = tokio::select! {
        _ = revision.changed() => return Ok(()),
        result = async {
            let _guard = control.operations.lock().await;
            if control.signing_out.load(Ordering::Acquire) || control.session_rejected.load(Ordering::Acquire)
                || !state.config.get().integrations.last_fm_enabled { return Ok(None); }
            let session = read_session().await;
            if let Ok(session) = &session { status(&state.memory, session.is_some(), None); }
            session
        } => result.map_err(|_| ApiError::Failed("Could not read the Last.fm session from the keychain"))?,
    };
    let Some(session) = session else {
        let _ = revision.changed().await;
        return Ok(());
    };
    let mut config = state.config.subscribe();
    let mut playback = Playback::default();
    let mut events = state.events.subscribe();
    loop {
        let current = player.borrow_and_update().clone();
        let now = Instant::now();
        let timestamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
        let now_playing = playback.update(&current, now, timestamp);
        let percent = config.borrow_and_update().lastfm.scrobble_percent;
        let scrobble = should_scrobble(&current, &playback, now, percent);
        if let Some(song) = eligible(&current) {
            let request = if now_playing {
                Some(("track.updateNowPlaying", track_params(song)))
            } else if scrobble {
                playback.scrobbled = true;
                let mut params = track_params(song);
                params.insert("timestamp", playback.started_at.unwrap_or(timestamp).to_string());
                Some(("track.scrobble", params))
            } else {
                None
            };
            if let Some((method, params)) = request {
                let result = tokio::select! {
                    biased;
                    _ = revision.changed() => return Ok(()),
                    result = client.call(method, params, Some(&session)) => result,
                };
                if let Err(error) = result {
                    if matches!(error, ApiError::Code(9 | 26)) {
                        return Err(error);
                    }
                    log::warn!("Last.fm {method}: {error}");
                }
                continue;
            }
        }
        let deadline = eligible(&current).and_then(|song| {
            playback
                .playing_since
                .filter(|_| !playback.scrobbled)
                .map(|start| start + required(song, percent).saturating_sub(playback.elapsed))
        });
        tokio::select! {
            biased;
            _ = revision.changed() => return Ok(()),
            event = events.recv() => match event {
                Ok(Event::NewPlayback) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => playback = Playback::default(),
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return Ok(()),
                _ => {}
            },
            _ = config.changed() => {},
            _ = player.changed() => {},
            _ = async {
                if let Some(at) = deadline { tokio::time::sleep_until(at).await; }
                else { std::future::pending::<()>().await; }
            } => {},
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn playing(duration_seconds: u32) -> PlayerState {
        PlayerState {
            has_full_metadata: true,
            track_state: VideoState::Playing,
            video_details: Some(VideoDetails {
                id: "song".into(),
                author: "Artist".into(),
                title: "Track".into(),
                duration_seconds,
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn signature_sorts_params_and_appends_secret() {
        let params = Params::from([("token", "test-token".into()), ("method", "auth.getSession".into()), ("api_key", "test-key".into())]);
        assert_eq!(signature(&params, "test-secret"), "e41d3e6ad9435493c2d9fdd15598a30e");
    }

    #[test]
    fn scrobble_uses_real_play_time_not_pause_or_seek() {
        let now = Instant::now();
        let mut song = playing(60);
        let mut tracker = Playback::default();
        assert!(tracker.update(&song, now, 1000));
        song.video_progress = 59.0;
        assert!(!should_scrobble(&song, &tracker, now + Duration::from_secs(10), 50));
        song.track_state = VideoState::Paused;
        assert!(!tracker.update(&song, now + Duration::from_secs(10), 1010));
        song.track_state = VideoState::Playing;
        assert!(!tracker.update(&song, now + Duration::from_secs(50), 1050));
        assert!(!should_scrobble(&song, &tracker, now + Duration::from_secs(69), 50));
        assert!(should_scrobble(&song, &tracker, now + Duration::from_secs(70), 50));
        assert!(!should_scrobble(&song, &tracker, now + Duration::from_secs(70), 75));
        tracker.scrobbled = true;
        assert!(!should_scrobble(&song, &tracker, now + Duration::from_secs(75), 50));
    }

    #[test]
    fn scrobble_requires_thirty_seconds_duration_and_caps_at_four_minutes() {
        let now = Instant::now();
        let mut tracker = Playback::default();
        assert!(!tracker.update(&playing(29), now, 1));
        assert!(tracker.update(&playing(30), now, 1));
        let song = playing(600);
        assert!(!should_scrobble(&song, &tracker, now + Duration::from_secs(239), 95));
        assert!(should_scrobble(&song, &tracker, now + Duration::from_secs(240), 95));
    }
}

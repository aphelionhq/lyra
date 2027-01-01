//! Discord Rich Presence over the local Discord IPC socket.
use std::{
    collections::VecDeque,
    io,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde_json::{Value, json};
use tauri::{AppHandle, Manager};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::watch,
    time::{Instant, sleep, sleep_until, timeout},
};

use crate::{
    config::Config,
    player::{PlayerState, VideoState},
    state::AppState,
};

const CLIENT_ID: &str = "1143202598460076053";
const MAX_FRAME: usize = 1024 * 1024;
const RETRIES: u32 = 30;
const WINDOW: Duration = Duration::from_secs(20);
const IO_TIMEOUT: Duration = Duration::from_secs(3);
const DEBOUNCE: Duration = Duration::from_secs(1);
const PAUSE_TIMEOUT: Duration = Duration::from_secs(30);

fn limit(text: &str) -> String {
    let len = text.chars().count();
    if len > 128 {
        let shortened: String = text.chars().take(125).collect();
        format!("{}...", shortened.trim())
    } else {
        format!("{text}{}", "\u{200b}".repeat(2usize.saturating_sub(len)))
    }
}

fn safe_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && id.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
}

fn activity(state: &PlayerState, now_ms: i64, upstream_assets: bool) -> Option<Value> {
    let track = state.video_details.as_ref()?;
    if !state.has_full_metadata || !safe_id(&track.id) || track.title.trim().is_empty() || track.author.trim().is_empty() {
        return None;
    }
    let playing = state.track_state == VideoState::Playing;
    let mut assets = json!({"small_text": if playing { "Playing" } else { "Paused" }});
    let thumbnail = track.thumbnails.iter().max_by_key(|t| u64::from(t.width) * u64::from(t.height));
    if let Some(image) = thumbnail
        .filter(|t| t.url.chars().count() <= 256 && url::Url::parse(&t.url).is_ok_and(|u| u.scheme() == "https" && u.host_str().is_some()))
    {
        assets["large_image"] = json!(image.url);
    } else if upstream_assets {
        assets["large_image"] = json!("ytmd-logo");
    }
    if upstream_assets {
        assets["small_image"] = json!(if playing { "play-border" } else { "pause-border" });
    }
    if let Some(album) = track.album.as_deref().filter(|s| !s.is_empty()) {
        assets["large_text"] = json!(limit(album));
    }
    if let Some(id) = track.album_id.as_deref().filter(|id| safe_id(id)) {
        assets["large_url"] = json!(format!("https://music.youtube.com/browse/{id}"));
    }
    let mut result = json!({
        "type": 2, "status_display_type": 1, "instance": false,
        "details": limit(&track.title), "state": limit(&track.author),
        "details_url": format!("https://music.youtube.com/watch?v={}", track.id),
        "assets": assets,
        "buttons": [{"label": "Play on Lyra", "url": format!("lyra://play/{}", track.id)}],
    });
    if safe_id(&track.channel_id) {
        result["state_url"] = json!(format!("https://music.youtube.com/channel/{}", track.channel_id));
    }
    if playing && state.video_progress.is_finite() {
        let progress = state.video_progress.floor().clamp(0.0, f64::from(track.duration_seconds));
        let start = now_ms.saturating_sub(progress as i64 * 1000);
        result["timestamps"] = json!({"start": start, "end": start.saturating_add(i64::from(track.duration_seconds) * 1000)});
    }
    Some(result)
}

fn activity_changed(old: &PlayerState, new: &PlayerState) -> bool {
    let old_progress = old.video_progress.floor();
    let new_progress = new.video_progress.floor();
    old.has_full_metadata != new.has_full_metadata
        || old.track_state != new.track_state
        || old.video_details.as_ref().map(|song| &song.id) != new.video_details.as_ref().map(|song| &song.id)
        || (old_progress - new_progress).abs() > 1.0
        || old_progress > new_progress
}

fn next_update_slot(sent: &mut VecDeque<Instant>, now: Instant) -> Option<Instant> {
    while sent.front().is_some_and(|t| *t + WINDOW <= now) {
        sent.pop_front();
    }
    // Reserve one update to clear presence immediately when disabled.
    sent.front().filter(|_| sent.len() >= 4).map(|t| *t + WINDOW)
}

fn encode(op: u32, payload: &[u8]) -> io::Result<Vec<u8>> {
    if payload.len() > MAX_FRAME {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Discord frame too large"));
    }
    let mut frame = Vec::with_capacity(8 + payload.len());
    frame.extend(op.to_le_bytes());
    frame.extend((payload.len() as u32).to_le_bytes());
    frame.extend(payload);
    Ok(frame)
}

fn decode(buffer: &mut Vec<u8>) -> io::Result<Option<(u32, Vec<u8>)>> {
    let [a, b, c, d, e, f, g, h, ..] = buffer.as_slice() else { return Ok(None) };
    let op = u32::from_le_bytes([*a, *b, *c, *d]);
    let len = u32::from_le_bytes([*e, *f, *g, *h]) as usize;
    if len > MAX_FRAME {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Discord frame too large"));
    }
    if buffer.len() < 8 + len {
        return Ok(None);
    }
    let payload = buffer[8..8 + len].to_vec();
    buffer.drain(..8 + len);
    Ok(Some((op, payload)))
}

async fn read_frame(stream: &mut (impl AsyncRead + Unpin), buffer: &mut Vec<u8>) -> io::Result<(u32, Vec<u8>)> {
    loop {
        if let Some(frame) = decode(buffer)? {
            return Ok(frame);
        }
        let mut chunk = [0; 4096];
        let len = stream.read(&mut chunk).await?;
        if len == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        buffer.extend_from_slice(&chunk[..len]);
    }
}

async fn send(stream: &mut (impl AsyncWrite + Unpin), op: u32, payload: &[u8]) -> io::Result<()> {
    timeout(IO_TIMEOUT, stream.write_all(&encode(op, payload)?)).await?
}

async fn set_activity(stream: &mut (impl AsyncWrite + Unpin), activity: Option<Value>) -> io::Result<()> {
    let mut args = json!({"pid": std::process::id()});
    if let Some(activity) = activity {
        args["activity"] = activity;
    }
    let payload = json!({"cmd": "SET_ACTIVITY", "args": args, "nonce": format!("{:032x}", rand::random::<u128>())});
    send(stream, 1, &serde_json::to_vec(&payload)?).await
}

#[cfg(unix)]
async fn connect() -> io::Result<tokio::net::UnixStream> {
    use std::path::PathBuf;
    let mut dirs: Vec<PathBuf> = ["XDG_RUNTIME_DIR", "TMPDIR", "TMP", "TEMP"]
        .into_iter()
        .filter_map(std::env::var_os)
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .collect();
    dirs.push(PathBuf::from("/tmp"));
    for dir in dirs {
        for subdir in ["snap.discord", "app/com.discordapp.Discord", "com.discordapp.Discord", ""] {
            for id in 0..10 {
                if let Ok(stream) = tokio::net::UnixStream::connect(dir.join(subdir).join(format!("discord-ipc-{id}"))).await {
                    return Ok(stream);
                }
            }
        }
    }
    Err(io::Error::new(io::ErrorKind::NotFound, "Discord IPC not available"))
}

#[cfg(windows)]
async fn connect() -> io::Result<tokio::net::windows::named_pipe::NamedPipeClient> {
    use tokio::net::windows::named_pipe::ClientOptions;
    for id in 0..10 {
        if let Ok(pipe) = ClientOptions::new().open(format!(r"\\.\pipe\discord-ipc-{id}")) {
            return Ok(pipe);
        }
    }
    Err(io::Error::new(io::ErrorKind::NotFound, "Discord IPC not available"))
}

async fn disabled(config: &mut watch::Receiver<Config>) {
    while config.borrow_and_update().integrations.discord_presence_enabled {
        if config.changed().await.is_err() {
            break;
        }
    }
}

async fn handshake(stream: &mut (impl AsyncRead + AsyncWrite + Unpin), buffer: &mut Vec<u8>, client_id: &str) -> io::Result<()> {
    send(stream, 0, &serde_json::to_vec(&json!({"v": 1, "client_id": client_id}))?).await?;
    loop {
        let (op, body) = read_frame(stream, buffer).await?;
        match op {
            2 => return Err(io::Error::other("Discord rejected the handshake")),
            3 => send(stream, 4, &body).await?,
            1 => {
                let frame: Value = serde_json::from_slice(&body)?;
                match frame["evt"].as_str() {
                    Some("READY") => return Ok(()),
                    Some("ERROR") => return Err(io::Error::other("Discord rejected the handshake")),
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

async fn run_connection(
    mut stream: impl AsyncRead + AsyncWrite + Unpin,
    mut buffer: Vec<u8>,
    config: &mut watch::Receiver<Config>,
    player: &mut watch::Receiver<PlayerState>,
    sent: &mut VecDeque<Instant>,
    upstream_assets: bool,
) -> io::Result<()> {
    let mut current = player.borrow_and_update().clone();
    let mut pending = Some(Instant::now() + DEBOUNCE);
    let mut paused_at = (current.track_state != VideoState::Playing).then(Instant::now);
    let mut active = false;
    loop {
        let now = Instant::now();
        let rate_limit = next_update_slot(sent, now);
        let update_at = pending.map(|at| rate_limit.map_or(at, |limit| at.max(limit)));
        let clear_at = paused_at.filter(|_| active).map(|at| at + PAUSE_TIMEOUT);
        let wake = update_at.into_iter().chain(clear_at).min();
        tokio::select! {
            biased;
            _ = disabled(config) => {
                if active { set_activity(&mut stream, None).await?; sent.push_back(Instant::now()); }
                return Ok(());
            }
            _ = async {
                if let Some(at) = wake { sleep_until(at).await; }
                else { std::future::pending::<()>().await; }
            } => {
                let now = Instant::now();
                let expired = paused_at.is_some_and(|at| at + PAUSE_TIMEOUT <= now);
                let wall_ms = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as i64;
                let next = (!expired).then(|| activity(&current, wall_ms, upstream_assets)).flatten();
                if active || next.is_some() {
                    active = next.is_some();
                    set_activity(&mut stream, next).await?;
                    sent.push_back(Instant::now());
                }
                pending = None;
            }
            changed = player.changed() => {
                if changed.is_err() { return Ok(()); }
                let next = player.borrow_and_update().clone();
                if next.track_state == VideoState::Playing { paused_at = None; }
                else if current.track_state == VideoState::Playing || current.video_details.as_ref().map(|v| &v.id) != next.video_details.as_ref().map(|v| &v.id) {
                    paused_at = Some(Instant::now());
                }
                if activity_changed(&current, &next) {
                    if next.video_details.is_none() { pending = Some(Instant::now()); }
                    else { pending.get_or_insert_with(|| Instant::now() + DEBOUNCE); }
                }
                current = next;
            }
            frame = read_frame(&mut stream, &mut buffer) => {
                let (op, body) = frame?;
                match op {
                    2 => return Err(io::Error::other("Discord closed the IPC connection")),
                    3 => send(&mut stream, 4, &body).await?,
                    1 if serde_json::from_slice::<Value>(&body).is_ok_and(|v| v["evt"] == "ERROR") => log::warn!("Discord rejected an activity update"),
                    _ => {}
                }
            }
        }
    }
}

pub fn start(app: &AppHandle) {
    let state = app.state::<AppState>();
    let (mut config, mut player, memory) = (state.config.subscribe(), state.player.subscribe(), state.memory.clone());
    let client_id = std::env::var("LYRA_DISCORD_CLIENT_ID")
        .ok()
        .filter(|id| !id.is_empty() && id.len() <= 20 && id.bytes().all(|b| b.is_ascii_digit()))
        .unwrap_or_else(|| CLIENT_ID.to_owned());
    tauri::async_runtime::spawn(async move {
        let mut sent = VecDeque::new();
        loop {
            if config.wait_for(|c| c.integrations.discord_presence_enabled).await.is_err() {
                return;
            }
            let mut retries = 0;
            loop {
                let mut buffer = Vec::new();
                let connected = tokio::select! {
                    biased;
                    _ = disabled(&mut config) => break,
                    result = timeout(IO_TIMEOUT, async {
                        let mut stream = connect().await?;
                        handshake(&mut stream, &mut buffer, &client_id).await?;
                        Ok::<_, io::Error>(stream)
                    }) => result.map_err(io::Error::from).and_then(|r| r),
                };
                let error = match connected {
                    Ok(stream) => {
                        retries = 0;
                        memory.send_if_modified(|m| std::mem::replace(&mut m.discord_presence_connection_failed, false));
                        match run_connection(stream, buffer, &mut config, &mut player, &mut sent, client_id == CLIENT_ID).await {
                            Ok(()) => break,
                            Err(error) => error,
                        }
                    }
                    Err(error) => error,
                };
                log::debug!("Discord IPC: {error}");
                if retries >= RETRIES {
                    log::warn!("Discord IPC unavailable after {RETRIES} retries");
                    memory.send_if_modified(|m| !std::mem::replace(&mut m.discord_presence_connection_failed, true));
                    disabled(&mut config).await;
                    break;
                }
                let backoff = Duration::from_secs(1 << retries.min(4));
                retries += 1;
                tokio::select! {
                    _ = disabled(&mut config) => break,
                    _ = sleep(backoff) => {}
                }
            }
            memory.send_if_modified(|m| std::mem::replace(&mut m.discord_presence_connection_failed, false));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::player::VideoDetails;

    #[test]
    fn codec_handles_split_and_coalesced_frames() {
        let frame = encode(1, b"{}").unwrap();
        assert_eq!(frame, [1, 0, 0, 0, 2, 0, 0, 0, b'{', b'}']);
        let mut buffer = frame[..9].to_vec();
        assert!(decode(&mut buffer).unwrap().is_none());
        buffer.extend(&frame[9..]);
        buffer.extend(encode(3, b"ping").unwrap());
        assert_eq!(decode(&mut buffer).unwrap(), Some((1, b"{}".to_vec())));
        assert_eq!(decode(&mut buffer).unwrap(), Some((3, b"ping".to_vec())));
        assert!(buffer.is_empty());
    }

    #[test]
    fn codec_rejects_large_frames_before_reading_the_body() {
        let mut buffer = vec![0; 4];
        buffer.extend(((MAX_FRAME + 1) as u32).to_le_bytes());
        assert!(decode(&mut buffer).is_err());
        assert!(encode(1, &vec![0; MAX_FRAME + 1]).is_err());
    }

    #[test]
    fn rate_limit_reserves_one_clear_per_window() {
        let first = Instant::now();
        let mut sent = (0..4).map(|secs| first + Duration::from_secs(secs)).collect();
        assert_eq!(next_update_slot(&mut sent, first + Duration::from_secs(19)), Some(first + WINDOW));
        sent.push_back(first + Duration::from_secs(19));
        assert_eq!(next_update_slot(&mut sent, first + WINDOW), Some(first + WINDOW + Duration::from_secs(1)));
        assert_eq!(next_update_slot(&mut sent, first + WINDOW + Duration::from_secs(1)), None);
    }

    #[test]
    fn payload_tracks_playback_and_client_assets() {
        let mut player = PlayerState {
            has_full_metadata: true,
            track_state: VideoState::Playing,
            video_progress: 12.9,
            video_details: Some(VideoDetails {
                id: "song".into(),
                title: "A".into(),
                author: "Artist".into(),
                duration_seconds: 60,
                ..Default::default()
            }),
            ..Default::default()
        };
        let playing = activity(&player, 50_000, true).unwrap();
        assert_eq!(playing["timestamps"], json!({"start": 38_000, "end": 98_000}));
        assert_eq!(playing["details"], "A\u{200b}");
        assert_eq!(playing["assets"]["small_image"], "play-border");
        assert_eq!(playing["buttons"][0]["url"], "lyra://play/song");
        player.track_state = VideoState::Paused;
        let paused = activity(&player, 50_000, false).unwrap();
        assert!(paused.get("timestamps").is_none());
        assert_eq!(paused["assets"]["small_text"], "Paused");
        assert!(paused["assets"].get("small_image").is_none());
        player.has_full_metadata = false;
        assert!(activity(&player, 50_000, true).is_none());
    }
}

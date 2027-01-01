//! ytmdesktop companion API v1.
mod http;
mod local;

use std::{
    collections::HashMap,
    future::Future,
    net::{Ipv4Addr, SocketAddr},
    pin::Pin,
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::Router;
use rand::{TryRngCore, rngs::OsRng};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use socketioxide::{
    SocketIo, TransportType,
    extract::{SocketRef, TryData},
    handler::ConnectHandler,
};
use tauri::{AppHandle, Manager, State, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent, webview::NewWindowResponse};
use tokio::{
    net::TcpListener,
    sync::{broadcast, oneshot, watch},
    time::{Instant, sleep, timeout},
};

use crate::{
    config::ConfigStore,
    player::PlayerState,
    state::{AppState, Event, Memory, Playlist},
    ytm,
};

const PORT: u16 = 9863;
const REALTIME: &str = "/api/v1/realtime";
const AUTH_WINDOW: Duration = Duration::from_secs(300);
const ASK_TIMEOUT: Duration = Duration::from_secs(30);

type PlaylistFuture<'a> = Pin<Box<dyn Future<Output = anyhow::Result<Vec<Playlist>>> + Send + 'a>>;

trait Backend: Send + Sync {
    fn config(&self) -> &ConfigStore;
    fn execute(&self, command: &str, data: Option<Value>) -> anyhow::Result<()>;
    fn playlists(&self) -> PlaylistFuture<'_>;
    fn open(&self, id: &str) -> anyhow::Result<()>;
    fn close(&self, id: &str);
}

impl Backend for AppHandle {
    fn config(&self) -> &ConfigStore {
        &self.state::<AppState>().inner().config
    }

    fn execute(&self, command: &str, data: Option<Value>) -> anyhow::Result<()> {
        ytm::execute(self, command, data)
    }

    fn playlists(&self) -> PlaylistFuture<'_> {
        Box::pin(ytm::playlists(self))
    }

    fn open(&self, id: &str) -> anyhow::Result<()> {
        let label = format!("authorize-{id}");
        let path = format!("authorize.html?id={id}");
        let app = self.clone();
        let id = id.to_owned();
        self.run_on_main_thread(move || {
            let companion = &app.state::<AppState>().inner().companion;
            if companion.pending(&id).is_none() {
                return;
            }
            let expected = format!("id={id}");
            let result = WebviewWindowBuilder::new(&app, label, WebviewUrl::App(path.into()))
                .title("Companion access")
                .inner_size(480.0, 360.0)
                .resizable(false)
                .minimizable(false)
                .maximizable(false)
                .center()
                .on_navigation(move |url| {
                    (url.scheme() == "tauri" && url.host_str() == Some("localhost")
                        || url.scheme() == "http" && url.host_str() == Some("tauri.localhost"))
                        && url.path() == "/authorize.html"
                        && url.query() == Some(expected.as_str())
                })
                .on_new_window(|_, _| NewWindowResponse::Deny)
                .build();
            match result {
                Ok(window) => {
                    let app = app.clone();
                    window.on_window_event(move |event| {
                        if matches!(event, WindowEvent::Destroyed | WindowEvent::CloseRequested { .. }) {
                            app.state::<AppState>().companion.decide(&id, false);
                        }
                    });
                    if let Err(error) = window.request_user_attention(Some(tauri::UserAttentionType::Informational)) {
                        log::debug!("companion authorization attention: {error}");
                    }
                }
                Err(error) => {
                    log::error!("companion authorization window: {error}");
                    companion.decide(&id, false);
                }
            }
        })?;
        Ok(())
    }

    fn close(&self, id: &str) {
        let app = self.clone();
        let label = format!("authorize-{id}");
        if let Err(error) = self.run_on_main_thread(move || {
            if let Some(window) = app.get_webview_window(&label)
                && let Err(error) = window.destroy()
            {
                log::warn!("companion authorization window cleanup: {error}");
            }
        }) {
            log::warn!("companion authorization dispatch: {error}");
        }
    }
}

struct Pending {
    app_name: String,
    code: String,
    decision: Option<oneshot::Sender<bool>>,
}

#[derive(Clone, Default)]
pub struct Companion(Arc<Mutex<HashMap<String, Pending>>>);

impl Companion {
    fn pending(&self, id: &str) -> Option<Value> {
        let requests = self.0.lock().ok()?;
        let request = requests.get(id)?;
        Some(json!({"appName": request.app_name, "code": request.code}))
    }

    fn decide(&self, id: &str, allow: bool) {
        if let Ok(mut requests) = self.0.lock()
            && let Some(decision) = requests.get_mut(id).and_then(|pending| pending.decision.take())
        {
            let _ = decision.send(allow);
        }
    }
}

struct Context {
    backend: Box<dyn Backend>,
    player: watch::Sender<PlayerState>,
    events: broadcast::Sender<Event>,
    memory: watch::Sender<Memory>,
    companion: Companion,
}

pub fn start(app: &AppHandle) {
    let state = app.state::<AppState>();
    let ctx = Arc::new(Context {
        backend: Box::new(app.clone()),
        player: state.player.clone(),
        events: state.events.clone(),
        memory: state.memory.clone(),
        companion: state.companion.clone(),
    });
    if !std::env::args_os().any(|arg| arg == "--disable_companion_server") {
        tauri::async_runtime::spawn(run(ctx, SocketAddr::from((Ipv4Addr::UNSPECIFIED, PORT)), true));
    }
}

#[tauri::command]
pub fn companion_pending(id: String, window: WebviewWindow, state: State<AppState>) -> Option<Value> {
    (window.label().strip_prefix("authorize-") == Some(id.as_str())).then(|| state.companion.pending(&id)).flatten()
}

#[tauri::command]
pub fn companion_decide(id: String, allow: bool, window: WebviewWindow, state: State<AppState>) {
    if window.label().strip_prefix("authorize-") == Some(id.as_str()) {
        state.companion.decide(&id, allow);
    }
}

#[tauri::command]
pub fn companion_tokens(state: State<AppState>) -> Vec<Value> {
    state
        .config
        .get()
        .integrations
        .companion_server_auth_tokens
        .into_iter()
        .map(|token| json!({"id": token.id, "appId": token.app_id, "appName": token.app_name, "appVersion": token.app_version}))
        .collect()
}

#[tauri::command]
pub fn companion_revoke(id: String, state: State<AppState>) -> Result<(), String> {
    state.config.update(|config| config.integrations.companion_server_auth_tokens.retain(|token| token.id != id)).map_err(|error| {
        log::error!("companion token revocation could not be saved: {error}");
        "Could not save token revocation".into()
    })
}

fn hash(token: &str) -> String {
    format!("{:x}", Sha256::digest(token.as_bytes()))
}

fn token_id(store: &ConfigStore, token: &str) -> Option<String> {
    if token.is_empty() {
        return None;
    }
    let hash = hash(token);
    let mut id = None;
    for item in store.get().integrations.companion_server_auth_tokens {
        if item.hash.len() == hash.len() {
            let difference = item.hash.bytes().zip(hash.bytes()).fold(0, |diff, (a, b)| diff | (a ^ b));
            if std::hint::black_box(difference) == 0 {
                id = Some(item.id);
            }
        }
    }
    id
}

fn random_bytes<const N: usize>() -> anyhow::Result<[u8; N]> {
    let mut bytes = [0; N];
    OsRng.try_fill_bytes(&mut bytes)?;
    Ok(bytes)
}

fn hex(bytes: &[u8]) -> String {
    const HEX: &[u8] = b"0123456789abcdef";
    bytes.iter().flat_map(|b| [HEX[(b >> 4) as usize] as char, HEX[(b & 15) as usize] as char]).collect()
}

fn uuid() -> anyhow::Result<String> {
    let mut b = random_bytes::<16>()?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    Ok(format!("{}-{}-{}-{}-{}", hex(&b[..4]), hex(&b[4..6]), hex(&b[6..8]), hex(&b[8..10]), hex(&b[10..])))
}

fn transform_player_state(state: &PlayerState) -> Value {
    let video = state.video_details.as_ref().map(|details| {
        let mut video = json!(details);
        video["metadataFilled"] = json!(state.has_full_metadata);
        video
    });
    json!({
        "player": {"trackState": state.track_state, "videoProgress": state.video_progress, "volume": state.volume,
            "muted": state.muted, "adPlaying": state.ad_playing, "queue": state.queue},
        "video": video, "playlistId": state.playlist_id,
    })
}

fn realtime(router: Router, ctx: &Arc<Context>) -> (Router, SocketIo) {
    let (layer, io) = SocketIo::builder().transports([TransportType::Websocket]).build_layer();
    io.ns("/", async |socket: SocketRef| socket.close_connection());
    let ctx = ctx.clone();
    io.ns(
        REALTIME,
        {
            let ctx = ctx.clone();
            move |socket: SocketRef| {
                let ctx = ctx.clone();
                async move {
                    let config = ctx.backend.config().get();
                    if !socket
                        .rooms()
                        .iter()
                        .any(|room| config.integrations.companion_server_auth_tokens.iter().any(|token| token.id == room.as_ref()))
                    {
                        socket.close_connection();
                    }
                }
            }
        }
        .with(move |socket: SocketRef, TryData(data): TryData<Value>| {
            let ctx = ctx.clone();
            async move {
                let id = data
                    .ok()
                    .and_then(|data| token_id(ctx.backend.config(), data.get("token")?.as_str()?))
                    .ok_or("Authentication not provided or invalid")?;
                socket.join(id);
                Ok::<(), &'static str>(())
            }
        }),
    );
    (router.layer(layer), io)
}

async fn publish(ctx: &Context, io: &SocketIo) {
    let Some(namespace) = io.of(REALTIME) else { return };
    let (mut player, mut events, mut config, mut memory) =
        (ctx.player.subscribe(), ctx.events.subscribe(), ctx.backend.config().subscribe(), ctx.memory.subscribe());
    let mut auth_until = memory.borrow().companion_server_auth_window_enabled.then(|| Instant::now() + AUTH_WINDOW);
    loop {
        let expiry = async {
            match auth_until {
                Some(deadline) => tokio::time::sleep_until(deadline).await,
                None => std::future::pending().await,
            }
        };
        let event = tokio::select! {
            biased;
            Ok(()) = config.changed() => {
                let current = config.borrow_and_update();
                for socket in namespace.clone().sockets() {
                    if !socket.rooms().iter().any(|room| current.integrations.companion_server_auth_tokens.iter().any(|token| token.id == room.as_ref())) {
                        socket.close_connection();
                    }
                }
                continue;
            }
            Ok(()) = memory.changed() => {
                if memory.borrow_and_update().companion_server_auth_window_enabled {
                    auth_until.get_or_insert_with(|| Instant::now() + AUTH_WINDOW);
                } else { auth_until = None; }
                continue;
            }
            () = expiry => {
                ctx.memory.send_modify(|state| state.companion_server_auth_window_enabled = false);
                auth_until = None;
                continue;
            }
            Ok(()) = player.changed() => ("state-update", transform_player_state(&player.borrow_and_update())),
            event = events.recv() => match event {
                Ok(Event::PlaylistCreated(playlist)) => ("playlist-created", json!(playlist)),
                Ok(Event::PlaylistDeleted(id)) => ("playlist-deleted", json!(id)),
                Ok(Event::NewPlayback) | Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => break,
            }
        };
        if let Err(error) = namespace.clone().emit(event.0, &event.1).await {
            log::debug!("companion realtime delivery: {error}");
        }
    }
}

async fn run(ctx: Arc<Context>, address: SocketAddr, advertise: bool) {
    let mut config = ctx.backend.config().subscribe();
    loop {
        if !config.borrow_and_update().integrations.companion_server_enabled {
            ctx.memory.send_if_modified(|memory| {
                let changed = memory.companion_server_error.take().is_some() || memory.companion_server_auth_window_enabled;
                memory.companion_server_auth_window_enabled = false;
                changed
            });
            if config.changed().await.is_err() {
                break;
            }
            continue;
        }
        let listener = match TcpListener::bind(address).await {
            Ok(listener) => listener,
            Err(error) => {
                let message = if error.kind() == std::io::ErrorKind::AddrInUse {
                    format!("Companion server port {} is already in use. Close the other listener to enable it.", address.port())
                } else {
                    format!("Could not start the companion server on {address}: {error}")
                };
                ctx.memory.send_if_modified(|state| {
                    if state.companion_server_error.as_deref() == Some(&message) {
                        return false;
                    }
                    log::error!("{message}");
                    state.companion_server_error = Some(message);
                    true
                });
                tokio::select! { _ = config.changed() => {}, () = sleep(Duration::from_secs(1)) => {} }
                continue;
            }
        };
        ctx.memory.send_if_modified(|state| state.companion_server_error.take().is_some());
        let (stop, stopped) = watch::channel(false);
        let (router, io) = realtime(http::router(ctx.clone(), stopped.clone()), &ctx);
        let router = http::cors(router, ctx.clone());
        let serve = axum::serve(listener, router.into_make_service_with_connect_info::<SocketAddr>())
            .with_graceful_shutdown(stopped_future(stopped));
        let local = async {
            if advertise {
                local::run(&ctx, address.port()).await;
            }
            std::future::pending::<()>().await;
        };
        let mut server = tokio::spawn(async move { serve.await });
        {
            let enabled =
                async { while config.changed().await.is_ok() && config.borrow_and_update().integrations.companion_server_enabled {} };
            tokio::select! {
                biased;
                () = enabled => {},
                result = &mut server => {
                    match result {
                        Ok(Ok(())) => {},
                        Ok(Err(error)) => log::error!("companion server: {error}"),
                        Err(error) => log::error!("companion server task: {error}"),
                    }
                    let _ = stop.send(true);
                    io.close().await;
                    continue;
                }
                () = publish(&ctx, &io) => {},
                () = local => {},
            }
        }
        let _ = stop.send(true);
        io.close().await;
        if timeout(Duration::from_secs(2), &mut server).await.is_err() {
            server.abort();
            log::warn!("companion server shutdown timed out");
        }
        ctx.memory.send_if_modified(|state| std::mem::take(&mut state.companion_server_auth_window_enabled));
    }
}

async fn stopped_future(mut stopped: watch::Receiver<bool>) {
    let _ = stopped.wait_for(|stop| *stop).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        body::{Body, to_bytes},
        http::{Request, StatusCode},
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tower::ServiceExt;

    struct Fake {
        config: ConfigStore,
        _dir: tempfile::TempDir,
        companion: Companion,
        decision: Option<bool>,
        commands: Commands,
    }

    impl Backend for Fake {
        fn config(&self) -> &ConfigStore {
            &self.config
        }
        fn execute(&self, command: &str, data: Option<Value>) -> anyhow::Result<()> {
            self.commands.lock().unwrap().push((command.into(), data));
            Ok(())
        }
        fn playlists(&self) -> PlaylistFuture<'_> {
            Box::pin(async { Ok(vec![Playlist { id: "one".into(), title: "First".into() }]) })
        }
        fn open(&self, id: &str) -> anyhow::Result<()> {
            assert!(self.companion.pending(id).is_some());
            if let Some(allow) = self.decision {
                self.companion.decide(id, allow);
            }
            Ok(())
        }
        fn close(&self, id: &str) {
            assert!(self.companion.pending(id).is_none());
        }
    }

    type Commands = Arc<Mutex<Vec<(String, Option<Value>)>>>;

    fn fixture(decision: Option<bool>) -> (Arc<Context>, Commands) {
        let dir = tempfile::tempdir().unwrap();
        let config = ConfigStore::load(dir.path().join("config.json")).unwrap();
        let companion = Companion::default();
        let commands = Commands::default();
        let backend = Fake { config, _dir: dir, companion: companion.clone(), decision, commands: commands.clone() };
        (
            Arc::new(Context {
                backend: Box::new(backend),
                companion,
                player: watch::channel(PlayerState::default()).0,
                events: broadcast::channel(8).0,
                memory: watch::channel(Memory::default()).0,
            }),
            commands,
        )
    }

    async fn request(router: &Router, path: &str, data: Option<Value>, token: Option<&str>) -> (StatusCode, axum::http::HeaderMap, Value) {
        let mut builder = Request::builder().uri(path);
        let body = if let Some(data) = data {
            builder = builder.method("POST").header("content-type", "application/json");
            Body::from(data.to_string())
        } else {
            Body::empty()
        };
        if let Some(token) = token {
            builder = builder.header("authorization", token);
        }
        let (parts, body) = router.clone().oneshot(builder.body(body).unwrap()).await.unwrap().into_parts();
        let bytes = to_bytes(body, 1_000_000).await.unwrap();
        (parts.status, parts.headers, if bytes.is_empty() { Value::Null } else { serde_json::from_slice(&bytes).unwrap() })
    }

    fn app_info() -> Value {
        json!({"appId":"mobile", "appName":"Mobile controller", "appVersion":"1.0.0-pre+build"})
    }
    fn pair(router: &Router) -> impl Future<Output = (StatusCode, axum::http::HeaderMap, Value)> {
        request(router, "/api/v1/auth/requestcode", Some(app_info()), None)
    }

    fn enable_pairing(ctx: &Context) {
        ctx.memory.send_modify(|m| m.companion_server_auth_window_enabled = true);
    }

    fn seed_token(ctx: &Context, token: &str) {
        ctx.backend
            .config()
            .update(|c| {
                c.integrations.companion_server_auth_tokens.push(crate::config::CompanionToken {
                    id: token.into(),
                    app_id: token.into(),
                    app_name: "Client".into(),
                    app_version: "1.0.0".into(),
                    hash: hash(token),
                })
            })
            .unwrap();
    }

    #[tokio::test]
    async fn auth_flow_stores_only_hash_and_consumes_code() {
        let (ctx, _) = fixture(Some(true));
        let (_stop, stopped) = watch::channel(false);
        let router = http::router(ctx.clone(), stopped);
        enable_pairing(&ctx);
        let (status, headers, issued) = pair(&router).await;
        assert_eq!(status, 200);
        assert_eq!(headers["x-ratelimit-limit"], "5");
        let body = json!({"appId":"mobile", "code":issued["code"]});
        let (status, _, granted) = request(&router, "/api/v1/auth/request", Some(body.clone()), None).await;
        assert_eq!(status, 200);
        let token = granted["token"].as_str().unwrap();
        assert_eq!(token.len(), 512);
        let stored = ctx.backend.config().get().integrations.companion_server_auth_tokens;
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].hash, hash(token));
        assert!(!ctx.memory.borrow().companion_server_auth_window_enabled);
        assert_eq!(request(&router, "/api/v1/playlists", None, Some(token)).await.2, json!([{"id":"one","title":"First"}]));
        enable_pairing(&ctx);
        assert_eq!(request(&router, "/api/v1/auth/request", Some(body), None).await.2["code"], "AUTHORIZATION_INVALID");
    }

    #[tokio::test]
    async fn disabled_bad_code_unauthenticated_and_rate_limits() {
        let (ctx, _) = fixture(Some(false));
        let (_stop, stopped) = watch::channel(false);
        let router = http::router(ctx.clone(), stopped);
        let (status, _, body) = pair(&router).await;
        assert_eq!(status, 403);
        assert_eq!(body["code"], "AUTHORIZATION_DISABLED");
        enable_pairing(&ctx);
        let (status, _, body) = request(&router, "/api/v1/auth/request", Some(json!({"appId":"mobile", "code":"9999"})), None).await;
        assert_eq!(status, 400);
        assert_eq!(body["code"], "AUTHORIZATION_INVALID");
        for _ in 0..4 {
            assert_eq!(pair(&router).await.0, 200);
        }
        let (status, headers, body) = pair(&router).await;
        assert_eq!(status, 429);
        assert_eq!(headers["retry-after"], "60");
        assert_eq!(body["error"], "Too Many Requests");
        assert_eq!(request(&router, "/api/v1/state", None, Some("wrong")).await.2, json!({"error":"UNAUTHORIZED"}));
    }

    #[tokio::test]
    async fn validates_schema_and_live_ranges_before_execution() {
        let (ctx, commands) = fixture(None);
        seed_token(&ctx, "first");
        seed_token(&ctx, "second");
        ctx.player.send_modify(|p| p.video_details = Some(crate::player::VideoDetails { duration_seconds: 180, ..Default::default() }));
        let (_stop, stopped) = watch::channel(false);
        let router = http::router(ctx, stopped);
        for (data, expected) in [
            (json!({"command":"setVolume","data":101}), "FST_ERR_VALIDATION"),
            (json!({"command":"queueMove","data":{"fromIndex":-1,"toIndex":0}}), "FST_ERR_VALIDATION"),
            (json!({"command":"repeatMode","data":3}), "FST_ERR_VALIDATION"),
            (json!({"command":"repeatMode","data":-1}), "INVALID_REPEAT_MODE"),
            (json!({"command":"seekTo","data":181}), "INVALID_SEEK_POSITION"),
        ] {
            let (status, _, body) = request(&router, "/api/v1/command", Some(data), Some("first")).await;
            assert_eq!(status, 400);
            assert_eq!(body["code"], expected);
        }
        assert_eq!(request(&router, "/api/v1/command", Some(json!({"command":"play"})), Some("first")).await.0, 429);
        assert_eq!(request(&router, "/api/v1/command", Some(json!({"command":"repeatMode","data":2})), Some("second")).await.0, 204);
        assert_eq!(*commands.lock().unwrap(), [("repeatMode".into(), Some(json!("ONE")))]);
    }

    #[tokio::test]
    async fn state_shape_preserves_metadata_and_limits_by_token() {
        let (ctx, _) = fixture(None);
        seed_token(&ctx, "a");
        seed_token(&ctx, "b");
        ctx.player.send_modify(|p| {
            p.video_details = Some(crate::player::VideoDetails { id: "sample".into(), ..Default::default() });
            p.has_full_metadata = true;
        });
        let (_stop, stopped) = watch::channel(false);
        let router = http::router(ctx, stopped);
        let (status, headers, body) = request(&router, "/api/v1/state", None, Some("a")).await;
        assert_eq!(status, 200);
        assert_eq!(headers["x-ratelimit-reset"], "5");
        assert_eq!(
            body,
            json!({"player":{"trackState":-1,"videoProgress":0.0,"volume":0,"muted":false,"adPlaying":false,"queue":null},
            "video":{"id":"sample","author":"","channelId":"","title":"","album":null,"albumId":null,"likeStatus":-1,"thumbnails":[],"durationSeconds":0,"isLive":false,"videoType":-1,"metadataFilled":true},"playlistId":null})
        );
        assert_eq!(request(&router, "/api/v1/state", None, Some("a")).await.0, 429);
        assert_eq!(request(&router, "/api/v1/state", None, Some("b")).await.0, 200);
    }

    #[tokio::test]
    async fn server_recovers_restarts_and_cancels_a_disconnected_pairing_request() {
        use tokio::net::TcpStream;
        let (ctx, _) = fixture(None);
        let occupied = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let address = occupied.local_addr().unwrap();
        let set_enabled = |enabled| ctx.backend.config().update(|c| c.integrations.companion_server_enabled = enabled).unwrap();
        let service = tokio::spawn(run(ctx.clone(), address, false));
        let mut memory = ctx.memory.subscribe();
        set_enabled(true);
        timeout(
            Duration::from_secs(3),
            memory.wait_for(|m| m.companion_server_error.as_deref().is_some_and(|s| s.contains("already in use"))),
        )
        .await
        .unwrap()
        .unwrap();
        drop(occupied);
        timeout(Duration::from_secs(3), memory.wait_for(|m| m.companion_server_error.is_none())).await.unwrap().unwrap();
        let client = reqwest::Client::new();
        let metadata = format!("http://{address}/metadata");
        assert_eq!(client.get(&metadata).send().await.unwrap().status(), 200);
        enable_pairing(&ctx);
        let code = client
            .post(format!("http://{address}/api/v1/auth/requestcode"))
            .json(&app_info())
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        let payload = json!({"appId":"mobile", "code":code["code"]}).to_string();
        let mut stream = TcpStream::connect(address).await.unwrap();
        stream.write_all(format!("POST /api/v1/auth/request HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{payload}", payload.len()).as_bytes()).await.unwrap();
        wait_until(|| !ctx.companion.0.lock().unwrap().is_empty()).await;
        drop(stream);
        wait_until(|| ctx.companion.0.lock().unwrap().is_empty()).await;
        set_enabled(false);
        timeout(Duration::from_secs(3), async {
            while TcpStream::connect(address).await.is_ok() {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        set_enabled(true);
        timeout(Duration::from_secs(3), async {
            while TcpStream::connect(address).await.is_err() {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let mut stream = TcpStream::connect(address).await.unwrap();
        stream.write_all(format!("GET /metadata HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
        let mut response = String::new();
        timeout(Duration::from_secs(3), stream.read_to_string(&mut response)).await.unwrap().unwrap();
        assert!(response.contains(r#"{"apiVersions":["v1"]}"#));
        set_enabled(false);
        service.abort();
    }

    #[tokio::test]
    async fn socketio_auth_events_and_revocation() {
        let (ctx, _) = fixture(None);
        seed_token(&ctx, "example");
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let (_stop, stopped) = watch::channel(false);
        let (router, io) = realtime(http::router(ctx.clone(), stopped), &ctx);
        let router = http::cors(router, ctx.clone());
        let server = tokio::spawn(async move { axum::serve(listener, router).await });
        let publishing = tokio::spawn({
            let ctx = ctx.clone();
            let io = io.clone();
            async move { publish(&ctx, &io).await }
        });
        let client = reqwest::Client::new();
        let connect = || async {
            let upgraded = client
                .get(format!("http://{address}/socket.io/?EIO=4&transport=websocket"))
                .header("connection", "Upgrade")
                .header("upgrade", "websocket")
                .header("sec-websocket-version", "13")
                .header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==")
                .header("origin", "http://example.test")
                .send()
                .await
                .unwrap();
            assert_eq!(upgraded.status(), 101);
            assert_eq!(
                upgraded.headers().contains_key("access-control-allow-origin"),
                ctx.backend.config().get().integrations.companion_server_cors_wildcard_enabled
            );
            let mut stream = upgraded.upgrade().await.unwrap();
            assert!(read_packet(&mut stream).await.starts_with('0'));
            stream
        };
        let mut stream = connect().await;
        write_packet(&mut stream, r#"40/api/v1/realtime,{"token":"invalid"}"#).await;
        assert_eq!(read_packet(&mut stream).await, r#"44/api/v1/realtime,{"message":"Authentication not provided or invalid"}"#);
        drop(stream);
        ctx.backend.config().update(|c| c.integrations.companion_server_cors_wildcard_enabled = false).unwrap();
        let mut stream = connect().await;
        write_packet(&mut stream, r#"40/api/v1/realtime,{"token":"example"}"#).await;
        assert!(read_packet(&mut stream).await.starts_with("40/api/v1/realtime,"));
        ctx.player.send_modify(|p| p.volume = 27);
        let update = read_packet(&mut stream).await;
        let data: Value = serde_json::from_str(update.strip_prefix("42/api/v1/realtime,").unwrap()).unwrap();
        assert_eq!(data[0], "state-update");
        assert_eq!(data[1]["player"]["volume"], 27);
        ctx.events.send(Event::PlaylistCreated(Playlist { id: "one".into(), title: "First".into() })).unwrap();
        assert!(read_packet(&mut stream).await.starts_with("42/api/v1/realtime,[\"playlist-created\","));
        ctx.events.send(Event::PlaylistDeleted("one".into())).unwrap();
        assert_eq!(read_packet(&mut stream).await, r#"42/api/v1/realtime,["playlist-deleted","one"]"#);
        ctx.backend.config().update(|c| c.integrations.companion_server_auth_tokens.clear()).unwrap();
        timeout(Duration::from_secs(3), async {
            loop {
                match stream.read_u8().await {
                    Ok(0x88) | Err(_) => break,
                    Ok(_) => {
                        let _ = frame_body(&mut stream).await;
                    }
                }
            }
        })
        .await
        .unwrap();
        publishing.abort();
        io.close().await;
        server.abort();
    }

    async fn write_packet(stream: &mut reqwest::Upgraded, packet: &str) {
        assert!(packet.len() < 126);
        let mut frame = vec![0x81, 0x80 | packet.len() as u8, 0, 0, 0, 0];
        frame.extend(packet.as_bytes());
        stream.write_all(&frame).await.unwrap();
    }

    async fn read_packet(stream: &mut reqwest::Upgraded) -> String {
        timeout(Duration::from_secs(3), async {
            loop {
                assert_eq!(stream.read_u8().await.unwrap(), 0x81);
                let packet = String::from_utf8(frame_body(stream).await).unwrap();
                if packet != "2" {
                    break packet;
                }
                write_packet(stream, "3").await;
            }
        })
        .await
        .unwrap()
    }

    async fn frame_body(stream: &mut reqwest::Upgraded) -> Vec<u8> {
        let length = match stream.read_u8().await.unwrap() {
            126 => stream.read_u16().await.unwrap().into(),
            length @ 0..=125 => usize::from(length),
            _ => panic!("unexpected websocket frame length"),
        };
        let mut bytes = vec![0; length];
        stream.read_exact(&mut bytes).await.unwrap();
        bytes
    }

    async fn wait_until(mut condition: impl FnMut() -> bool) {
        timeout(Duration::from_secs(3), async {
            while !condition() {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }
}

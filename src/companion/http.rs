use std::{
    collections::HashMap,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Json, Router,
    body::to_bytes,
    extract::{ConnectInfo, Request, State},
    http::{HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde_json::{Value, json};
use tokio::{
    sync::{oneshot, watch},
    time::{Instant, timeout},
};

use super::{ASK_TIMEOUT, Context, Pending, hash, hex, random_bytes, stopped_future, token_id, transform_player_state, uuid};
use crate::config::CompanionToken;

const REQUEST_CODE: &str = "/api/v1/auth/requestcode";
const REQUEST_TOKEN: &str = "/api/v1/auth/request";
const COMMAND: &str = "/api/v1/command";
const STATE: &str = "/api/v1/state";
const PLAYLISTS: &str = "/api/v1/playlists";
const MAX_BODY: usize = 1024 * 1024;

struct Code {
    app_id: String,
    app_name: String,
    app_version: String,
    expires: Instant,
}

/// Requests per route and client, with the start of their window.
type Counts = HashMap<(&'static str, String), (Instant, u32)>;

struct Http {
    ctx: Arc<Context>,
    stopped: watch::Receiver<bool>,
    codes: Mutex<HashMap<String, Code>>,
    counts: Mutex<Counts>,
}

pub(super) fn router(ctx: Arc<Context>, stopped: watch::Receiver<bool>) -> Router {
    let http = Arc::new(Http { ctx, stopped, codes: Mutex::default(), counts: Mutex::default() });
    Router::new()
        .route("/metadata", get(|| async { Json(json!({"apiVersions": ["v1"]})) }))
        .route(REQUEST_CODE, post(request_code))
        .route(REQUEST_TOKEN, post(request_token))
        .route(COMMAND, post(command))
        .route(STATE, get(state))
        .route(PLAYLISTS, get(playlists))
        .fallback(not_found)
        .method_not_allowed_fallback(not_found)
        .with_state(http)
}

pub(super) fn cors(router: Router, ctx: Arc<Context>) -> Router {
    router.layer(middleware::from_fn(move |request: Request, next: Next| {
        let wildcard = ctx.backend.config().get().integrations.companion_server_cors_wildcard_enabled;
        async move {
            if !wildcard {
                return next.run(request).await;
            }
            let mut response = if request.method() == Method::OPTIONS {
                let headers = request.headers();
                if [header::ORIGIN, header::ACCESS_CONTROL_REQUEST_METHOD]
                    .iter()
                    .all(|name| headers.get(name).is_some_and(|value| !value.is_empty()))
                {
                    let mut response = StatusCode::NO_CONTENT.into_response();
                    let out = response.headers_mut();
                    out.insert(header::CONTENT_LENGTH, HeaderValue::from_static("0"));
                    out.insert(header::ACCESS_CONTROL_ALLOW_METHODS, HeaderValue::from_static("GET,HEAD,POST"));
                    out.insert(header::VARY, HeaderValue::from_static("Access-Control-Request-Headers"));
                    if let Some(value) = headers.get(header::ACCESS_CONTROL_REQUEST_HEADERS) {
                        out.insert(header::ACCESS_CONTROL_ALLOW_HEADERS, value.clone());
                    }
                    response
                } else {
                    (StatusCode::BAD_REQUEST, "Invalid Preflight Request").into_response()
                }
            } else {
                next.run(request).await
            };
            response.headers_mut().insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
            response
        }
    }))
}

struct ApiError(StatusCode, Option<&'static str>, String);

impl ApiError {
    fn new(status: u16, code: &'static str, message: impl Into<String>) -> Self {
        Self(StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR), Some(code), message.into())
    }
    fn internal(error: impl std::fmt::Display) -> Self {
        log::error!("companion: {error}");
        Self(StatusCode::INTERNAL_SERVER_ERROR, None, "An internal server error occurred".into())
    }
    fn validation(message: impl Into<String>) -> Self {
        Self::new(400, "FST_ERR_VALIDATION", message)
    }
    fn disabled() -> Self {
        Self::new(403, "AUTHORIZATION_DISABLED", "Authorization requests are disabled")
    }
    fn denied() -> Self {
        Self::new(403, "AUTHORIZATION_DENIED", "Authorization request denied")
    }
    fn timed_out() -> Self {
        Self::new(504, "AUTHORIZATION_TIME_OUT", "Authorization timed out")
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut body = json!({"statusCode": self.0.as_u16(), "error": self.0.canonical_reason(), "message": self.2});
        if let Some(code) = self.1 {
            body["code"] = json!(code);
        }
        let mut response = (self.0, Json(body)).into_response();
        if self.1.is_some_and(|code| code.starts_with("FST_ERR_CTP_") && self.0 != StatusCode::UNSUPPORTED_MEDIA_TYPE) {
            response.headers_mut().insert(header::CONNECTION, HeaderValue::from_static("close"));
        }
        response
    }
}

async fn not_found(request: Request) -> Response {
    let method = if request.method() == Method::HEAD { "GET" } else { request.method().as_str() };
    ApiError(StatusCode::NOT_FOUND, None, format!("Route:{method}:{} not found", request.uri())).into_response()
}

struct Rate {
    max: u32,
    remaining: u32,
    reset: u64,
    exceeded: bool,
}

impl Rate {
    fn apply(self, response: impl IntoResponse) -> Response {
        let mut response = if self.exceeded {
            let after = if self.reset == 60 {
                "1 minute".to_owned()
            } else if self.reset == 1 {
                "1 second".to_owned()
            } else {
                format!("{} seconds", self.reset)
            };
            ApiError(StatusCode::TOO_MANY_REQUESTS, None, format!("Rate limit exceeded, retry in {after}")).into_response()
        } else {
            response.into_response()
        };
        let headers = response.headers_mut();
        for (name, value) in [
            ("x-ratelimit-limit", u64::from(self.max)),
            ("x-ratelimit-remaining", u64::from(self.remaining)),
            ("x-ratelimit-reset", self.reset),
        ] {
            headers.insert(name, HeaderValue::from(value));
        }
        if self.exceeded {
            headers.insert(header::RETRY_AFTER, HeaderValue::from(self.reset));
        }
        response
    }
}

impl Http {
    fn limit(&self, route: &'static str, key: String, max: u32, seconds: u64) -> Result<Rate, ApiError> {
        let now = Instant::now();
        let mut counts = self.counts.lock().map_err(|_| ApiError::internal("rate limiter lock unavailable"))?;
        counts.retain(|_, (expires, _)| *expires > now);
        if counts.len() >= 5000
            && !counts.contains_key(&(route, key.clone()))
            && let Some(oldest) = counts.iter().min_by_key(|(_, (expires, _))| *expires).map(|(key, _)| key.clone())
        {
            counts.remove(&oldest);
        }
        let (end, count) = counts.entry((route, key)).or_insert((now + Duration::from_secs(seconds), 0));
        *count = count.saturating_add(1);
        Ok(Rate {
            max,
            remaining: max.saturating_sub(*count),
            reset: (*end - now).as_nanos().div_ceil(1_000_000_000) as u64,
            exceeded: *count > max,
        })
    }

    fn auth(&self, request: &Request) -> Result<String, Response> {
        self.auth_header(request.headers().get(header::AUTHORIZATION))
    }

    fn auth_header(&self, token: Option<&HeaderValue>) -> Result<String, Response> {
        token
            .and_then(|token| token.to_str().ok())
            .and_then(|token| token_id(self.ctx.backend.config(), token))
            .ok_or_else(|| (StatusCode::UNAUTHORIZED, Json(json!({"error": "UNAUTHORIZED"}))).into_response())
    }

    fn pairing_enabled(&self) -> bool {
        !*self.stopped.borrow() && self.ctx.memory.borrow().companion_server_auth_window_enabled
    }
}

fn peer(request: &Request) -> String {
    request.extensions().get::<ConnectInfo<SocketAddr>>().map_or(IpAddr::V4(Ipv4Addr::LOCALHOST), |info| info.0.ip()).to_string()
}

async fn body(request: Request) -> Result<Value, ApiError> {
    let content_type = request.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or_default();
    let mime = content_type.split(';').next().unwrap_or_default().trim();
    let plain = mime.eq_ignore_ascii_case("text/plain");
    let no_mime = mime.is_empty();
    if !no_mime && !plain && !mime.eq_ignore_ascii_case("application/json") {
        return Err(ApiError::new(415, "FST_ERR_CTP_INVALID_MEDIA_TYPE", "Unsupported Media Type"));
    }
    let bytes = to_bytes(request.into_body(), MAX_BODY)
        .await
        .map_err(|_| ApiError::new(413, "FST_ERR_CTP_BODY_TOO_LARGE", "Request body is too large"))?;
    if plain {
        return Ok(Value::String(String::from_utf8_lossy(&bytes).into_owned()));
    }
    if no_mime {
        return if bytes.is_empty() {
            Ok(Value::Null)
        } else {
            Err(ApiError::new(415, "FST_ERR_CTP_INVALID_MEDIA_TYPE", "Unsupported Media Type"))
        };
    }
    if bytes.is_empty() {
        return Err(ApiError::new(
            400,
            "FST_ERR_CTP_EMPTY_JSON_BODY",
            "Body cannot be empty when content-type is set to 'application/json'",
        ));
    }
    fn poisoned(value: &Value) -> bool {
        match value {
            Value::Object(fields) => {
                fields.contains_key("__proto__")
                    || fields.get("constructor").and_then(|v| v.get("prototype")).is_some()
                    || fields.values().any(poisoned)
            }
            Value::Array(values) => values.iter().any(poisoned),
            _ => false,
        }
    }
    match serde_json::from_slice(&bytes) {
        Ok(value) if !poisoned(&value) => Ok(value),
        _ => {
            Err(ApiError::new(400, "FST_ERR_CTP_INVALID_JSON_BODY", "Body is not valid JSON but content-type is set to 'application/json'"))
        }
    }
}

const APP_ID: &str = r"^[a-z0-9_\-]{2,32}$";
const APP_NAME: &str = r"^[\w\W]{2,48}$";
const APP_VERSION: &str = r"^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-((?:0|[1-9]\d*|\d*[a-zA-Z-][0-9a-zA-Z-]*)(?:\.(?:0|[1-9]\d*|\d*[a-zA-Z-][0-9a-zA-Z-]*))*))?(?:\+([0-9a-zA-Z-]+(?:\.[0-9a-zA-Z-]+)*))?$";
const AUTH_CODE: &str = "^[0-9]{4}$";

fn version_valid(version: &str) -> bool {
    let numeric = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) && (s.len() == 1 || !s.starts_with('0'));
    let identifiers = |s: &str, prerelease: bool| {
        s.split('.').all(|part| {
            !part.is_empty()
                && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                && (!prerelease || !part.bytes().all(|b| b.is_ascii_digit()) || numeric(part))
        })
    };
    let (version, build_ok) = version.split_once('+').map_or((version, true), |(v, build)| (v, identifiers(build, false)));
    let (version, pre_ok) = version.split_once('-').map_or((version, true), |(v, pre)| (v, identifiers(pre, true)));
    build_ok && pre_ok && version.split('.').count() == 3 && version.split('.').all(numeric)
}

fn string<'a>(value: &'a Value, field: &str, pattern: &str, valid: impl FnOnce(&str) -> bool) -> Result<&'a str, ApiError> {
    if !value.is_object() {
        return Err(ApiError::validation("body must be object"));
    }
    let field_value = value.get(field).ok_or_else(|| ApiError::validation(format!("body must have required property '{field}'")))?;
    let text = field_value.as_str().ok_or_else(|| ApiError::validation(format!("body/{field} must be string")))?;
    if !valid(text) {
        return Err(ApiError::validation(format!("body/{field} must match pattern \"{pattern}\"")));
    }
    Ok(text)
}

fn coerce_string(value: &Value) -> Option<String> {
    match value {
        Value::String(v) => Some(v.clone()),
        Value::Bool(v) => Some(v.to_string()),
        Value::Number(v) => Some(v.to_string()),
        Value::Null => Some(String::new()),
        v => v.as_array().filter(|v| v.len() == 1).and_then(|v| v.first()).filter(|v| !v.is_array()).and_then(coerce_string),
    }
}

fn pairing_body(value: &mut Value, fields: &[&str]) {
    if let Some(items) = value.as_array()
        && items.len() == 1
        && items[0].is_object()
    {
        *value = items[0].clone();
    }
    for field in fields {
        if let Some(item) = value.get_mut(*field)
            && let Some(s) = coerce_string(item)
        {
            *item = Value::String(s);
        }
    }
}

fn app_id(body: &Value) -> Result<&str, ApiError> {
    string(body, "appId", APP_ID, |v| {
        (2..=32).contains(&v.len()) && v.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
    })
}

async fn request_code(State(http): State<Arc<Http>>, request: Request) -> Result<Response, ApiError> {
    let rate = http.limit(REQUEST_CODE, peer(&request), 5, 60)?;
    if rate.exceeded {
        return Ok(rate.apply(()));
    }
    let result = async {
        let mut value = body(request).await?;
        pairing_body(&mut value, &["appId", "appName", "appVersion"]);
        let app_id = app_id(&value)?.to_owned();
        let app_name = string(&value, "appName", APP_NAME, |v| (2..=48).contains(&v.encode_utf16().count()))?.to_owned();
        let app_version = string(&value, "appVersion", APP_VERSION, version_valid)?.to_owned();
        if !http.pairing_enabled() {
            return Err(ApiError::disabled());
        }
        let mut codes = http.codes.lock().map_err(|_| ApiError::internal("pairing codes lock unavailable"))?;
        let now = Instant::now();
        codes.retain(|_, entry| entry.expires > now);
        let seed = u32::from_le_bytes(random_bytes().map_err(ApiError::internal)?) % 6561;
        // Upstream draws each of the four digits from 0 through 8.
        let code = (0..6561)
            .map(|offset| {
                let n = (seed + offset) % 6561;
                format!("{}{}{}{}", n / 729, n / 81 % 9, n / 9 % 9, n % 9)
            })
            .find(|candidate| !codes.contains_key(candidate))
            .ok_or_else(ApiError::timed_out)?;
        codes.insert(code.clone(), Code { app_id, app_name, app_version, expires: now + Duration::from_secs(60) });
        Ok(Json(json!({"code": code})))
    }
    .await;
    Ok(rate.apply(result))
}

struct Authorization<'a> {
    ctx: &'a Context,
    id: String,
}

impl Drop for Authorization<'_> {
    fn drop(&mut self) {
        if let Ok(mut requests) = self.ctx.companion.0.lock() {
            requests.remove(&self.id);
        }
        self.ctx.backend.close(&self.id);
    }
}

async fn request_token(State(http): State<Arc<Http>>, request: Request) -> Result<Response, ApiError> {
    let rate = http.limit(REQUEST_TOKEN, peer(&request), 5, 60)?;
    if rate.exceeded {
        return Ok(rate.apply(()));
    }
    let result = async {
        let mut value = body(request).await?;
        pairing_body(&mut value, &["appId", "code"]);
        let app_id = app_id(&value)?;
        let code = string(&value, "code", AUTH_CODE, |v| v.len() == 4 && v.bytes().all(|b| b.is_ascii_digit()))?;
        let id = uuid().map_err(ApiError::internal)?;
        let (sender, decision) = oneshot::channel();
        let entry = {
            let mut requests = http.ctx.companion.0.lock().map_err(|_| ApiError::internal("pairing requests lock unavailable"))?;
            if requests.len() >= 5 {
                return Err(ApiError::new(503, "AUTHORIZATION_TOO_MANY", "Too many authorization requests currently active"));
            }
            if !http.pairing_enabled() {
                return Err(ApiError::disabled());
            }
            let mut codes = http.codes.lock().map_err(|_| ApiError::internal("pairing codes lock unavailable"))?;
            if !codes.get(code).is_some_and(|entry| entry.app_id == app_id && entry.expires > Instant::now()) {
                return Err(ApiError::new(400, "AUTHORIZATION_INVALID", "Authorization invalid"));
            }
            let entry = codes.remove(code).ok_or_else(|| ApiError::internal("pairing code missing"))?;
            requests.insert(id.clone(), Pending { app_name: entry.app_name.clone(), code: code.into(), decision: Some(sender) });
            entry
        };
        let _authorization = Authorization { ctx: &http.ctx, id: id.clone() };
        http.ctx.backend.open(&id).map_err(ApiError::internal)?;
        let mut memory = http.ctx.memory.subscribe();
        tokio::select! {
            biased;
            () = stopped_future(http.stopped.clone()) => return Err(ApiError::denied()),
            _ = memory.wait_for(|state| !state.companion_server_auth_window_enabled) => return Err(ApiError::denied()),
            result = timeout(ASK_TIMEOUT, decision) => if !matches!(result, Ok(Ok(true))) { return Err(ApiError::denied()); },
        }
        let token = hex(&random_bytes::<256>().map_err(ApiError::internal)?);
        let stored = CompanionToken {
            app_id: entry.app_id,
            app_name: entry.app_name,
            app_version: entry.app_version,
            id: uuid().map_err(ApiError::internal)?,
            hash: hash(&token),
        };
        let mut grant = Err(ApiError::denied());
        http.ctx.memory.send_if_modified(|memory| {
            if !memory.companion_server_auth_window_enabled || *http.stopped.borrow() {
                return false;
            }
            grant = http
                .ctx
                .backend
                .config()
                .update(move |cfg| {
                    cfg.integrations.companion_server_auth_tokens.retain(|old| old.app_id != stored.app_id);
                    cfg.integrations.companion_server_auth_tokens.push(stored);
                })
                .map_err(ApiError::internal);
            if grant.is_err() {
                return false;
            }
            memory.companion_server_auth_window_enabled = false;
            true
        });
        grant?;
        Ok(Json(json!({"token": token})))
    }
    .await;
    Ok(rate.apply(result))
}

async fn state(State(http): State<Arc<Http>>, request: Request) -> Result<Response, ApiError> {
    let key = match http.auth(&request) {
        Ok(key) => key,
        Err(response) => return Ok(response),
    };
    let rate = http.limit(STATE, key, 1, 5)?;
    if rate.exceeded {
        return Ok(rate.apply(()));
    }
    Ok(rate.apply(Json(transform_player_state(&http.ctx.player.borrow()))))
}

async fn playlists(State(http): State<Arc<Http>>, request: Request) -> Result<Response, ApiError> {
    let key = match http.auth(&request) {
        Ok(key) => key,
        Err(response) => return Ok(response),
    };
    let rate = http.limit(PLAYLISTS, key, 1, 30)?;
    if rate.exceeded {
        return Ok(rate.apply(()));
    }
    let result = tokio::select! {
        result = timeout(Duration::from_secs(10), http.ctx.backend.playlists()) => result,
        () = stopped_future(http.stopped.clone()) => return Ok(rate.apply(ApiError::new(503, "YOUTUBE_MUSIC_UNVAILABLE", "YouTube Music is currently unvailable"))),
    };
    Ok(rate.apply(match result {
        Ok(Ok(playlists)) => Ok(Json(playlists)),
        result => {
            if let Ok(Err(error)) = result {
                log::warn!("companion playlist retrieval: {error}");
            }
            Err(ApiError::new(504, "YOUTUBE_MUSIC_TIME_OUT", "Response from YouTube Music took too long"))
        }
    }))
}

async fn command(State(http): State<Arc<Http>>, request: Request) -> Result<Response, ApiError> {
    // Fastify validates the body before this route's authentication and rate-limit hooks.
    let authorization = request.headers().get(header::AUTHORIZATION).cloned();
    let value = body(request).await?;
    let (command, data) = validate_command(&value)?;
    let key = match http.auth_header(authorization.as_ref()) {
        Ok(key) => key,
        Err(response) => return Ok(response),
    };
    let rate = http.limit(COMMAND, key, 2, 1)?;
    if rate.exceeded {
        return Ok(rate.apply(()));
    }
    let result = execute_command(&http.ctx, command, data);
    Ok(rate.apply(result.map(|()| StatusCode::NO_CONTENT)))
}

fn number(value: &Value) -> Option<Value> {
    let n = match value {
        Value::Bool(v) => f64::from(u8::from(*v)),
        Value::Null => 0.0,
        Value::Number(n) => n.as_f64()?,
        Value::String(v) if !v.is_empty() => {
            let s = v.trim();
            if s.is_empty() {
                0.0
            } else if let Some(s) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
                u64::from_str_radix(s, 16).ok()? as f64
            } else if let Some(s) = s.strip_prefix("0b").or_else(|| s.strip_prefix("0B")) {
                u64::from_str_radix(s, 2).ok()? as f64
            } else if let Some(s) = s.strip_prefix("0o").or_else(|| s.strip_prefix("0O")) {
                u64::from_str_radix(s, 8).ok()? as f64
            } else {
                s.parse::<f64>().ok()?
            }
        }
        Value::Array(items) if items.len() == 1 && !items[0].is_array() => return number(&items[0]),
        _ => return None,
    };
    if !n.is_finite() {
        return None;
    }
    if n >= 0.0 && n <= f64::from(u32::MAX) && n.fract() == 0.0 { Some(json!(n as u32)) } else { Some(json!(n)) }
}

fn validate_command(value: &Value) -> Result<(&'static str, Option<Value>), ApiError> {
    const COMMANDS: [&str; 19] = [
        "playPause",
        "play",
        "pause",
        "volumeUp",
        "volumeDown",
        "setVolume",
        "mute",
        "unmute",
        "seekTo",
        "next",
        "previous",
        "repeatMode",
        "shuffle",
        "playQueueIndex",
        "changeVideo",
        "toggleLike",
        "toggleDislike",
        "queueAdd",
        "queueRemove",
    ];
    let commands = COMMANDS.into_iter().chain(["queueMove"]);
    if let Some(list) = value.as_array()
        && list.len() == 1
        && list[0].is_object()
    {
        return validate_command(&list[0]);
    }
    let command = value.get("command").and_then(Value::as_str);
    let mut errors = Vec::new();
    for name in commands {
        let needs_data = matches!(
            name,
            "setVolume" | "seekTo" | "repeatMode" | "playQueueIndex" | "changeVideo" | "queueAdd" | "queueRemove" | "queueMove"
        );
        let data = value.get("data");
        let error = if !value.is_object() {
            "body must be object".into()
        } else if value.get("command").is_none() {
            "body must have required property 'command'".into()
        } else if needs_data && data.is_none() {
            "body must have required property 'data'".into()
        } else if command != Some(name) {
            "body/command must be equal to constant".into()
        } else if !needs_data {
            return Ok((name, None));
        } else {
            match schema_data(name, data.unwrap_or(&Value::Null)) {
                Ok(data) => return Ok((name, Some(data))),
                Err(error) => error,
            }
        };
        errors.push(error);
    }
    errors.push("body must match a schema in anyOf".into());
    Err(ApiError::validation(errors.join(", ")))
}

fn schema_data(command: &str, value: &Value) -> Result<Value, String> {
    fn bounded(value: &Value, path: &str, max: f64) -> Result<Value, String> {
        let n = number(value).ok_or_else(|| format!("body{path} must be number"))?;
        let actual = n.as_f64().ok_or_else(|| format!("body{path} must be number"))?;
        if actual > max {
            return Err(format!("body{path} must be <= {max}"));
        }
        if actual < 0.0 {
            return Err(format!("body{path} must be >= 0"));
        }
        Ok(n)
    }
    if command == "repeatMode" {
        return if matches!(value.as_f64(), Some(-1.0 | 0.0 | 1.0 | 2.0)) {
            Ok(value.clone())
        } else {
            Err("body/data must be equal to constant, body/data must be equal to constant, body/data must be equal to constant, body/data must be equal to constant, body/data must match a schema in anyOf".into())
        };
    }
    if !matches!(command, "changeVideo" | "queueAdd" | "queueMove") {
        return bounded(value, "/data", if command == "setVolume" { 100.0 } else { f64::INFINITY });
    }
    let value = if let Some(list) = value.as_array()
        && list.len() == 1
    {
        &list[0]
    } else {
        value
    };
    if !value.is_object() {
        return Err("body/data must be object".into());
    }
    let mut data = json!({});
    for field in match command {
        "queueAdd" => &["index"][..],
        "queueMove" => &["fromIndex", "toIndex"],
        _ => &[],
    } {
        if value.get(*field).is_none() {
            return Err(format!("body/data must have required property '{field}'"));
        }
    }
    if command != "queueMove" {
        for field in ["videoId", "playlistId"] {
            if let Some(raw) = value.get(field) {
                data[field] = json!(coerce_string(raw).ok_or_else(|| format!("body/data/{field} must be string"))?);
            }
        }
    }
    for field in match command {
        "queueAdd" => &["index"][..],
        "queueMove" => &["fromIndex", "toIndex"],
        _ => &[],
    } {
        data[*field] = bounded(&value[*field], &format!("/data/{field}"), f64::INFINITY)?;
    }
    Ok(data)
}

fn execute_command(ctx: &Context, command: &str, mut data: Option<Value>) -> Result<(), ApiError> {
    let mut command = command;
    let value = data.as_ref().unwrap_or(&Value::Null);
    let player = ctx.player.borrow().clone();
    let check_index = |index: &Value, max: f64| {
        if index.as_f64().is_some_and(|index| index > max) {
            return Err(ApiError::new(400, "INVALID_QUEUE_INDEX", format!("'{index}' is an invalid queue index for the current queue")));
        }
        Ok(())
    };
    match command {
        "seekTo" if player.video_details.is_some_and(|video| value.as_f64().is_some_and(|n| n > f64::from(video.duration_seconds))) => {
            return Err(ApiError::new(400, "INVALID_SEEK_POSITION", format!("Seek position '{value}' is invalid")));
        }
        "repeatMode" => {
            data = Some(json!(match value.as_f64() {
                Some(0.0) => "NONE",
                Some(1.0) => "ALL",
                Some(2.0) => "ONE",
                _ => return Err(ApiError::new(400, "INVALID_REPEAT_MODE", format!("Repeat mode '{value}' cannot be set"))),
            }));
        }
        "changeVideo" => {
            if value.get("videoId").is_none() && value.get("playlistId").is_none() {
                return Err(ApiError::new(400, "INVALID_CHANGE_REQUEST", "'videoId', 'playlistId', or both must be provided"));
            }
            command = "navigate";
            data = Some(json!({"watchEndpoint": value}));
        }
        "queueAdd" if value.get("videoId").is_some() == value.get("playlistId").is_some() => {
            return Err(ApiError::new(400, "INVALID_QUEUE_ADD_REQUEST", "'videoId' or 'playlistId', must be provided"));
        }
        _ => {}
    }
    if let Some(queue) = &player.queue {
        let value = data.as_ref().unwrap_or(&Value::Null);
        let len = queue.items.len() as f64;
        match command {
            "playQueueIndex" => check_index(value, len + queue.automix_items.len() as f64 - 1.0)?,
            "queueAdd" => check_index(&value["index"], len)?,
            "queueRemove" => check_index(value, len - 1.0)?,
            "queueMove" => {
                check_index(&value["fromIndex"], len - 1.0)?;
                check_index(&value["toIndex"], len - 1.0)?;
            }
            _ => {}
        }
    }
    ctx.backend.execute(command, data).map_err(|error| {
        log::warn!("companion player command failed: {error}");
        ApiError::new(503, "YOUTUBE_MUSIC_UNVAILABLE", "YouTube Music is currently unvailable")
    })
}

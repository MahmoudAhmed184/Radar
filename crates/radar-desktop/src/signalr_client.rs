use crate::actions::validate_external_url;
use chrono::{DateTime, Utc};
use radar_core::{
    Platform, ScrapedJob, parse_budget_details, parse_offers_count, resolve_nullable_posted_at,
};
use rand::RngExt;
use serde::Deserialize;
use std::collections::BTreeSet;
use std::time::Duration;
use thiserror::Error;
use tracing::warn;
use url::Url;
use wreq::Client;
use wreq::ws::WebSocket;
use wreq::ws::message::Message;

pub const DEFAULT_SIGNALR_HUB_PATH: &str = "/jobNotificationHub";
pub const SIGNALR_RS: char = '\x1e';
pub const SIGNALR_HANDSHAKE: &str = "{\"protocol\":\"json\",\"version\":1}\x1e";
pub const DEFAULT_SIGNALR_PROVIDERS: [Platform; 3] =
    [Platform::Mostaql, Platform::Khamsat, Platform::Nafezly];

/// Configurable timeouts and reconnect bounds for the SignalR client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignalRClientConfig {
    pub connect_timeout: Duration,
    pub request_timeout: Duration,
    pub inactivity_timeout: Duration,
    pub min_backoff: Duration,
    pub max_backoff: Duration,
}

impl Default for SignalRClientConfig {
    fn default() -> Self {
        Self {
            connect_timeout: Duration::from_secs(10),
            request_timeout: Duration::from_secs(15),
            inactivity_timeout: Duration::from_secs(45),
            min_backoff: Duration::from_secs(2),
            max_backoff: Duration::from_secs(30),
        }
    }
}

/// Errors raised during SignalR HTTP discovery, negotiation, or SignalR WebSocket communication.
#[derive(Debug, Error)]
pub enum SignalRError {
    #[error("HTTP error contacting SignalR server: {0}")]
    Http(String),
    #[error("SignalR server returned HTTP {status}: {body}")]
    ServerStatus { status: u16, body: String },
    #[error("failed to decode SignalR response: {0}")]
    Decode(String),
    #[error("SignalR server did not advertise the WebSockets transport")]
    WebSocketsNotSupported,
    #[error("SignalR negotiate response missing connectionToken and connectionId")]
    MissingConnectionToken,
    #[error("invalid SignalR WebSocket URL: {0}")]
    InvalidUrl(String),
    #[error("SignalR WebSocket error: {0}")]
    WebSocket(String),
    #[error("SignalR handshake failed: {0}")]
    HandshakeFailed(String),
    #[error("SignalR connection timed out after {0:?} of inactivity")]
    InactivityTimeout(Duration),
    #[error("SignalR connection closed by server")]
    Closed,
}

/// Explicit SignalR server connection lifecycle exposed to Settings and the sidebar footer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignalRConnectionState {
    NotConfigured,
    Disconnected,
    Connecting {
        url: String,
    },
    Connected {
        url: String,
        providers: BTreeSet<Platform>,
    },
    Error {
        url: String,
        message: String,
    },
}

/// Decoded SignalR JSON-v1 frame record.
#[derive(Debug, Clone, PartialEq)]
pub enum SignalRRecord {
    HandshakeOk,
    HandshakeError(String),
    Event(SignalREvent),
    Ignored,
}

/// Parsed SignalR hub event or control frame.
#[derive(Debug, Clone, PartialEq)]
pub enum SignalREvent {
    Connected,
    NewJobsDetected {
        timestamp: Option<String>,
        jobs: Vec<serde_json::Value>,
    },
    AdminMessageReceived {
        title: String,
        body: String,
        url: Option<String>,
    },
    Ping,
    Close {
        error: Option<String>,
        allow_reconnect: bool,
    },
    Other,
}

/// Raw job item inside a `NewJobsDetected` batch payload.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct SignalRJobPayload {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(
        default,
        rename = "platformId",
        alias = "platform_id",
        alias = "platform"
    )]
    pub platform_id: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub budget: Option<String>,
    #[serde(default, rename = "bidsText", alias = "bids_text", alias = "bids")]
    pub bids_text: Option<String>,
    #[serde(default, rename = "postedAt", alias = "posted_at")]
    pub posted_at: Option<String>,
    #[serde(default)]
    pub time: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub category: Option<String>,
}

/// Validates a relative SignalR hub path returned by SignalR `GET /health`.
/// Accepts only a single leading `/` (not `//`), no `..` path segment, no query string,
/// no fragment, no backslashes, and no whitespace/control chars.
/// Falls back to `/jobNotificationHub` otherwise.
pub fn validate_hub_path(raw: Option<&str>) -> String {
    let Some(raw) = raw else {
        return DEFAULT_SIGNALR_HUB_PATH.to_string();
    };
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || !trimmed.starts_with('/')
        || trimmed.starts_with("//")
        || trimmed.contains('?')
        || trimmed.contains('#')
        || trimmed.contains('\\')
        || trimmed.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return DEFAULT_SIGNALR_HUB_PATH.to_string();
    }
    if trimmed.split('/').any(|seg| seg == "..") {
        return DEFAULT_SIGNALR_HUB_PATH.to_string();
    }
    let normalized = trimmed.trim_end_matches('/');
    if normalized.is_empty() || normalized == "/" {
        return DEFAULT_SIGNALR_HUB_PATH.to_string();
    }
    normalized.to_string()
}

/// Splits a raw SignalR WebSocket text frame on ASCII record separator `0x1e`,
/// omitting empty trailing segments.
pub fn split_signalr_records(frame: &str) -> Vec<&str> {
    frame
        .split(SIGNALR_RS)
        .filter(|part| !part.is_empty())
        .collect()
}

/// Builds a `ws://` or `wss://` SignalR hub URL carrying `?id=...` properly percent-encoded.
pub fn build_signalr_ws_url(
    base_url: &str,
    hub_path: &str,
    connection_token: Option<&str>,
    connection_id: Option<&str>,
) -> Result<String, SignalRError> {
    let token = connection_token
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| connection_id.map(str::trim).filter(|s| !s.is_empty()))
        .ok_or(SignalRError::MissingConnectionToken)?;

    let base = base_url.trim().trim_end_matches('/');
    let mut parsed = Url::parse(&format!("{base}{hub_path}"))
        .map_err(|e| SignalRError::InvalidUrl(e.to_string()))?;
    let ws_scheme = match parsed.scheme() {
        "http" => "ws",
        "https" => "wss",
        "ws" | "wss" => parsed.scheme(),
        other => {
            return Err(SignalRError::InvalidUrl(format!(
                "unsupported scheme '{other}'"
            )));
        }
    };
    let ws_scheme = ws_scheme.to_string();
    parsed
        .set_scheme(&ws_scheme)
        .map_err(|_| SignalRError::InvalidUrl("failed to switch scheme to ws/wss".into()))?;
    parsed.query_pairs_mut().append_pair("id", token);
    Ok(parsed.into())
}

/// Jittered exponential backoff bounded between `min` (default 2s) and `max` (default 30s).
/// Caller resets `attempt = 0` only after a valid SignalR handshake succeeds.
pub fn jittered_backoff_duration(attempt: u32, min: Duration, max: Duration) -> Duration {
    let min_ms = min.as_millis() as f64;
    let max_ms = max.as_millis().max(min.as_millis()) as f64;
    let factor = 2_f64.powi(attempt.min(10) as i32);
    let cap = (min_ms * factor).min(max_ms);
    let jitter: f64 = rand::rng().random_range(0.75_f64..=1.0_f64);
    let chosen = (cap * jitter).clamp(min_ms, max_ms);
    Duration::from_millis(chosen.round() as u64)
}

/// Parses one JSON record from a SignalR frame.
pub fn parse_signalr_record(raw: &str, expect_handshake: bool) -> SignalRRecord {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(raw) else {
        warn!(record = %raw, "ignoring malformed SignalR JSON record");
        return SignalRRecord::Ignored;
    };
    let Some(obj) = val.as_object() else {
        return SignalRRecord::Ignored;
    };

    if expect_handshake && !obj.contains_key("type") {
        if let Some(err) = obj.get("error").and_then(|v| v.as_str()) {
            return SignalRRecord::HandshakeError(err.to_string());
        }
        return SignalRRecord::HandshakeOk;
    }

    let msg_type = obj.get("type").and_then(|v| v.as_u64()).unwrap_or(0);
    match msg_type {
        6 => SignalRRecord::Event(SignalREvent::Ping),
        7 => SignalRRecord::Event(SignalREvent::Close {
            error: obj
                .get("error")
                .and_then(|v| v.as_str())
                .map(ToOwned::to_owned),
            allow_reconnect: obj
                .get("allowReconnect")
                .and_then(|v| v.as_bool())
                .unwrap_or(true),
        }),
        1 => {
            let target = obj
                .get("target")
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            let args = obj
                .get("arguments")
                .and_then(|v| v.as_array())
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            SignalRRecord::Event(parse_invocation(target, args))
        }
        _ => SignalRRecord::Event(SignalREvent::Other),
    }
}

fn parse_invocation(target: &str, args: &[serde_json::Value]) -> SignalREvent {
    match target {
        "Connected" => SignalREvent::Connected,
        "Pong" => SignalREvent::Other,
        "NewJobsDetected" => parse_new_jobs_detected(args),
        "AdminMessageReceived" => parse_admin_message(args),
        _ => SignalREvent::Other,
    }
}

fn parse_new_jobs_detected(args: &[serde_json::Value]) -> SignalREvent {
    let Some(first) = args.first() else {
        return SignalREvent::NewJobsDetected {
            timestamp: None,
            jobs: Vec::new(),
        };
    };
    if let Some(obj) = first.as_object() {
        let timestamp = obj
            .get("timestamp")
            .or_else(|| obj.get("Timestamp"))
            .and_then(|v| v.as_str())
            .map(ToOwned::to_owned);
        let jobs = obj
            .get("jobs")
            .or_else(|| obj.get("Jobs"))
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        return SignalREvent::NewJobsDetected { timestamp, jobs };
    }
    if let Some(arr) = first.as_array() {
        return SignalREvent::NewJobsDetected {
            timestamp: None,
            jobs: arr.clone(),
        };
    }
    SignalREvent::NewJobsDetected {
        timestamp: None,
        jobs: Vec::new(),
    }
}

fn parse_admin_message(args: &[serde_json::Value]) -> SignalREvent {
    let Some(first) = args.first() else {
        return SignalREvent::AdminMessageReceived {
            title: String::new(),
            body: String::new(),
            url: None,
        };
    };
    if let Some(s) = first.as_str() {
        return SignalREvent::AdminMessageReceived {
            title: String::new(),
            body: s.to_string(),
            url: None,
        };
    }
    let Some(obj) = first.as_object() else {
        return SignalREvent::AdminMessageReceived {
            title: String::new(),
            body: String::new(),
            url: None,
        };
    };
    let get_str = |keys: &[&str]| -> Option<String> {
        for key in keys {
            if let Some(v) = obj.get(*key).and_then(|x| x.as_str()) {
                return Some(v.to_string());
            }
        }
        None
    };
    SignalREvent::AdminMessageReceived {
        title: get_str(&["title", "Title"]).unwrap_or_default(),
        body: get_str(&["body", "Body", "message", "Message", "content", "Content"])
            .unwrap_or_default(),
        url: get_str(&["url", "Url", "link", "Link"]),
    }
}

/// Converts a single raw JSON item inside `NewJobsDetected.jobs` into a `ScrapedJob`.
/// Returns `None` (with a warning) for unknown platforms or malformed records so valid
/// items in the same batch are never dropped.
/// Leaves `posted_at = None` when unparseable (ADR 0001 C6).
pub fn map_signalr_job_value(
    value: &serde_json::Value,
    batch_scraped_at: DateTime<Utc>,
) -> Option<ScrapedJob> {
    let payload: SignalRJobPayload = match serde_json::from_value(value.clone()) {
        Ok(p) => p,
        Err(err) => {
            warn!(error = %err, "skipping malformed SignalR job payload");
            return None;
        }
    };
    map_signalr_job(&payload, batch_scraped_at)
}

/// Converts a typed [`SignalRJobPayload`] into a [`ScrapedJob`].
pub fn map_signalr_job(
    payload: &SignalRJobPayload,
    batch_scraped_at: DateTime<Utc>,
) -> Option<ScrapedJob> {
    let platform_raw = payload.platform_id.as_deref().unwrap_or_default().trim();
    let Ok(platform) = platform_raw.parse::<Platform>() else {
        warn!(platform_id = %platform_raw, "skipping SignalR job with unknown platformId");
        return None;
    };

    let external_id = payload.id.as_deref().unwrap_or_default().trim();
    let title = payload.title.as_deref().unwrap_or_default().trim();
    let url_raw = payload.url.as_deref().unwrap_or_default().trim();
    if external_id.is_empty() || title.is_empty() || url_raw.is_empty() {
        warn!(
            platform = %platform,
            id = %external_id,
            "skipping malformed SignalR job with empty id, title, or url"
        );
        return None;
    }
    let Ok(url) = validate_external_url(url_raw) else {
        warn!(
            platform = %platform,
            id = %external_id,
            url = %url_raw,
            "skipping SignalR job with invalid or non-http(s) url"
        );
        return None;
    };

    let budget = payload
        .budget
        .as_deref()
        .map(parse_budget_details)
        .unwrap_or_default();
    let offers_count = payload.bids_text.as_deref().and_then(parse_offers_count);
    let posted_raw = payload
        .posted_at
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| payload.time.as_deref().filter(|s| !s.trim().is_empty()))
        .map(ToOwned::to_owned);
    let posted_at = resolve_nullable_posted_at(posted_raw.as_deref(), batch_scraped_at);

    Some(ScrapedJob {
        platform,
        external_id: external_id.to_string(),
        title: title.to_string(),
        description: payload.description.clone().unwrap_or_default(),
        url,
        budget_min: budget.min,
        budget_max: budget.max,
        currency: budget.currency,
        budget_raw: budget.raw,
        category: payload.category.clone().filter(|c| !c.trim().is_empty()),
        skills: payload
            .tags
            .iter()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .collect(),
        offers_count,
        project_type: None,
        renew_every: None,
        renew_raw: None,
        duration_raw: None,
        duration_days: None,
        project_status: None,
        client_metrics_json: None,
        posted_at,
        posted_raw,
        scraped_at: batch_scraped_at,
    })
}

/// Calls `GET {base}/health` and returns a validated relative `hubPath`
/// (falling back to `/jobNotificationHub` when absent or invalid).
pub async fn fetch_health_hub_path(
    client: &Client,
    base_url: &str,
    timeout: Duration,
) -> Result<String, SignalRError> {
    let url = format!("{}/health", base_url.trim().trim_end_matches('/'));
    let resp = client
        .get(&url)
        .timeout(timeout)
        .send()
        .await
        .map_err(|e| SignalRError::Http(e.to_string()))?;
    let status = resp.status().as_u16();
    let text = resp
        .text()
        .await
        .map_err(|e| SignalRError::Http(e.to_string()))?;
    if !(200..300).contains(&status) {
        return Err(SignalRError::ServerStatus { status, body: text });
    }
    let hub_path = serde_json::from_str::<serde_json::Value>(&text)
        .ok()
        .and_then(|v| {
            v.get("hubPath")
                .or_else(|| v.get("hub_path"))
                .and_then(|p| p.as_str())
                .map(ToOwned::to_owned)
        });
    Ok(validate_hub_path(hub_path.as_deref()))
}

/// Calls `GET {base}/api/providers`. Falls back to Mostaql, Khamsat, and Nafezly
/// if the request fails or returns invalid JSON.
pub async fn fetch_providers(
    client: &Client,
    base_url: &str,
    timeout: Duration,
) -> BTreeSet<Platform> {
    let fallback = || DEFAULT_SIGNALR_PROVIDERS.into_iter().collect();
    let url = format!("{}/api/providers", base_url.trim().trim_end_matches('/'));
    let resp = match client.get(&url).timeout(timeout).send().await {
        Ok(r) => r,
        Err(err) => {
            warn!(url = %url, error = %err, "SignalR /api/providers failed; falling back to defaults");
            return fallback();
        }
    };
    let status = resp.status().as_u16();
    if !(200..300).contains(&status) {
        warn!(url = %url, status, "SignalR /api/providers returned non-2xx; falling back to defaults");
        return fallback();
    }
    let text = match resp.text().await {
        Ok(t) => t,
        Err(err) => {
            warn!(url = %url, error = %err, "failed to read SignalR /api/providers body; falling back to defaults");
            return fallback();
        }
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&text) else {
        warn!(url = %url, "invalid JSON from SignalR /api/providers; falling back to defaults");
        return fallback();
    };
    parse_providers_json(&val).unwrap_or_else(|| {
        warn!(url = %url, "unrecognized schema from SignalR /api/providers; falling back to defaults");
        fallback()
    })
}

fn parse_providers_json(val: &serde_json::Value) -> Option<BTreeSet<Platform>> {
    let list = if let Some(arr) = val.as_array() {
        arr
    } else {
        val.get("providers")
            .or_else(|| val.get("Providers"))
            .and_then(|v| v.as_array())?
    };
    let mut set = BTreeSet::new();
    for item in list {
        let raw_id = if let Some(s) = item.as_str() {
            Some(s)
        } else if let Some(obj) = item.as_object() {
            obj.get("id")
                .or_else(|| obj.get("Id"))
                .or_else(|| obj.get("platformId"))
                .or_else(|| obj.get("platform_id"))
                .or_else(|| obj.get("name"))
                .or_else(|| obj.get("Name"))
                .and_then(|v| v.as_str())
        } else {
            None
        };
        if let Some(id) = raw_id
            && let Ok(plat) = id.parse::<Platform>()
        {
            set.insert(plat);
        }
    }
    Some(set)
}

#[derive(Debug, Deserialize)]
struct NegotiateResponse {
    #[serde(default, rename = "connectionToken")]
    connection_token: Option<String>,
    #[serde(default, rename = "connectionId")]
    connection_id: Option<String>,
    #[serde(default, rename = "availableTransports")]
    available_transports: Vec<AvailableTransport>,
}

#[derive(Debug, Deserialize)]
struct AvailableTransport {
    #[serde(default)]
    transport: String,
}

/// Calls `POST {base}{hubPath}/negotiate?negotiateVersion=1`, verifies `WebSockets` is
/// advertised, and returns the resolved `ws://` / `wss://` URL.
pub async fn negotiate_signalr(
    client: &Client,
    base_url: &str,
    hub_path: &str,
    timeout: Duration,
) -> Result<String, SignalRError> {
    let base = base_url.trim().trim_end_matches('/');
    let url = format!("{base}{hub_path}/negotiate?negotiateVersion=1");
    let resp = client
        .post(&url)
        .timeout(timeout)
        .send()
        .await
        .map_err(|e| SignalRError::Http(e.to_string()))?;
    let status = resp.status().as_u16();
    let text = resp
        .text()
        .await
        .map_err(|e| SignalRError::Http(e.to_string()))?;
    if !(200..300).contains(&status) {
        return Err(SignalRError::ServerStatus { status, body: text });
    }
    let negotiated: NegotiateResponse =
        serde_json::from_str(&text).map_err(|e| SignalRError::Decode(e.to_string()))?;
    let has_ws = negotiated
        .available_transports
        .iter()
        .any(|t| t.transport.eq_ignore_ascii_case("WebSockets"));
    if !has_ws {
        return Err(SignalRError::WebSocketsNotSupported);
    }
    build_signalr_ws_url(
        base,
        hub_path,
        negotiated.connection_token.as_deref(),
        negotiated.connection_id.as_deref(),
    )
}

/// Opens a SignalR JSON-v1 WebSocket using `wreq`'s built-in WebSocket support, completes
/// the initial `{}` handshake, and returns the live socket plus any coalesced events
/// that arrived in the same text frame immediately after `{}`.
pub async fn connect_and_handshake(
    client: &Client,
    ws_url: &str,
    inactivity_timeout: Duration,
) -> Result<(WebSocket, Vec<SignalREvent>), SignalRError> {
    let mut ws = client
        .websocket(ws_url)
        .send()
        .await
        .map_err(|e| SignalRError::WebSocket(e.to_string()))?
        .into_websocket()
        .await
        .map_err(|e| SignalRError::WebSocket(e.to_string()))?;

    ws.send(Message::text(SIGNALR_HANDSHAKE))
        .await
        .map_err(|e| SignalRError::WebSocket(e.to_string()))?;

    let frame = tokio::time::timeout(inactivity_timeout, ws.recv())
        .await
        .map_err(|_| SignalRError::InactivityTimeout(inactivity_timeout))?;

    let Some(msg_res) = frame else {
        return Err(SignalRError::Closed);
    };
    let msg = msg_res.map_err(|e| SignalRError::WebSocket(e.to_string()))?;
    let text = match msg {
        Message::Text(t) => t,
        Message::Close(_) => return Err(SignalRError::Closed),
        other => {
            return Err(SignalRError::HandshakeFailed(format!(
                "expected text handshake response, got {other:?}"
            )));
        }
    };

    let records = split_signalr_records(&text);
    let Some((first, rest)) = records.split_first() else {
        return Err(SignalRError::HandshakeFailed(
            "empty handshake response frame".into(),
        ));
    };
    match parse_signalr_record(first, true) {
        SignalRRecord::HandshakeOk => {}
        SignalRRecord::HandshakeError(err) => return Err(SignalRError::HandshakeFailed(err)),
        other => {
            return Err(SignalRError::HandshakeFailed(format!(
                "unexpected handshake response: {other:?}"
            )));
        }
    }

    let mut trailing = Vec::new();
    for rec in rest {
        if let SignalRRecord::Event(ev) = parse_signalr_record(rec, false) {
            trailing.push(ev);
        }
    }
    Ok((ws, trailing))
}

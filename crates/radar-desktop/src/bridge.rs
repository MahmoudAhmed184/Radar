use crate::actions::{
    AutofillDispatchOutcome, BridgeDispatchPort, BridgeDispatchResult, PrefillTransportPort,
};
use crate::form_limits::PrefillFormLimitsCache;
use crate::secrets::SecretStore;
use chrono::Utc;
use radar_core::{
    AUTH_FETCH_TIMEOUT_MS, AUTOFILL_TTL_MS, AiGeneratePayload, AiGenerateStatus, AuthFetchPayload,
    AuthFetchStatus, AutofillFieldResult, AutofillProposalPayload, AutofillStatus,
    BRIDGE_AUTH_TIMEOUT_SECS, BRIDGE_CLOSE_AUTH_FAILED, BRIDGE_CLOSE_DISPLACED,
    BRIDGE_KEEPALIVE_SECS, BRIDGE_PROTOCOL_VERSION, BridgeCommandKind, BridgeMessage, BridgeTarget,
    Platform, PrefillFormLimits, SubmitBlockReason, constant_time_eq, is_allowed_auth_fetch,
    is_allowed_extension_origin,
};
use radar_storage::DesktopStore;
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, mpsc, oneshot, watch};
use tracing::{info, warn};

const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
/// Maximum reassembled RFC 6455 message size. Must exceed `AUTH_FETCH_MAX_BYTES` (2 MiB)
/// with headroom for JSON string escaping of large HTML documents.
const MAX_WS_MESSAGE_BYTES: usize = 6 * 1024 * 1024;
const MAX_WS_FRAME_BYTES: usize = MAX_WS_MESSAGE_BYTES;

/// Live status snapshot of the loopback WebSocket bridge exposed to Settings -> Bridge.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BridgeServerStatus {
    pub running: bool,
    pub connected: bool,
    pub pinned_origin: Option<String>,
    pub last_error: Option<String>,
}

/// Live desired configuration for the restartable loopback bridge supervisor (#93).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BridgeRuntimeConfig {
    pub enabled: bool,
    pub port: u16,
}

/// Lifecycle events emitted by [`run_bridge_supervisor`] for UI status/toast updates (#93).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BridgeSupervisorEvent {
    Bound { port: u16 },
    BindFailed { port: u16, error: String },
    Stopped,
}

struct ActiveClient {
    conn_id: u64,
    outbound: mpsc::UnboundedSender<OutboundFrame>,
}

enum OutboundFrame {
    Text(String),
    Pong(Vec<u8>),
    Close(u16, String),
}

/// Outcome returned when dispatching an `auth_fetch` command through the bridge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthFetchDispatchResult {
    Response {
        request_id: String,
        status: AuthFetchStatus,
        http_status: Option<u16>,
        content_type: Option<String>,
        final_url: Option<String>,
        body: Option<String>,
        login_detected: bool,
        challenge_detected: bool,
        retry_after_ms: Option<u64>,
        error: Option<String>,
    },
    Offline,
    Expired,
}

/// Outcome returned when dispatching an `autofill_proposal` command through the bridge.
#[derive(Debug, Clone, PartialEq)]
pub enum AutofillDispatchResult {
    Result {
        request_id: String,
        status: AutofillStatus,
        fields: Vec<AutofillFieldResult>,
        form_limits: Option<PrefillFormLimits>,
        submit_block_reason: Option<SubmitBlockReason>,
        tab_url: Option<String>,
        error: Option<String>,
    },
    Offline,
    Expired,
}

enum PendingBridgeJob {
    AiGenerate {
        tx: oneshot::Sender<BridgeDispatchResult>,
        target: BridgeTarget,
        auto_click: bool,
    },
    AuthFetch {
        tx: oneshot::Sender<AuthFetchDispatchResult>,
    },
    AutofillProposal {
        tx: oneshot::Sender<AutofillDispatchResult>,
        platform: Platform,
        job_key: Option<String>,
    },
}

struct BridgeInner {
    status: BridgeServerStatus,
    next_conn_id: u64,
    active: Option<ActiveClient>,
    pending: HashMap<String, PendingBridgeJob>,
    auth_timeout: Duration,
    keepalive_interval: Duration,
    job_ttl: Duration,
    preferred_browser: String,
}

/// Canonical `#14` loopback WebSocket bridge server hosted inside `radar-desktop`.
#[derive(Clone)]
pub struct BridgeServer {
    inner: Arc<Mutex<BridgeInner>>,
    store: DesktopStore,
    secrets: SecretStore,
    connected_notify: Arc<Notify>,
    form_limits_cache: PrefillFormLimitsCache,
    /// Serializes Web Bridge `ai_generate` calls so concurrent callers do not fight over
    /// active chat tabs or Claude/ChatGPT single-response UI locks.
    ai_bridge_gate: Arc<tokio::sync::Semaphore>,
    /// Serializes cold-launching the browser so concurrent callers never spawn duplicate windows.
    /// Lock ordering invariant: `ai_bridge_gate` -> `launch_gate`.
    launch_gate: Arc<tokio::sync::Mutex<()>>,
}

impl BridgeServer {
    pub fn new(store: DesktopStore, secrets: SecretStore) -> Self {
        let pinned = store
            .get_ai_settings()
            .ok()
            .and_then(|s| s.bridge_pinned_origin);
        let preferred_browser = store
            .get_sync_state()
            .ok()
            .map(|s| s.preferred_browser)
            .unwrap_or_default();
        Self {
            inner: Arc::new(Mutex::new(BridgeInner {
                status: BridgeServerStatus {
                    pinned_origin: pinned,
                    ..BridgeServerStatus::default()
                },
                next_conn_id: 1,
                active: None,
                pending: HashMap::new(),
                auth_timeout: Duration::from_secs(BRIDGE_AUTH_TIMEOUT_SECS),
                keepalive_interval: Duration::from_secs(BRIDGE_KEEPALIVE_SECS),
                job_ttl: Duration::from_secs(125),
                preferred_browser,
            })),
            store,
            secrets,
            connected_notify: Arc::new(Notify::new()),
            form_limits_cache: PrefillFormLimitsCache::new(),
            ai_bridge_gate: Arc::new(tokio::sync::Semaphore::new(1)),
            launch_gate: Arc::new(tokio::sync::Mutex::new(())),
        }
    }

    /// Returns `true` when another Web Bridge `ai_generate` call currently holds the gate.
    pub fn ai_bridge_busy(&self) -> bool {
        self.ai_bridge_gate.available_permits() == 0
    }

    /// Returns a handle to the shared live `PrefillFormLimitsCache` updated by autofill results (`#88`).
    pub fn form_limits_cache(&self) -> PrefillFormLimitsCache {
        self.form_limits_cache.clone()
    }

    /// Updates the preferred browser executable/path used when cold-launching Radar Companion (#95).
    pub fn set_preferred_browser(&self, browser: impl Into<String>) {
        self.inner.lock().expect("bridge mutex").preferred_browser =
            browser.into().trim().to_string();
    }

    pub fn preferred_browser(&self) -> String {
        self.inner
            .lock()
            .expect("bridge mutex")
            .preferred_browser
            .clone()
    }

    pub fn with_timeouts(
        self,
        auth_timeout: Duration,
        keepalive_interval: Duration,
        job_ttl: Duration,
    ) -> Self {
        {
            let mut inner = self.inner.lock().expect("bridge mutex");
            inner.auth_timeout = auth_timeout;
            inner.keepalive_interval = keepalive_interval;
            inner.job_ttl = job_ttl;
        }
        self
    }

    pub fn status(&self) -> BridgeServerStatus {
        self.inner.lock().expect("bridge mutex").status.clone()
    }

    /// Marks the bridge as actively listening and clears any previous bind error.
    pub fn mark_listening(&self) {
        let mut inner = self.inner.lock().expect("bridge mutex");
        inner.status.running = true;
        inner.status.last_error = None;
    }

    /// Marks the bridge as cleanly stopped (disabled) and clears any previous bind error.
    pub fn mark_stopped(&self) {
        let mut inner = self.inner.lock().expect("bridge mutex");
        inner.status.running = false;
        inner.status.connected = false;
        inner.status.last_error = None;
    }

    /// Records a listener bind failure so Settings -> Bridge displays the exact error.
    pub fn record_bind_error(&self, err: impl Into<String>) {
        let mut inner = self.inner.lock().expect("bridge mutex");
        inner.status.running = false;
        inner.status.connected = false;
        inner.status.last_error = Some(err.into());
    }

    pub fn is_connected(&self) -> bool {
        self.inner.lock().expect("bridge mutex").active.is_some()
    }

    /// Waits reactively until a companion extension completes `auth_ok` (zero timer wakeups).
    pub async fn wait_connected_forever(&self) {
        while !self.is_connected() {
            let notified = self.connected_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.is_connected() {
                return;
            }
            notified.await;
        }
    }

    /// Waits reactively until a companion extension completes `auth_ok` or `timeout` elapses.
    pub async fn wait_connected(&self, timeout: Duration) -> bool {
        if self.is_connected() {
            return true;
        }
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let notified = self.connected_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.is_connected() {
                return true;
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return self.is_connected();
            }
            if tokio::time::timeout(remaining, notified).await.is_err() {
                return self.is_connected();
            }
        }
    }

    /// Ensures the companion extension is connected, launching the browser straight onto
    /// `initial_url` when closed (or after a short 2s reconnect grace period when already open).
    /// Returns `(connected, launched_tab)`.
    pub async fn ensure_connected_or_launch(&self, initial_url: &str) -> (bool, bool) {
        if self.is_connected() {
            return (true, false);
        }
        let _launch_guard = self.launch_gate.lock().await;
        if self.is_connected() {
            return (true, false);
        }
        let pref = self.preferred_browser();
        let pref_opt = (!pref.trim().is_empty()).then_some(pref.as_str());
        if crate::actions::is_browser_running() {
            if self.wait_connected(Duration::from_secs(2)).await {
                return (true, false);
            }
            if let Err(err) =
                crate::actions::launch_browser_window_with_preference(Some(initial_url), pref_opt)
            {
                tracing::warn!(error = %err, "failed to launch preferred browser for bridge");
                return (false, false);
            }
            (self.wait_connected(Duration::from_secs(20)).await, true)
        } else {
            if let Err(err) =
                crate::actions::launch_browser_window_with_preference(Some(initial_url), pref_opt)
            {
                tracing::warn!(error = %err, "failed to launch preferred browser for bridge");
                return (false, false);
            }
            (self.wait_connected(Duration::from_secs(25)).await, true)
        }
    }

    /// Instructs the companion extension to close the temporary tab that Radar desktop
    /// cold-launched onto `url` (which also closes the browser if no other tabs exist).
    pub fn close_launched_tab(&self, url: &str) -> bool {
        let outbound = {
            let inner = self.inner.lock().expect("bridge mutex");
            inner.active.as_ref().map(|a| a.outbound.clone())
        };
        let Some(outbound) = outbound else {
            return false;
        };
        let msg = BridgeMessage::CloseLaunchedTab {
            protocol_version: BRIDGE_PROTOCOL_VERSION,
            url: url.to_string(),
        };
        let Ok(json) = serde_json::to_string(&msg) else {
            return false;
        };
        outbound.send(OutboundFrame::Text(json)).is_ok()
    }

    /// Binds a TCP listener strictly on a loopback address. Non-loopback IPs are refused,
    /// and occupied ports return an explicit error (no random fallback port).
    pub async fn bind_loopback(ip: IpAddr, port: u16) -> Result<TcpListener, String> {
        if !ip.is_loopback() {
            return Err(format!(
                "Refusing non-loopback bridge bind address {ip}; only 127.0.0.1 or ::1 is permitted."
            ));
        }
        let addr = SocketAddr::new(ip, port);
        TcpListener::bind(addr)
            .await
            .map_err(|e| format!("Failed to bind bridge on {addr}: {e}"))
    }

    /// Runs `mutate` under `self.inner`, optionally draining `inner.pending` atomically
    /// inside the same lock, then notifies all drained waiters with `Offline` outside the lock.
    fn with_locked_drain_pending<T>(
        &self,
        mutate: impl FnOnce(&mut BridgeInner) -> (T, bool),
    ) -> T {
        let (result, orphaned) = {
            let mut inner = self.inner.lock().expect("bridge mutex");
            let (result, should_drain) = mutate(&mut inner);
            let orphaned = if should_drain {
                std::mem::take(&mut inner.pending)
            } else {
                HashMap::new()
            };
            (result, orphaned)
        };
        fail_pending_offline(orphaned);
        result
    }

    /// Rotates the system keyring pairing token, clears the pinned extension origin, and immediately
    /// disconnects any active client with WebSocket close code `4002`.
    pub fn rotate_token(&self) -> Result<String, String> {
        let token = self
            .secrets
            .rotate_bridge_token()
            .map_err(|e| format!("Failed to rotate bridge token: {e}"))?;
        let _ = self.store.set_bridge_pinned_origin(None);
        let displaced = self.with_locked_drain_pending(|inner| {
            inner.status.pinned_origin = None;
            inner.status.connected = false;
            (inner.active.take(), true)
        });
        if let Some(client) = displaced {
            let _ = client.outbound.send(OutboundFrame::Close(
                BRIDGE_CLOSE_AUTH_FAILED,
                "Token rotated".into(),
            ));
        }
        Ok(token)
    }

    /// Clears the pinned extension origin so a newly paired extension can bind on next handshake.
    pub fn reset_paired_origin(&self) -> Result<(), String> {
        self.store
            .set_bridge_pinned_origin(None)
            .map_err(|e| e.to_string())?;
        let mut inner = self.inner.lock().expect("bridge mutex");
        inner.status.pinned_origin = None;
        Ok(())
    }

    /// Runs the accept loop on an already-bound loopback `TcpListener` until `shutdown_rx` fires.
    pub async fn serve(
        &self,
        listener: TcpListener,
        mut shutdown_rx: watch::Receiver<bool>,
    ) -> Result<(), String> {
        let local_addr = listener
            .local_addr()
            .map_err(|e| format!("Failed to read bound address: {e}"))?;
        if !local_addr.ip().is_loopback() {
            return Err("Refusing to serve bridge on non-loopback listener".into());
        }

        {
            let mut inner = self.inner.lock().expect("bridge mutex");
            inner.status.running = true;
            inner.status.last_error = None;
        }
        info!(addr = %local_addr, "loopback WebSocket bridge listening");

        loop {
            tokio::select! {
                accepted = listener.accept() => {
                    match accepted {
                        Ok((stream, _peer)) => {
                            let server = self.clone();
                            tokio::spawn(async move {
                                server.handle_connection(stream).await;
                            });
                        }
                        Err(err) => {
                            warn!(error = %err, "bridge accept error");
                        }
                    }
                }
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
            }
        }

        let active = self.with_locked_drain_pending(|inner| {
            inner.status.running = false;
            inner.status.connected = false;
            (inner.active.take(), true)
        });
        if let Some(client) = active {
            let _ = client
                .outbound
                .send(OutboundFrame::Close(1001, "Server shutting down".into()));
        }
        Ok(())
    }

    /// Connects (or cold-launches the browser straight onto `target`'s fresh chat tab) and
    /// dispatches a single `ai_generate` command with no automatic retries.
    pub async fn dispatch_ai_generate_with_launch(
        &self,
        request_id: &str,
        target: BridgeTarget,
        prompt: &str,
        auto_click: bool,
    ) -> BridgeDispatchResult {
        self.dispatch_ai_generate_with_launch_info(request_id, target, prompt, auto_click)
            .await
            .0
    }

    /// Same as [`Self::dispatch_ai_generate_with_launch`], also returning whether this call
    /// cold-launched a fresh browser tab so callers can close it when configured (#95).
    pub async fn dispatch_ai_generate_with_launch_info(
        &self,
        request_id: &str,
        target: BridgeTarget,
        prompt: &str,
        auto_click: bool,
    ) -> (BridgeDispatchResult, bool) {
        let Ok(_permit) = self.ai_bridge_gate.acquire().await else {
            return (BridgeDispatchResult::Offline, false);
        };
        if self.is_connected() {
            let res = self
                .dispatch_ai_generate_async(request_id, target, prompt, auto_click, false)
                .await;
            return (res, false);
        }
        let (connected, launched_tab) = self
            .ensure_connected_or_launch(target.fresh_chat_url())
            .await;
        if connected {
            let res = self
                .dispatch_ai_generate_async(request_id, target, prompt, auto_click, launched_tab)
                .await;
            (res, launched_tab)
        } else {
            (BridgeDispatchResult::Offline, launched_tab)
        }
    }

    /// Acquires `ai_bridge_gate` and dispatches `ai_generate` strictly over an existing live
    /// extension connection, returning `Offline` without cold-launching any browser tab (`#167`).
    pub async fn dispatch_ai_generate_no_launch(
        &self,
        request_id: &str,
        target: BridgeTarget,
        prompt: &str,
        auto_click: bool,
    ) -> BridgeDispatchResult {
        let Ok(_permit) = self.ai_bridge_gate.acquire().await else {
            return BridgeDispatchResult::Offline;
        };
        if !self.is_connected() {
            return BridgeDispatchResult::Offline;
        }
        self.dispatch_ai_generate_async(request_id, target, prompt, auto_click, false)
            .await
    }

    pub async fn dispatch_ai_generate_async(
        &self,
        request_id: &str,
        target: BridgeTarget,
        prompt: &str,
        auto_click: bool,
        launched_tab: bool,
    ) -> BridgeDispatchResult {
        let (outbound, rx, ttl) = {
            let mut inner = self.inner.lock().expect("bridge mutex");
            let Some(outbound) = inner.active.as_ref().map(|a| a.outbound.clone()) else {
                return BridgeDispatchResult::Offline;
            };
            let (tx, rx) = oneshot::channel();
            inner.pending.insert(
                request_id.to_string(),
                PendingBridgeJob::AiGenerate {
                    tx,
                    target,
                    auto_click,
                },
            );
            (outbound, rx, inner.job_ttl)
        };

        let msg = BridgeMessage::Command {
            id: request_id.to_string(),
            protocol_version: BRIDGE_PROTOCOL_VERSION,
            command: BridgeCommandKind::AiGenerate,
            timeout_ms: ttl.as_millis() as u64,
            ai_generate: Some(AiGeneratePayload {
                provider: target,
                chat_url: target.fresh_chat_url().to_string(),
                prompt: prompt.to_string(),
                auto_click,
                launched_tab,
            }),
            auth_fetch: None,
            autofill_proposal: None,
        };
        let Ok(json) = serde_json::to_string(&msg) else {
            self.inner
                .lock()
                .expect("bridge mutex")
                .pending
                .remove(request_id);
            return BridgeDispatchResult::Failed {
                status: AiGenerateStatus::ExtractionFailed,
                reason: "Failed to encode command".into(),
                tab_url: None,
            };
        };

        if outbound.send(OutboundFrame::Text(json)).is_err() {
            self.inner
                .lock()
                .expect("bridge mutex")
                .pending
                .remove(request_id);
            return BridgeDispatchResult::Offline;
        }

        match tokio::time::timeout(ttl, rx).await {
            Ok(Ok(result)) => result,
            _ => {
                self.inner
                    .lock()
                    .expect("bridge mutex")
                    .pending
                    .remove(request_id);
                BridgeDispatchResult::Expired
            }
        }
    }

    /// Dispatches a read-only allowlisted HTTPS GET `auth_fetch` command to the companion extension.
    /// Non-allowlisted URLs are rejected locally with `AuthFetchStatus::ForbiddenUrl`.
    pub async fn dispatch_auth_fetch_async(
        &self,
        request_id: &str,
        platform: Platform,
        url: &str,
    ) -> AuthFetchDispatchResult {
        if !is_allowed_auth_fetch(platform, url, "GET") {
            return AuthFetchDispatchResult::Response {
                request_id: request_id.to_string(),
                status: AuthFetchStatus::ForbiddenUrl,
                http_status: None,
                content_type: None,
                final_url: None,
                body: None,
                login_detected: false,
                challenge_detected: false,
                retry_after_ms: None,
                error: Some("URL is not in the auth_fetch allowlist".into()),
            };
        }

        let (outbound, rx) = {
            let mut inner = self.inner.lock().expect("bridge mutex");
            let Some(outbound) = inner.active.as_ref().map(|a| a.outbound.clone()) else {
                return AuthFetchDispatchResult::Offline;
            };
            let (tx, rx) = oneshot::channel();
            inner
                .pending
                .insert(request_id.to_string(), PendingBridgeJob::AuthFetch { tx });
            (outbound, rx)
        };

        let msg = BridgeMessage::Command {
            id: request_id.to_string(),
            protocol_version: BRIDGE_PROTOCOL_VERSION,
            command: BridgeCommandKind::AuthFetch,
            timeout_ms: AUTH_FETCH_TIMEOUT_MS,
            ai_generate: None,
            auth_fetch: Some(AuthFetchPayload {
                platform,
                url: url.to_string(),
                method: "GET".to_string(),
            }),
            autofill_proposal: None,
        };
        let Ok(json) = serde_json::to_string(&msg) else {
            self.inner
                .lock()
                .expect("bridge mutex")
                .pending
                .remove(request_id);
            return AuthFetchDispatchResult::Response {
                request_id: request_id.to_string(),
                status: AuthFetchStatus::Error,
                http_status: None,
                content_type: None,
                final_url: None,
                body: None,
                login_detected: false,
                challenge_detected: false,
                retry_after_ms: None,
                error: Some("Failed to encode auth_fetch command".into()),
            };
        };

        if outbound.send(OutboundFrame::Text(json)).is_err() {
            self.inner
                .lock()
                .expect("bridge mutex")
                .pending
                .remove(request_id);
            return AuthFetchDispatchResult::Offline;
        }

        // Add 5s headroom above `AUTH_FETCH_TIMEOUT_MS` so the extension's 2–2.5s per-host
        // spacing sleep + WebSocket RTT never causes Rust to time out before the extension does.
        match tokio::time::timeout(Duration::from_millis(AUTH_FETCH_TIMEOUT_MS + 5_000), rx).await {
            Ok(Ok(result)) => result,
            _ => {
                self.inner
                    .lock()
                    .expect("bridge mutex")
                    .pending
                    .remove(request_id);
                AuthFetchDispatchResult::Expired
            }
        }
    }

    /// Dispatches a prefill-only `autofill_proposal` command to the companion extension.
    pub async fn dispatch_autofill_proposal_async(
        &self,
        request_id: &str,
        payload: AutofillProposalPayload,
    ) -> AutofillDispatchResult {
        self.dispatch_autofill_proposal_for_job_async(request_id, payload, None)
            .await
    }

    /// Dispatches a prefill-only `autofill_proposal` command with an optional composite `job_key`
    /// so returned live `form_limits` are cached for both the platform and job (`#88`).
    pub async fn dispatch_autofill_proposal_for_job_async(
        &self,
        request_id: &str,
        payload: AutofillProposalPayload,
        job_key: Option<String>,
    ) -> AutofillDispatchResult {
        let platform = payload.platform;
        let (outbound, rx) = {
            let mut inner = self.inner.lock().expect("bridge mutex");
            let Some(outbound) = inner.active.as_ref().map(|a| a.outbound.clone()) else {
                return AutofillDispatchResult::Offline;
            };
            let (tx, rx) = oneshot::channel();
            inner.pending.insert(
                request_id.to_string(),
                PendingBridgeJob::AutofillProposal {
                    tx,
                    platform,
                    job_key,
                },
            );
            (outbound, rx)
        };

        let msg = BridgeMessage::Command {
            id: request_id.to_string(),
            protocol_version: BRIDGE_PROTOCOL_VERSION,
            command: BridgeCommandKind::AutofillProposal,
            timeout_ms: AUTOFILL_TTL_MS,
            ai_generate: None,
            auth_fetch: None,
            autofill_proposal: Some(payload),
        };
        let Ok(json) = serde_json::to_string(&msg) else {
            self.inner
                .lock()
                .expect("bridge mutex")
                .pending
                .remove(request_id);
            return AutofillDispatchResult::Result {
                request_id: request_id.to_string(),
                status: AutofillStatus::Unsupported,
                fields: Vec::new(),
                form_limits: None,
                tab_url: None,
                error: Some("Failed to encode autofill_proposal command".into()),
                submit_block_reason: None,
            };
        };

        if outbound.send(OutboundFrame::Text(json)).is_err() {
            self.inner
                .lock()
                .expect("bridge mutex")
                .pending
                .remove(request_id);
            return AutofillDispatchResult::Offline;
        }

        match tokio::time::timeout(Duration::from_millis(AUTOFILL_TTL_MS), rx).await {
            Ok(Ok(result)) => result,
            _ => {
                self.inner
                    .lock()
                    .expect("bridge mutex")
                    .pending
                    .remove(request_id);
                AutofillDispatchResult::Expired
            }
        }
    }

    async fn handle_connection(&self, stream: TcpStream) {
        let (read_half, mut write_half) = stream.into_split();
        let mut reader = BufReader::new(read_half);

        let (origin, ws_key) = match perform_http_upgrade_read(&mut reader).await {
            Ok(pair) => pair,
            Err((status_code, reason)) => {
                let resp = format!(
                    "HTTP/1.1 {status_code} {reason}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reason}",
                    reason.len()
                );
                let _ = write_half.write_all(resp.as_bytes()).await;
                let _ = write_half.shutdown().await;
                return;
            }
        };

        let accept = compute_ws_accept(&ws_key);
        let upgrade_resp = format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
        );
        if write_half.write_all(upgrade_resp.as_bytes()).await.is_err() {
            return;
        }

        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<OutboundFrame>();
        let writer_task = tokio::spawn(async move {
            while let Some(frame) = out_rx.recv().await {
                let ok = match frame {
                    OutboundFrame::Text(txt) => {
                        write_ws_frame(&mut write_half, 0x1, txt.as_bytes()).await
                    }
                    OutboundFrame::Pong(data) => write_ws_frame(&mut write_half, 0xA, &data).await,
                    OutboundFrame::Close(code, reason) => {
                        let mut payload = Vec::with_capacity(2 + reason.len());
                        payload.extend_from_slice(&code.to_be_bytes());
                        payload.extend_from_slice(reason.as_bytes());
                        let _ = write_ws_frame(&mut write_half, 0x8, &payload).await;
                        false
                    }
                };
                if !ok {
                    break;
                }
            }
            let _ = write_half.shutdown().await;
        });

        let (auth_timeout, keepalive_interval) = {
            let inner = self.inner.lock().expect("bridge mutex");
            (inner.auth_timeout, inner.keepalive_interval)
        };

        // First frame must be a valid `auth` message within `auth_timeout` (2s).
        let first_frame = tokio::time::timeout(auth_timeout, read_ws_frame(&mut reader)).await;
        let Ok(Ok(Some((true, 0x1, payload)))) = first_frame else {
            send_auth_error_and_close(
                &out_tx,
                BRIDGE_CLOSE_AUTH_FAILED,
                "Authentication frame required within timeout",
            );
            let _ = writer_task.await;
            return;
        };
        let Ok(text) = String::from_utf8(payload) else {
            send_auth_error_and_close(&out_tx, BRIDGE_CLOSE_AUTH_FAILED, "Invalid UTF-8 frame");
            let _ = writer_task.await;
            return;
        };
        let Ok(BridgeMessage::Auth {
            protocol_version,
            token,
        }) = serde_json::from_str::<BridgeMessage>(&text)
        else {
            // Never log raw auth payload or token.
            send_auth_error_and_close(
                &out_tx,
                BRIDGE_CLOSE_AUTH_FAILED,
                "First message must be auth",
            );
            let _ = writer_task.await;
            return;
        };

        if protocol_version != BRIDGE_PROTOCOL_VERSION {
            let msg = format!(
                "Protocol version mismatch (expected {BRIDGE_PROTOCOL_VERSION}, got {protocol_version})"
            );
            self.set_last_error(&msg);
            send_auth_error_and_close(&out_tx, BRIDGE_CLOSE_AUTH_FAILED, &msg);
            let _ = writer_task.await;
            return;
        }

        let expected_token = match self.secrets.read_secret(crate::secrets::BRIDGE_TOKEN_SLOT) {
            Ok(Some(t)) if !t.trim().is_empty() => t,
            _ => {
                send_auth_error_and_close(
                    &out_tx,
                    BRIDGE_CLOSE_AUTH_FAILED,
                    "Bridge token not configured",
                );
                let _ = writer_task.await;
                return;
            }
        };
        if !constant_time_eq(token.trim(), expected_token.trim()) {
            self.set_last_error("Rejected extension connection: invalid pairing token");
            send_auth_error_and_close(&out_tx, BRIDGE_CLOSE_AUTH_FAILED, "Invalid pairing token");
            let _ = writer_task.await;
            return;
        }

        // Enforce exact origin pinning.
        let pinned_ok = {
            let mut inner = self.inner.lock().expect("bridge mutex");
            match &inner.status.pinned_origin {
                None => {
                    inner.status.pinned_origin = Some(origin.clone());
                    true
                }
                Some(pinned) => pinned == &origin,
            }
        };
        if !pinned_ok {
            self.set_last_error(
                "Rejected extension connection: origin does not match paired extension",
            );
            send_auth_error_and_close(
                &out_tx,
                BRIDGE_CLOSE_AUTH_FAILED,
                "Origin does not match paired extension",
            );
            let _ = writer_task.await;
            return;
        }
        let _ = self.store.set_bridge_pinned_origin(Some(&origin));

        // Register as sole active client; displace any previous socket with code 4001.
        let (conn_id, displaced) = self.with_locked_drain_pending(|inner| {
            let conn_id = inner.next_conn_id;
            inner.next_conn_id = inner.next_conn_id.wrapping_add(1);
            let old = inner.active.replace(ActiveClient {
                conn_id,
                outbound: out_tx.clone(),
            });
            inner.status.connected = true;
            inner.status.last_error = None;
            let displaced_active = old.is_some();
            ((conn_id, old), displaced_active)
        });
        if let Some(old) = displaced {
            let _ = old.outbound.send(OutboundFrame::Close(
                BRIDGE_CLOSE_DISPLACED,
                "Displaced by newer extension connection".into(),
            ));
        }

        let auth_ok = BridgeMessage::AuthOk {
            protocol_version: BRIDGE_PROTOCOL_VERSION,
        };
        if let Ok(json) = serde_json::to_string(&auth_ok) {
            let _ = out_tx.send(OutboundFrame::Text(json));
        }
        self.connected_notify.notify_waiters();
        info!(origin = %origin, "companion extension authenticated");

        // Run keepalive on a separate task so `read_ws_frame` is NEVER cancelled mid-frame
        // by a `tokio::select!` timer tick (which would desynchronize the TCP stream).
        // Send only JSON `ping` (resets Chromium MV3 service-worker idle timer + keeps TCP alive).
        let ka_tx = out_tx.clone();
        let keepalive_task = tokio::spawn(async move {
            let mut keepalive = tokio::time::interval(keepalive_interval);
            keepalive.tick().await;
            loop {
                keepalive.tick().await;
                let ping = BridgeMessage::Ping {
                    protocol_version: BRIDGE_PROTOCOL_VERSION,
                    ts_ms: Utc::now().timestamp_millis(),
                };
                if let Ok(json) = serde_json::to_string(&ping)
                    && ka_tx.send(OutboundFrame::Text(json)).is_err()
                {
                    break;
                }
            }
        });

        let mut frag_opcode: Option<u8> = None;
        let mut frag_buf: Vec<u8> = Vec::new();

        while let Ok(Some((fin, opcode, data))) = read_ws_frame(&mut reader).await {
            match opcode {
                // RFC 6455 control frames may be interleaved between fragments.
                0x9 => {
                    let _ = out_tx.send(OutboundFrame::Pong(data));
                }
                0xA => {}
                0x8 => break,
                // Start of a new text (0x1) or binary (0x2) message.
                0x1 | 0x2 => {
                    if frag_opcode.is_some() {
                        warn!("unexpected new data frame while fragmented message in progress");
                        break;
                    }
                    if fin {
                        if opcode == 0x1 {
                            self.dispatch_client_text_payload(data, &out_tx);
                        }
                    } else {
                        frag_opcode = Some(opcode);
                        frag_buf = data;
                    }
                }
                // Continuation frame (0x0) belonging to an active fragmented message.
                0x0 => {
                    let Some(active_op) = frag_opcode else {
                        warn!("unexpected WebSocket continuation frame without start frame");
                        break;
                    };
                    if frag_buf.len().saturating_add(data.len()) > MAX_WS_MESSAGE_BYTES {
                        warn!(
                            bytes = frag_buf.len().saturating_add(data.len()),
                            "reassembled WebSocket message exceeded maximum size"
                        );
                        break;
                    }
                    frag_buf.extend_from_slice(&data);
                    if fin {
                        frag_opcode = None;
                        let assembled = std::mem::take(&mut frag_buf);
                        if active_op == 0x1 {
                            self.dispatch_client_text_payload(assembled, &out_tx);
                        }
                    }
                }
                _ => {}
            }
        }

        keepalive_task.abort();
        drop(out_tx);

        // Fail fast any in-flight waiters instead of letting them hang until timeout.
        self.with_locked_drain_pending(|inner| {
            if inner.active.as_ref().is_some_and(|c| c.conn_id == conn_id) {
                inner.active = None;
                inner.status.connected = false;
                ((), true)
            } else {
                ((), false)
            }
        });
        let _ = writer_task.await;
    }

    fn dispatch_client_text_payload(
        &self,
        data: Vec<u8>,
        out_tx: &mpsc::UnboundedSender<OutboundFrame>,
    ) {
        match String::from_utf8(data) {
            Ok(txt) => match serde_json::from_str::<BridgeMessage>(&txt) {
                Ok(msg) => self.handle_client_message(msg, out_tx),
                Err(err) => {
                    warn!(
                        bytes = txt.len(),
                        error = %err,
                        "ignoring malformed bridge client message"
                    );
                }
            },
            Err(err) => {
                warn!(error = %err, "ignoring non-UTF-8 WebSocket text message");
            }
        }
    }

    fn set_last_error(&self, msg: &str) {
        self.inner.lock().expect("bridge mutex").status.last_error = Some(msg.to_string());
    }

    fn handle_client_message(
        &self,
        msg: BridgeMessage,
        out_tx: &mpsc::UnboundedSender<OutboundFrame>,
    ) {
        match msg {
            BridgeMessage::Ping { ts_ms, .. } => {
                let pong = BridgeMessage::Pong {
                    protocol_version: BRIDGE_PROTOCOL_VERSION,
                    ts_ms,
                };
                if let Ok(json) = serde_json::to_string(&pong) {
                    let _ = out_tx.send(OutboundFrame::Text(json));
                }
            }
            BridgeMessage::AiGenerateResult {
                id,
                status,
                output,
                tab_url,
                error,
                ..
            } => {
                let (requested_provider, is_terminal) = {
                    let inner = self.inner.lock().expect("bridge mutex");
                    if let Some(PendingBridgeJob::AiGenerate {
                        target, auto_click, ..
                    }) = inner.pending.get(&id)
                    {
                        let terminal = match status {
                            AiGenerateStatus::Injected => !auto_click,
                            AiGenerateStatus::Clicked => false,
                            _ => true,
                        };
                        (*target, terminal)
                    } else {
                        (BridgeTarget::Claude, true)
                    }
                };
                let mapped = match status {
                    AiGenerateStatus::Injected => BridgeDispatchResult::Injected {
                        request_id: id.clone(),
                        tab_url,
                    },
                    AiGenerateStatus::Clicked => BridgeDispatchResult::Clicked {
                        request_id: id.clone(),
                        tab_url,
                    },
                    AiGenerateStatus::Completed => BridgeDispatchResult::Completed {
                        request_id: id.clone(),
                        output: output.unwrap_or_default(),
                        tab_url,
                    },
                    AiGenerateStatus::SelectorFailed => BridgeDispatchResult::SelectorFailed {
                        reason: error.unwrap_or_else(|| "Selector not found".into()),
                        tab_url,
                    },
                    AiGenerateStatus::PermissionRequired => {
                        BridgeDispatchResult::PermissionRequired {
                            provider: requested_provider,
                        }
                    }
                    other => BridgeDispatchResult::Failed {
                        status: other,
                        reason: error.unwrap_or_else(|| format!("{other:?}")),
                        tab_url,
                    },
                };
                // Only resolve the waiting oneshot on terminal status so `injected`/`clicked`
                // progress frames do not abort waiting for the final `completed` reply.
                if is_terminal
                    && let Some(PendingBridgeJob::AiGenerate { tx, .. }) =
                        self.inner.lock().expect("bridge mutex").pending.remove(&id)
                {
                    let _ = tx.send(mapped);
                }
            }
            BridgeMessage::AuthFetchResult {
                id,
                status,
                http_status,
                content_type,
                final_url,
                body,
                login_detected,
                challenge_detected,
                retry_after_ms,
                error,
                ..
            } => {
                if let Some(PendingBridgeJob::AuthFetch { tx }) =
                    self.inner.lock().expect("bridge mutex").pending.remove(&id)
                {
                    let _ = tx.send(AuthFetchDispatchResult::Response {
                        request_id: id,
                        status,
                        http_status,
                        content_type,
                        final_url,
                        body,
                        login_detected,
                        challenge_detected,
                        retry_after_ms,
                        error,
                    });
                }
            }
            BridgeMessage::AutofillProposalResult {
                id,
                status,
                fields,
                form_limits,
                submit_block_reason,
                tab_url,
                error,
                ..
            } => {
                if let Some(PendingBridgeJob::AutofillProposal {
                    tx,
                    platform,
                    job_key,
                }) = self.inner.lock().expect("bridge mutex").pending.remove(&id)
                {
                    let sanitized_limits = form_limits
                        .map(PrefillFormLimits::sanitized)
                        .filter(|l| !l.is_empty());
                    if let Some(limits) = sanitized_limits {
                        self.form_limits_cache
                            .record(platform, job_key.as_deref(), limits);
                    }
                    let _ = tx.send(AutofillDispatchResult::Result {
                        request_id: id,
                        status,
                        fields,
                        form_limits: sanitized_limits,
                        submit_block_reason,
                        tab_url,
                        error,
                    });
                }
            }
            _ => {}
        }
    }
}

impl BridgeDispatchPort for BridgeServer {
    fn is_connected(&self) -> bool {
        BridgeServer::is_connected(self)
    }

    fn dispatch_ai_generate(
        &self,
        request_id: &str,
        target: BridgeTarget,
        prompt: &str,
        auto_click: bool,
    ) -> BridgeDispatchResult {
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let fut =
                self.dispatch_ai_generate_async(request_id, target, prompt, auto_click, false);
            return run_bridge_blocking(&handle, fut, BridgeDispatchResult::Offline);
        }
        BridgeDispatchResult::Offline
    }
}

/// Maps a `#14` bridge `AutofillDispatchResult` to the `#19` UI/engine outcome enum.
pub fn map_autofill_dispatch_result(
    request_id: &str,
    result: AutofillDispatchResult,
) -> AutofillDispatchOutcome {
    match result {
        AutofillDispatchResult::Offline => AutofillDispatchOutcome::Disconnected {
            request_id: request_id.to_string(),
            reason: "Companion extension is not connected. Open your browser with Radar Companion enabled.".to_string(),
        },
        AutofillDispatchResult::Expired => AutofillDispatchOutcome::Expired {
            request_id: request_id.to_string(),
            reason: "Prefill request expired after 5 minutes.".to_string(),
        },
        AutofillDispatchResult::Result {
            request_id,
            status: AutofillStatus::Applied,
            form_limits,
            tab_url,
            ..
        } => AutofillDispatchOutcome::Prefilled {
            request_id,
            tab_url,
            form_limits,
        },
        AutofillDispatchResult::Result {
            request_id,
            status: AutofillStatus::Partial,
            fields,
            form_limits,
            tab_url,
            error,
            ..
        } => {
            let skipped: Vec<&str> = fields
                .iter()
                .filter(|f| f.outcome != radar_core::AutofillFieldOutcome::Filled)
                .map(|f| f.field.as_str())
                .collect();
            let summary = if let Some(err) = error.filter(|e| !e.trim().is_empty()) {
                err
            } else if !skipped.is_empty() {
                format!("Skipped or missing fields: {}", skipped.join(", "))
            } else {
                "Partially filled proposal form.".to_string()
            };
            AutofillDispatchOutcome::Partial {
                request_id,
                summary,
                tab_url,
                form_limits,
            }
        }
        AutofillDispatchResult::Result {
            request_id,
            status: AutofillStatus::Submitted,
            form_limits,
            tab_url,
            ..
        } => AutofillDispatchOutcome::Submitted {
            request_id,
            tab_url,
            form_limits,
        },
        AutofillDispatchResult::Result {
            request_id,
            status: AutofillStatus::SubmitBlocked,
            form_limits,
            submit_block_reason,
            tab_url,
            error,
            ..
        } => {
            let reason = submit_block_reason.unwrap_or(SubmitBlockReason::FormValidationFailed);
            let message = error
                .filter(|e| !e.trim().is_empty())
                .unwrap_or_else(|| reason.display_label().to_string());
            AutofillDispatchOutcome::SubmitBlocked {
                request_id,
                reason,
                message,
                tab_url,
                form_limits,
            }
        }
        AutofillDispatchResult::Result {
            request_id,
            status: AutofillStatus::AlreadyBid,
            tab_url,
            error,
            ..
        } => AutofillDispatchOutcome::AlreadyBid {
            request_id,
            reason: error.unwrap_or_else(|| {
                "You have already submitted a proposal on this project.".to_string()
            }),
            tab_url,
        },
        AutofillDispatchResult::Result {
            request_id,
            status: AutofillStatus::Expired,
            error,
            ..
        } => AutofillDispatchOutcome::Expired {
            request_id,
            reason: error.unwrap_or_else(|| "Extension rejected expired prefill request.".to_string()),
        },
        AutofillDispatchResult::Result {
            request_id,
            status,
            form_limits,
            error,
            tab_url,
            ..
        } => {
            let reason = error.unwrap_or_else(|| match status {
                AutofillStatus::LoginRequired => "Sign in to the marketplace in your browser and try again.".to_string(),
                AutofillStatus::FormNotFound => "Could not find the proposal form on this project page.".to_string(),
                AutofillStatus::PermissionRequired => "Grant site access for this marketplace in Radar Companion.".to_string(),
                AutofillStatus::Unsupported => "Autofill is not supported on this page.".to_string(),
                AutofillStatus::Applied
                | AutofillStatus::Partial
                | AutofillStatus::Submitted
                | AutofillStatus::SubmitBlocked
                | AutofillStatus::AlreadyBid
                | AutofillStatus::Expired => unreachable!(),
            });
            AutofillDispatchOutcome::Rejected {
                request_id,
                status,
                reason,
                tab_url,
                form_limits,
            }
        }
    }
}

impl PrefillTransportPort for BridgeServer {
    fn is_connected(&self) -> bool {
        BridgeServer::is_connected(self)
    }

    fn dispatch_autofill(
        &self,
        req: &radar_core::PrefillRequest,
        submit: bool,
    ) -> AutofillDispatchOutcome {
        self.dispatch_autofill_inner(req, submit, true)
    }

    fn dispatch_autofill_no_launch(
        &self,
        req: &radar_core::PrefillRequest,
        submit: bool,
    ) -> AutofillDispatchOutcome {
        self.dispatch_autofill_inner(req, submit, false)
    }
}

impl BridgeServer {
    fn dispatch_autofill_inner(
        &self,
        req: &radar_core::PrefillRequest,
        submit: bool,
        allow_cold_launch: bool,
    ) -> AutofillDispatchOutcome {
        let payload = match req.to_autofill_payload(false, submit) {
            Ok(p) => p,
            Err(err) => {
                return AutofillDispatchOutcome::Rejected {
                    request_id: req.request_id.clone(),
                    status: AutofillStatus::Unsupported,
                    reason: err.to_string(),
                    tab_url: None,
                    form_limits: None,
                };
            }
        };
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let server = self.clone();
            let req_id = req.request_id.clone();
            let job_key = (!req.external_job_id.trim().is_empty())
                .then(|| format!("{}:{}", req.platform, req.external_job_id.trim()));
            let res = run_bridge_blocking(
                &handle,
                async move {
                    if allow_cold_launch {
                        let (connected, _) = server
                            .ensure_connected_or_launch(&payload.project_url)
                            .await;
                        if !connected {
                            return AutofillDispatchResult::Offline;
                        }
                    } else if !server.is_connected() {
                        return AutofillDispatchResult::Offline;
                    }
                    server
                        .dispatch_autofill_proposal_for_job_async(&req_id, payload, job_key)
                        .await
                },
                AutofillDispatchResult::Offline,
            );
            return map_autofill_dispatch_result(&req.request_id, res);
        }
        AutofillDispatchOutcome::Disconnected {
            request_id: req.request_id.clone(),
            reason: "Companion extension bridge runtime is not active.".to_string(),
        }
    }
}

fn run_bridge_blocking<F, T>(handle: &tokio::runtime::Handle, fut: F, fallback: T) -> T
where
    F: std::future::Future<Output = T> + Send,
    T: Send,
{
    if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread {
        tokio::task::block_in_place(|| handle.block_on(fut))
    } else {
        std::thread::scope(|s| {
            s.spawn(move || handle.block_on(fut))
                .join()
                .unwrap_or(fallback)
        })
    }
}

fn fail_pending_offline(orphaned: HashMap<String, PendingBridgeJob>) {
    for (_, job) in orphaned {
        match job {
            PendingBridgeJob::AiGenerate { tx, .. } => {
                let _ = tx.send(BridgeDispatchResult::Offline);
            }
            PendingBridgeJob::AuthFetch { tx } => {
                let _ = tx.send(AuthFetchDispatchResult::Offline);
            }
            PendingBridgeJob::AutofillProposal { tx, .. } => {
                let _ = tx.send(AutofillDispatchResult::Offline);
            }
        }
    }
}

fn send_auth_error_and_close(out_tx: &mpsc::UnboundedSender<OutboundFrame>, code: u16, msg: &str) {
    let err = BridgeMessage::AuthError {
        protocol_version: BRIDGE_PROTOCOL_VERSION,
        code,
        message: msg.to_string(),
    };
    if let Ok(json) = serde_json::to_string(&err) {
        let _ = out_tx.send(OutboundFrame::Text(json));
    }
    let _ = out_tx.send(OutboundFrame::Close(code, msg.to_string()));
}

async fn perform_http_upgrade_read<R: AsyncBufReadExt + Unpin>(
    reader: &mut R,
) -> Result<(String, String), (u16, &'static str)> {
    let mut request_line = String::new();
    let n = tokio::time::timeout(Duration::from_secs(5), reader.read_line(&mut request_line))
        .await
        .map_err(|_| (408, "Request Timeout"))?
        .map_err(|_| (400, "Bad Request"))?;
    if n == 0 || !request_line.starts_with("GET ") {
        return Err((405, "Method Not Allowed"));
    }

    let mut origin: Option<String> = None;
    let mut ws_key: Option<String> = None;
    let mut upgrade_ws = false;
    let mut header_count = 0usize;

    loop {
        let mut line = String::new();
        let n = tokio::time::timeout(Duration::from_secs(5), reader.read_line(&mut line))
            .await
            .map_err(|_| (408, "Request Timeout"))?
            .map_err(|_| (400, "Bad Request"))?;
        if n == 0 {
            return Err((400, "Bad Request"));
        }
        let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
        if trimmed.is_empty() {
            break;
        }
        header_count += 1;
        if header_count > 64 {
            return Err((431, "Headers Too Large"));
        }
        if let Some((name, val)) = trimmed.split_once(':') {
            let lower = name.trim().to_ascii_lowercase();
            let v = val.trim();
            match lower.as_str() {
                "origin" => origin = Some(v.to_string()),
                "sec-websocket-key" => ws_key = Some(v.to_string()),
                "upgrade" => upgrade_ws = v.eq_ignore_ascii_case("websocket"),
                _ => {}
            }
        }
    }

    if !upgrade_ws {
        // No unauthenticated HTTP discovery endpoint.
        return Err((404, "Not Found"));
    }
    let Some(origin) = origin else {
        return Err((403, "Missing Extension Origin"));
    };
    if !is_allowed_extension_origin(&origin) {
        return Err((403, "Forbidden Origin"));
    }
    let Some(ws_key) = ws_key.filter(|k| !k.is_empty()) else {
        return Err((400, "Missing Sec-WebSocket-Key"));
    };
    Ok((origin, ws_key))
}

async fn read_ws_frame<R: AsyncReadExt + Unpin>(
    reader: &mut R,
) -> Result<Option<(bool, u8, Vec<u8>)>, std::io::Error> {
    let mut header = [0u8; 2];
    if let Err(err) = reader.read_exact(&mut header).await {
        if err.kind() == std::io::ErrorKind::UnexpectedEof {
            return Ok(None);
        }
        return Err(err);
    }
    let fin = (header[0] & 0x80) != 0;
    let opcode = header[0] & 0x0F;
    let masked = (header[1] & 0x80) != 0;
    let mut len = (header[1] & 0x7F) as usize;
    if len == 126 {
        let mut ext = [0u8; 2];
        reader.read_exact(&mut ext).await?;
        len = u16::from_be_bytes(ext) as usize;
    } else if len == 127 {
        let mut ext = [0u8; 8];
        reader.read_exact(&mut ext).await?;
        let raw = u64::from_be_bytes(ext);
        if raw > MAX_WS_FRAME_BYTES as u64 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "WebSocket frame too large",
            ));
        }
        len = raw as usize;
    }
    if len > MAX_WS_FRAME_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "WebSocket frame too large",
        ));
    }
    let mask_key = if masked {
        let mut m = [0u8; 4];
        reader.read_exact(&mut m).await?;
        Some(m)
    } else {
        None
    };
    let mut payload = vec![0u8; len];
    if len > 0 {
        reader.read_exact(&mut payload).await?;
    }
    if let Some(mask) = mask_key {
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= mask[i % 4];
        }
    }
    Ok(Some((fin, opcode, payload)))
}

async fn write_ws_frame<W: AsyncWriteExt + Unpin>(
    writer: &mut W,
    opcode: u8,
    payload: &[u8],
) -> bool {
    let mut frame = Vec::with_capacity(10 + payload.len());
    frame.push(0x80 | (opcode & 0x0F));
    if payload.len() <= 125 {
        frame.push(payload.len() as u8);
    } else if payload.len() <= 65_535 {
        frame.push(126);
        frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    } else {
        frame.push(127);
        frame.extend_from_slice(&(payload.len() as u64).to_be_bytes());
    }
    frame.extend_from_slice(payload);
    writer.write_all(&frame).await.is_ok() && writer.flush().await.is_ok()
}

fn compute_ws_accept(client_key: &str) -> String {
    let mut input = Vec::with_capacity(client_key.len() + WS_GUID.len());
    input.extend_from_slice(client_key.trim().as_bytes());
    input.extend_from_slice(WS_GUID.as_bytes());
    base64_encode(&sha1_digest(&input))
}

/// Pure-Rust SHA-1 (RFC 3174) used solely for RFC 6455 `Sec-WebSocket-Accept`.
fn sha1_digest(data: &[u8]) -> [u8; 20] {
    let mut h0: u32 = 0x6745_2301;
    let mut h1: u32 = 0xEFCD_AB89;
    let mut h2: u32 = 0x98BA_DCFE;
    let mut h3: u32 = 0x1032_5476;
    let mut h4: u32 = 0xC3D2_E1F0;

    let bit_len = (data.len() as u64) * 8;
    let mut msg = data.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }

        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for (i, &word) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(word);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }

    let mut out = [0u8; 20];
    out[0..4].copy_from_slice(&h0.to_be_bytes());
    out[4..8].copy_from_slice(&h1.to_be_bytes());
    out[8..12].copy_from_slice(&h2.to_be_bytes());
    out[12..16].copy_from_slice(&h3.to_be_bytes());
    out[16..20].copy_from_slice(&h4.to_be_bytes());
    out
}

/// Pure-Rust Base64 encoder (RFC 4648).
fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// Supervises the loopback WebSocket bridge listener, restarting or stopping it live whenever
/// `config_rx` receives an updated [`BridgeRuntimeConfig`] (e.g. toggling `bridge_enabled` or
/// changing `bridge_port` in Settings -> Bridge) until `shutdown_rx` signals exit (#93).
pub async fn run_bridge_supervisor<F>(
    bridge: BridgeServer,
    mut config_rx: watch::Receiver<BridgeRuntimeConfig>,
    mut shutdown_rx: watch::Receiver<bool>,
    on_event: F,
) where
    F: Fn(BridgeSupervisorEvent) + Send + Sync + 'static,
{
    struct ActiveListener {
        port: u16,
        stop_tx: watch::Sender<bool>,
        handle: tokio::task::JoinHandle<()>,
    }

    async fn stop_active(active: &mut Option<ActiveListener>) {
        if let Some(running) = active.take() {
            let _ = running.stop_tx.send(true);
            let _ = running.handle.await;
        }
    }

    let mut active: Option<ActiveListener> = None;
    let mut desired = *config_rx.borrow_and_update();

    loop {
        if *shutdown_rx.borrow() {
            stop_active(&mut active).await;
            break;
        }

        if !desired.enabled {
            stop_active(&mut active).await;
            bridge.mark_stopped();
            on_event(BridgeSupervisorEvent::Stopped);
        } else {
            let already_running_same_port = active
                .as_ref()
                .is_some_and(|a| a.port == desired.port && !a.handle.is_finished());
            if !already_running_same_port {
                stop_active(&mut active).await;
                match radar_core::validate_bridge_port(desired.port) {
                    Err(err) => {
                        warn!(port = desired.port, error = %err, "refusing invalid loopback bridge port");
                        bridge.record_bind_error(&err);
                        on_event(BridgeSupervisorEvent::BindFailed {
                            port: desired.port,
                            error: err,
                        });
                    }
                    Ok(port) => {
                        match BridgeServer::bind_loopback(
                            IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
                            port,
                        )
                        .await
                        {
                            Ok(listener) => {
                                let bound_port =
                                    listener.local_addr().map(|a| a.port()).unwrap_or(port);
                                bridge.mark_listening();
                                let (stop_tx, stop_rx) = watch::channel(false);
                                let bs = bridge.clone();
                                let handle = tokio::spawn(async move {
                                    if let Err(err) = bs.serve(listener, stop_rx).await {
                                        warn!(error = %err, "loopback bridge stopped with error");
                                    }
                                });
                                active = Some(ActiveListener {
                                    port,
                                    stop_tx,
                                    handle,
                                });
                                on_event(BridgeSupervisorEvent::Bound { port: bound_port });
                            }
                            Err(err) => {
                                warn!(port, error = %err, "failed to bind loopback bridge");
                                bridge.record_bind_error(&err);
                                on_event(BridgeSupervisorEvent::BindFailed { port, error: err });
                            }
                        }
                    }
                }
            }
        }

        tokio::select! {
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    stop_active(&mut active).await;
                    break;
                }
            }
            changed = config_rx.changed() => {
                if changed.is_err() {
                    stop_active(&mut active).await;
                    break;
                }
                desired = *config_rx.borrow_and_update();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc6455_websocket_accept_matches_spec_vector() {
        assert_eq!(
            compute_ws_accept("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }
}

use crate::actions::validate_external_url;
use crate::signalr_client::{
    SignalRClientConfig, SignalRConnectionState, SignalRError, SignalREvent, SignalRRecord,
    connect_and_handshake, fetch_health_hub_path, fetch_providers, jittered_backoff_duration,
    map_signalr_job_value, negotiate_signalr, parse_signalr_record, split_signalr_records,
};
use crate::sync_client::{ServerClient, SyncClientError, validate_server_url};
use chrono::{DateTime, Utc};
use eventsource_stream::Eventsource;
use futures_util::StreamExt;
use radar_core::{
    Clock, CoverageCheckConfig, CursorExpiredPayload, DeleteTrackedRequest, DesktopJob,
    DetailFetchMeta, DetailFetchStatus, DetailRefreshOutcome, HealthWarning, HttpTransport,
    JobSource, MoliPriority, MonitoringMode, NotificationDispatchMode, NotificationState,
    NotificationTraySink, Platform, PlatformHealth, PriorityGate, RefreshCooldown,
    RefreshCooldownReason, ScrapedJob, ScraperEngine, ScraperStore, ServerConfig, ServerEvent,
    ServerHealthSnapshot, TrackedCheckResponse, TrackedEvent, TrackedJob, TrackedSnapshot,
    UpsertTrackedRequest, WreqTransport, apply_detail_block_to_health,
    check_detail_refresh_cooldown, check_detail_refresh_deferral, check_tracking_manual_cooldown,
    evaluate_profiles, evaluate_tracking_poll_outcome, is_within_cairo_window,
    next_jittered_poll_interval, next_tracked_poll_interval, resolve_notification_state,
};
use radar_storage::{DesktopStore, StorageError};
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::watch;
use tokio::task::JoinSet;
use tracing::{info, warn};
use wreq::ws::message::Message as WsMessage;

/// Optional UI wake callback notified whenever background sync or local fallback changes state.
pub type UiWake = Arc<dyn Fn() + Send + Sync>;

/// Explicit outcome of syncing a desktop platform toggle to the Tailscale server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlatformSyncOutcome {
    Synced(ServerConfig),
    SavedLocallyOffline(String),
}

/// Routing decision for a manual Stage 2 detail refresh under the active monitoring mode (#29).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DetailRefreshRoute {
    Server,
    Local,
    Unsupported(String),
}

/// Resolves where a manual Stage 2 detail refresh should execute for `(mode, local_ip_enabled)` (#29).
pub fn resolve_detail_refresh_route(
    mode: MonitoringMode,
    local_ip_enabled: bool,
) -> DetailRefreshRoute {
    match mode {
        MonitoringMode::Local => DetailRefreshRoute::Local,
        MonitoringMode::Radar if local_ip_enabled => DetailRefreshRoute::Local,
        MonitoringMode::Radar => DetailRefreshRoute::Server,
        MonitoringMode::SignalR if local_ip_enabled => DetailRefreshRoute::Local,
        MonitoringMode::SignalR => DetailRefreshRoute::Unsupported(
            "SignalR server manages details externally. Enable Local IP for this platform to refresh details locally."
                .to_string(),
        ),
    }
}

/// Outcome of a desktop-initiated manual Stage 2 detail refresh (#29).
#[derive(Debug, Clone, PartialEq)]
pub enum DesktopRefreshOutcome {
    Refreshed(DesktopJob),
    Deferred(DesktopJob),
    Throttled(RefreshCooldown),
    Unsupported(String),
    Failed {
        status: Option<u16>,
        error: String,
        job: Option<DesktopJob>,
    },
}

/// Single rule deriving desired remote server scraping state in Tailscale server mode.
pub fn desired_server_platform_enabled(platform_enabled: bool, local_ip_enabled: bool) -> bool {
    platform_enabled && !local_ip_enabled
}

/// Explicit remote-server connection lifecycle (mirroring `anomalyco/rune` fetch `Status`
/// paired with a monotonic generation guard so stale responses are ignored).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerConnectionState {
    Disconnected,
    Connecting { url: String },
    Connected { url: String, sse_live: bool },
    Error { url: String, message: String },
}

struct ConnectionTracker {
    generation: u64,
    monitoring_mode: MonitoringMode,
    state: ServerConnectionState,
    signalr_state: SignalRConnectionState,
    last_health: Option<ServerHealthSnapshot>,
    status_seq: u64,
    status_message: Option<String>,
}

impl ConnectionTracker {
    fn new(monitoring_mode: MonitoringMode, signalr_url: &str) -> Self {
        let signalr_state = if signalr_url.trim().is_empty() {
            SignalRConnectionState::NotConfigured
        } else {
            SignalRConnectionState::Disconnected
        };
        Self {
            generation: 0,
            monitoring_mode,
            state: ServerConnectionState::Disconnected,
            signalr_state,
            last_health: None,
            status_seq: 0,
            status_message: None,
        }
    }

    fn set_status(&mut self, msg: String) {
        self.status_seq = self.status_seq.wrapping_add(1);
        self.status_message = Some(msg);
    }
}

/// Desktop background engine coordinating:
/// - A single active [`MonitoringMode`] (`radar`, `signalr`, or `local`) at any time
/// - `radar`: Catch-up sync, live SSE, remote controls, and optional Local IP fallback
/// - `signalr`: ASP.NET Core SignalR JSON-v1 over WebSocket and optional Local IP fallback
/// - `local`: Direct scraping for all four platforms with local pause & Cairo time window
#[derive(Clone)]
pub struct DesktopEngine {
    pub store: DesktopStore,
    transport: Arc<dyn HttpTransport>,
    clock: Arc<dyn Clock>,
    sink: Arc<dyn NotificationTraySink>,
    api_client: Option<wreq::Client>,
    sse_client: Option<wreq::Client>,
    signalr_config: Arc<Mutex<SignalRClientConfig>>,
    local_stagger_step: Arc<Mutex<Duration>>,
    tracker: Arc<Mutex<ConnectionTracker>>,
    quiet_seed: Arc<Mutex<BTreeSet<Platform>>>,
    /// Tracks `(mode, platform)` pairs that have completed at least one poll in the current
    /// desktop session so restarting in Local mode never emits a false outage-gap warning (#27).
    local_session_polled: Arc<Mutex<BTreeSet<(MonitoringMode, Platform)>>>,
    pending_toasts: Arc<Mutex<Vec<String>>>,
    moli_gate: PriorityGate,
    url_changed_tx: Arc<watch::Sender<u64>>,
    ui_wake: Arc<Mutex<Option<UiWake>>>,
}

impl DesktopEngine {
    pub fn new(
        store: DesktopStore,
        transport: Arc<dyn HttpTransport>,
        clock: Arc<dyn Clock>,
        sink: Arc<dyn NotificationTraySink>,
    ) -> Self {
        let (url_changed_tx, _) = watch::channel(0_u64);
        let sync = store.get_sync_state().ok();
        let initial_mode = sync
            .as_ref()
            .map(|s| s.monitoring_mode)
            .unwrap_or(MonitoringMode::Radar);
        let initial_signalr_url = sync
            .as_ref()
            .map(|s| s.signalr_server_url.as_str())
            .unwrap_or("");
        // Reuse `WreqTransport::plain_local()` (`.no_proxy()`) for Tailscale API requests so
        // system HTTP proxy env vars can never hijack desktop <-> server traffic (#29).
        // SSE/SignalR keep a separate no-proxy client without a total request timeout.
        let api_client = WreqTransport::plain_local().ok().map(|t| t.client());
        let sse_client = wreq::Client::builder()
            .no_proxy()
            .connect_timeout(Duration::from_secs(10))
            .build()
            .ok();
        Self {
            store,
            transport,
            clock,
            sink,
            api_client,
            sse_client,
            signalr_config: Arc::new(Mutex::new(SignalRClientConfig::default())),
            local_stagger_step: Arc::new(Mutex::new(Duration::from_secs(3))),
            tracker: Arc::new(Mutex::new(ConnectionTracker::new(
                initial_mode,
                initial_signalr_url,
            ))),
            quiet_seed: Arc::new(Mutex::new(BTreeSet::new())),
            local_session_polled: Arc::new(Mutex::new(BTreeSet::new())),
            pending_toasts: Arc::new(Mutex::new(Vec::new())),
            moli_gate: PriorityGate::new(),
            url_changed_tx: Arc::new(url_changed_tx),
            ui_wake: Arc::new(Mutex::new(None)),
        }
    }

    pub fn set_signalr_client_config(&self, cfg: SignalRClientConfig) {
        *self.signalr_config.lock().expect("signalr_config mutex") = cfg;
    }

    pub fn signalr_client_config(&self) -> SignalRClientConfig {
        self.signalr_config
            .lock()
            .expect("signalr_config mutex")
            .clone()
    }

    pub fn set_local_stagger_step(&self, step: Duration) {
        *self.local_stagger_step.lock().expect("stagger mutex") = step;
    }

    pub fn monitoring_mode(&self) -> MonitoringMode {
        self.tracker
            .lock()
            .expect("connection tracker mutex")
            .monitoring_mode
    }

    pub fn signalr_state(&self) -> SignalRConnectionState {
        self.tracker
            .lock()
            .expect("connection tracker mutex")
            .signalr_state
            .clone()
    }

    fn server_client(&self, url: impl Into<String>) -> Result<ServerClient, SyncClientError> {
        if let Some(client) = &self.api_client {
            Ok(ServerClient::with_client(client.clone(), url))
        } else {
            ServerClient::new(url)
        }
    }

    pub fn has_sse_subscriber(&self) -> bool {
        self.url_changed_tx.receiver_count() > 0
    }

    pub fn set_ui_wake(&self, wake: UiWake) {
        *self.ui_wake.lock().expect("ui_wake mutex") = Some(wake);
    }

    pub fn notify_ui(&self) {
        let cb = self.ui_wake.lock().expect("ui_wake mutex").clone();
        if let Some(cb) = cb {
            cb();
        }
    }

    pub fn is_quiet_hours_active(&self) -> Result<bool, String> {
        let quiet = self.store.get_quiet_hours().map_err(|e| e.to_string())?;
        let now = self.clock.now_utc();
        Ok(quiet.enabled && is_within_cairo_window(now, &quiet.start_eet, &quiet.end_eet))
    }

    /// Dispatches a test notification through the real sink, bypassing `alerts_paused`,
    /// quiet hours, and filter profiles.
    pub fn send_test_notification(&self) -> Result<(), String> {
        self.sink.notify_test()
    }

    pub fn now_utc(&self) -> DateTime<Utc> {
        self.clock.now_utc()
    }

    pub fn clock(&self) -> Arc<dyn Clock> {
        Arc::clone(&self.clock)
    }

    pub fn sink(&self) -> Arc<dyn NotificationTraySink> {
        Arc::clone(&self.sink)
    }

    pub fn cached_server_health(&self) -> Option<ServerHealthSnapshot> {
        self.tracker
            .lock()
            .expect("connection tracker mutex")
            .last_health
            .clone()
    }

    pub fn connection_state(&self) -> ServerConnectionState {
        self.tracker
            .lock()
            .expect("connection tracker mutex")
            .state
            .clone()
    }

    pub fn latest_status_message(&self) -> Option<(u64, String)> {
        let t = self.tracker.lock().expect("connection tracker mutex");
        t.status_message.as_ref().map(|m| (t.status_seq, m.clone()))
    }

    pub fn push_toast(&self, message: impl Into<String>) {
        self.pending_toasts
            .lock()
            .expect("pending_toasts mutex")
            .push(message.into());
        self.notify_ui();
    }

    pub fn drain_pending_toasts(&self) -> Vec<String> {
        std::mem::take(&mut *self.pending_toasts.lock().expect("pending_toasts mutex"))
    }

    pub fn is_platform_enabled(&self, platform: Platform) -> bool {
        self.store.is_platform_enabled(platform).unwrap_or(true)
    }

    fn is_local_ip_enabled(&self, mode: MonitoringMode, platform: Platform) -> bool {
        self.store
            .list_local_scraper_state(mode)
            .ok()
            .and_then(|entries| entries.into_iter().find(|e| e.platform == platform))
            .is_some_and(|e| e.enabled)
    }

    pub fn is_quiet_seed_armed(&self, platform: Platform) -> bool {
        self.quiet_seed
            .lock()
            .expect("quiet_seed mutex")
            .contains(&platform)
    }

    fn arm_quiet_seed(&self, platform: Platform) {
        self.quiet_seed
            .lock()
            .expect("quiet_seed mutex")
            .insert(platform);
    }

    fn clear_quiet_seed(&self, platform: Platform) {
        self.quiet_seed
            .lock()
            .expect("quiet_seed mutex")
            .remove(&platform);
    }

    fn current_generation(&self) -> u64 {
        self.tracker
            .lock()
            .expect("connection tracker mutex")
            .generation
    }

    fn capture_target(&self) -> Result<(u64, String), SyncClientError> {
        let generation = self.current_generation();
        let sync = self
            .store
            .get_sync_state()
            .map_err(|e| SyncClientError::Http(e.to_string()))?;
        let url = validate_server_url(&sync.server_base_url).map_err(SyncClientError::Http)?;
        Ok((generation, url))
    }

    /// Validates and persists a new server URL, advances the monotonic URL generation,
    /// clears stale cached server health, sets state to `Connecting`, and notifies the UI.
    pub fn set_server_url(&self, raw_url: &str) -> Result<(u64, String), String> {
        let url = validate_server_url(raw_url)?;
        self.store
            .set_server_base_url(&url)
            .map_err(|e| e.to_string())?;
        let generation = {
            let mut t = self.tracker.lock().expect("connection tracker mutex");
            t.generation = t.generation.wrapping_add(1);
            t.last_health = None;
            t.state = ServerConnectionState::Connecting { url: url.clone() };
            t.set_status(format!("Connecting to {url}…"));
            t.generation
        };
        let _ = self.url_changed_tx.send(generation);
        self.notify_ui();
        Ok((generation, url))
    }

    /// Switches the active monitoring mode, resets `last_listing_ids_json` (ADR 0001 #27),
    /// bumps the monotonic generation so in-flight work from the previous mode is ignored,
    /// and notifies the mode coordinator to tear down the previous mode before starting the next.
    pub fn set_monitoring_mode(&self, mode: MonitoringMode) -> Result<u64, String> {
        let prev_mode = self.monitoring_mode();
        self.store
            .set_monitoring_mode(mode)
            .map_err(|e| e.to_string())?;
        let _ = self.store.reset_last_listing_ids(prev_mode);
        let _ = self.store.reset_last_listing_ids(mode);
        self.local_session_polled
            .lock()
            .expect("local_session_polled mutex")
            .clear();
        let signalr_url = self
            .store
            .get_sync_state()
            .map(|s| s.signalr_server_url)
            .unwrap_or_default();

        let generation = {
            let mut t = self.tracker.lock().expect("connection tracker mutex");
            t.generation = t.generation.wrapping_add(1);
            t.monitoring_mode = mode;
            t.last_health = None;
            t.state = ServerConnectionState::Disconnected;
            t.signalr_state = if signalr_url.trim().is_empty() {
                SignalRConnectionState::NotConfigured
            } else if mode == MonitoringMode::SignalR {
                SignalRConnectionState::Connecting { url: signalr_url }
            } else {
                SignalRConnectionState::Disconnected
            };
            t.set_status(format!("Switched mode to {}", mode.display_name()));
            t.generation
        };
        let _ = self.url_changed_tx.send(generation);
        self.notify_ui();
        Ok(generation)
    }

    /// Validates and persists the SignalR server base URL. An empty URL transitions cleanly to
    /// `SignalRConnectionState::NotConfigured` with no error callout or reconnect loop.
    pub fn set_signalr_server_url(&self, raw_url: &str) -> Result<(u64, String), String> {
        let trimmed = raw_url.trim();
        if trimmed.is_empty() {
            self.store
                .set_signalr_server_url("")
                .map_err(|e| e.to_string())?;
            let generation = {
                let mut t = self.tracker.lock().expect("connection tracker mutex");
                t.generation = t.generation.wrapping_add(1);
                t.signalr_state = SignalRConnectionState::NotConfigured;
                t.set_status("SignalR server not configured".to_string());
                t.generation
            };
            let _ = self.url_changed_tx.send(generation);
            self.notify_ui();
            return Ok((generation, String::new()));
        }

        let url = validate_server_url(trimmed)?;
        self.store
            .set_signalr_server_url(&url)
            .map_err(|e| e.to_string())?;
        let generation = {
            let mut t = self.tracker.lock().expect("connection tracker mutex");
            t.generation = t.generation.wrapping_add(1);
            t.signalr_state = if t.monitoring_mode == MonitoringMode::SignalR {
                SignalRConnectionState::Connecting { url: url.clone() }
            } else {
                SignalRConnectionState::Disconnected
            };
            t.set_status(format!("Connecting to SignalR {url}…"));
            t.generation
        };
        let _ = self.url_changed_tx.send(generation);
        self.notify_ui();
        Ok((generation, url))
    }

    pub fn set_local_paused(&self, paused: bool) -> Result<(), String> {
        self.store
            .set_local_paused(paused)
            .map_err(|e| e.to_string())?;
        if !paused {
            self.local_session_polled
                .lock()
                .expect("local_session_polled mutex")
                .retain(|(m, _)| *m != MonitoringMode::Local);
        }
        self.notify_ui();
        Ok(())
    }

    pub fn set_local_window(&self, start_eet: &str, end_eet: &str) -> Result<(), String> {
        radar_core::validate_hhmm_pair(start_eet, end_eet).map_err(|e| e.to_string())?;
        self.store
            .set_local_window(start_eet, end_eet)
            .map_err(|e| e.to_string())?;
        self.notify_ui();
        Ok(())
    }

    fn mark_connecting(&self, generation: u64, url: &str) {
        let changed = {
            let mut t = self.tracker.lock().expect("connection tracker mutex");
            if t.generation != generation || !matches!(t.state, ServerConnectionState::Disconnected)
            {
                return;
            }
            t.state = ServerConnectionState::Connecting {
                url: url.to_string(),
            };
            t.set_status(format!("Connecting to {url}…"));
            true
        };
        if changed {
            self.notify_ui();
        }
    }

    fn set_sse_live(&self, generation: u64, url: &str, sse_live: bool) {
        let changed = {
            let mut t = self.tracker.lock().expect("connection tracker mutex");
            if t.generation != generation {
                return;
            }
            match &mut t.state {
                ServerConnectionState::Connected {
                    url: cur_url,
                    sse_live: cur_live,
                } if cur_url == url => {
                    if *cur_live == sse_live {
                        return;
                    }
                    *cur_live = sse_live;
                }
                _ if sse_live => {
                    t.state = ServerConnectionState::Connected {
                        url: url.to_string(),
                        sse_live: true,
                    };
                }
                _ => return,
            }
            if sse_live {
                t.set_status(format!("Connected to {url} (live SSE)"));
            } else {
                t.set_status(format!("Connected to {url} (SSE reconnecting…)"));
            }
            true
        };
        if changed {
            self.notify_ui();
        }
    }

    fn record_sse_status_error(&self, generation: u64, url: &str, message: &str) {
        let changed = {
            let mut t = self.tracker.lock().expect("connection tracker mutex");
            if t.generation != generation {
                return;
            }
            t.set_status(format!("Connected to {url} (SSE unavailable: {message})"));
            true
        };
        if changed {
            self.notify_ui();
        }
    }

    /// Runs the full evaluation + quiet-hours gate + persistence + notification/badge pipeline
    /// for a single incoming job with an explicit [`NotificationDispatchMode`].
    pub fn ingest_job_with_mode(
        &self,
        job: &ScrapedJob,
        source: JobSource,
        server_seq_id: Option<i64>,
        mode: NotificationDispatchMode,
    ) -> Result<Option<DesktopJob>, String> {
        self.ingest_job_inner(
            job,
            source,
            server_seq_id,
            mode,
            mode != NotificationDispatchMode::BatchDeferred,
            None,
        )
    }

    fn ingest_job_inner(
        &self,
        job: &ScrapedJob,
        source: JobSource,
        server_seq_id: Option<i64>,
        mode: NotificationDispatchMode,
        notify_immediately: bool,
        detail_meta: Option<&DetailFetchMeta>,
    ) -> Result<Option<DesktopJob>, String> {
        if !self
            .store
            .is_platform_enabled(job.platform)
            .map_err(|e| e.to_string())?
        {
            // Drop disabled-platform jobs before inserting/notifying, while still advancing cursor.
            if let Some(seq_id) = server_seq_id {
                self.store
                    .advance_last_synced_seq_id(seq_id)
                    .map_err(|e| e.to_string())?;
            }
            return Ok(None);
        }

        let (profiles, sync, quiet) = self
            .store
            .get_ingestion_context()
            .map_err(|e| e.to_string())?;
        let has_active_profiles = profiles.iter().any(|p| p.enabled);
        let matched_ids = evaluate_profiles(job, &profiles);
        let matched_names: Vec<String> = profiles
            .iter()
            .filter(|p| matched_ids.contains(&p.id))
            .map(|p| p.name.clone())
            .collect();
        let alert_eligible = !has_active_profiles || !matched_ids.is_empty();

        let now = self.clock.now_utc();
        let in_quiet =
            quiet.enabled && is_within_cairo_window(now, &quiet.start_eet, &quiet.end_eet);

        let notif_state = if !alert_eligible {
            NotificationState::NotMatched
        } else if mode == NotificationDispatchMode::CatchUp {
            NotificationState::SuppressedCatchUp
        } else {
            let platform_alerts_muted = self
                .store
                .is_platform_alerts_muted(job.platform)
                .map_err(|e| e.to_string())?;
            resolve_notification_state(sync.alerts_paused, in_quiet, platform_alerts_muted)
        };

        let inserted = match detail_meta {
            Some(meta) => self
                .store
                .insert_incoming_job_with_detail(
                    job,
                    source,
                    server_seq_id,
                    &matched_ids,
                    notif_state,
                    meta,
                )
                .map_err(|e| e.to_string())?,
            None => self
                .store
                .insert_incoming_job(job, source, server_seq_id, &matched_ids, notif_state)
                .map_err(|e| e.to_string())?,
        };

        if let Some(mut dj) = inserted {
            if mode == NotificationDispatchMode::Live
                && notif_state == NotificationState::Dispatched
                && let Err(err) = self.sink.notify_job(job, &matched_names)
            {
                warn!(
                    kind = "job",
                    key = %job.composite_key(),
                    error = %err,
                    "recording failed notification state"
                );
                let _ = self
                    .store
                    .set_notification_state(dj.id, NotificationState::Failed);
                dj.notification_state = NotificationState::Failed;
            }
            if notify_immediately {
                if let Ok(unread) = self.store.unread_inbox_count() {
                    self.sink.set_unread_badge(unread);
                }
                self.notify_ui();
            }
            return Ok(Some(dj));
        }

        Ok(None)
    }

    /// Refreshes the system tray unread Inbox count badge immediately (e.g. after read/hide/filter changes).
    pub fn refresh_unread_badge(&self) {
        if let Ok(unread) = self.store.unread_inbox_count() {
            self.sink.set_unread_badge(unread);
        }
    }

    /// Catches up all missed server jobs starting from `last_synced_seq_id`.
    pub async fn catch_up_once(&self) -> Result<usize, SyncClientError> {
        let (generation, url) = self.capture_target()?;
        self.catch_up_once_for_generation(generation, &url).await
    }

    /// Catches up missed server jobs for a specific URL generation, stopping early if superseded.
    pub async fn catch_up_once_for_generation(
        &self,
        generation: u64,
        url: &str,
    ) -> Result<usize, SyncClientError> {
        let client = self.server_client(url)?;
        let mut cursor = self
            .store
            .get_sync_state()
            .map_err(|e| SyncClientError::Http(e.to_string()))?
            .last_synced_seq_id;
        let mut total_inserted = 0usize;

        loop {
            if self.current_generation() != generation {
                return Ok(total_inserted);
            }
            let page = client.fetch_jobs_since(cursor, 200).await?;
            if self.current_generation() != generation {
                return Ok(total_inserted);
            }
            if page.jobs.is_empty() {
                break;
            }
            let mut page_inserted = 0usize;
            for sj in &page.jobs {
                if self.current_generation() != generation {
                    if page_inserted > 0 {
                        self.refresh_unread_badge();
                        self.notify_ui();
                    }
                    return Ok(total_inserted);
                }
                cursor = cursor.max(sj.seq_id);
                if let Ok(Some(_)) = self.ingest_job_inner(
                    &sj.job,
                    JobSource::Server,
                    Some(sj.seq_id),
                    NotificationDispatchMode::CatchUp,
                    false,
                    Some(&DetailFetchMeta {
                        status: sj.detail_status,
                        fetched_at: sj.detail_fetched_at,
                        last_attempt_at: sj.detail_last_attempt_at,
                        error: sj.detail_error.clone(),
                    }),
                ) {
                    total_inserted += 1;
                    page_inserted += 1;
                }
            }
            if page_inserted > 0 {
                self.refresh_unread_badge();
                self.notify_ui();
            }
            if !page.has_more {
                break;
            }
        }

        Ok(total_inserted)
    }

    /// Records a catch-up failure that occurred after a successful health check.
    pub fn record_catch_up_error(&self, generation: u64, url: &str, message: &str) {
        let changed = {
            let mut t = self.tracker.lock().expect("connection tracker mutex");
            if t.generation != generation {
                return;
            }
            t.set_status(format!(
                "Connected to {url}, but catch-up failed: {message}"
            ));
            true
        };
        if changed {
            self.notify_ui();
        }
    }

    /// Runs a fresh health check + platform state reconciliation first (fast-fail when
    /// unreachable) followed by job catch-up for a specific URL generation.
    pub async fn connect_for_generation(&self, generation: u64, url: String) {
        if let Err(err) = self
            .reconcile_platforms_for_generation(generation, &url)
            .await
        {
            warn!(url = %url, error = %err, "server health check/reconciliation failed");
            return;
        }
        if let Err(err) = self.catch_up_once_for_generation(generation, &url).await {
            warn!(url = %url, error = %err, "catch-up failed after connecting");
            self.record_catch_up_error(generation, &url, &err.to_string());
        }
    }

    /// Connects to `GET /events` after fetching health and running a `since_seq` catch-up,
    /// deduplicating overlap by `seq_id <= last_synced_seq_id` and `(platform, external_id)`.
    /// Restarts immediately when the server URL generation changes and reconnects on stream drop.
    pub async fn run_sse_loop(&self, mut shutdown_rx: watch::Receiver<bool>) {
        let mut url_changed = self.url_changed_tx.subscribe();
        let mut retry_secs = 2_u64;

        'outer: loop {
            if *shutdown_rx.borrow() {
                break;
            }

            let generation = *url_changed.borrow_and_update();
            let target_url = match self.store.get_sync_state() {
                Ok(sync) => match validate_server_url(&sync.server_base_url) {
                    Ok(url) => url,
                    Err(err) => {
                        self.record_connection_error(generation, sync.server_base_url, err);
                        tokio::select! {
                            res = url_changed.changed() => {
                                if res.is_err() {
                                    break 'outer;
                                }
                                retry_secs = 2;
                                continue 'outer;
                            }
                            _ = shutdown_rx.changed() => {
                                if *shutdown_rx.borrow() {
                                    break 'outer;
                                }
                            }
                        }
                        continue 'outer;
                    }
                },
                Err(err) => {
                    self.record_connection_error(generation, String::new(), err.to_string());
                    tokio::select! {
                        _ = tokio::time::sleep(Duration::from_secs(retry_secs)) => {}
                        res = url_changed.changed() => {
                            if res.is_err() {
                                break 'outer;
                            }
                            retry_secs = 2;
                            continue 'outer;
                        }
                        _ = shutdown_rx.changed() => {
                            if *shutdown_rx.borrow() {
                                break 'outer;
                            }
                        }
                    }
                    retry_secs = (retry_secs * 2).min(30);
                    continue 'outer;
                }
            };

            self.mark_connecting(generation, &target_url);

            let health_res = tokio::select! {
                res = self.reconcile_platforms_for_generation(generation, &target_url) => res,
                res = url_changed.changed() => {
                    if res.is_err() {
                        break 'outer;
                    }
                    retry_secs = 2;
                    continue 'outer;
                }
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break 'outer;
                    }
                    continue 'outer;
                }
            };
            if let Err(SyncClientError::Http(err)) = &health_res {
                warn!(url = %target_url, error = %err, "server unreachable; backing off");
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(retry_secs)) => {}
                    res = url_changed.changed() => {
                        if res.is_err() {
                            break 'outer;
                        }
                        retry_secs = 2;
                        continue 'outer;
                    }
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            break 'outer;
                        }
                    }
                }
                retry_secs = (retry_secs * 2).min(30);
                continue 'outer;
            }

            let catch_up_res = tokio::select! {
                res = self.catch_up_once_for_generation(generation, &target_url) => res,
                res = url_changed.changed() => {
                    if res.is_err() {
                        break 'outer;
                    }
                    retry_secs = 2;
                    continue 'outer;
                }
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break 'outer;
                    }
                    continue 'outer;
                }
            };
            if let Err(err) = catch_up_res {
                warn!(url = %target_url, error = %err, "catch-up failed before SSE connect");
                if health_res.is_ok() {
                    self.record_catch_up_error(generation, &target_url, &err.to_string());
                }
            }

            // Flush offline tracking mutations and catch up missed tracking events (coalesced notify).
            let _ = self
                .flush_pending_tracked_sync_for_generation(generation, &target_url)
                .await;
            if let Err(err) = self
                .catch_up_tracked_events_for_generation(generation, &target_url)
                .await
            {
                warn!(url = %target_url, error = %err, "tracked event catch-up failed before SSE connect");
            }

            let events_url = format!("{target_url}/events");
            let last_event_seq = self
                .store
                .get_sync_state()
                .map(|s| s.last_event_seq_id)
                .unwrap_or(0);
            // Reuse the persistent SSE client (10s connect timeout, no total timeout).
            let sse_client = match &self.sse_client {
                Some(c) => c.clone(),
                None => match wreq::Client::builder()
                    .no_proxy()
                    .connect_timeout(Duration::from_secs(10))
                    .build()
                {
                    Ok(c) => c,
                    Err(err) => {
                        self.record_connection_error(
                            generation,
                            target_url.clone(),
                            format!("SSE client error: {err}"),
                        );
                        tokio::select! {
                            _ = tokio::time::sleep(Duration::from_secs(retry_secs)) => {}
                            res = url_changed.changed() => {
                                if res.is_err() {
                                    break 'outer;
                                }
                                retry_secs = 2;
                                continue 'outer;
                            }
                            _ = shutdown_rx.changed() => {
                                if *shutdown_rx.borrow() {
                                    break 'outer;
                                }
                            }
                        }
                        retry_secs = (retry_secs * 2).min(30);
                        continue 'outer;
                    }
                },
            };
            let mut sse_req = sse_client.get(&events_url);
            if last_event_seq > 0 {
                sse_req = sse_req.header("last-event-id", last_event_seq.to_string());
            }
            let resp = tokio::select! {
                res = sse_req.send() => res,
                res = url_changed.changed() => {
                    if res.is_err() {
                        break 'outer;
                    }
                    retry_secs = 2;
                    continue 'outer;
                }
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break 'outer;
                    }
                    continue 'outer;
                }
            };

            match resp {
                Ok(r) if r.status().as_u16() == 200 => {
                    info!(url = %events_url, "connected to Radar server SSE stream");
                    retry_secs = 2;
                    self.set_sse_live(generation, &target_url, true);
                    let mut stream = r.bytes_stream().eventsource();
                    loop {
                        tokio::select! {
                            next = stream.next() => {
                                match next {
                                    Some(Ok(ev)) => {
                                        if self.current_generation() != generation {
                                            retry_secs = 2;
                                            continue 'outer;
                                        }
                                        self.handle_sse_frame(&ev.event, &ev.data);
                                    }
                                    Some(Err(err)) => {
                                        warn!(
                                            url = %target_url,
                                            error = %err,
                                            "SSE stream error; reconnecting"
                                        );
                                        self.set_sse_live(generation, &target_url, false);
                                        break;
                                    }
                                    None => {
                                        warn!(
                                            url = %target_url,
                                            "SSE stream closed by server; reconnecting"
                                        );
                                        self.set_sse_live(generation, &target_url, false);
                                        break;
                                    }
                                }
                            }
                            res = url_changed.changed() => {
                                if res.is_err() {
                                    break 'outer;
                                }
                                retry_secs = 2;
                                continue 'outer;
                            }
                            _ = shutdown_rx.changed() => {
                                if *shutdown_rx.borrow() {
                                    break 'outer;
                                }
                            }
                        }
                    }
                }
                Ok(r) => {
                    let status = r.status().as_u16();
                    warn!(url = %events_url, status, "SSE endpoint returned non-200");
                    self.set_sse_live(generation, &target_url, false);
                    if health_res.is_ok() {
                        self.record_sse_status_error(
                            generation,
                            &target_url,
                            &format!("HTTP {status}"),
                        );
                    }
                }
                Err(err) => {
                    warn!(url = %events_url, error = %err, "SSE connect failed");
                    self.set_sse_live(generation, &target_url, false);
                    if health_res.is_ok() {
                        self.record_sse_status_error(generation, &target_url, &err.to_string());
                    }
                }
            }

            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(retry_secs)) => {}
                res = url_changed.changed() => {
                    if res.is_err() {
                        break 'outer;
                    }
                    retry_secs = 2;
                    continue 'outer;
                }
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break 'outer;
                    }
                }
            }
            retry_secs = (retry_secs * 2).min(30);
        }
    }

    pub fn handle_sse_data(&self, data: &str) {
        self.handle_sse_frame("", data);
    }

    pub fn handle_sse_frame(&self, event_name: &str, data: &str) {
        if event_name == "cursor_expired" {
            let Ok(_expired) = serde_json::from_str::<CursorExpiredPayload>(data) else {
                return;
            };
            if self.monitoring_mode() == MonitoringMode::Radar
                && let Ok((generation, url)) = self.capture_target()
            {
                let engine = self.clone();
                if let Ok(handle) = tokio::runtime::Handle::try_current() {
                    handle.spawn(async move {
                        let _ = engine
                            .recover_tracked_snapshot_for_generation(generation, &url)
                            .await;
                    });
                }
            }
            return;
        }
        let Ok(event) = serde_json::from_str::<ServerEvent>(data) else {
            return;
        };
        match event {
            ServerEvent::Job { job } => {
                // If this job already exists locally (e.g. server re-emitted it after a manual
                // detail refresh), upsert non-destructively even when `seq_id <= last_seq`,
                // without duplicating notifications or touching user triage/notes (#29).
                if let Ok(Some(_)) = self
                    .store
                    .get_job_by_composite_key(job.job.platform, &job.job.external_id)
                {
                    if self
                        .store
                        .upsert_server_job(
                            &job,
                            JobSource::Server,
                            &[],
                            NotificationState::NotMatched,
                        )
                        .is_ok()
                    {
                        self.notify_ui();
                    }
                    return;
                }
                let last_seq = self
                    .store
                    .get_sync_state()
                    .map(|s| s.last_synced_seq_id)
                    .unwrap_or(0);
                if job.seq_id <= last_seq {
                    return;
                }
                let _ = self.ingest_job_inner(
                    &job.job,
                    JobSource::Server,
                    Some(job.seq_id),
                    NotificationDispatchMode::Live,
                    true,
                    Some(&DetailFetchMeta {
                        status: job.detail_status,
                        fetched_at: job.detail_fetched_at,
                        last_attempt_at: job.detail_last_attempt_at,
                        error: job.detail_error.clone(),
                    }),
                );
            }
            ServerEvent::Health { health, warning } => {
                {
                    let mut t = self.tracker.lock().expect("connection tracker mutex");
                    if let Some(snapshot) = t.last_health.as_mut()
                        && let Some(slot) = snapshot
                            .platforms
                            .iter_mut()
                            .find(|p| p.platform == health.platform)
                    {
                        *slot = *health;
                    }
                }
                if let Some(w) = warning {
                    if !self.is_platform_enabled(w.platform) {
                        info!(
                            platform = %w.platform,
                            "suppressing health warning for disabled platform"
                        );
                    } else if !self.is_quiet_hours_active().unwrap_or(false) {
                        let _ = self.sink.notify_health_warning(&w);
                    } else {
                        info!(
                            platform = %w.platform,
                            "suppressing health warning popup during quiet hours"
                        );
                    }
                }
                self.notify_ui();
            }
            ServerEvent::Config { config } => {
                {
                    let mut t = self.tracker.lock().expect("connection tracker mutex");
                    if let Some(snapshot) = t.last_health.as_mut() {
                        snapshot.config = config;
                    }
                }
                self.notify_ui();
            }
            ServerEvent::Tracked { tracked, event } => {
                let advance = self.monitoring_mode() == MonitoringMode::Radar;
                if let Ok(inserted) = self.store.apply_server_tracked_event(
                    Some(tracked.as_ref()),
                    event.as_deref(),
                    advance,
                ) {
                    if inserted
                        && let Some(ev) = event.as_deref()
                        && ev.is_high_signal
                        && !self.is_quiet_hours_active().unwrap_or(false)
                        && !self
                            .store
                            .is_platform_alerts_muted(ev.platform)
                            .unwrap_or(false)
                    {
                        let title = ev
                            .job_title
                            .as_deref()
                            .map(ToOwned::to_owned)
                            .or_else(|| {
                                self.store
                                    .get_job_by_composite_key(ev.platform, &ev.external_id)
                                    .ok()
                                    .flatten()
                                    .map(|j| j.job.title)
                            })
                            .unwrap_or_else(|| ev.external_id.clone());
                        let _ = self.sink.notify_tracked_event(ev, &title);
                    }
                    self.notify_ui();
                }
            }
        }
    }

    /// Runs one local scrape cycle for `(mode, platform)`.
    /// In `MonitoringMode::Local`, respects `local_paused` and the local Cairo time window and
    /// tags inserted jobs as `JobSource::Local`. In `Radar` and `SignalR` modes, scrapes 24/7
    /// when Local IP is toggled on and tags inserted jobs as `JobSource::LocalFallback`.
    pub async fn poll_local_scraper_once(
        &self,
        mode: MonitoringMode,
        platform: Platform,
    ) -> Result<usize, String> {
        if !self.is_platform_enabled(platform) {
            return Ok(0);
        }
        let entries = self
            .store
            .list_local_scraper_state(mode)
            .map_err(|e| e.to_string())?;
        let Some(entry) = entries.into_iter().find(|e| e.platform == platform) else {
            return Ok(0);
        };
        if !entry.enabled {
            return Ok(0);
        }

        let (paused, window_start, window_end, job_source) = if mode == MonitoringMode::Local {
            let sync = self.store.get_sync_state().map_err(|e| e.to_string())?;
            (
                sync.local_paused,
                sync.local_window_start_eet,
                sync.local_window_end_eet,
                JobSource::Local,
            )
        } else {
            (
                false,
                "00:00".to_string(),
                "00:00".to_string(),
                JobSource::LocalFallback,
            )
        };

        let quiet_seed = self.is_quiet_seed_armed(platform);
        let already_polled_this_session = self
            .local_session_polled
            .lock()
            .expect("local_session_polled mutex")
            .contains(&(mode, platform));
        // Disable outage gap check in SignalR mode (ADR 0001 #27) and on the first poll of a
        // desktop session in Local/fallback mode so normal app restarts stay quiet.
        let check_outage_gap = mode != MonitoringMode::SignalR && already_polled_this_session;
        let coverage_cfg = CoverageCheckConfig {
            configured_poll_interval: Duration::from_secs(45),
            check_outage_gap,
        };
        let adapter = LocalScraperStoreAdapter {
            store: self.store.clone(),
            mode,
        };
        let scraper =
            ScraperEngine::for_local_fallback(Arc::clone(&self.transport), Arc::clone(&self.clock));
        let result = scraper
            .poll_platform_with_coverage(
                platform,
                entry.health,
                &adapter,
                true,
                paused,
                &window_start,
                &window_end,
                coverage_cfg,
            )
            .await;

        if result.skipped_reason.is_none() && mode != MonitoringMode::SignalR {
            self.local_session_polled
                .lock()
                .expect("local_session_polled mutex")
                .insert((mode, platform));
        }

        let poll_succeeded = result.skipped_reason.is_none()
            && result.health.last_error.is_none()
            && result.health.status == radar_core::HealthStatus::Healthy;

        // Re-check enabled flag after async poll in case the platform was disabled mid-flight.
        if !self.is_platform_enabled(platform) {
            return Ok(0);
        }

        let dispatch_mode = if quiet_seed {
            NotificationDispatchMode::CatchUp
        } else {
            NotificationDispatchMode::BatchDeferred
        };
        let profiles = self
            .store
            .list_filter_profiles()
            .map_err(|e| e.to_string())?;
        let mut inserted = 0usize;
        let mut dispatch_candidates: Vec<(i64, ScrapedJob, Vec<String>)> = Vec::new();
        for (idx, job) in result.inserted_jobs.iter().enumerate() {
            let meta = result.inserted_details.get(idx);
            if let Ok(Some(dj)) =
                self.ingest_job_inner(job, job_source, None, dispatch_mode, false, meta)
            {
                inserted += 1;
                if !quiet_seed && dj.notification_state == NotificationState::Dispatched {
                    let matched_names: Vec<String> = profiles
                        .iter()
                        .filter(|p| dj.matched_profile_ids.contains(&p.id))
                        .map(|p| p.name.clone())
                        .collect();
                    dispatch_candidates.push((dj.id, job.clone(), matched_names));
                }
            }
        }

        if quiet_seed && poll_succeeded {
            self.clear_quiet_seed(platform);
        }

        if inserted > 0 {
            self.refresh_unread_badge();
        }

        match dispatch_candidates.len() {
            0 => {}
            1..=3 => {
                for (job_id, job, matched_names) in &dispatch_candidates {
                    if let Err(err) = self.sink.notify_job(job, matched_names) {
                        warn!(
                            kind = "job",
                            key = %job.composite_key(),
                            error = %err,
                            "recording failed notification state"
                        );
                        let _ = self
                            .store
                            .set_notification_state(*job_id, NotificationState::Failed);
                    }
                }
            }
            count => {
                if let Err(err) = self.sink.notify_job_summary(platform, count) {
                    warn!(
                        kind = "job_summary",
                        platform = %platform,
                        count,
                        error = %err,
                        "recording failed summary notification state"
                    );
                    let ids: Vec<i64> = dispatch_candidates.iter().map(|(id, _, _)| *id).collect();
                    let _ = self
                        .store
                        .set_notification_state_batch(&ids, NotificationState::Failed);
                }
            }
        }

        if let Some(warning) = &result.warning {
            if !self.is_platform_enabled(warning.platform) {
                info!(
                    platform = %warning.platform,
                    "suppressing health warning for disabled platform"
                );
            } else if !self.is_quiet_hours_active().unwrap_or(false) {
                let _ = self.sink.notify_health_warning(warning);
            } else {
                info!(
                    platform = %warning.platform,
                    "suppressing health warning popup during quiet hours"
                );
            }
        }
        self.notify_ui();
        Ok(inserted)
    }

    /// Persists acknowledgement of an active coverage warning on either local scraper state
    /// or `radar-server` (via `POST /health/{platform}/acknowledge-gap`).
    pub async fn acknowledge_coverage_gap(&self, platform: Platform) -> Result<(), String> {
        let mode = self.monitoring_mode();
        let local_on = self.is_local_ip_enabled(mode, platform);
        if mode == MonitoringMode::Local || local_on {
            self.store
                .acknowledge_local_coverage_gap(mode, platform)
                .map_err(|e| e.to_string())?;
            self.notify_ui();
            return Ok(());
        }
        if mode == MonitoringMode::Radar {
            let (generation, url) = self.capture_target().map_err(|e| e.to_string())?;
            let client = self.server_client(url).map_err(|e| e.to_string())?;
            let updated = client
                .acknowledge_coverage_gap(platform)
                .await
                .map_err(|e| e.to_string())?;
            {
                let mut t = self.tracker.lock().expect("connection tracker mutex");
                if t.generation == generation
                    && let Some(snap) = t.last_health.as_mut()
                    && let Some(slot) = snap.platforms.iter_mut().find(|h| h.platform == platform)
                {
                    *slot = updated;
                }
            }
            self.notify_ui();
        }
        Ok(())
    }

    /// Backwards-compatible wrapper running one local IP fallback cycle in `MonitoringMode::Radar`.
    pub async fn poll_local_fallback_once(&self, platform: Platform) -> Result<usize, String> {
        self.poll_local_scraper_once(MonitoringMode::Radar, platform)
            .await
    }

    /// Runs the single active monitoring mode coordinator.
    /// Switching modes cancels all running tasks, closes SSE/SignalR sockets, stops poll timers,
    /// and awaits teardown (dropping any active `moli` child with `kill_on_drop(true)`) before
    /// starting the next mode.
    pub async fn run_mode_coordinator(&self, mut shutdown_rx: watch::Receiver<bool>) {
        let mut gen_rx = self.url_changed_tx.subscribe();
        loop {
            if *shutdown_rx.borrow() {
                break;
            }
            let _ = gen_rx.borrow_and_update();
            let active_mode = self.monitoring_mode();
            let (mode_stop_tx, mode_stop_rx) = watch::channel(false);
            let mut tasks = JoinSet::new();

            match active_mode {
                MonitoringMode::Radar => {
                    let eng = self.clone();
                    let rx = mode_stop_rx.clone();
                    tasks.spawn(async move {
                        eng.run_sse_loop(rx).await;
                    });
                }
                MonitoringMode::SignalR => {
                    let eng = self.clone();
                    let rx = mode_stop_rx.clone();
                    tasks.spawn(async move {
                        eng.run_signalr_loop(rx).await;
                    });
                }
                MonitoringMode::Local => {}
            }

            let stagger_step = *self.local_stagger_step.lock().expect("stagger mutex");
            for (idx, platform) in Platform::ALL.into_iter().enumerate() {
                let engine = self.clone();
                let mut stop = mode_stop_rx.clone();
                let initial_delay = if active_mode == MonitoringMode::Local {
                    stagger_step.saturating_mul(idx as u32)
                } else {
                    Duration::ZERO
                };
                tasks.spawn(async move {
                    if !initial_delay.is_zero() {
                        tokio::select! {
                            _ = tokio::time::sleep(initial_delay) => {}
                            _ = stop.changed() => {
                                if *stop.borrow() {
                                    return;
                                }
                            }
                        }
                    }
                    loop {
                        if *stop.borrow() {
                            break;
                        }
                        if engine.is_platform_enabled(platform)
                            && let Err(err) =
                                engine.poll_local_scraper_once(active_mode, platform).await
                        {
                            warn!(
                                mode = %active_mode,
                                platform = %platform,
                                error = %err,
                                "local scraper poll failed"
                            );
                        }
                        let wait = {
                            let mut rng = rand::rng();
                            next_jittered_poll_interval(&mut rng)
                        };
                        tokio::select! {
                            _ = tokio::time::sleep(wait) => {}
                            _ = stop.changed() => {
                                if *stop.borrow() {
                                    break;
                                }
                            }
                        }
                    }
                });
            }

            // Lightweight local tracking loop (runs only for desktop-owned platforms).
            {
                let engine = self.clone();
                let mut stop = mode_stop_rx.clone();
                tasks.spawn(async move {
                    loop {
                        if *stop.borrow() {
                            break;
                        }
                        for platform in Platform::ALL {
                            if engine.should_poll_tracked_locally(active_mode, platform) {
                                let _ = engine.poll_local_tracked_once(active_mode, platform).await;
                            }
                        }
                        tokio::select! {
                            _ = tokio::time::sleep(Duration::from_secs(30)) => {}
                            _ = stop.changed() => {
                                if *stop.borrow() {
                                    break;
                                }
                            }
                        }
                    }
                });
            }

            // Wait until either the app shuts down OR the active mode changes.
            let should_exit = loop {
                tokio::select! {
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            break true;
                        }
                    }
                    res = gen_rx.changed() => {
                        if res.is_err() {
                            break true;
                        }
                        if self.monitoring_mode() != active_mode {
                            break false;
                        }
                    }
                }
            };

            let _ = mode_stop_tx.send(true);
            tasks.abort_all();
            while tasks.join_next().await.is_some() {}

            if should_exit {
                break;
            }
        }
    }

    /// Connects to a SignalR ASP.NET Core SignalR hub over WebSocket JSON-v1, checking `/health`
    /// and `/api/providers` first, enforcing inactivity timeout, and reconnecting with jittered
    /// exponential backoff (2s..30s) reset only after a valid `{}` handshake succeeds.
    pub async fn run_signalr_loop(&self, mut shutdown_rx: watch::Receiver<bool>) {
        let mut url_changed = self.url_changed_tx.subscribe();
        let mut backoff_attempt = 0_u32;

        'outer: loop {
            if *shutdown_rx.borrow() || self.monitoring_mode() != MonitoringMode::SignalR {
                break;
            }
            let generation = *url_changed.borrow_and_update();
            let cfg = self.signalr_client_config();

            let target_url = match self.store.get_sync_state() {
                Ok(sync) => {
                    let raw = sync.signalr_server_url.trim().to_string();
                    if raw.is_empty() {
                        self.set_signalr_state(generation, SignalRConnectionState::NotConfigured);
                        tokio::select! {
                            res = url_changed.changed() => {
                                if res.is_err() {
                                    break 'outer;
                                }
                                backoff_attempt = 0;
                                continue 'outer;
                            }
                            _ = shutdown_rx.changed() => {
                                if *shutdown_rx.borrow() {
                                    break 'outer;
                                }
                            }
                        }
                        continue 'outer;
                    }
                    match validate_server_url(&raw) {
                        Ok(valid) => valid,
                        Err(err) => {
                            self.set_signalr_state(
                                generation,
                                SignalRConnectionState::Error {
                                    url: raw,
                                    message: err,
                                },
                            );
                            tokio::select! {
                                res = url_changed.changed() => {
                                    if res.is_err() {
                                        break 'outer;
                                    }
                                    backoff_attempt = 0;
                                    continue 'outer;
                                }
                                _ = shutdown_rx.changed() => {
                                    if *shutdown_rx.borrow() {
                                        break 'outer;
                                    }
                                }
                            }
                            continue 'outer;
                        }
                    }
                }
                Err(err) => {
                    self.set_signalr_state(
                        generation,
                        SignalRConnectionState::Error {
                            url: String::new(),
                            message: err.to_string(),
                        },
                    );
                    if self
                        .wait_signalr_backoff(
                            &cfg,
                            &mut backoff_attempt,
                            &mut url_changed,
                            &mut shutdown_rx,
                        )
                        .await
                    {
                        break 'outer;
                    }
                    continue 'outer;
                }
            };

            self.set_signalr_state(
                generation,
                SignalRConnectionState::Connecting {
                    url: target_url.clone(),
                },
            );

            let client = match &self.sse_client {
                Some(c) => c.clone(),
                None => match wreq::Client::builder()
                    .no_proxy()
                    .connect_timeout(cfg.connect_timeout)
                    .build()
                {
                    Ok(c) => c,
                    Err(err) => {
                        self.set_signalr_state(
                            generation,
                            SignalRConnectionState::Error {
                                url: target_url,
                                message: format!("HTTP client error: {err}"),
                            },
                        );
                        if self
                            .wait_signalr_backoff(
                                &cfg,
                                &mut backoff_attempt,
                                &mut url_changed,
                                &mut shutdown_rx,
                            )
                            .await
                        {
                            break 'outer;
                        }
                        continue 'outer;
                    }
                },
            };

            let connect_res: Result<
                (wreq::ws::WebSocket, Vec<SignalREvent>, BTreeSet<Platform>),
                SignalRError,
            > = tokio::select! {
                res = async {
                    let hub_path = fetch_health_hub_path(&client, &target_url, cfg.request_timeout).await?;
                    let providers = fetch_providers(&client, &target_url, cfg.request_timeout).await;
                    let ws_url = negotiate_signalr(&client, &target_url, &hub_path, cfg.request_timeout).await?;
                    let (ws, trailing) = connect_and_handshake(&client, &ws_url, cfg.inactivity_timeout).await?;
                    Ok((ws, trailing, providers))
                } => res,
                res = url_changed.changed() => {
                    if res.is_err() {
                        break 'outer;
                    }
                    backoff_attempt = 0;
                    continue 'outer;
                }
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break 'outer;
                    }
                    continue 'outer;
                }
            };

            let (mut ws, trailing, providers) = match connect_res {
                Ok(tuple) => tuple,
                Err(err) => {
                    warn!(url = %target_url, error = %err, "SignalR connect failed");
                    self.set_signalr_state(
                        generation,
                        SignalRConnectionState::Error {
                            url: target_url,
                            message: err.to_string(),
                        },
                    );
                    if self
                        .wait_signalr_backoff(
                            &cfg,
                            &mut backoff_attempt,
                            &mut url_changed,
                            &mut shutdown_rx,
                        )
                        .await
                    {
                        break 'outer;
                    }
                    continue 'outer;
                }
            };

            // Reset exponential backoff strictly after a valid `{}` handshake succeeds.
            backoff_attempt = 0;
            self.set_signalr_state(
                generation,
                SignalRConnectionState::Connected {
                    url: target_url.clone(),
                    providers,
                },
            );

            let mut should_reconnect = false;
            for ev in trailing {
                if self.handle_signalr_event(generation, ev) {
                    should_reconnect = true;
                    break;
                }
            }

            while !should_reconnect {
                let next = tokio::select! {
                    res = tokio::time::timeout(cfg.inactivity_timeout, ws.recv()) => res,
                    res = url_changed.changed() => {
                        if res.is_err() {
                            break 'outer;
                        }
                        backoff_attempt = 0;
                        continue 'outer;
                    }
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            break 'outer;
                        }
                        continue;
                    }
                };

                match next {
                    Err(_) => {
                        warn!(
                            url = %target_url,
                            timeout = ?cfg.inactivity_timeout,
                            "SignalR inactivity timeout; reconnecting"
                        );
                        self.set_signalr_state(
                            generation,
                            SignalRConnectionState::Error {
                                url: target_url.clone(),
                                message: format!(
                                    "Inactivity timeout after {:?}",
                                    cfg.inactivity_timeout
                                ),
                            },
                        );
                        break;
                    }
                    Ok(None) => {
                        warn!(url = %target_url, "SignalR socket closed; reconnecting");
                        break;
                    }
                    Ok(Some(Err(err))) => {
                        warn!(url = %target_url, error = %err, "SignalR read error; reconnecting");
                        self.set_signalr_state(
                            generation,
                            SignalRConnectionState::Error {
                                url: target_url.clone(),
                                message: err.to_string(),
                            },
                        );
                        break;
                    }
                    Ok(Some(Ok(msg))) => match msg {
                        WsMessage::Text(text) => {
                            for rec in split_signalr_records(&text) {
                                if let SignalRRecord::Event(ev) = parse_signalr_record(rec, false)
                                    && self.handle_signalr_event(generation, ev)
                                {
                                    should_reconnect = true;
                                    break;
                                }
                            }
                        }
                        WsMessage::Ping(data) => {
                            let _ = ws.send(WsMessage::Pong(data)).await;
                        }
                        WsMessage::Pong(_) | WsMessage::Binary(_) => {}
                        WsMessage::Close(_) => {
                            warn!(url = %target_url, "SignalR received close frame; reconnecting");
                            break;
                        }
                    },
                }
            }

            if self
                .wait_signalr_backoff(
                    &cfg,
                    &mut backoff_attempt,
                    &mut url_changed,
                    &mut shutdown_rx,
                )
                .await
            {
                break 'outer;
            }
        }
    }

    async fn wait_signalr_backoff(
        &self,
        cfg: &SignalRClientConfig,
        attempt: &mut u32,
        url_changed: &mut watch::Receiver<u64>,
        shutdown_rx: &mut watch::Receiver<bool>,
    ) -> bool {
        let wait = jittered_backoff_duration(*attempt, cfg.min_backoff, cfg.max_backoff);
        *attempt = attempt.saturating_add(1);
        tokio::select! {
            _ = tokio::time::sleep(wait) => false,
            res = url_changed.changed() => {
                if res.is_err() {
                    true
                } else {
                    *attempt = 0;
                    false
                }
            }
            _ = shutdown_rx.changed() => *shutdown_rx.borrow(),
        }
    }

    fn set_signalr_state(&self, generation: u64, state: SignalRConnectionState) {
        let changed = {
            let mut t = self.tracker.lock().expect("connection tracker mutex");
            if t.generation != generation {
                return;
            }
            if t.signalr_state == state {
                return;
            }
            match &state {
                SignalRConnectionState::NotConfigured => {
                    t.set_status("SignalR server not configured".to_string());
                }
                SignalRConnectionState::Connecting { url } => {
                    t.set_status(format!("Connecting to SignalR {url}…"));
                }
                SignalRConnectionState::Connected { url, .. } => {
                    t.set_status(format!("Connected to SignalR {url}"));
                }
                SignalRConnectionState::Error { url, message } => {
                    t.set_status(format!("SignalR error ({url}): {message}"));
                }
                SignalRConnectionState::Disconnected => {}
            }
            t.signalr_state = state;
            true
        };
        if changed {
            self.notify_ui();
        }
    }

    /// Handles a decoded SignalR event. Returns `true` when the hub requested close (type 7).
    pub fn handle_signalr_event(&self, generation: u64, event: SignalREvent) -> bool {
        if self.current_generation() != generation
            || self.monitoring_mode() != MonitoringMode::SignalR
        {
            return true;
        }
        match event {
            SignalREvent::Connected | SignalREvent::Ping | SignalREvent::Other => false,
            SignalREvent::Close { error, .. } => {
                if let Some(err) = error {
                    warn!(error = %err, "SignalR close frame carried error");
                }
                true
            }
            SignalREvent::NewJobsDetected { timestamp, jobs } => {
                let batch_scraped_at = timestamp
                    .as_deref()
                    .and_then(|ts| DateTime::parse_from_rfc3339(ts).ok())
                    .map(|dt| dt.with_timezone(&Utc))
                    .unwrap_or_else(|| self.clock.now_utc());
                for raw_job in &jobs {
                    let Some(job) = map_signalr_job_value(raw_job, batch_scraped_at) else {
                        continue;
                    };
                    let _ = self.ingest_job_with_mode(
                        &job,
                        JobSource::SignalR,
                        None,
                        NotificationDispatchMode::Live,
                    );
                }
                false
            }
            SignalREvent::AdminMessageReceived { title, body, url } => {
                if title.trim().is_empty() && body.trim().is_empty() {
                    warn!("ignoring blank SignalR AdminMessageReceived notification");
                    return false;
                }
                let alerts_paused = self
                    .store
                    .get_sync_state()
                    .map(|s| s.alerts_paused)
                    .unwrap_or(false);
                if alerts_paused || self.is_quiet_hours_active().unwrap_or(false) {
                    info!("suppressing SignalR AdminMessageReceived (paused or quiet hours)");
                    return false;
                }
                let safe_url = url
                    .as_deref()
                    .and_then(|raw| validate_external_url(raw).ok());
                if let Err(err) =
                    self.sink
                        .notify_admin_message(title.trim(), body.trim(), safe_url.as_deref())
                {
                    warn!(error = %err, "failed to dispatch SignalR admin notification");
                }
                false
            }
        }
    }

    /// Spawns local residential-IP fallback scraping loops for `MonitoringMode::Radar`.
    pub fn spawn_local_fallback_loops(
        &self,
        handle: &tokio::runtime::Handle,
        shutdown_rx: watch::Receiver<bool>,
    ) {
        for platform in Platform::ALL {
            let engine = self.clone();
            let mut stop = shutdown_rx.clone();
            handle.spawn(async move {
                loop {
                    if *stop.borrow() {
                        break;
                    }
                    if engine.is_platform_enabled(platform)
                        && let Err(err) = engine
                            .poll_local_scraper_once(MonitoringMode::Radar, platform)
                            .await
                    {
                        warn!(platform = %platform, error = %err, "local fallback poll failed");
                    }
                    let wait = {
                        let mut rng = rand::rng();
                        next_jittered_poll_interval(&mut rng)
                    };
                    tokio::select! {
                        _ = tokio::time::sleep(wait) => {}
                        _ = stop.changed() => {
                            if *stop.borrow() {
                                break;
                            }
                        }
                    }
                }
            });
        }
    }

    async fn sync_platform_desired_state(
        &self,
        platform: Platform,
        desired_server_enabled: bool,
    ) -> PlatformSyncOutcome {
        let (generation, url) = match self.capture_target() {
            Ok(pair) => pair,
            Err(err) => {
                let msg = err.to_string();
                self.push_toast(format!(
                    "{} saved locally — server will update on reconnect",
                    platform.display_name()
                ));
                return PlatformSyncOutcome::SavedLocallyOffline(msg);
            }
        };
        let client = match self.server_client(url) {
            Ok(c) => c,
            Err(err) => {
                let msg = err.to_string();
                self.push_toast(format!(
                    "{} saved locally — server will update on reconnect",
                    platform.display_name()
                ));
                return PlatformSyncOutcome::SavedLocallyOffline(msg);
            }
        };
        match client
            .set_platform_enabled(platform, desired_server_enabled)
            .await
        {
            Ok(cfg) => {
                self.apply_config_if_current(generation, cfg.clone());
                PlatformSyncOutcome::Synced(cfg)
            }
            Err(err) => {
                let msg = err.to_string();
                warn!(
                    platform = %platform,
                    desired_server_enabled,
                    error = %msg,
                    "failed to sync platform state to server; keeping local state"
                );
                self.push_toast(format!(
                    "{} saved locally — server will update on reconnect",
                    platform.display_name()
                ));
                PlatformSyncOutcome::SavedLocallyOffline(msg)
            }
        }
    }

    /// Toggles the global desktop-owned `enabled` flag for `platform`.
    /// Persists locally first, syncs `platform_enabled && !local_ip_enabled` to the remote server
    /// ONLY in `MonitoringMode::Radar`, keeps local state on failure, and quiet-seeds an immediate
    /// local poll when re-enabling a platform whose local scraper toggle is saved on.
    pub async fn set_platform_enabled(
        &self,
        platform: Platform,
        enabled: bool,
    ) -> Result<PlatformSyncOutcome, String> {
        let mode = self.monitoring_mode();
        let was_enabled = self
            .store
            .is_platform_enabled(platform)
            .map_err(|e| e.to_string())?;
        self.store
            .set_platform_enabled(platform, enabled)
            .map_err(|e| e.to_string())?;
        let local_ip_enabled = self.is_local_ip_enabled(mode, platform);

        let reenabled_with_local_poll = !was_enabled && enabled && local_ip_enabled;
        if !enabled {
            self.clear_quiet_seed(platform);
            self.local_session_polled
                .lock()
                .expect("local_session_polled mutex")
                .retain(|(_, p)| *p != platform);
        } else if reenabled_with_local_poll {
            self.arm_quiet_seed(platform);
            self.local_session_polled
                .lock()
                .expect("local_session_polled mutex")
                .retain(|(_, p)| *p != platform);
        }
        self.notify_ui();

        let outcome = if mode == MonitoringMode::Radar {
            let desired = desired_server_platform_enabled(enabled, local_ip_enabled);
            self.sync_platform_desired_state(platform, desired).await
        } else {
            PlatformSyncOutcome::SavedLocallyOffline("non-radar mode".to_string())
        };

        if reenabled_with_local_poll {
            let _ = self.poll_local_scraper_once(mode, platform).await;
        }
        Ok(outcome)
    }

    /// Persists the desktop-owned per-platform `alerts_muted` flag without touching scraping,
    /// server state, or previously suppressed job rows (unmuting never replays muted popups).
    pub fn set_platform_alerts_muted(&self, platform: Platform, muted: bool) -> Result<(), String> {
        self.store
            .set_platform_alerts_muted(platform, muted)
            .map_err(|e| e.to_string())?;
        self.notify_ui();
        Ok(())
    }

    /// Switches a platform's saved local scraper toggle for `mode`.
    /// Only syncs `platform_enabled && !local_ip_enabled` to the Tailscale server in `Radar` mode;
    /// never sends control requests to SignalR and never mutates another mode's toggles.
    pub async fn set_platform_local_scraper(
        &self,
        mode: MonitoringMode,
        platform: Platform,
        local_enabled: bool,
    ) -> Result<PlatformSyncOutcome, String> {
        let platform_enabled = self
            .store
            .is_platform_enabled(platform)
            .map_err(|e| e.to_string())?;
        self.store
            .set_local_scraper_enabled(mode, platform, local_enabled)
            .map_err(|e| e.to_string())?;
        self.notify_ui();

        if mode == MonitoringMode::Radar {
            // Single-owner handoff (#18): when returning a platform from local fallback to the
            // server, push latest desktop tracked snapshot baselines under a bumped ownership_epoch
            // BEFORE re-enabling server polling so the server emits no duplicate change event.
            if !local_enabled {
                let _ = self.handoff_tracked_platform_to_server(platform).await;
            }
            let desired = desired_server_platform_enabled(platform_enabled, local_enabled);
            Ok(self.sync_platform_desired_state(platform, desired).await)
        } else {
            Ok(PlatformSyncOutcome::SavedLocallyOffline(
                "non-radar mode".to_string(),
            ))
        }
    }

    /// Switches a platform's saved Local IP preference in `MonitoringMode::Radar`.
    pub async fn set_platform_local_fallback(
        &self,
        platform: Platform,
        local_enabled: bool,
    ) -> Result<PlatformSyncOutcome, String> {
        self.set_platform_local_scraper(MonitoringMode::Radar, platform, local_enabled)
            .await
    }

    /// Fetches a fresh `ServerHealthSnapshot` and reconciles only mismatched platforms against
    /// `platform_enabled && !local_ip_enabled`, isolating errors per platform.
    pub async fn reconcile_platforms_with_server(&self) -> Result<usize, SyncClientError> {
        let (generation, url) = self.capture_target()?;
        self.reconcile_platforms_for_generation(generation, &url)
            .await
    }

    /// Fetches a fresh `ServerHealthSnapshot` for `generation` and reconciles only mismatched
    /// platforms against `platform_enabled && !local_ip_enabled`.
    pub async fn reconcile_platforms_for_generation(
        &self,
        generation: u64,
        url: &str,
    ) -> Result<usize, SyncClientError> {
        let snapshot = self
            .fetch_server_health_for_generation(generation, url)
            .await?;
        let prefs = self
            .store
            .list_platform_preferences()
            .map_err(|e| SyncClientError::Http(e.to_string()))?;
        let fallbacks = self
            .store
            .list_local_scraper_state(MonitoringMode::Radar)
            .map_err(|e| SyncClientError::Http(e.to_string()))?;
        let client = self.server_client(url)?;

        let mut reconciled = 0usize;
        for platform in Platform::ALL {
            if self.current_generation() != generation {
                return Ok(reconciled);
            }
            let platform_enabled = prefs
                .iter()
                .find(|p| p.platform == platform)
                .is_none_or(|p| p.enabled);
            let local_ip_enabled = fallbacks
                .iter()
                .find(|e| e.platform == platform)
                .is_some_and(|e| e.enabled);
            let desired = desired_server_platform_enabled(platform_enabled, local_ip_enabled);
            let actual = snapshot.config.is_platform_enabled(platform);
            if actual == desired {
                continue;
            }
            match client.set_platform_enabled(platform, desired).await {
                Ok(cfg) => {
                    self.apply_config_if_current(generation, cfg);
                    reconciled += 1;
                }
                Err(err) => {
                    warn!(
                        platform = %platform,
                        desired,
                        error = %err,
                        "failed to reconcile platform state on server; continuing"
                    );
                }
            }
        }
        Ok(reconciled)
    }

    fn apply_config_if_current(&self, generation: u64, cfg: ServerConfig) {
        let updated = {
            let mut t = self.tracker.lock().expect("connection tracker mutex");
            if t.generation != generation {
                return;
            }
            if let Some(snapshot) = t.last_health.as_mut() {
                snapshot.config = cfg;
                true
            } else {
                false
            }
        };
        if updated {
            self.notify_ui();
        }
    }

    pub async fn fetch_server_health(&self) -> Result<ServerHealthSnapshot, SyncClientError> {
        let (generation, url) = match self.capture_target() {
            Ok(pair) => pair,
            Err(err) => {
                let generation = self.current_generation();
                self.record_connection_error(generation, String::new(), err.to_string());
                return Err(err);
            }
        };
        self.fetch_server_health_for_generation(generation, &url)
            .await
    }

    /// Fetches `/health` for a specific URL generation. Updates cached health, connection state,
    /// and status message only if the URL generation still matches; clears stale health on error.
    pub async fn fetch_server_health_for_generation(
        &self,
        generation: u64,
        url: &str,
    ) -> Result<ServerHealthSnapshot, SyncClientError> {
        let client = match self.server_client(url) {
            Ok(c) => c,
            Err(err) => {
                self.record_connection_error(generation, url.to_string(), err.to_string());
                return Err(err);
            }
        };
        match client.fetch_health().await {
            Ok(snapshot) => {
                let updated = {
                    let mut t = self.tracker.lock().expect("connection tracker mutex");
                    if t.generation != generation {
                        return Ok(snapshot);
                    }
                    let sse_live = matches!(
                        &t.state,
                        ServerConnectionState::Connected {
                            url: cur_url,
                            sse_live: true,
                        } if cur_url == url
                    );
                    t.last_health = Some(snapshot.clone());
                    t.state = ServerConnectionState::Connected {
                        url: url.to_string(),
                        sse_live,
                    };
                    if sse_live {
                        t.set_status(format!("Connected to {url} (live SSE)"));
                    } else {
                        t.set_status(format!("Connected to {url}"));
                    }
                    true
                };
                if updated {
                    self.notify_ui();
                }
                Ok(snapshot)
            }
            Err(err) => {
                self.record_connection_error(generation, url.to_string(), err.to_string());
                Err(err)
            }
        }
    }

    fn record_connection_error(&self, generation: u64, url: String, message: String) {
        let updated = {
            let mut t = self.tracker.lock().expect("connection tracker mutex");
            if t.generation != generation {
                return;
            }
            t.last_health = None;
            let status = if url.is_empty() {
                format!("Server connection error: {message}")
            } else {
                format!("Failed to connect to {url}: {message}")
            };
            t.state = ServerConnectionState::Error { url, message };
            t.set_status(status);
            true
        };
        if updated {
            self.notify_ui();
        }
    }

    pub async fn update_server_schedule(
        &self,
        start_eet: &str,
        end_eet: &str,
    ) -> Result<ServerConfig, SyncClientError> {
        let (generation, url) = self.capture_target()?;
        let client = self.server_client(url)?;
        let cfg = client.update_schedule(start_eet, end_eet).await?;
        self.apply_config_if_current(generation, cfg.clone());
        Ok(cfg)
    }

    pub async fn set_server_paused(&self, paused: bool) -> Result<ServerConfig, SyncClientError> {
        let (generation, url) = self.capture_target()?;
        let client = self.server_client(url)?;
        let cfg = client.set_paused(paused).await?;
        self.apply_config_if_current(generation, cfg.clone());
        Ok(cfg)
    }
    /// Computes the Stage 2 detail-refresh route for `platform` under the current mode (#29).
    pub fn detail_refresh_route(&self, platform: Platform) -> DetailRefreshRoute {
        let mode = self.monitoring_mode();
        let local_ip = self.is_local_ip_enabled(mode, platform);
        resolve_detail_refresh_route(mode, local_ip)
    }

    /// Runs a one-shot manual Stage 2 detail refresh following the source-mode matrix (#29):
    /// - `Radar` (no Local IP): `POST /jobs/{platform}/{external_id}/refresh-detail` + upsert
    /// - `Radar` (Local IP on) / `Local`: local `ScraperEngine` with cooldown/backoff/deferral
    /// - `SignalR` (Local IP on): local `ScraperEngine`
    /// - `SignalR` (Local IP off): `Unsupported` with zero outbound request
    pub async fn refresh_job_detail(
        &self,
        platform: Platform,
        external_id: &str,
    ) -> DesktopRefreshOutcome {
        if !platform.supports_detail_refresh() {
            return DesktopRefreshOutcome::Unsupported(format!(
                "Detail refresh is unsupported for {}",
                platform.display_name()
            ));
        }

        let mode = self.monitoring_mode();
        let local_ip_enabled = self.is_local_ip_enabled(mode, platform);
        match resolve_detail_refresh_route(mode, local_ip_enabled) {
            DetailRefreshRoute::Unsupported(reason) => DesktopRefreshOutcome::Unsupported(reason),
            DetailRefreshRoute::Server => {
                self.refresh_job_detail_via_server(platform, external_id)
                    .await
            }
            DetailRefreshRoute::Local => {
                self.refresh_job_detail_locally(mode, platform, external_id)
                    .await
            }
        }
    }

    async fn refresh_job_detail_via_server(
        &self,
        platform: Platform,
        external_id: &str,
    ) -> DesktopRefreshOutcome {
        let (_, url) = match self.capture_target() {
            Ok(pair) => pair,
            Err(err) => {
                return DesktopRefreshOutcome::Failed {
                    status: None,
                    error: err.to_string(),
                    job: None,
                };
            }
        };
        let client = match self.server_client(url) {
            Ok(c) => c,
            Err(err) => {
                return DesktopRefreshOutcome::Failed {
                    status: None,
                    error: err.to_string(),
                    job: None,
                };
            }
        };

        match client.refresh_job_detail(platform, external_id).await {
            Ok(sj) => {
                let upserted = match self.store.upsert_server_job(
                    &sj,
                    JobSource::Server,
                    &[],
                    NotificationState::NotMatched,
                ) {
                    Ok((job, _)) => job,
                    Err(err) => {
                        return DesktopRefreshOutcome::Failed {
                            status: None,
                            error: err.to_string(),
                            job: None,
                        };
                    }
                };
                self.notify_ui();
                if upserted.detail_status == DetailFetchStatus::Deferred {
                    DesktopRefreshOutcome::Deferred(upserted)
                } else {
                    DesktopRefreshOutcome::Refreshed(upserted)
                }
            }
            Err(SyncClientError::ServerStatus {
                status: 429,
                body,
                retry_after_secs,
            }) => {
                let parsed: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
                let reason = match parsed.get("reason").and_then(|v| v.as_str()) {
                    Some("platform_backoff") => RefreshCooldownReason::PlatformBackoff,
                    _ => RefreshCooldownReason::JobCooldown,
                };
                let wait = parsed
                    .get("retry_after_secs")
                    .and_then(|v| v.as_u64())
                    .or(retry_after_secs)
                    .unwrap_or(60)
                    .max(1);
                DesktopRefreshOutcome::Throttled(RefreshCooldown {
                    reason,
                    retry_after_secs: wait,
                })
            }
            Err(SyncClientError::ServerStatus { status, body, .. }) => {
                let error = serde_json::from_str::<serde_json::Value>(&body)
                    .ok()
                    .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(str::to_owned))
                    .unwrap_or(body);
                let job = self
                    .store
                    .get_job_by_composite_key(platform, external_id)
                    .ok()
                    .flatten();
                DesktopRefreshOutcome::Failed {
                    status: Some(status),
                    error,
                    job,
                }
            }
            Err(err) => {
                let job = self
                    .store
                    .get_job_by_composite_key(platform, external_id)
                    .ok()
                    .flatten();
                DesktopRefreshOutcome::Failed {
                    status: None,
                    error: err.to_string(),
                    job,
                }
            }
        }
    }

    async fn refresh_job_detail_locally(
        &self,
        mode: MonitoringMode,
        platform: Platform,
        external_id: &str,
    ) -> DesktopRefreshOutcome {
        let existing = match self.store.get_job_by_composite_key(platform, external_id) {
            Ok(Some(job)) => job,
            Ok(None) => {
                return DesktopRefreshOutcome::Failed {
                    status: Some(404),
                    error: format!("job {platform}:{external_id} not found"),
                    job: None,
                };
            }
            Err(err) => {
                return DesktopRefreshOutcome::Failed {
                    status: None,
                    error: err.to_string(),
                    job: None,
                };
            }
        };

        let mut health = self
            .store
            .list_local_scraper_state(mode)
            .ok()
            .and_then(|entries| entries.into_iter().find(|e| e.platform == platform))
            .map(|e| e.health)
            .unwrap_or_else(|| PlatformHealth::new(platform));
        let now = self.clock.now_utc();
        if let Err(cd) =
            check_detail_refresh_cooldown(&health, existing.detail_last_attempt_at, now)
        {
            return DesktopRefreshOutcome::Throttled(cd);
        }

        let in_quiet = self.is_quiet_hours_active().unwrap_or(false);
        let permit = self.moli_gate.try_acquire();
        if let Some(reason) = check_detail_refresh_deferral(in_quiet, permit.is_none()) {
            drop(permit);
            let meta = DetailFetchMeta::deferred_at(now, reason);
            if let Ok(Some(updated)) =
                self.store
                    .update_job_detail(platform, external_id, None, &meta)
            {
                self.notify_ui();
                return DesktopRefreshOutcome::Deferred(updated);
            }
            return DesktopRefreshOutcome::Deferred(existing);
        }

        let scraper =
            ScraperEngine::for_local_fallback(Arc::clone(&self.transport), Arc::clone(&self.clock));
        let outcome = scraper
            .fetch_job_detail_with_priority(platform, &existing.job.url, MoliPriority::CheckNow)
            .await;
        drop(permit);

        match outcome {
            DetailRefreshOutcome::Success { detail, fetched_at } => {
                let meta = DetailFetchMeta::ready_at(fetched_at);
                match self.store.update_job_detail(
                    platform,
                    external_id,
                    Some(detail.as_ref()),
                    &meta,
                ) {
                    Ok(Some(updated)) => {
                        self.notify_ui();
                        DesktopRefreshOutcome::Refreshed(updated)
                    }
                    Ok(None) => DesktopRefreshOutcome::Failed {
                        status: Some(404),
                        error: format!("job {platform}:{external_id} not found"),
                        job: None,
                    },
                    Err(err) => DesktopRefreshOutcome::Failed {
                        status: None,
                        error: err.to_string(),
                        job: Some(existing),
                    },
                }
            }
            DetailRefreshOutcome::Blocked {
                http_status,
                retry_after_secs,
                error,
            } => {
                let attempt_at = self.clock.now_utc();
                let (backoff, warning) = apply_detail_block_to_health(
                    &mut health,
                    http_status,
                    retry_after_secs,
                    attempt_at,
                    true,
                );
                let _ = self.store.save_local_scraper_health(mode, &health);
                let meta = DetailFetchMeta::failed_at(attempt_at, error);
                let _ = self
                    .store
                    .update_job_detail(platform, external_id, None, &meta);
                if let Some(w) = warning
                    && !self.is_quiet_hours_active().unwrap_or(false)
                {
                    let _ = self.sink.notify_health_warning(&w);
                }
                self.notify_ui();
                DesktopRefreshOutcome::Throttled(RefreshCooldown {
                    reason: RefreshCooldownReason::PlatformBackoff,
                    retry_after_secs: backoff.as_secs().max(1),
                })
            }
            DetailRefreshOutcome::TransientError { error } => {
                let attempt_at = self.clock.now_utc();
                let meta = DetailFetchMeta::failed_at(attempt_at, error.clone());
                let updated = self
                    .store
                    .update_job_detail(platform, external_id, None, &meta)
                    .ok()
                    .flatten();
                self.notify_ui();
                DesktopRefreshOutcome::Failed {
                    status: Some(502),
                    error,
                    job: updated.or(Some(existing)),
                }
            }
        }
    }

    pub fn emit_warning_direct(&self, warning: &HealthWarning) {
        if !self.is_platform_enabled(warning.platform) {
            return;
        }
        let _ = self.sink.notify_health_warning(warning);
    }

    /// Returns `true` when the desktop owns tracking polls for `(mode, platform)`:
    /// - `local` and `signalr` modes are always desktop-driven (never mutating server cursors)
    /// - `radar` mode is server-driven EXCEPT for platforms with Local IP fallback enabled.
    pub fn should_poll_tracked_locally(&self, mode: MonitoringMode, platform: Platform) -> bool {
        if !self.is_platform_enabled(platform) {
            return false;
        }
        match mode {
            MonitoringMode::Local | MonitoringMode::SignalR => true,
            MonitoringMode::Radar => self.is_local_ip_enabled(mode, platform),
        }
    }

    /// Fetches missed tracking events from `GET /tracked/events?since_seq={last_event_seq_id}`,
    /// recovers via `GET /tracked` on `410 Gone`, commits events before advancing the cursor,
    /// and coalesces missed high-signal notifications into a single summary popup (respecting
    /// Quiet Hours with no replay).
    pub async fn catch_up_tracked_events_for_generation(
        &self,
        generation: u64,
        url: &str,
    ) -> Result<usize, SyncClientError> {
        if self.monitoring_mode() != MonitoringMode::Radar
            || self.current_generation() != generation
        {
            return Ok(0);
        }
        let client = self.server_client(url)?;
        let since_seq = self
            .store
            .get_sync_state()
            .map(|s| s.last_event_seq_id)
            .unwrap_or(0);

        let resp = match client.fetch_tracked_events_since(since_seq, 500).await {
            Ok(r) => r,
            Err(SyncClientError::ServerStatus { status: 410, .. }) => {
                self.recover_tracked_snapshot_for_generation(generation, url)
                    .await?;
                return Ok(0);
            }
            Err(err) => return Err(err),
        };

        if self.current_generation() != generation
            || self.monitoring_mode() != MonitoringMode::Radar
        {
            return Ok(0);
        }

        // Refresh latest tracked job state from snapshot when any events arrived.
        let snapshot_rows = if !resp.events.is_empty() {
            client.fetch_tracked().await.ok().map(|s| s.tracked)
        } else {
            None
        };

        let mut high_signal_missed: Vec<TrackedEvent> = Vec::new();
        let mut applied = 0usize;
        for ev in &resp.events {
            let matching_tracked = snapshot_rows.as_ref().and_then(|rows| {
                rows.iter()
                    .find(|r| r.platform == ev.platform && r.external_id == ev.external_id)
            });
            match self
                .store
                .apply_server_tracked_event(matching_tracked, Some(ev), true)
            {
                Ok(inserted) => {
                    if inserted {
                        applied += 1;
                        if ev.is_high_signal
                            && !self
                                .store
                                .is_platform_alerts_muted(ev.platform)
                                .unwrap_or(false)
                        {
                            let mut with_title = ev.clone();
                            if with_title.job_title.is_none() {
                                with_title.job_title = self
                                    .store
                                    .get_job_by_composite_key(ev.platform, &ev.external_id)
                                    .ok()
                                    .flatten()
                                    .map(|j| j.job.title);
                            }
                            high_signal_missed.push(with_title);
                        }
                    }
                }
                Err(err) => {
                    warn!(seq = ev.event_seq_id, error = %err, "failed to commit tracked event; cursor not advanced");
                    break;
                }
            }
        }

        if let Some(rows) = snapshot_rows {
            let _ = self
                .store
                .replace_tracked_snapshot(&rows, resp.latest_seq_id, true);
        }

        // Coalesced summary notification on reconnect; strictly suppressed during Quiet Hours
        // with no replay afterward.
        if !high_signal_missed.is_empty() && !self.is_quiet_hours_active().unwrap_or(false) {
            let _ = self.sink.notify_tracked_summary(&high_signal_missed);
        }
        if applied > 0 {
            self.notify_ui();
        }
        Ok(applied)
    }

    /// Full snapshot recovery after `cursor_expired` (HTTP 410 or SSE `event: cursor_expired`).
    pub async fn recover_tracked_snapshot_for_generation(
        &self,
        generation: u64,
        url: &str,
    ) -> Result<(), SyncClientError> {
        if self.monitoring_mode() != MonitoringMode::Radar
            || self.current_generation() != generation
        {
            return Ok(());
        }
        let client = self.server_client(url)?;
        let snapshot = client.fetch_tracked().await?;
        if self.current_generation() != generation
            || self.monitoring_mode() != MonitoringMode::Radar
        {
            return Ok(());
        }
        let _ =
            self.store
                .replace_tracked_snapshot(&snapshot.tracked, snapshot.latest_seq_id, true);
        self.notify_ui();
        Ok(())
    }

    /// Pushes offline `sync_pending` tracking mutations to `radar-server`.
    pub async fn flush_pending_tracked_sync_for_generation(
        &self,
        generation: u64,
        url: &str,
    ) -> Result<usize, SyncClientError> {
        if self.monitoring_mode() != MonitoringMode::Radar
            || self.current_generation() != generation
        {
            return Ok(0);
        }
        let pending = self.store.list_pending_sync_tracked().unwrap_or_default();
        if pending.is_empty() {
            return Ok(0);
        }
        let client = self.server_client(url)?;
        let mut flushed = 0usize;
        for row in pending {
            if self.is_local_ip_enabled(MonitoringMode::Radar, row.platform) {
                continue;
            }
            let res = if row.is_tracked {
                let req = UpsertTrackedRequest {
                    is_applied: row.is_applied,
                    manual_retrack_on_closed: Some(row.manual_retrack_on_closed),
                    baseline_snapshot: row.latest_snapshot.clone(),
                    ownership_epoch: Some(row.ownership_epoch),
                    client_updated_at: row.client_updated_at,
                    first_seen_at: Some(row.first_seen_at),
                    is_tracked: Some(true),
                    tracking_state: Some(row.tracking_state),
                    stop_reason: row.stop_reason,
                    last_change_at: row.last_change_at,
                };
                client
                    .upsert_tracked(row.platform, &row.external_id, &req)
                    .await
                    .map(Some)
            } else {
                let req = DeleteTrackedRequest {
                    client_updated_at: row.client_updated_at,
                    ownership_epoch: Some(row.ownership_epoch),
                };
                client
                    .delete_tracked(row.platform, &row.external_id, &req)
                    .await
            };
            match res {
                Ok(Some(srv)) => {
                    let _ = self
                        .store
                        .mark_tracked_synced(row.platform, &row.external_id, &srv);
                    flushed += 1;
                }
                Ok(None) => {
                    flushed += 1;
                }
                Err(SyncClientError::ServerStatus {
                    status: 409, body, ..
                }) => {
                    warn!(platform = %row.platform, external_id = %row.external_id, error = %body, "tracked sync hit 25-job cap");
                }
                Err(err) => {
                    warn!(platform = %row.platform, external_id = %row.external_id, error = %err, "deferred tracked sync retry");
                }
            }
        }
        if flushed > 0 {
            self.notify_ui();
        }
        Ok(flushed)
    }

    /// Single-owner fallback handoff: pushes desktop's latest tracked baselines under a bumped
    /// `ownership_epoch` before re-enabling server polling for `platform`.
    pub async fn handoff_tracked_platform_to_server(
        &self,
        platform: Platform,
    ) -> Result<usize, String> {
        if self.monitoring_mode() != MonitoringMode::Radar {
            return Ok(0);
        }
        let rows = self
            .store
            .bump_platform_ownership_epoch(platform)
            .map_err(|e| e.to_string())?;
        if rows.is_empty() {
            return Ok(0);
        }
        let (_gen, url) = self.capture_target().map_err(|e| e.to_string())?;
        let client = self.server_client(url).map_err(|e| e.to_string())?;
        let mut pushed = 0usize;
        for row in rows {
            let req = UpsertTrackedRequest {
                is_applied: row.is_applied,
                manual_retrack_on_closed: Some(row.manual_retrack_on_closed),
                baseline_snapshot: row.latest_snapshot.clone(),
                ownership_epoch: Some(row.ownership_epoch),
                client_updated_at: row.client_updated_at,
                first_seen_at: Some(row.first_seen_at),
                is_tracked: Some(row.is_tracked),
                tracking_state: Some(row.tracking_state),
                stop_reason: row.stop_reason,
                last_change_at: row.last_change_at,
            };
            if let Ok(srv) = client
                .upsert_tracked(row.platform, &row.external_id, &req)
                .await
            {
                let _ = self
                    .store
                    .mark_tracked_synced(row.platform, &row.external_id, &srv);
                pushed += 1;
            }
        }
        Ok(pushed)
    }

    /// Toggles tracking for `(platform, external_id)`, enforcing the 25-cap, writing locally with
    /// `sync_pending` when offline, and syncing immediately to `radar-server` in server-driven
    /// `radar` mode.
    pub async fn toggle_job_tracked(
        &self,
        platform: Platform,
        external_id: &str,
        enable: bool,
    ) -> Result<(TrackedJob, bool /* warn_20 */), String> {
        let job = self
            .store
            .get_job_by_composite_key(platform, external_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("job {platform}:{external_id} not found"))?;
        let now = self.clock.now_utc();
        let mode = self.monitoring_mode();
        let server_driven =
            mode == MonitoringMode::Radar && !self.is_local_ip_enabled(mode, job.job.platform);
        let snap = Some(TrackedSnapshot::from_job(&job.job));
        let (local, warn_20) = self
            .store
            .set_tracked_local(
                job.job.platform,
                &job.job.external_id,
                enable,
                job.is_applied,
                snap.clone(),
                job.job.scraped_at,
                now,
                server_driven,
            )
            .map_err(|e| match e {
                StorageError::TrackCapExceeded(msg) => msg,
                other => other.to_string(),
            })?;
        self.notify_ui();

        if server_driven
            && let Ok((_gen, url)) = self.capture_target()
            && let Ok(client) = self.server_client(url)
        {
            let sync_res = if enable {
                let req = UpsertTrackedRequest {
                    is_applied: local.is_applied,
                    manual_retrack_on_closed: Some(local.manual_retrack_on_closed),
                    baseline_snapshot: snap,
                    ownership_epoch: Some(local.ownership_epoch),
                    client_updated_at: local.client_updated_at,
                    first_seen_at: Some(local.first_seen_at),
                    is_tracked: Some(true),
                    tracking_state: None,
                    stop_reason: None,
                    last_change_at: local.last_change_at,
                };
                client
                    .upsert_tracked(local.platform, &local.external_id, &req)
                    .await
                    .map(Some)
            } else {
                let req = DeleteTrackedRequest {
                    client_updated_at: local.client_updated_at,
                    ownership_epoch: Some(local.ownership_epoch),
                };
                client
                    .delete_tracked(local.platform, &local.external_id, &req)
                    .await
            };
            match sync_res {
                Ok(Some(srv)) => {
                    let _ =
                        self.store
                            .mark_tracked_synced(local.platform, &local.external_id, &srv);
                    self.notify_ui();
                    return Ok((srv, warn_20));
                }
                Err(SyncClientError::ServerStatus {
                    status: 409, body, ..
                }) => {
                    // Server rejected due to 25-job cap: roll back local enable.
                    let _ = self.store.set_tracked_local(
                        job.job.platform,
                        &job.job.external_id,
                        false,
                        job.is_applied,
                        None,
                        job.job.scraped_at,
                        now,
                        false,
                    );
                    self.notify_ui();
                    return Err(body);
                }
                Ok(None) | Err(_) => {
                    // Offline or transient failure: keep `sync_pending = true` for reconnect flush.
                }
            }
        }
        Ok((local, warn_20))
    }

    /// Immediately syncs `is_applied` changes on an already-tracked job to `radar-server`
    /// so Mostaql `مغلق` slow-poll behavior stays accurate (#18).
    pub async fn sync_tracked_is_applied(
        &self,
        platform: Platform,
        external_id: &str,
        is_applied: bool,
    ) -> Result<(), String> {
        let now = self.clock.now_utc();
        let mode = self.monitoring_mode();
        let server_driven =
            mode == MonitoringMode::Radar && !self.is_local_ip_enabled(mode, platform);
        let Some(local) = self
            .store
            .set_tracked_applied_local(platform, external_id, is_applied, now, server_driven)
            .map_err(|e| e.to_string())?
        else {
            return Ok(());
        };
        if server_driven
            && let Ok((_gen, url)) = self.capture_target()
            && let Ok(client) = self.server_client(url)
        {
            let req = UpsertTrackedRequest {
                is_applied: local.is_applied,
                manual_retrack_on_closed: Some(local.manual_retrack_on_closed),
                baseline_snapshot: local.latest_snapshot.clone(),
                ownership_epoch: Some(local.ownership_epoch),
                client_updated_at: local.client_updated_at,
                first_seen_at: Some(local.first_seen_at),
                is_tracked: Some(local.is_tracked),
                tracking_state: Some(local.tracking_state),
                stop_reason: local.stop_reason,
                last_change_at: local.last_change_at,
            };
            if let Ok(srv) = client.upsert_tracked(platform, external_id, &req).await {
                let _ = self.store.mark_tracked_synced(platform, external_id, &srv);
            }
        }
        self.notify_ui();
        Ok(())
    }

    /// Executes a manual Check now request for a tracked project (60s cooldown, routes to
    /// server in server-driven `radar` mode or local `moli_gate` otherwise).
    pub async fn check_tracked_now(
        &self,
        platform: Platform,
        external_id: &str,
    ) -> Result<TrackedCheckResponse, String> {
        let mode = self.monitoring_mode();
        if mode == MonitoringMode::Radar && !self.is_local_ip_enabled(mode, platform) {
            let (_gen, url) = self.capture_target().map_err(|e| e.to_string())?;
            let client = self.server_client(url).map_err(|e| e.to_string())?;
            match client.check_tracked_now(platform, external_id).await {
                Ok(resp) => {
                    let _ = self.store.apply_server_tracked_event(
                        Some(&resp.tracked),
                        resp.event.as_ref(),
                        true,
                    );
                    self.notify_ui();
                    return Ok(resp);
                }
                Err(SyncClientError::ServerStatus {
                    status: 429,
                    retry_after_secs,
                    ..
                }) => {
                    let secs = retry_after_secs.unwrap_or(60);
                    return Err(format!("Check now cooldown active ({secs}s left)"));
                }
                Err(err) => return Err(err.to_string()),
            }
        }

        let tracked = self
            .store
            .get_tracked(platform, external_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "Job is not tracked".to_string())?;
        let now = self.clock.now_utc();
        let health_backoff = self
            .store
            .list_local_scraper_state(mode)
            .ok()
            .and_then(|rows| rows.into_iter().find(|e| e.platform == platform))
            .and_then(|e| e.health.backoff_until);
        if let Err(cd) =
            check_tracking_manual_cooldown(tracked.last_manual_check_at, health_backoff, now)
        {
            return Err(format!(
                "Check now cooldown active ({}s left)",
                cd.retry_after_secs
            ));
        }
        let tracked = self
            .store
            .set_tracked_manual_check_at(platform, external_id, now)
            .map_err(|e| e.to_string())?
            .unwrap_or(tracked);
        self.run_local_tracked_poll(&tracked, MoliPriority::CheckNow)
            .await
    }

    /// Runs one pass of local tracking polls for desktop-owned `platform` without mutating
    /// `last_event_seq_id` or `last_synced_seq_id` (mode isolation!).
    pub async fn poll_local_tracked_once(
        &self,
        mode: MonitoringMode,
        platform: Platform,
    ) -> Result<usize, String> {
        if !self.should_poll_tracked_locally(mode, platform) {
            return Ok(0);
        }
        if mode == MonitoringMode::Local {
            let sync = self.store.get_sync_state().map_err(|e| e.to_string())?;
            let now = self.clock.now_utc();
            if sync.local_paused
                || !is_within_cairo_window(
                    now,
                    &sync.local_window_start_eet,
                    &sync.local_window_end_eet,
                )
            {
                return Ok(0);
            }
        }
        let now = self.clock.now_utc();
        let due = self
            .store
            .list_due_local_tracked(platform, now, 10)
            .map_err(|e| e.to_string())?;
        let mut count = 0usize;
        for tracked in due {
            if self
                .run_local_tracked_poll(&tracked, MoliPriority::BackgroundTrack)
                .await
                .is_ok()
            {
                count += 1;
            }
        }
        Ok(count)
    }

    async fn run_local_tracked_poll(
        &self,
        tracked: &TrackedJob,
        priority: MoliPriority,
    ) -> Result<TrackedCheckResponse, String> {
        let existing_job = self
            .store
            .get_job_by_composite_key(tracked.platform, &tracked.external_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("job {}:{} not found", tracked.platform, tracked.external_id))?;

        let _permit = self.moli_gate.acquire(priority).await;
        let scraper =
            ScraperEngine::for_local_fallback(Arc::clone(&self.transport), Arc::clone(&self.clock));
        let outcome = scraper
            .fetch_tracked_detail(tracked.platform, &existing_job.job.url, priority)
            .await;
        let next_interval = {
            let mut rng = rand::rng();
            next_tracked_poll_interval(tracked.tracking_state, &mut rng)
        };
        let now = self.clock.now_utc();
        let transition = evaluate_tracking_poll_outcome(
            tracked,
            existing_job.job.posted_at,
            Some(&existing_job.job.title),
            outcome,
            now,
            next_interval,
        );
        self.store
            .record_local_tracked_poll(&transition.updated, transition.event.as_ref())
            .map_err(|e| e.to_string())?;

        if let Some(ev) = &transition.event
            && ev.is_high_signal
            && !self.is_quiet_hours_active().unwrap_or(false)
            && !self
                .store
                .is_platform_alerts_muted(ev.platform)
                .unwrap_or(false)
        {
            let _ = self.sink.notify_tracked_event(ev, &existing_job.job.title);
        }
        if let Some(detail) = &transition.merged_detail {
            let meta = DetailFetchMeta::ready_at(now);
            let _ = self.store.update_job_detail(
                tracked.platform,
                &tracked.external_id,
                Some(detail),
                &meta,
            );
        }
        self.notify_ui();
        Ok(TrackedCheckResponse {
            tracked: transition.updated,
            event: transition.event,
        })
    }

    /// Streams a WAL-safe backup snapshot from `radar-server`'s `POST /backup/export` endpoint
    /// directly to `dest_path`, surfacing HTTP `409 Conflict` explicitly (#28).
    pub async fn export_server_backup_to(
        &self,
        dest_path: &std::path::Path,
    ) -> Result<u64, String> {
        let sync = self.store.get_sync_state().map_err(|e| e.to_string())?;
        if sync.monitoring_mode != MonitoringMode::Radar {
            return Err("Server backup export is only available in Radar server mode.".to_string());
        }
        let client = self
            .server_client(&sync.server_base_url)
            .map_err(|e| e.to_string())?;
        match client.export_server_backup_to(dest_path).await {
            Ok(bytes) => Ok(bytes),
            Err(SyncClientError::ServerStatus { status: 409, .. }) => Err(
                "A server backup export is already running. Try again once it finishes."
                    .to_string(),
            ),
            Err(SyncClientError::ServerStatus { status, body, .. }) => {
                Err(format!("Server backup failed (HTTP {status}): {body}"))
            }
            Err(err) => Err(err.to_string()),
        }
    }
}

/// Minimal adapter so `ScraperEngine` checks local dedup and saves mode-scoped local health,
/// while actual job insertion (with filter evaluation & quiet hours) goes through `ingest_job_inner`.
struct LocalScraperStoreAdapter {
    store: DesktopStore,
    mode: MonitoringMode,
}

impl ScraperStore for LocalScraperStoreAdapter {
    fn has_job(&self, platform: Platform, external_id: &str) -> bool {
        self.store.has_job(platform, external_id).unwrap_or(false)
    }

    fn insert_job(&self, _job: &ScrapedJob) -> Result<bool, String> {
        // Actual insertion happens through `DesktopEngine::ingest_job_inner` so filtering,
        // quiet-hours gating, notifications, and tray badges all execute uniformly.
        Ok(true)
    }

    fn save_health(&self, health: &PlatformHealth) -> Result<(), String> {
        self.store
            .save_local_scraper_health(self.mode, health)
            .map_err(|e| e.to_string())
    }
}

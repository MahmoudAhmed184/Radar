use crate::sync_client::{ServerClient, SyncClientError, validate_server_url};
use eventsource_stream::Eventsource;
use futures_util::StreamExt;
use radar_core::{
    Clock, DesktopJob, HealthWarning, HttpTransport, JobSource, NotificationState,
    NotificationTraySink, Platform, PlatformHealth, ScrapedJob, ScraperEngine, ScraperStore,
    ServerConfig, ServerEvent, ServerHealthSnapshot, evaluate_profiles, is_within_eet_window,
    next_jittered_poll_interval,
};
use radar_storage::DesktopStore;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::watch;
use tracing::{info, warn};

/// Optional UI wake callback notified whenever background sync or local fallback changes state.
pub type UiWake = Arc<dyn Fn() + Send + Sync>;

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
    state: ServerConnectionState,
    last_health: Option<ServerHealthSnapshot>,
    status_seq: u64,
    status_message: Option<String>,
}

impl ConnectionTracker {
    fn new() -> Self {
        Self {
            generation: 0,
            state: ServerConnectionState::Disconnected,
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
/// - Catch-up via `GET /jobs?since_seq={N}`
/// - Live SSE streaming via `GET /events` with `seq_id` overlap deduplication
/// - Deterministic multi-profile filtering
/// - Quiet Hours suppression with zero post-quiet popup replay
/// - Local residential-IP fallback scraping using the shared `ScraperEngine`
/// - Remote server schedule/pause/platform control calls over Tailscale
#[derive(Clone)]
pub struct DesktopEngine {
    pub store: DesktopStore,
    transport: Arc<dyn HttpTransport>,
    clock: Arc<dyn Clock>,
    sink: Arc<dyn NotificationTraySink>,
    tracker: Arc<Mutex<ConnectionTracker>>,
    ui_wake: Arc<Mutex<Option<UiWake>>>,
}

impl DesktopEngine {
    pub fn new(
        store: DesktopStore,
        transport: Arc<dyn HttpTransport>,
        clock: Arc<dyn Clock>,
        sink: Arc<dyn NotificationTraySink>,
    ) -> Self {
        Self {
            store,
            transport,
            clock,
            sink,
            tracker: Arc::new(Mutex::new(ConnectionTracker::new())),
            ui_wake: Arc::new(Mutex::new(None)),
        }
    }

    pub fn set_ui_wake(&self, wake: UiWake) {
        *self.ui_wake.lock().expect("ui_wake mutex") = Some(wake);
    }

    fn notify_ui(&self) {
        let cb = self.ui_wake.lock().expect("ui_wake mutex").clone();
        if let Some(cb) = cb {
            cb();
        }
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
        self.notify_ui();
        Ok((generation, url))
    }

    fn server_client(&self) -> Result<ServerClient, SyncClientError> {
        let sync = self
            .store
            .get_sync_state()
            .map_err(|e| SyncClientError::Http(e.to_string()))?;
        ServerClient::new(sync.server_base_url)
    }

    /// Runs the full evaluation + quiet-hours gate + persistence + notification/badge pipeline
    /// for a single incoming job (whether from SSE, catch-up, or local fallback).
    pub fn ingest_job(
        &self,
        job: &ScrapedJob,
        source: JobSource,
        server_seq_id: Option<i64>,
    ) -> Result<Option<DesktopJob>, String> {
        let profiles = self
            .store
            .list_filter_profiles()
            .map_err(|e| e.to_string())?;
        let matched_ids = evaluate_profiles(job, &profiles);
        let matched_names: Vec<String> = profiles
            .iter()
            .filter(|p| matched_ids.contains(&p.id))
            .map(|p| p.name.clone())
            .collect();

        let sync = self.store.get_sync_state().map_err(|e| e.to_string())?;
        let quiet = self.store.get_quiet_hours().map_err(|e| e.to_string())?;
        let now = self.clock.now_utc();
        let in_quiet = quiet.enabled && is_within_eet_window(now, &quiet.start_eet, &quiet.end_eet);

        let notif_state = if matched_ids.is_empty() {
            NotificationState::NotMatched
        } else if sync.alerts_paused {
            NotificationState::SuppressedPaused
        } else if in_quiet {
            NotificationState::SuppressedQuietHours
        } else {
            NotificationState::Dispatched
        };

        let inserted = self
            .store
            .insert_incoming_job(job, source, server_seq_id, &matched_ids, notif_state)
            .map_err(|e| e.to_string())?;

        if inserted.is_some() {
            if notif_state == NotificationState::Dispatched {
                self.sink.notify_job(job, &matched_names);
            }
            if let Ok(unread) = self.store.unread_matched_count() {
                self.sink.set_unread_badge(unread);
            }
            self.notify_ui();
        }

        Ok(inserted)
    }

    /// Refreshes the system tray unread matched count badge immediately (e.g. after triage).
    pub fn refresh_unread_badge(&self) {
        if let Ok(unread) = self.store.unread_matched_count() {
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
        let client = ServerClient::new(url)?;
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
            for sj in &page.jobs {
                if self.current_generation() != generation {
                    return Ok(total_inserted);
                }
                cursor = cursor.max(sj.seq_id);
                if let Ok(Some(_)) = self.ingest_job(&sj.job, JobSource::Server, Some(sj.seq_id)) {
                    total_inserted += 1;
                }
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
            t.set_status(format!("Connected to {url}, but catch-up failed: {message}"));
            true
        };
        if changed {
            self.notify_ui();
        }
    }

    /// Runs a health check first (fast-fail when unreachable) followed by job catch-up
    /// for a specific URL generation, surfacing any failure in connection state and status.
    pub async fn connect_for_generation(&self, generation: u64, url: String) {
        if let Err(err) = self.fetch_server_health_for_generation(generation, &url).await {
            warn!(url = %url, error = %err, "server health check failed");
            return;
        }
        if let Err(err) = self.catch_up_once_for_generation(generation, &url).await {
            warn!(url = %url, error = %err, "catch-up failed after connecting");
            self.record_catch_up_error(generation, &url, &err.to_string());
        }
    }

    /// Connects to `GET /events` after performing a `since_seq` catch-up, deduplicating overlap
    /// by `seq_id <= last_synced_seq_id` and `(platform, external_id)`. Reconnects on drop.
    pub async fn run_sse_loop(&self, mut shutdown_rx: watch::Receiver<bool>) {
        let mut retry_secs = 2_u64;
        loop {
            if *shutdown_rx.borrow() {
                break;
            }

            if let Err(err) = self.catch_up_once().await {
                warn!(error = %err, "catch-up failed before SSE connect");
            }
            let _ = self.fetch_server_health().await;

            let Ok(client) = self.server_client() else {
                tokio::time::sleep(Duration::from_secs(retry_secs)).await;
                retry_secs = (retry_secs * 2).min(30);
                continue;
            };

            let events_url = format!("{}/events", client.base_url());
            // Use a stream client without short total timeout for persistent SSE.
            let sse_client = match wreq::Client::builder().build() {
                Ok(c) => c,
                Err(_) => {
                    tokio::time::sleep(Duration::from_secs(retry_secs)).await;
                    continue;
                }
            };
            let resp = tokio::select! {
                res = sse_client.get(&events_url).send() => res,
                _ = shutdown_rx.changed() => break,
            };

            match resp {
                Ok(r) if r.status().as_u16() == 200 => {
                    info!(url = %events_url, "connected to Radar server SSE stream");
                    retry_secs = 2;
                    let mut stream = r.bytes_stream().eventsource();
                    loop {
                        tokio::select! {
                            next = stream.next() => {
                                match next {
                                    Some(Ok(ev)) => {
                                        self.handle_sse_data(&ev.data);
                                    }
                                    Some(Err(err)) => {
                                        warn!(error = %err, "SSE stream error; reconnecting");
                                        break;
                                    }
                                    None => {
                                        warn!("SSE stream closed by server; reconnecting");
                                        break;
                                    }
                                }
                            }
                            _ = shutdown_rx.changed() => {
                                if *shutdown_rx.borrow() {
                                    return;
                                }
                            }
                        }
                    }
                }
                Ok(r) => {
                    warn!(
                        status = r.status().as_u16(),
                        "SSE endpoint returned non-200"
                    );
                }
                Err(err) => {
                    warn!(error = %err, "SSE connect failed");
                }
            }

            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(retry_secs)) => {}
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
            }
            retry_secs = (retry_secs * 2).min(30);
        }
    }

    pub fn handle_sse_data(&self, data: &str) {
        let Ok(event) = serde_json::from_str::<ServerEvent>(data) else {
            return;
        };
        match event {
            ServerEvent::Job { job } => {
                let last_seq = self
                    .store
                    .get_sync_state()
                    .map(|s| s.last_synced_seq_id)
                    .unwrap_or(0);
                if job.seq_id <= last_seq {
                    return;
                }
                let _ = self.ingest_job(&job.job, JobSource::Server, Some(job.seq_id));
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
                        *slot = health;
                    }
                }
                if let Some(w) = warning {
                    self.sink.notify_health_warning(&w);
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
        }
    }

    /// Runs one local residential-IP fallback scrape cycle for a platform toggled to local mode.
    pub async fn poll_local_fallback_once(&self, platform: Platform) -> Result<usize, String> {
        let entries = self
            .store
            .list_local_fallback()
            .map_err(|e| e.to_string())?;
        let Some(entry) = entries.into_iter().find(|e| e.platform == platform) else {
            return Ok(0);
        };
        if !entry.enabled {
            return Ok(0);
        }

        let adapter = LocalFallbackStoreAdapter {
            store: self.store.clone(),
        };
        let scraper =
            ScraperEngine::for_local_fallback(Arc::clone(&self.transport), Arc::clone(&self.clock));
        let result = scraper
            .poll_platform(
                platform,
                entry.health,
                &adapter,
                true,
                false,
                "00:00",
                "00:00",
            )
            .await;

        let mut inserted = 0usize;
        for job in &result.inserted_jobs {
            if let Ok(Some(_)) = self.ingest_job(job, JobSource::LocalFallback, None) {
                inserted += 1;
            }
        }
        if let Some(warning) = &result.warning {
            self.sink.notify_health_warning(warning);
        }
        self.notify_ui();
        Ok(inserted)
    }

    /// Spawns local residential-IP fallback scraping loops on the given Tokio handle.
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
                    if let Err(err) = engine.poll_local_fallback_once(platform).await {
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

    /// Switches a platform between Azure server scraping and local desktop fallback,
    /// pausing server scraping for that platform when local mode is turned on.
    pub async fn set_platform_local_fallback(
        &self,
        platform: Platform,
        local_enabled: bool,
    ) -> Result<Option<ServerConfig>, SyncClientError> {
        self.store
            .set_local_fallback(platform, local_enabled)
            .map_err(|e| SyncClientError::Http(e.to_string()))?;

        let (generation, url) = self.capture_target()?;
        let client = ServerClient::new(url)?;
        let cfg = client
            .set_platform_enabled(platform, !local_enabled)
            .await?;
        self.apply_config_if_current(generation, cfg.clone());
        Ok(Some(cfg))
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
        self.fetch_server_health_for_generation(generation, &url).await
    }

    /// Fetches `/health` for a specific URL generation. Updates cached health, connection state,
    /// and status message only if the URL generation still matches; clears stale health on error.
    pub async fn fetch_server_health_for_generation(
        &self,
        generation: u64,
        url: &str,
    ) -> Result<ServerHealthSnapshot, SyncClientError> {
        let client = match ServerClient::new(url) {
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
        let client = ServerClient::new(url)?;
        let cfg = client.update_schedule(start_eet, end_eet).await?;
        self.apply_config_if_current(generation, cfg.clone());
        Ok(cfg)
    }

    pub async fn set_server_paused(&self, paused: bool) -> Result<ServerConfig, SyncClientError> {
        let (generation, url) = self.capture_target()?;
        let client = ServerClient::new(url)?;
        let cfg = client.set_paused(paused).await?;
        self.apply_config_if_current(generation, cfg.clone());
        Ok(cfg)
    }

    pub fn emit_warning_direct(&self, warning: &HealthWarning) {
        self.sink.notify_health_warning(warning);
    }
}

/// Minimal adapter so `ScraperEngine` checks local dedup and saves local fallback health,
/// while actual job insertion (with filter evaluation & quiet hours) goes through `ingest_job`.
struct LocalFallbackStoreAdapter {
    store: DesktopStore,
}

impl ScraperStore for LocalFallbackStoreAdapter {
    fn has_job(&self, platform: Platform, external_id: &str) -> bool {
        self.store.has_job(platform, external_id).unwrap_or(false)
    }

    fn insert_job(&self, _job: &ScrapedJob) -> Result<bool, String> {
        // Actual insertion happens through `DesktopEngine::ingest_job` so filtering,
        // quiet-hours gating, notifications, and tray badges all execute uniformly.
        Ok(true)
    }

    fn save_health(&self, health: &PlatformHealth) -> Result<(), String> {
        self.store
            .save_local_fallback_health(health)
            .map_err(|e| e.to_string())
    }
}

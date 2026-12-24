use crate::sync_client::{ServerClient, SyncClientError, validate_server_url};
use eventsource_stream::Eventsource;
use futures_util::StreamExt;
use radar_core::{
    Clock, DesktopJob, HealthWarning, HttpTransport, JobSource, NotificationDispatchMode,
    NotificationState, NotificationTraySink, Platform, PlatformHealth, ScrapedJob, ScraperEngine,
    ScraperStore, ServerConfig, ServerEvent, ServerHealthSnapshot, evaluate_profiles,
    is_within_eet_window, next_jittered_poll_interval,
};
use radar_storage::DesktopStore;
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::watch;
use tracing::{info, warn};

/// Optional UI wake callback notified whenever background sync or local fallback changes state.
pub type UiWake = Arc<dyn Fn() + Send + Sync>;

/// Explicit outcome of syncing a desktop platform toggle to the Tailscale server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlatformSyncOutcome {
    Synced(ServerConfig),
    SavedLocallyOffline(String),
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
    api_client: Option<wreq::Client>,
    sse_client: Option<wreq::Client>,
    tracker: Arc<Mutex<ConnectionTracker>>,
    quiet_seed: Arc<Mutex<BTreeSet<Platform>>>,
    pending_toasts: Arc<Mutex<Vec<String>>>,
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
        // Build shared `wreq::Client` pools once instead of allocating a new BoringSSL
        // context and connection pool per HTTP request or SSE reconnect.
        let api_client = wreq::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(15))
            .build()
            .ok();
        let sse_client = wreq::Client::builder()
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
            tracker: Arc::new(Mutex::new(ConnectionTracker::new())),
            quiet_seed: Arc::new(Mutex::new(BTreeSet::new())),
            pending_toasts: Arc::new(Mutex::new(Vec::new())),
            url_changed_tx: Arc::new(url_changed_tx),
            ui_wake: Arc::new(Mutex::new(None)),
        }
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
        Ok(quiet.enabled && is_within_eet_window(now, &quiet.start_eet, &quiet.end_eet))
    }

    /// Dispatches a test notification through the real sink, bypassing `alerts_paused`,
    /// quiet hours, and filter profiles.
    pub fn send_test_notification(&self) -> Result<(), String> {
        self.sink.notify_test()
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

    fn is_local_ip_enabled(&self, platform: Platform) -> bool {
        self.store
            .list_local_fallback()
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
    /// for a single incoming job using live event dispatch semantics.
    pub fn ingest_job(
        &self,
        job: &ScrapedJob,
        source: JobSource,
        server_seq_id: Option<i64>,
    ) -> Result<Option<DesktopJob>, String> {
        self.ingest_job_with_mode(job, source, server_seq_id, NotificationDispatchMode::Live)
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
        )
    }

    fn ingest_job_inner(
        &self,
        job: &ScrapedJob,
        source: JobSource,
        server_seq_id: Option<i64>,
        mode: NotificationDispatchMode,
        notify_immediately: bool,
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
        let in_quiet = quiet.enabled && is_within_eet_window(now, &quiet.start_eet, &quiet.end_eet);

        let notif_state = if !alert_eligible {
            NotificationState::NotMatched
        } else if mode == NotificationDispatchMode::CatchUp {
            NotificationState::SuppressedCatchUp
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

            let events_url = format!("{target_url}/events");
            // Reuse the persistent SSE client (10s connect timeout, no total timeout).
            let sse_client = match &self.sse_client {
                Some(c) => c.clone(),
                None => match wreq::Client::builder()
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
            let resp = tokio::select! {
                res = sse_client.get(&events_url).send() => res,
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
                                        self.handle_sse_data(&ev.data);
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
                let _ = self.ingest_job_with_mode(
                    &job.job,
                    JobSource::Server,
                    Some(job.seq_id),
                    NotificationDispatchMode::Live,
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
                        *slot = health;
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
        }
    }

    /// Runs one local residential-IP fallback scrape cycle for a platform toggled to local mode.
    pub async fn poll_local_fallback_once(&self, platform: Platform) -> Result<usize, String> {
        if !self.is_platform_enabled(platform) {
            return Ok(0);
        }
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

        let quiet_seed = self.is_quiet_seed_armed(platform);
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
        for job in &result.inserted_jobs {
            if let Ok(Some(dj)) =
                self.ingest_job_inner(job, JobSource::LocalFallback, None, dispatch_mode, false)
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
                    if engine.is_platform_enabled(platform)
                        && let Err(err) = engine.poll_local_fallback_once(platform).await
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

    /// Toggles the desktop-owned `enabled` flag for `platform`.
    /// Persists locally first, syncs `platform_enabled && !local_ip_enabled` to the remote server,
    /// keeps local state on failure, and quiet-seeds an immediate local poll when re-enabling a
    /// platform whose Local IP toggle is saved on.
    pub async fn set_platform_enabled(
        &self,
        platform: Platform,
        enabled: bool,
    ) -> Result<PlatformSyncOutcome, String> {
        let was_enabled = self
            .store
            .is_platform_enabled(platform)
            .map_err(|e| e.to_string())?;
        self.store
            .set_platform_enabled(platform, enabled)
            .map_err(|e| e.to_string())?;
        let local_ip_enabled = self.is_local_ip_enabled(platform);

        let reenabled_with_local_poll = !was_enabled && enabled && local_ip_enabled;
        if !enabled {
            self.clear_quiet_seed(platform);
        } else if reenabled_with_local_poll {
            self.arm_quiet_seed(platform);
        }
        self.notify_ui();

        let desired = desired_server_platform_enabled(enabled, local_ip_enabled);
        let outcome = self.sync_platform_desired_state(platform, desired).await;

        if reenabled_with_local_poll {
            let _ = self.poll_local_fallback_once(platform).await;
        }
        Ok(outcome)
    }

    /// Switches a platform's saved Local IP preference and syncs
    /// `platform_enabled && !local_ip_enabled` to the Tailscale server, keeping local state
    /// if the server is unreachable.
    pub async fn set_platform_local_fallback(
        &self,
        platform: Platform,
        local_enabled: bool,
    ) -> Result<PlatformSyncOutcome, String> {
        let platform_enabled = self
            .store
            .is_platform_enabled(platform)
            .map_err(|e| e.to_string())?;
        self.store
            .set_local_fallback(platform, local_enabled)
            .map_err(|e| e.to_string())?;
        self.notify_ui();

        let desired = desired_server_platform_enabled(platform_enabled, local_enabled);
        Ok(self.sync_platform_desired_state(platform, desired).await)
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
            .list_local_fallback()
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
    pub fn emit_warning_direct(&self, warning: &HealthWarning) {
        if !self.is_platform_enabled(warning.platform) {
            return;
        }
        let _ = self.sink.notify_health_warning(warning);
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

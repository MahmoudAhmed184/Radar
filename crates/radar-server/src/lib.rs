use async_stream::stream;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use chrono::{Duration as ChronoDuration, Utc};
use futures_util::Stream;
use radar_core::{
    BrowserFallback, Clock, CoverageCheckConfig, CursorExpiredPayload,
    DEFAULT_TRACKED_EVENT_RETENTION_DAYS, DeleteTrackedRequest, DetailFetchMeta,
    DetailRefreshOutcome, HttpTransport, JobsPage, ListingSourceMode, ListingSourceUpdateRequest,
    MoliPriority, Platform, PlatformHealth, PlatformToggleRequest, PriorityGate,
    RetentionUpdateRequest, ScheduleUpdateRequest, ScrapedJob, ScraperEngine, ScraperStore,
    ServerConfig, ServerEvent, ServerJob, ServerTuning, SseResyncPayload, TrackedCheckResponse,
    TrackedEventsResponse, TrackedJob, TrackedSnapshot, TrackingFetchOutcome, UpsertTrackedRequest,
    apply_detail_block_to_health, check_detail_refresh_cooldown, check_detail_refresh_deferral,
    check_tracking_manual_cooldown_with_secs, clamp_tracked_event_retention_days,
    evaluate_tracking_age_caps_with_days, evaluate_tracking_poll_outcome_with_tuning,
    is_within_cairo_window, next_jittered_poll_interval_with_bounds,
    next_tracked_poll_interval_with_tuning, validate_hhmm_pair,
    validate_tracked_event_retention_days,
};
use radar_storage::{BACKUP_TEMP_PREFIX, BACKUP_TEMP_SUFFIX, ServerStore, StorageError};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::io::Read;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::PathBuf;
use std::process::Command;
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use thiserror::Error;
use tokio::sync::{OwnedMutexGuard, broadcast, watch};
use tracing::{info, warn};

const DEFAULT_JOBS_LIMIT: usize = 200;
const MAX_JOBS_LIMIT: usize = 500;
const BACKUP_STREAM_CHUNK_BYTES: usize = 64 * 1024;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum BindError {
    #[error(
        "refusing to bind to non-Tailscale IP {0}; Radar server must bind strictly to a Tailscale interface IP (100.64.0.0/10 or fd7a:115c:a1e0::/48)"
    )]
    NonTailscaleIp(IpAddr),
    #[error(
        "could not detect a valid Tailscale IP via `tailscale ip -4`; pass --bind-ip explicitly"
    )]
    DetectionFailed,
}

/// Validates that `ip` belongs strictly to Tailscale's address space:
/// - IPv4 CGNAT range `100.64.0.0/10`
/// - IPv6 ULA range `fd7a:115c:a1e0::/48`
///
/// Rejects `0.0.0.0`, `::`, `127.0.0.1`, public IPs, and standard LAN ranges.
pub fn validate_tailscale_ip(ip: IpAddr) -> Result<(), BindError> {
    match ip {
        IpAddr::V4(v4) if is_tailscale_v4(v4) => Ok(()),
        IpAddr::V6(v6) if is_tailscale_v6(v6) => Ok(()),
        other => Err(BindError::NonTailscaleIp(other)),
    }
}

fn is_tailscale_v4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    o[0] == 100 && (o[1] & 0b1100_0000) == 64
}

fn is_tailscale_v6(ip: Ipv6Addr) -> bool {
    let s = ip.segments();
    s[0] == 0xfd7a && s[1] == 0x115c && s[2] == 0xa1e0
}

fn tailscale_cli_candidates_for(
    target_os: &str,
    program_files: Option<&str>,
    program_files_x86: Option<&str>,
    local_app_data: Option<&str>,
) -> Vec<PathBuf> {
    let mut candidates = vec![PathBuf::from("tailscale")];
    match target_os {
        "macos" => {
            candidates.push(PathBuf::from(
                "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
            ));
            candidates.push(PathBuf::from("/opt/homebrew/bin/tailscale"));
            candidates.push(PathBuf::from("/usr/local/bin/tailscale"));
        }
        "windows" => {
            if let Some(pf) = program_files.filter(|s| !s.trim().is_empty()) {
                candidates.push(PathBuf::from(pf).join("Tailscale").join("tailscale.exe"));
            } else {
                candidates.push(PathBuf::from(r"C:\Program Files\Tailscale\tailscale.exe"));
            }
            if let Some(pf86) = program_files_x86.filter(|s| !s.trim().is_empty()) {
                candidates.push(PathBuf::from(pf86).join("Tailscale").join("tailscale.exe"));
            }
            if let Some(local) = local_app_data.filter(|s| !s.trim().is_empty()) {
                candidates.push(PathBuf::from(local).join("Tailscale").join("tailscale.exe"));
            }
        }
        "linux" => {
            candidates.push(PathBuf::from("/usr/bin/tailscale"));
            candidates.push(PathBuf::from("/usr/local/bin/tailscale"));
        }
        _ => {}
    }
    candidates
}

fn tailscale_cli_candidates() -> Vec<PathBuf> {
    let pf = std::env::var("ProgramFiles").ok();
    let pf86 = std::env::var("ProgramFiles(x86)").ok();
    let local = std::env::var("LOCALAPPDATA").ok();
    tailscale_cli_candidates_for(
        std::env::consts::OS,
        pf.as_deref(),
        pf86.as_deref(),
        local.as_deref(),
    )
}

/// Queries `tailscale ip -4` (falling back to `-6` and default OS install paths) and validates the
/// returned address.
pub fn detect_tailscale_ip() -> Result<IpAddr, BindError> {
    for bin in tailscale_cli_candidates() {
        if bin.components().count() > 1 && !bin.is_file() {
            continue;
        }
        for flag in ["-4", "-6"] {
            if let Ok(output) = Command::new(&bin).args(["ip", flag]).output()
                && output.status.success()
            {
                let text = String::from_utf8_lossy(&output.stdout);
                if let Some(first_line) = text.lines().map(str::trim).find(|l| !l.is_empty())
                    && let Ok(ip) = first_line.parse::<IpAddr>()
                {
                    validate_tailscale_ip(ip)?;
                    return Ok(ip);
                }
            }
        }
    }
    Err(BindError::DetectionFailed)
}

/// Shared state for the Axum server and background scraper/tracking tasks.
pub struct AppState {
    pub store: ServerStore,
    pub events_tx: broadcast::Sender<ServerEvent>,
    pub transport: Arc<dyn HttpTransport>,
    pub clock: Arc<dyn Clock>,
    /// Single-flight priority gate shared across discovery, Check now, Refresh details, and
    /// background tracked-project polling (#18, #29).
    pub moli_gate: PriorityGate,
    browser_fallback: Option<BrowserFallback>,
    /// Platforms that should skip outage-gap detection on their next successful poll
    /// (set after global resume or re-enabling a platform).
    outage_grace: Mutex<HashSet<Platform>>,
    /// Single-flight lock protecting `POST /backup/export` until temp snapshot cleanup finishes (#28).
    pub backup_lock: Arc<tokio::sync::Mutex<()>>,
    /// Shutdown signal observed by long-lived handlers such as `/events` SSE streams so
    /// `axum::serve(...).with_graceful_shutdown(...)` terminates promptly (#98).
    shutdown_rx: watch::Receiver<bool>,
    /// Keeps the default shutdown channel open when `with_shutdown` is not called.
    _default_shutdown_tx: Option<watch::Sender<bool>>,
}

impl AppState {
    pub fn new(
        store: ServerStore,
        transport: Arc<dyn HttpTransport>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        let (events_tx, _) = broadcast::channel(512);
        let (default_shutdown_tx, shutdown_rx) = watch::channel(false);
        Self {
            store,
            events_tx,
            transport,
            clock,
            moli_gate: PriorityGate::new(),
            browser_fallback: None,
            outage_grace: Mutex::new(HashSet::new()),
            backup_lock: Arc::new(tokio::sync::Mutex::new(())),
            shutdown_rx,
            _default_shutdown_tx: Some(default_shutdown_tx),
        }
    }

    pub fn with_moli_gate(mut self, gate: PriorityGate) -> Self {
        self.moli_gate = gate;
        self
    }

    pub fn with_shutdown(mut self, shutdown_rx: watch::Receiver<bool>) -> Self {
        self.shutdown_rx = shutdown_rx;
        self._default_shutdown_tx = None;
        self
    }

    fn grant_outage_grace(&self, platform: Platform) {
        self.outage_grace
            .lock()
            .expect("outage_grace mutex")
            .insert(platform);
    }

    fn grant_outage_grace_all(&self) {
        let mut set = self.outage_grace.lock().expect("outage_grace mutex");
        for p in Platform::ALL {
            set.insert(p);
        }
    }

    fn take_outage_grace(&self, platform: Platform) -> bool {
        self.outage_grace
            .lock()
            .expect("outage_grace mutex")
            .remove(&platform)
    }

    pub fn with_browser_fallback(mut self, fallback: Option<BrowserFallback>) -> Self {
        self.browser_fallback = fallback;
        self
    }

    /// Runs a single scrape cycle for one platform, broadcasting newly inserted jobs (with their
    /// assigned `seq_id`) and health updates/warnings over the SSE channel.
    pub async fn run_poll_once(&self, platform: Platform) -> Result<(), String> {
        let (config, health) = self
            .store
            .poll_context(platform)
            .map_err(|e| e.to_string())?;
        let engine = ScraperEngine::new(Arc::clone(&self.transport), Arc::clone(&self.clock));

        let skip_outage = self.take_outage_grace(platform);
        let coverage_cfg = CoverageCheckConfig::from_tuning(&config.tuning, !skip_outage, 0);

        // Capture inserted `ServerJob` rows directly during scraping so we broadcast their exact
        // assigned `seq_id`s without a post-poll `latest_seq_id` + `jobs_since` re-read.
        let capturing = CapturingServerStore::new(&self.store);
        let result = engine
            .poll_platform_with_source(
                platform,
                health,
                &capturing,
                config.is_platform_enabled(platform),
                config.global_paused,
                &config.window_start_eet,
                &config.window_end_eet,
                coverage_cfg,
                config.listing_source_for(platform),
            )
            .await;

        // If the poll was skipped (still paused/outside window/disabled/backoff), restore grace so
        // the first actual poll after resuming still suppresses false outage warnings.
        if skip_outage && result.skipped_reason.is_some() {
            self.grant_outage_grace(platform);
        }

        for sj in capturing.into_inserted() {
            let _ = self.events_tx.send(ServerEvent::Job { job: Box::new(sj) });
        }

        if result.skipped_reason.is_none() || result.warning.is_some() {
            let _ = self.events_tx.send(ServerEvent::Health {
                health: Box::new(result.health),
                warning: result.warning,
            });
        }

        Ok(())
    }

    fn broadcast_config(&self, config: &ServerConfig) {
        let _ = self.events_tx.send(ServerEvent::Config {
            config: config.clone(),
        });
    }

    /// Runs a single tracked-project poll cycle and broadcasts any state/event updates over SSE.
    async fn poll_tracked_job(
        &self,
        tracked: &TrackedJob,
        priority: MoliPriority,
    ) -> Result<TrackedPollResult, String> {
        let now = self.clock.now_utc();
        let tuning = self
            .store
            .get_config()
            .map(|c| c.tuning.clamped())
            .unwrap_or_default();
        let existing_job = self
            .store
            .get_job_by_composite_key(tracked.platform, &tracked.external_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("job {}:{} not found", tracked.platform, tracked.external_id))?;

        // Fast-path age/inactivity caps before hitting the network.
        if priority == MoliPriority::BackgroundTrack
            && let Some(cap_reason) = evaluate_tracking_age_caps_with_days(
                tracked,
                existing_job.job.posted_at,
                now,
                i64::from(tuning.tracked_inactivity_days),
                i64::from(tuning.tracked_max_age_days),
            )
        {
            let mut stopped = tracked.clone();
            stopped.tracking_state = radar_core::TrackingState::Stopped;
            stopped.stop_reason = Some(cap_reason);
            stopped.next_poll_at = None;
            stopped.last_poll_at = Some(now);
            let ev = radar_core::TrackedEvent {
                event_seq_id: 0,
                platform: stopped.platform,
                external_id: stopped.external_id.clone(),
                event_kind: radar_core::TrackedEventKind::AutoStopped,
                changed_fields: Vec::new(),
                is_high_signal: false,
                snapshot: stopped.latest_snapshot.clone().unwrap_or_default(),
                recorded_at: now,
                job_title: Some(existing_job.job.title.clone()),
            };
            let stored_ev = self
                .store
                .record_tracked_poll_result(&stopped, Some(&ev), None)
                .map_err(|e| e.to_string())?;
            let _ = self.events_tx.send(ServerEvent::Tracked {
                tracked: Box::new(stopped.clone()),
                event: stored_ev.clone().map(Box::new),
            });
            return Ok(TrackedPollResult {
                response: TrackedCheckResponse {
                    tracked: stopped,
                    event: stored_ev,
                },
                blocked: false,
            });
        }

        let engine = ScraperEngine::new(Arc::clone(&self.transport), Arc::clone(&self.clock));
        let outcome = engine
            .fetch_tracked_detail(tracked.platform, &existing_job.job.url, priority)
            .await;
        let blocked = matches!(outcome, TrackingFetchOutcome::Blocked { .. });

        if let TrackingFetchOutcome::Blocked {
            http_status,
            retry_after_secs,
            ..
        } = &outcome
        {
            let mut health = self
                .store
                .get_platform_health(tracked.platform)
                .map_err(|e| e.to_string())?;
            let (_, warning) = apply_detail_block_to_health(
                &mut health,
                *http_status,
                *retry_after_secs,
                self.clock.now_utc(),
                false,
            );
            let _ = self.store.save_platform_health(&health);
            let _ = self.events_tx.send(ServerEvent::Health {
                health: Box::new(health),
                warning,
            });
        }

        let next_interval = {
            let mut rng = rand::rng();
            next_tracked_poll_interval_with_tuning(tracked.tracking_state, &tuning, &mut rng)
        };
        let poll_now = self.clock.now_utc();
        let transition = evaluate_tracking_poll_outcome_with_tuning(
            tracked,
            existing_job.job.posted_at,
            Some(&existing_job.job.title),
            outcome,
            poll_now,
            next_interval,
            &tuning,
        );

        let detail_meta = transition
            .merged_detail
            .as_ref()
            .map(|detail| (detail, DetailFetchMeta::ready_at(poll_now)));
        let (stored_ev, updated_job) = self
            .store
            .record_tracked_poll_result_with_detail(
                &transition.updated,
                transition.event.as_ref(),
                detail_meta.as_ref().map(|(d, m)| (*d, m)),
            )
            .map_err(|e| e.to_string())?;

        if let Some(updated_job) = updated_job {
            let _ = self.events_tx.send(ServerEvent::Job {
                job: Box::new(updated_job),
            });
        }

        let _ = self.events_tx.send(ServerEvent::Tracked {
            tracked: Box::new(transition.updated.clone()),
            event: stored_ev.clone().map(Box::new),
        });

        Ok(TrackedPollResult {
            response: TrackedCheckResponse {
                tracked: transition.updated,
                event: stored_ev,
            },
            blocked,
        })
    }

    /// Runs one pass of the background tracking poll loop for due watches on server-enabled platforms.
    pub async fn run_tracking_pass_with_config(
        &self,
        config: &ServerConfig,
        now: chrono::DateTime<Utc>,
    ) -> Result<usize, String> {
        if config.global_paused
            || !is_within_cairo_window(now, &config.window_start_eet, &config.window_end_eet)
        {
            return Ok(0);
        }
        let due = self
            .store
            .list_due_tracked(now, 10)
            .map_err(|e| e.to_string())?;
        let mut backoff_cache: [Option<bool>; 4] = [None; 4];
        let mut polled = 0usize;
        for tracked in due {
            // Single-owner rule: skip platforms disabled on server (e.g. desktop Local IP fallback).
            if !config.is_platform_enabled(tracked.platform) {
                continue;
            }
            let p_idx = platform_idx(tracked.platform);
            // Cache backoff check per platform for this pass instead of querying SQLite per watch.
            let backed_off = *backoff_cache[p_idx].get_or_insert_with(|| {
                self.store
                    .get_platform_health(tracked.platform)
                    .ok()
                    .and_then(|h| h.backoff_until)
                    .is_some_and(|until| now < until)
            });
            if backed_off {
                continue;
            }
            match self
                .poll_tracked_job(&tracked, MoliPriority::BackgroundTrack)
                .await
            {
                Ok(result) => {
                    if result.blocked {
                        backoff_cache[p_idx] = Some(true);
                    }
                }
                Err(err) => {
                    backoff_cache[p_idx] = None;
                    warn!(
                        platform = %tracked.platform,
                        external_id = %tracked.external_id,
                        error = %err,
                        "tracked project poll error"
                    );
                }
            }
            polled += 1;
        }
        Ok(polled)
    }
}

struct TrackedPollResult {
    response: TrackedCheckResponse,
    blocked: bool,
}

struct CapturingServerStore<'a> {
    store: &'a ServerStore,
    inserted: Mutex<Vec<ServerJob>>,
}

impl<'a> CapturingServerStore<'a> {
    fn new(store: &'a ServerStore) -> Self {
        Self {
            store,
            inserted: Mutex::new(Vec::new()),
        }
    }

    fn into_inserted(self) -> Vec<ServerJob> {
        self.inserted.into_inner().unwrap_or_default()
    }
}

impl ScraperStore for CapturingServerStore<'_> {
    fn has_job(&self, platform: Platform, external_id: &str) -> bool {
        self.store.exists(platform, external_id).unwrap_or(false)
    }

    fn insert_job(&self, job: &ScrapedJob) -> Result<bool, String> {
        match self.store.insert_job_if_unseen(job) {
            Ok(Some(sj)) => {
                self.inserted
                    .lock()
                    .expect("capturing store mutex")
                    .push(sj);
                Ok(true)
            }
            Ok(None) => Ok(false),
            Err(e) => Err(e.to_string()),
        }
    }

    fn insert_job_with_detail(
        &self,
        job: &ScrapedJob,
        detail: &DetailFetchMeta,
    ) -> Result<bool, String> {
        match self.store.insert_job_if_unseen_with_detail(job, detail) {
            Ok(Some(sj)) => {
                self.inserted
                    .lock()
                    .expect("capturing store mutex")
                    .push(sj);
                Ok(true)
            }
            Ok(None) => Ok(false),
            Err(e) => Err(e.to_string()),
        }
    }

    fn save_health(&self, health: &PlatformHealth) -> Result<(), String> {
        self.store
            .save_platform_health(health)
            .map_err(|e| e.to_string())
    }
}

fn platform_idx(platform: Platform) -> usize {
    match platform {
        Platform::Mostaql => 0,
        Platform::Khamsat => 1,
        Platform::Kafiil => 2,
        Platform::Nafezly => 3,
    }
}

/// Spawns the dedicated slower jittered tracking poll loop (#18), separate from Stage 1/2
/// discovery loops. Staggers `next_poll_at` on startup and whenever the `Africa/Cairo` active
/// window resumes, and periodically prunes events older than the configured retention days (#95).
pub fn spawn_tracking_loop(
    state: Arc<AppState>,
    mut shutdown_rx: watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let startup_now = state.clock.now_utc();
        if let Err(err) = state.store.stagger_tracked_next_polls(startup_now) {
            warn!(error = %err, "failed to stagger initial tracked poll schedule");
        }
        let mut was_in_window = false;
        let mut last_prune = startup_now - ChronoDuration::hours(2);

        loop {
            if *shutdown_rx.borrow() {
                break;
            }
            let now = state.clock.now_utc();
            let config = state.store.get_config().ok();
            if let Some(ref cfg) = config {
                let in_window = !cfg.global_paused
                    && is_within_cairo_window(now, &cfg.window_start_eet, &cfg.window_end_eet);
                if in_window && !was_in_window {
                    let _ = state.store.stagger_tracked_next_polls(now);
                }
                was_in_window = in_window;
            }

            if now.signed_duration_since(last_prune) >= ChronoDuration::hours(1) {
                let retention_days = config
                    .as_ref()
                    .map(|c| c.tracked_event_retention_days)
                    .unwrap_or(DEFAULT_TRACKED_EVENT_RETENTION_DAYS);
                let cutoff = now
                    - ChronoDuration::days(i64::from(clamp_tracked_event_retention_days(
                        retention_days,
                    )));
                match state.store.prune_tracked_events(cutoff) {
                    Ok(watermark) => {
                        info!(
                            pruned_through_seq = watermark,
                            retention_days, "pruned old tracked events"
                        );
                    }
                    Err(err) => warn!(error = %err, "failed to prune old tracked events"),
                }
                last_prune = now;
            }

            if let Some(ref cfg) = config
                && let Err(err) = state.run_tracking_pass_with_config(cfg, now).await
            {
                warn!(error = %err, "tracking loop pass error");
            }

            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(30)) => {}
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
            }
        }
        info!("tracking loop stopped");
    })
}

/// Spawns one independent jittered (30–45s, ~35s avg) scraper loop per marketplace so a slow or
/// backed-off platform never stalls healthy ones.
pub fn spawn_scraper_loops(
    state: Arc<AppState>,
    shutdown_rx: watch::Receiver<bool>,
) -> Vec<tokio::task::JoinHandle<()>> {
    Platform::ALL
        .into_iter()
        .map(|platform| {
            let st = Arc::clone(&state);
            let mut stop = shutdown_rx.clone();
            tokio::spawn(async move {
                loop {
                    if *stop.borrow() {
                        break;
                    }
                    if let Err(err) = st.run_poll_once(platform).await {
                        warn!(platform = %platform, error = %err, "scrape cycle error");
                    }
                    let tuning = st
                        .store
                        .get_config()
                        .map(|c| c.tuning.clamped())
                        .unwrap_or_default();
                    let wait = {
                        let mut rng = rand::rng();
                        next_jittered_poll_interval_with_bounds(
                            &mut rng,
                            tuning.discovery_poll_min_secs,
                            tuning.discovery_poll_max_secs,
                        )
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
                info!(platform = %platform, "scraper loop stopped");
            })
        })
        .collect()
}

pub fn build_router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/jobs", get(get_jobs))
        .route(
            "/jobs/{platform}/{external_id}/refresh-detail",
            post(post_refresh_job_detail),
        )
        .route("/tracked", get(get_tracked))
        .route("/tracked/events", get(get_tracked_events))
        .route(
            "/tracked/{platform}/{external_id}",
            put(put_tracked).delete(delete_tracked),
        )
        .route(
            "/tracked/{platform}/{external_id}/check",
            post(post_check_tracked),
        )
        .route("/events", get(sse_events))
        .route("/health", get(get_health))
        .route(
            "/health/{platform}/acknowledge-gap",
            post(post_acknowledge_gap),
        )
        .route("/config/schedule", put(put_schedule))
        .route("/config/retention", put(put_retention))
        .route("/config/tuning", put(put_tuning))
        .route(
            "/config/platforms/{platform}/source",
            put(put_platform_listing_source),
        )
        .route("/control/pause", post(post_pause))
        .route("/control/resume", post(post_resume))
        .route("/control/platforms/{platform}", put(put_platform_toggle))
        .route("/backup/export", post(post_backup_export))
        .with_state(state)
}

#[derive(Debug, Deserialize)]
struct JobsQuery {
    since_seq: Option<i64>,
    limit: Option<usize>,
}

async fn get_jobs(State(state): State<Arc<AppState>>, Query(query): Query<JobsQuery>) -> Response {
    let since_seq = query.since_seq.unwrap_or(0).max(0);
    let limit = query
        .limit
        .unwrap_or(DEFAULT_JOBS_LIMIT)
        .clamp(1, MAX_JOBS_LIMIT);

    // Fetch `limit + 1` to compute `has_more` accurately under a single DB lock.
    match state
        .store
        .jobs_page_since(since_seq, limit.saturating_add(1))
    {
        Ok((mut rows, latest_seq_id)) => {
            let has_more = rows.len() > limit;
            if has_more {
                rows.truncate(limit);
            }
            (
                StatusCode::OK,
                Json(JobsPage {
                    jobs: rows,
                    latest_seq_id,
                    has_more,
                }),
            )
                .into_response()
        }
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn sse_events(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let last_event_id = headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<i64>().ok());
    // Subscribe BEFORE replaying so live events emitted during catch-up are never lost.
    let mut rx = state.events_tx.subscribe();
    let mut shutdown_rx = state.shutdown_rx.clone();
    let s = stream! {
        if *shutdown_rx.borrow_and_update() {
            return;
        }
        let mut replayed_max_tracked_seq: i64 = 0;

        if let Some(since_seq) = last_event_id {
            match state.store.list_tracked_events_since(since_seq, 500) {
                Ok((events, _latest, _pruned)) => {
                    if !events.is_empty() {
                        // Load tracked watches once instead of N sequential SQLite queries during replay.
                        let tracked_map: HashMap<(Platform, String), TrackedJob> = state
                            .store
                            .list_tracked_snapshot()
                            .map(|snap| {
                                snap.tracked
                                    .into_iter()
                                    .map(|t| ((t.platform, t.external_id.clone()), t))
                                    .collect()
                            })
                            .unwrap_or_default();
                        for ev in events {
                            if *shutdown_rx.borrow() {
                                return;
                            }
                            let seq_id = ev.event_seq_id;
                            replayed_max_tracked_seq = replayed_max_tracked_seq.max(seq_id);
                            if let Some(tracked) =
                                tracked_map.get(&(ev.platform, ev.external_id.clone()))
                            {
                                let payload = ServerEvent::Tracked {
                                    tracked: Box::new(tracked.clone()),
                                    event: Some(Box::new(ev)),
                                };
                                if let Ok(json) = serde_json::to_string(&payload) {
                                    yield Ok(Event::default()
                                        .event("tracked")
                                        .id(seq_id.to_string())
                                        .data(json));
                                }
                            }
                        }
                    }
                }
                Err(StorageError::CursorExpired {
                    pruned_through_seq,
                    latest_seq_id,
                }) => {
                    let payload = CursorExpiredPayload::new(pruned_through_seq, latest_seq_id);
                    if let Ok(json) = serde_json::to_string(&payload) {
                        yield Ok(Event::default().event("cursor_expired").data(json));
                    }
                }
                Err(err) => {
                    warn!(error = %err, "failed to replay tracked events for Last-Event-ID");
                }
            }
        }

        loop {
            if *shutdown_rx.borrow() {
                break;
            }
            tokio::select! {
                biased;
                res = shutdown_rx.changed() => {
                    if res.is_err() || *shutdown_rx.borrow() {
                        break;
                    }
                }
                recv = rx.recv() => {
                    match recv {
                        Ok(event) => {
                            let sse_ev = match &event {
                                ServerEvent::Job { job } => {
                                    let Ok(json) = serde_json::to_string(&event) else { continue };
                                    Event::default()
                                        .event("job")
                                        .id(job.seq_id.to_string())
                                        .data(json)
                                }
                                ServerEvent::Health { .. } => {
                                    let Ok(json) = serde_json::to_string(&event) else { continue };
                                    Event::default().event("health").data(json)
                                }
                                ServerEvent::Config { .. } => {
                                    let Ok(json) = serde_json::to_string(&event) else { continue };
                                    Event::default().event("config").data(json)
                                }
                                ServerEvent::Tracked { event: ev_opt, .. } => {
                                    if let Some(ev) = ev_opt
                                        && ev.event_seq_id > 0
                                        && ev.event_seq_id <= replayed_max_tracked_seq
                                    {
                                        continue;
                                    }
                                    let Ok(json) = serde_json::to_string(&event) else { continue };
                                    let builder = Event::default().event("tracked").data(json);
                                    if let Some(ev) = ev_opt && ev.event_seq_id > 0 {
                                        builder.id(ev.event_seq_id.to_string())
                                    } else {
                                        builder
                                    }
                                }
                            };
                            yield Ok(sse_ev);
                        }
                        Err(broadcast::error::RecvError::Lagged(skipped)) => {
                            warn!(
                                skipped,
                                "SSE subscriber lagged; emitting resync event for /jobs?since_seq and /tracked/events?since_seq"
                            );
                            let payload = SseResyncPayload::lagged(skipped);
                            if let Ok(json) = serde_json::to_string(&payload) {
                                yield Ok(Event::default().event("resync").data(json));
                            }
                            continue;
                        }
                        Err(broadcast::error::RecvError::Closed) => {
                            break;
                        }
                    }
                }
            }
        }
    };
    Sse::new(s).keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
}

#[derive(Debug, Deserialize)]
struct TrackedEventsQuery {
    since_seq: Option<i64>,
    limit: Option<usize>,
}

async fn get_tracked(State(state): State<Arc<AppState>>) -> Response {
    match state.store.list_tracked_snapshot() {
        Ok(snapshot) => (StatusCode::OK, Json(snapshot)).into_response(),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn get_tracked_events(
    State(state): State<Arc<AppState>>,
    Query(query): Query<TrackedEventsQuery>,
) -> Response {
    let since_seq = query.since_seq.unwrap_or(0).max(0);
    let limit = query.limit.unwrap_or(200).clamp(1, 500);
    match state.store.list_tracked_events_since(since_seq, limit) {
        Ok((events, latest_seq_id, pruned_through_seq)) => (
            StatusCode::OK,
            Json(TrackedEventsResponse {
                events,
                latest_seq_id,
                pruned_through_seq,
            }),
        )
            .into_response(),
        Err(StorageError::CursorExpired {
            pruned_through_seq,
            latest_seq_id,
        }) => (
            StatusCode::GONE,
            Json(CursorExpiredPayload::new(pruned_through_seq, latest_seq_id)),
        )
            .into_response(),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn put_tracked(
    State(state): State<Arc<AppState>>,
    Path((platform_raw, external_id)): Path<(String, String)>,
    Json(mut body): Json<UpsertTrackedRequest>,
) -> Response {
    let platform = match parse_platform(&platform_raw) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    if body.baseline_snapshot.is_none()
        && let Ok(Some(job)) = state.store.get_job_by_composite_key(platform, &external_id)
    {
        body.baseline_snapshot = Some(TrackedSnapshot::from_job(&job.job));
    }
    let now = state.clock.now_utc();
    match state
        .store
        .upsert_tracked(platform, &external_id, &body, now)
    {
        Ok((tracked, event, rejected_stale)) => {
            if !rejected_stale {
                let _ = state.events_tx.send(ServerEvent::Tracked {
                    tracked: Box::new(tracked.clone()),
                    event: event.map(Box::new),
                });
            }
            (StatusCode::OK, Json(tracked)).into_response()
        }
        Err(StorageError::TrackCapExceeded(msg)) => api_error(StatusCode::CONFLICT, msg),
        Err(StorageError::NotFound(msg)) => api_error(StatusCode::NOT_FOUND, msg),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

#[derive(Debug, Deserialize)]
struct DeleteTrackedQuery {
    client_updated_at: Option<String>,
    ownership_epoch: Option<i64>,
}

async fn delete_tracked(
    State(state): State<Arc<AppState>>,
    Path((platform_raw, external_id)): Path<(String, String)>,
    Query(query): Query<DeleteTrackedQuery>,
    body: Option<Json<DeleteTrackedRequest>>,
) -> Response {
    let platform = match parse_platform(&platform_raw) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let (client_updated_at, ownership_epoch) = if let Some(Json(req)) = body {
        (req.client_updated_at, req.ownership_epoch)
    } else if let Some(raw_ts) = query.client_updated_at {
        match chrono::DateTime::parse_from_rfc3339(&raw_ts) {
            Ok(dt) => (dt.with_timezone(&Utc), query.ownership_epoch),
            Err(err) => {
                return api_error(
                    StatusCode::BAD_REQUEST,
                    format!("invalid client_updated_at: {err}"),
                );
            }
        }
    } else {
        (state.clock.now_utc(), query.ownership_epoch)
    };

    match state
        .store
        .delete_tracked(platform, &external_id, client_updated_at, ownership_epoch)
    {
        Ok((Some(tracked), rejected_stale)) => {
            if !rejected_stale {
                let _ = state.events_tx.send(ServerEvent::Tracked {
                    tracked: Box::new(tracked.clone()),
                    event: None,
                });
            }
            (StatusCode::OK, Json(tracked)).into_response()
        }
        Ok((None, _)) => StatusCode::NO_CONTENT.into_response(),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn post_check_tracked(
    State(state): State<Arc<AppState>>,
    Path((platform_raw, external_id)): Path<(String, String)>,
) -> Response {
    let platform = match parse_platform(&platform_raw) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let tracked = match state.store.get_tracked(platform, &external_id) {
        Ok(Some(t)) => t,
        Ok(None) => {
            return api_error(
                StatusCode::NOT_FOUND,
                format!("tracked job {platform}:{external_id} not found"),
            );
        }
        Err(err) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    let (config, health) = match state.store.poll_context(platform) {
        Ok(ctx) => ctx,
        Err(err) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    if !config.is_platform_enabled(platform) {
        return platform_disabled_response(platform);
    }
    let now = state.clock.now_utc();
    if let Err(cooldown) = check_tracking_manual_cooldown_with_secs(
        tracked.last_manual_check_at,
        health.backoff_until,
        now,
        config.tuning.tracked_manual_check_cooldown_secs,
    ) {
        return throttled_response(
            cooldown.to_string(),
            cooldown.reason.as_str(),
            cooldown.retry_after_secs,
        );
    }

    let tracked = match state
        .store
        .set_tracked_manual_check_at(platform, &external_id, now)
    {
        Ok(Some(t)) => t,
        Ok(None) => {
            return api_error(
                StatusCode::NOT_FOUND,
                format!("tracked job {platform}:{external_id} not found"),
            );
        }
        Err(err) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };

    // Note: Check now intentionally bypasses the sleeping schedule window, while still obeying
    // backoff, 60-second cooldown, and `MoliPriority::CheckNow` on the priority gate.
    match state
        .poll_tracked_job(&tracked, MoliPriority::CheckNow)
        .await
    {
        Ok(result) => (StatusCode::OK, Json(result.response)).into_response(),
        Err(err) => api_error(StatusCode::BAD_GATEWAY, err),
    }
}

async fn get_health(State(state): State<Arc<AppState>>) -> Response {
    match state.store.health_snapshot(state.clock.now_utc()) {
        Ok(snapshot) => (StatusCode::OK, Json(snapshot)).into_response(),
        Err(e) => api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

async fn post_acknowledge_gap(
    State(state): State<Arc<AppState>>,
    Path(platform_raw): Path<String>,
) -> Response {
    let platform = match parse_platform(&platform_raw) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    match state.store.acknowledge_coverage_gap(platform) {
        Ok(health) => {
            let _ = state.events_tx.send(ServerEvent::Health {
                health: Box::new(health.clone()),
                warning: None,
            });
            (StatusCode::OK, Json(health)).into_response()
        }
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn put_schedule(
    State(state): State<Arc<AppState>>,
    Json(body): Json<ScheduleUpdateRequest>,
) -> Response {
    if let Err(err) = validate_hhmm_pair(&body.window_start_eet, &body.window_end_eet) {
        return api_error(StatusCode::BAD_REQUEST, err.to_string());
    }
    match state
        .store
        .update_schedule(body.window_start_eet.trim(), body.window_end_eet.trim())
    {
        Ok(cfg) => {
            state.broadcast_config(&cfg);
            (StatusCode::OK, Json(cfg)).into_response()
        }
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn put_retention(
    State(state): State<Arc<AppState>>,
    Json(body): Json<RetentionUpdateRequest>,
) -> Response {
    let days = match validate_tracked_event_retention_days(body.tracked_event_retention_days) {
        Ok(d) => d,
        Err(err) => return api_error(StatusCode::BAD_REQUEST, err),
    };
    match state.store.update_retention_days(days) {
        Ok(cfg) => {
            state.broadcast_config(&cfg);
            (StatusCode::OK, Json(cfg)).into_response()
        }
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn put_tuning(
    State(state): State<Arc<AppState>>,
    Json(body): Json<ServerTuning>,
) -> Response {
    let clamped = body.clamped();
    match state.store.update_tuning(&clamped) {
        Ok(cfg) => {
            state.broadcast_config(&cfg);
            (StatusCode::OK, Json(cfg)).into_response()
        }
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn post_pause(State(state): State<Arc<AppState>>) -> Response {
    match state.store.set_global_paused(true) {
        Ok(cfg) => {
            state.broadcast_config(&cfg);
            (StatusCode::OK, Json(cfg)).into_response()
        }
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn post_resume(State(state): State<Arc<AppState>>) -> Response {
    match state.store.set_global_paused(false) {
        Ok(cfg) => {
            state.grant_outage_grace_all();
            state.broadcast_config(&cfg);
            (StatusCode::OK, Json(cfg)).into_response()
        }
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn put_platform_toggle(
    State(state): State<Arc<AppState>>,
    Path(platform_raw): Path<String>,
    Json(body): Json<PlatformToggleRequest>,
) -> Response {
    let platform = match parse_platform(&platform_raw) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    match state.store.set_platform_enabled(platform, body.enabled) {
        Ok(cfg) => {
            if body.enabled {
                state.grant_outage_grace(platform);
            }
            state.broadcast_config(&cfg);
            (StatusCode::OK, Json(cfg)).into_response()
        }
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn put_platform_listing_source(
    State(state): State<Arc<AppState>>,
    Path(platform_raw): Path<String>,
    Json(body): Json<ListingSourceUpdateRequest>,
) -> Response {
    let platform = match parse_platform(&platform_raw) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    if !platform.supports_rss() && body.listing_source_mode != ListingSourceMode::HtmlOnly {
        return api_error(
            StatusCode::BAD_REQUEST,
            format!(
                "{} does not support RSS listing discovery",
                platform.display_name()
            ),
        );
    }
    match state
        .store
        .set_platform_listing_source(platform, body.listing_source_mode)
    {
        Ok(cfg) => {
            state.broadcast_config(&cfg);
            (StatusCode::OK, Json(cfg)).into_response()
        }
        Err(StorageError::Validation(msg)) => api_error(StatusCode::BAD_REQUEST, msg),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn post_refresh_job_detail(
    State(state): State<Arc<AppState>>,
    Path((platform_raw, external_id)): Path<(String, String)>,
) -> Response {
    let platform = match parse_platform(&platform_raw) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let existing = match state.store.get_job_by_composite_key(platform, &external_id) {
        Ok(Some(job)) => job,
        Ok(None) => {
            return api_error(
                StatusCode::NOT_FOUND,
                format!("job {platform}:{external_id} not found"),
            );
        }
        Err(err) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };

    let (config, mut health) = match state.store.poll_context(platform) {
        Ok(ctx) => ctx,
        Err(err) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    if !config.is_platform_enabled(platform) {
        return platform_disabled_response(platform);
    }
    let now = state.clock.now_utc();
    if let Err(cooldown) =
        check_detail_refresh_cooldown(&health, existing.detail_last_attempt_at, now)
    {
        return throttled_response(
            cooldown.to_string(),
            cooldown.reason.as_str(),
            cooldown.retry_after_secs,
        );
    }

    let in_quiet_hours =
        !is_within_cairo_window(now, &config.window_start_eet, &config.window_end_eet);
    let moli_busy = state
        .browser_fallback
        .as_ref()
        .is_some_and(BrowserFallback::is_busy)
        || state.moli_gate.is_busy();
    if let Some(reason) = check_detail_refresh_deferral(in_quiet_hours, moli_busy) {
        let meta = DetailFetchMeta::deferred_at(now, reason);
        return match state
            .store
            .update_job_detail(platform, &external_id, None, &meta)
        {
            Ok(Some(updated)) => {
                let _ = state.events_tx.send(ServerEvent::Job {
                    job: Box::new(updated.clone()),
                });
                (StatusCode::ACCEPTED, Json(updated)).into_response()
            }
            Ok(None) => api_error(
                StatusCode::NOT_FOUND,
                format!("job {platform}:{external_id} not found"),
            ),
            Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
        };
    }

    let engine = ScraperEngine::new(Arc::clone(&state.transport), Arc::clone(&state.clock));
    let outcome = engine
        .fetch_job_detail_with_priority(platform, &existing.job.url, MoliPriority::CheckNow)
        .await;

    match outcome {
        DetailRefreshOutcome::Success { detail, fetched_at } => {
            let meta = DetailFetchMeta::ready_at(fetched_at);
            match state.store.update_job_detail(
                platform,
                &external_id,
                Some(detail.as_ref()),
                &meta,
            ) {
                Ok(Some(updated)) => {
                    let _ = state.events_tx.send(ServerEvent::Job {
                        job: Box::new(updated.clone()),
                    });
                    (StatusCode::OK, Json(updated)).into_response()
                }
                Ok(None) => api_error(
                    StatusCode::NOT_FOUND,
                    format!("job {platform}:{external_id} not found"),
                ),
                Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
            }
        }
        DetailRefreshOutcome::Inaccessible { http_status, error } => {
            let attempt_at = state.clock.now_utc();
            let meta = DetailFetchMeta::failed_at(attempt_at, error.clone());
            if let Ok(Some(updated)) =
                state
                    .store
                    .update_job_detail(platform, &external_id, None, &meta)
            {
                let _ = state.events_tx.send(ServerEvent::Job {
                    job: Box::new(updated),
                });
            }
            api_error(
                StatusCode::from_u16(http_status).unwrap_or(StatusCode::FORBIDDEN),
                error,
            )
        }
        DetailRefreshOutcome::Blocked {
            http_status,
            retry_after_secs,
            error,
        } => {
            let attempt_at = state.clock.now_utc();
            let (backoff, warning) = apply_detail_block_to_health(
                &mut health,
                http_status,
                retry_after_secs,
                attempt_at,
                false,
            );
            let _ = state.store.save_platform_health(&health);
            let _ = state.events_tx.send(ServerEvent::Health {
                health: Box::new(health.clone()),
                warning,
            });
            let meta = DetailFetchMeta::failed_at(attempt_at, error.clone());
            if let Ok(Some(updated)) =
                state
                    .store
                    .update_job_detail(platform, &external_id, None, &meta)
            {
                let _ = state.events_tx.send(ServerEvent::Job {
                    job: Box::new(updated),
                });
            }
            throttled_response(error, "platform_backoff", backoff.as_secs().max(1))
        }
        DetailRefreshOutcome::TransientError { error } => {
            let attempt_at = state.clock.now_utc();
            let meta = DetailFetchMeta::failed_at(attempt_at, error.clone());
            if let Ok(Some(updated)) =
                state
                    .store
                    .update_job_detail(platform, &external_id, None, &meta)
            {
                let _ = state.events_tx.send(ServerEvent::Job {
                    job: Box::new(updated),
                });
            }
            api_error(StatusCode::BAD_GATEWAY, error)
        }
    }
}

/// Drop guard closing the open snapshot `File` handle and deleting the temporary backup file
/// strictly before releasing the single-flight lock (#28).
///
/// Storing `file` inside the guard guarantees the OS handle is closed before `remove_file` on
/// every normal exit, error, request cancellation, or stack unwind (preventing Windows sharing
/// violations).
struct TempBackupGuard {
    file: Option<std::fs::File>,
    path: PathBuf,
    _permit: Option<OwnedMutexGuard<()>>,
}

impl Drop for TempBackupGuard {
    fn drop(&mut self) {
        drop(self.file.take());
        if let Err(err) = std::fs::remove_file(&self.path)
            && err.kind() != std::io::ErrorKind::NotFound
        {
            warn!(path = %self.path.display(), error = %err, "failed to remove temp backup file");
        }
        // Drop the single-flight permit strictly after deleting the temp snapshot.
        self._permit.take();
    }
}

async fn post_backup_export(State(state): State<Arc<AppState>>) -> Response {
    let Ok(permit) = Arc::clone(&state.backup_lock).try_lock_owned() else {
        return api_error(
            StatusCode::CONFLICT,
            "a server backup export is already in progress".to_string(),
        );
    };

    let data_dir = match state.store.db_path().parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let temp_name = format!(
        "{BACKUP_TEMP_PREFIX}{:032x}{BACKUP_TEMP_SUFFIX}",
        rand::random::<u128>()
    );
    let temp_path = data_dir.join(temp_name);
    let mut guard = TempBackupGuard {
        file: None,
        path: temp_path,
        _permit: Some(permit),
    };

    let store = state.store.clone();
    let backup_res = tokio::task::spawn_blocking(move || {
        let info = store.backup_to(&guard.path)?;
        guard.file = Some(std::fs::File::open(&guard.path)?);
        Ok::<_, StorageError>((info, guard))
    })
    .await;
    let (backup, mut guard) = match backup_res {
        Ok(Ok(pair)) => pair,
        Ok(Err(err @ StorageError::InsufficientDiskSpace { .. })) => {
            return api_error(StatusCode::INSUFFICIENT_STORAGE, err.to_string());
        }
        Ok(Err(err)) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
        Err(err) => {
            return api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("backup task failed: {err}"),
            );
        }
    };
    let size_bytes = backup.size_bytes;

    // Stream chunks from a single blocking reader task (instead of one `spawn_blocking` per 64 KiB)
    // and drop `guard` (closing its `File` before `remove_file`) before closing `tx` so temp
    // cleanup completes before EOF reaches the client.
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Result<Vec<u8>, std::io::Error>>(4);
    tokio::task::spawn_blocking(move || {
        loop {
            let mut buf = vec![0u8; BACKUP_STREAM_CHUNK_BYTES];
            let Some(file) = guard.file.as_mut() else {
                break;
            };
            match file.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    buf.truncate(n);
                    if tx.blocking_send(Ok(buf)).is_err() {
                        break;
                    }
                }
                Err(err) => {
                    let _ = tx.blocking_send(Err(err));
                    break;
                }
            }
        }
        drop(guard);
        drop(tx);
    });

    let body_stream = stream! {
        while let Some(item) = rx.recv().await {
            yield item;
        }
    };

    let mut resp = Response::new(Body::from_stream(body_stream));
    *resp.status_mut() = StatusCode::OK;
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    resp.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static("attachment; filename=\"radar-server-backup.db\""),
    );
    if let Ok(len) = HeaderValue::from_str(&size_bytes.to_string()) {
        resp.headers_mut().insert(header::CONTENT_LENGTH, len);
    }
    resp
}

fn throttled_response(message: String, reason: &str, retry_after_secs: u64) -> Response {
    let mut resp = (
        StatusCode::TOO_MANY_REQUESTS,
        Json(serde_json::json!({
            "error": message,
            "reason": reason,
            "retry_after_secs": retry_after_secs,
        })),
    )
        .into_response();
    if let Ok(val) = HeaderValue::from_str(&retry_after_secs.to_string()) {
        resp.headers_mut().insert(header::RETRY_AFTER, val);
    }
    resp
}

fn parse_platform(raw: &str) -> Result<Platform, Response> {
    Platform::from_str(raw)
        .map_err(|_| api_error(StatusCode::BAD_REQUEST, format!("unknown platform: {raw}")))
}

fn platform_disabled_response(platform: Platform) -> Response {
    (
        StatusCode::CONFLICT,
        Json(serde_json::json!({
            "error": format!("{} is disabled on the server", platform.display_name()),
            "reason": "platform_disabled",
        })),
    )
        .into_response()
}

fn api_error(status: StatusCode, message: String) -> Response {
    (status, Json(serde_json::json!({ "error": message }))).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tailscale_cli_candidates_include_os_fallback_paths() {
        let mac = tailscale_cli_candidates_for("macos", None, None, None);
        assert_eq!(mac[0], PathBuf::from("tailscale"));
        assert!(
            mac.contains(&PathBuf::from(
                "/Applications/Tailscale.app/Contents/MacOS/Tailscale"
            )),
            "expected macOS app bundle CLI fallback: {mac:?}"
        );

        let win = tailscale_cli_candidates_for(
            "windows",
            Some(r"C:\Program Files"),
            Some(r"C:\Program Files (x86)"),
            Some(r"C:\Users\dev\AppData\Local"),
        );
        assert_eq!(win[0], PathBuf::from("tailscale"));
        assert!(
            win.iter()
                .any(|p| p.to_string_lossy().ends_with("tailscale.exe")),
            "expected Windows tailscale.exe fallback paths: {win:?}"
        );
        assert_eq!(win.len(), 4);

        let linux = tailscale_cli_candidates_for("linux", None, None, None);
        assert_eq!(linux[0], PathBuf::from("tailscale"));
        assert!(linux.contains(&PathBuf::from("/usr/bin/tailscale")));
    }

    #[tokio::test]
    async fn temp_backup_guard_closes_file_before_removing_on_drop_and_unwind() {
        let dir = tempfile::tempdir().unwrap();
        let lock = Arc::new(tokio::sync::Mutex::new(()));

        // 1. Normal drop while holding an open file removes the file and releases the permit.
        let p1 = dir.path().join("radar-backup-normal.db.tmp");
        std::fs::write(&p1, b"snapshot-1").unwrap();
        let f1 = std::fs::File::open(&p1).unwrap();
        let permit1 = Arc::clone(&lock).try_lock_owned().unwrap();
        let guard1 = TempBackupGuard {
            file: Some(f1),
            path: p1.clone(),
            _permit: Some(permit1),
        };
        assert!(Arc::clone(&lock).try_lock_owned().is_err());
        drop(guard1);
        assert!(!p1.exists());
        assert!(Arc::clone(&lock).try_lock_owned().is_ok());

        // 2. Stack unwind while holding an open file closes the handle, deletes file, releases lock.
        let p2 = dir.path().join("radar-backup-unwind.db.tmp");
        std::fs::write(&p2, b"snapshot-2").unwrap();
        let f2 = std::fs::File::open(&p2).unwrap();
        let permit2 = Arc::clone(&lock).try_lock_owned().unwrap();
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _guard2 = TempBackupGuard {
                file: Some(f2),
                path: p2.clone(),
                _permit: Some(permit2),
            };
            panic!("simulated stream panic while holding TempBackupGuard");
        }));
        assert!(res.is_err());
        assert!(!dir.path().join("radar-backup-unwind.db.tmp").exists());
        assert!(Arc::clone(&lock).try_lock_owned().is_ok());
    }
}

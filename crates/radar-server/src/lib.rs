use async_stream::stream;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use futures_util::Stream;
use radar_core::{
    BrowserFallback, Clock, CoverageCheckConfig, DetailFetchMeta, DetailRefreshOutcome,
    HttpTransport, JobsPage, Platform, PlatformToggleRequest, ScheduleUpdateRequest, ScraperEngine,
    ServerConfig, ServerEvent, apply_detail_block_to_health, check_detail_refresh_cooldown,
    check_detail_refresh_deferral, is_within_cairo_window, next_jittered_poll_interval,
    validate_hhmm_pair,
};
use radar_storage::ServerStore;
use serde::Deserialize;
use std::collections::HashSet;
use std::convert::Infallible;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::process::Command;
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use thiserror::Error;
use tokio::sync::{Semaphore, broadcast, watch};
use tracing::{info, warn};

const DEFAULT_JOBS_LIMIT: usize = 200;
const MAX_JOBS_LIMIT: usize = 500;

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

/// Queries `tailscale ip -4` (falling back to `-6`) and validates the returned address.
pub fn detect_tailscale_ip() -> Result<IpAddr, BindError> {
    for flag in ["-4", "-6"] {
        if let Ok(output) = Command::new("tailscale").args(["ip", flag]).output()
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
    Err(BindError::DetectionFailed)
}

/// Shared state for the Axum server and background scraper tasks.
pub struct AppState {
    pub store: ServerStore,
    pub events_tx: broadcast::Sender<ServerEvent>,
    pub transport: Arc<dyn HttpTransport>,
    pub clock: Arc<dyn Clock>,
    pub detail_gate: Arc<Semaphore>,
    browser_fallback: Option<BrowserFallback>,
    /// Platforms that should skip outage-gap detection on their next successful poll
    /// (set after global resume or re-enabling a platform).
    outage_grace: Mutex<HashSet<Platform>>,
}

impl AppState {
    pub fn new(
        store: ServerStore,
        transport: Arc<dyn HttpTransport>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        let (events_tx, _) = broadcast::channel(512);
        Self {
            store,
            events_tx,
            transport,
            clock,
            detail_gate: Arc::new(Semaphore::new(1)),
            browser_fallback: None,
            outage_grace: Mutex::new(HashSet::new()),
        }
    }

    pub fn grant_outage_grace(&self, platform: Platform) {
        self.outage_grace
            .lock()
            .expect("outage_grace mutex")
            .insert(platform);
    }

    pub fn grant_outage_grace_all(&self) {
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
        let config = self.store.get_config().map_err(|e| e.to_string())?;
        let health = self
            .store
            .get_platform_health(platform)
            .map_err(|e| e.to_string())?;
        let engine = ScraperEngine::new(Arc::clone(&self.transport), Arc::clone(&self.clock));

        // Capture latest seq_id before poll so we can fetch assigned seq_ids for newly inserted rows.
        let before_seq = self.store.latest_seq_id().map_err(|e| e.to_string())?;
        let skip_outage = self.take_outage_grace(platform);
        let coverage_cfg = CoverageCheckConfig {
            configured_poll_interval: Duration::from_secs(45),
            check_outage_gap: !skip_outage,
        };

        let result = engine
            .poll_platform_with_coverage(
                platform,
                health,
                &self.store,
                config.is_platform_enabled(platform),
                config.global_paused,
                &config.window_start_eet,
                &config.window_end_eet,
                coverage_cfg,
            )
            .await;

        // If the poll was skipped (still paused/outside window/disabled/backoff), restore grace so
        // the first actual poll after resuming still suppresses false outage warnings.
        if skip_outage && result.skipped_reason.is_some() {
            self.grant_outage_grace(platform);
        }

        if !result.inserted_jobs.is_empty()
            && let Ok(newly_persisted) = self
                .store
                .jobs_since(before_seq, (result.inserted_jobs.len() * 4).clamp(16, 500))
        {
            for sj in newly_persisted {
                if sj.job.platform == platform {
                    let _ = self.events_tx.send(ServerEvent::Job { job: Box::new(sj) });
                }
            }
        }

        if result.skipped_reason.is_none() || result.warning.is_some() {
            let _ = self.events_tx.send(ServerEvent::Health {
                health: Box::new(result.health),
                warning: result.warning,
            });
        }

        Ok(())
    }

    pub fn broadcast_config(&self, config: &ServerConfig) {
        let _ = self.events_tx.send(ServerEvent::Config {
            config: config.clone(),
        });
    }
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
        .route("/events", get(sse_events))
        .route("/health", get(get_health))
        .route(
            "/health/{platform}/acknowledge-gap",
            post(post_acknowledge_gap),
        )
        .route("/config/schedule", put(put_schedule))
        .route("/control/pause", post(post_pause))
        .route("/control/resume", post(post_resume))
        .route("/control/platforms/{platform}", put(put_platform_toggle))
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
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let mut rx = state.events_tx.subscribe();
    let s = stream! {
        loop {
            match rx.recv().await {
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
                    };
                    yield Ok(sse_ev);
                }
                Err(broadcast::error::RecvError::Lagged(skipped)) => {
                    warn!(skipped, "SSE subscriber lagged; client should catch up via /jobs?since_seq");
                    continue;
                }
                Err(broadcast::error::RecvError::Closed) => {
                    break;
                }
            }
        }
    };
    Sse::new(s).keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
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
    let Ok(platform) = Platform::from_str(&platform_raw) else {
        return api_error(
            StatusCode::BAD_REQUEST,
            format!("unknown platform: {platform_raw}"),
        );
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
    let Ok(platform) = Platform::from_str(&platform_raw) else {
        return api_error(
            StatusCode::BAD_REQUEST,
            format!("unknown platform: {platform_raw}"),
        );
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

async fn post_refresh_job_detail(
    State(state): State<Arc<AppState>>,
    Path((platform_raw, external_id)): Path<(String, String)>,
) -> Response {
    let Ok(platform) = Platform::from_str(&platform_raw) else {
        return api_error(
            StatusCode::BAD_REQUEST,
            format!("unknown platform: {platform_raw}"),
        );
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

    let config = match state.store.get_config() {
        Ok(cfg) => cfg,
        Err(err) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    if !config.is_platform_enabled(platform) {
        return (
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "error": format!("{} is disabled on the server", platform.display_name()),
                "reason": "platform_disabled",
            })),
        )
            .into_response();
    }
    if !platform.supports_detail_refresh() {
        return api_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!(
                "detail refresh is unsupported for {}",
                platform.display_name()
            ),
        );
    }

    let mut health = match state.store.get_platform_health(platform) {
        Ok(h) => h,
        Err(err) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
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
        .is_some_and(BrowserFallback::is_busy);
    let permit = state.detail_gate.try_acquire();
    let under_load = moli_busy || permit.is_err();
    if let Some(reason) = check_detail_refresh_deferral(in_quiet_hours, under_load) {
        drop(permit);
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
    let outcome = engine.fetch_job_detail(platform, &existing.job.url).await;
    drop(permit);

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

fn api_error(status: StatusCode, message: String) -> Response {
    (status, Json(serde_json::json!({ "error": message }))).into_response()
}

use crate::model::{
    DetailFetchMeta, HealthStatus, HealthWarning, JobDetailData, Platform, PlatformHealth,
    ScrapedJob, WarningKind, has_usable_detail,
};
use crate::platforms::{PlatformParser, is_anti_bot_block, parser_for};
use crate::schedule::{compute_backoff, is_within_cairo_window};
use crate::seams::{Clock, HttpRequest, HttpTransport};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use std::sync::Arc;
use std::time::Duration;
use tracing::{debug, warn};

/// Storage callback interface satisfied by `ServerStore` and `DesktopStore` (local fallback).
/// Kept minimal so the exact same scraper engine powers both server and local desktop fallback.
pub trait ScraperStore: Send + Sync {
    fn has_job(&self, platform: Platform, external_id: &str) -> bool;
    fn insert_job(&self, job: &ScrapedJob) -> Result<bool, String>;
    fn insert_job_with_detail(
        &self,
        job: &ScrapedJob,
        _detail: &DetailFetchMeta,
    ) -> Result<bool, String> {
        self.insert_job(job)
    }
    fn save_health(&self, health: &PlatformHealth) -> Result<(), String>;
}

/// Outcome of a one-shot manual Stage 2 detail fetch (#29).
#[derive(Debug, Clone)]
pub enum DetailRefreshOutcome {
    Success {
        detail: Box<JobDetailData>,
        fetched_at: DateTime<Utc>,
    },
    Blocked {
        http_status: u16,
        retry_after_secs: Option<u64>,
        error: String,
    },
    TransientError {
        error: String,
    },
}

/// Updates `health` after an anti-bot/rate-limit block (HTTP 403/429/202), returning the computed
/// backoff duration and any 3-strike warning. Shared by polling and manual detail refresh (#29).
pub fn apply_detail_block_to_health(
    health: &mut PlatformHealth,
    http_status: u16,
    retry_after_secs: Option<u64>,
    now: DateTime<Utc>,
    from_local_fallback: bool,
) -> (Duration, Option<HealthWarning>) {
    health.last_http_status = Some(http_status);
    health.consecutive_http_failures = health.consecutive_http_failures.saturating_add(1);
    let backoff = compute_backoff(health.consecutive_http_failures, retry_after_secs);
    let backoff_chrono =
        ChronoDuration::from_std(backoff).unwrap_or_else(|_| ChronoDuration::seconds(60));
    health.backoff_until = Some(now + backoff_chrono);
    health.status = if health.consecutive_http_failures >= 3 {
        HealthStatus::Warning
    } else {
        HealthStatus::Backoff
    };
    health.last_error = Some(format!(
        "HTTP {} anti-bot/rate-limit block (backoff {}s)",
        http_status,
        backoff.as_secs()
    ));

    let warning = (health.consecutive_http_failures >= 3).then(|| HealthWarning {
        platform: health.platform,
        kind: WarningKind::ConsecutiveHttpBlocks,
        consecutive_count: health.consecutive_http_failures,
        last_http_status: Some(http_status),
        message: format!(
            "{} returned {} consecutive HTTP blocks (last status {}). Switch to local fallback if datacenter IP is blocked.",
            health.platform.display_name(),
            health.consecutive_http_failures,
            http_status
        ),
        occurred_at: now,
        from_local_fallback,
    });
    if let Some(w) = &warning {
        warn!(
            platform = %health.platform,
            status = http_status,
            count = w.consecutive_count,
            "{}",
            w.message
        );
    }
    (backoff, warning)
}

/// Outcome of executing a single poll cycle for one platform.
#[derive(Debug, Clone)]
pub struct PollCycleResult {
    pub platform: Platform,
    pub skipped_reason: Option<&'static str>,
    pub inserted_jobs: Vec<ScrapedJob>,
    pub inserted_details: Vec<DetailFetchMeta>,
    pub health: PlatformHealth,
    pub warning: Option<HealthWarning>,
}

/// Shared two-stage HTTP-only scraper engine using injected `HttpTransport` and `Clock` seams.
/// Raw HTML is discarded immediately at the end of `parse_listing` / `parse_detail`.
pub struct ScraperEngine {
    transport: Arc<dyn HttpTransport>,
    clock: Arc<dyn Clock>,
    from_local_fallback: bool,
}

impl ScraperEngine {
    pub fn new(transport: Arc<dyn HttpTransport>, clock: Arc<dyn Clock>) -> Self {
        Self {
            transport,
            clock,
            from_local_fallback: false,
        }
    }

    pub fn for_local_fallback(transport: Arc<dyn HttpTransport>, clock: Arc<dyn Clock>) -> Self {
        Self {
            transport,
            clock,
            from_local_fallback: true,
        }
    }

    /// Runs a single Stage 2 detail fetch for an existing job using the configured
    /// `HttpTransport`, `Clock`, and platform parser (#29). Raw HTML is discarded immediately.
    pub async fn fetch_job_detail(&self, platform: Platform, url: &str) -> DetailRefreshOutcome {
        let now = self.clock.now_utc();
        let resp = match self.transport.get(HttpRequest::get(url)).await {
            Ok(r) => r,
            Err(err) => {
                return DetailRefreshOutcome::TransientError {
                    error: err.to_string(),
                };
            }
        };

        if is_anti_bot_block(&resp) {
            let retry_after_secs = resp.retry_after_secs(now);
            let status = resp.status;
            drop(resp);
            return DetailRefreshOutcome::Blocked {
                http_status: status,
                retry_after_secs,
                error: format!("HTTP {status} anti-bot/rate-limit block"),
            };
        }

        if !(200..300).contains(&resp.status) {
            let status = resp.status;
            drop(resp);
            return DetailRefreshOutcome::TransientError {
                error: format!("unexpected HTTP status {status}"),
            };
        }

        let parser = parser_for(platform);
        let detail = parser.parse_detail(&resp.body);
        drop(resp);

        if !has_usable_detail(&detail) {
            return DetailRefreshOutcome::TransientError {
                error: "parsed empty detail page".to_string(),
            };
        }

        DetailRefreshOutcome::Success {
            detail: Box::new(detail),
            fetched_at: self.clock.now_utc(),
        }
    }

    /// Runs a single poll cycle for `platform`, respecting pause, enabled flag, active Cairo time window,
    /// backoff timestamp, conditional `ETag`/`If-Modified-Since`, and two-stage detail fetching.
    #[allow(clippy::too_many_arguments)]
    pub async fn poll_platform(
        &self,
        platform: Platform,
        mut health: PlatformHealth,
        store: &dyn ScraperStore,
        enabled: bool,
        global_paused: bool,
        window_start_eet: &str,
        window_end_eet: &str,
    ) -> PollCycleResult {
        let parser = parser_for(platform);
        self.poll_with_parser(
            parser.as_ref(),
            &mut health,
            store,
            enabled,
            global_paused,
            window_start_eet,
            window_end_eet,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn poll_with_parser(
        &self,
        parser: &dyn PlatformParser,
        health: &mut PlatformHealth,
        store: &dyn ScraperStore,
        enabled: bool,
        global_paused: bool,
        window_start_eet: &str,
        window_end_eet: &str,
    ) -> PollCycleResult {
        let platform = parser.platform();
        let now = self.clock.now_utc();

        if !enabled {
            health.status = HealthStatus::Disabled;
            let _ = store.save_health(health);
            return PollCycleResult {
                platform,
                skipped_reason: Some("disabled"),
                inserted_jobs: Vec::new(),
                inserted_details: Vec::new(),
                health: health.clone(),
                warning: None,
            };
        }

        if global_paused {
            let _ = store.save_health(health);
            return PollCycleResult {
                platform,
                skipped_reason: Some("global_paused"),
                inserted_jobs: Vec::new(),
                inserted_details: Vec::new(),
                health: health.clone(),
                warning: None,
            };
        }

        if !is_within_cairo_window(now, window_start_eet, window_end_eet) {
            health.status = HealthStatus::Idle;
            let _ = store.save_health(health);
            return PollCycleResult {
                platform,
                skipped_reason: Some("outside_window"),
                inserted_jobs: Vec::new(),
                inserted_details: Vec::new(),
                health: health.clone(),
                warning: None,
            };
        }

        if let Some(backoff_until) = health.backoff_until
            && now < backoff_until
        {
            health.status = HealthStatus::Backoff;
            let _ = store.save_health(health);
            return PollCycleResult {
                platform,
                skipped_reason: Some("backoff"),
                inserted_jobs: Vec::new(),
                inserted_details: Vec::new(),
                health: health.clone(),
                warning: None,
            };
        }

        health.last_check_at = Some(now);
        let req = HttpRequest::get(parser.listing_url())
            .with_etag(health.last_etag.clone())
            .with_last_modified(health.last_modified.clone());

        let resp = match self.transport.get(req).await {
            Ok(r) => r,
            Err(err) => {
                health.last_http_status = None;
                health.last_error = Some(err.to_string());
                health.status = HealthStatus::Warning;
                let _ = store.save_health(health);
                return PollCycleResult {
                    platform,
                    skipped_reason: None,
                    inserted_jobs: Vec::new(),
                    inserted_details: Vec::new(),
                    health: health.clone(),
                    warning: None,
                };
            }
        };

        health.last_http_status = Some(resp.status);

        if resp.status == 304 {
            health.last_success_at = Some(now);
            health.consecutive_http_failures = 0;
            health.backoff_until = None;
            health.last_error = None;
            health.status = HealthStatus::Healthy;
            if let Some(etag) = resp.etag() {
                health.last_etag = Some(etag);
            }
            if let Some(lm) = resp.last_modified() {
                health.last_modified = Some(lm);
            }
            let _ = store.save_health(health);
            return PollCycleResult {
                platform,
                skipped_reason: None,
                inserted_jobs: Vec::new(),
                inserted_details: Vec::new(),
                health: health.clone(),
                warning: None,
            };
        }

        if is_anti_bot_block(&resp) {
            let retry_after = resp.retry_after_secs(now);
            let status = resp.status;
            let (_, warning) = apply_detail_block_to_health(
                health,
                status,
                retry_after,
                now,
                self.from_local_fallback,
            );
            let _ = store.save_health(health);
            // Raw response body is dropped here.
            return PollCycleResult {
                platform,
                skipped_reason: None,
                inserted_jobs: Vec::new(),
                inserted_details: Vec::new(),
                health: health.clone(),
                warning,
            };
        }

        if !(200..300).contains(&resp.status) {
            health.last_error = Some(format!("unexpected HTTP status {}", resp.status));
            health.status = HealthStatus::Warning;
            let _ = store.save_health(health);
            return PollCycleResult {
                platform,
                skipped_reason: None,
                inserted_jobs: Vec::new(),
                inserted_details: Vec::new(),
                health: health.clone(),
                warning: None,
            };
        }

        if let Some(etag) = resp.etag() {
            health.last_etag = Some(etag);
        }
        if let Some(lm) = resp.last_modified() {
            health.last_modified = Some(lm);
        }

        // Parse Stage 1 synchronously; raw HTML is dropped immediately afterward.
        let stubs = parser.parse_listing(&resp.body);
        drop(resp);

        health.consecutive_http_failures = 0;
        health.backoff_until = None;

        if stubs.is_empty() {
            health.consecutive_zero_parses = health.consecutive_zero_parses.saturating_add(1);
            health.last_error = Some("parsed 0 listings from HTTP 200 response".to_string());
            health.status = if health.consecutive_zero_parses >= 3 {
                HealthStatus::Warning
            } else {
                HealthStatus::Healthy
            };
            let warning = (health.consecutive_zero_parses >= 3).then(|| HealthWarning {
                platform,
                kind: WarningKind::ConsecutiveZeroParses,
                consecutive_count: health.consecutive_zero_parses,
                last_http_status: health.last_http_status,
                message: format!(
                    "{} parsed 0 listings for {} consecutive checks. Markup may have changed or returned a soft challenge.",
                    platform.display_name(),
                    health.consecutive_zero_parses
                ),
                occurred_at: now,
                from_local_fallback: self.from_local_fallback,
            });
            if let Some(w) = &warning {
                warn!(platform = %platform, count = w.consecutive_count, "{}", w.message);
            }
            let _ = store.save_health(health);
            return PollCycleResult {
                platform,
                skipped_reason: None,
                inserted_jobs: Vec::new(),
                inserted_details: Vec::new(),
                health: health.clone(),
                warning,
            };
        }

        health.consecutive_zero_parses = 0;
        health.last_success_at = Some(now);
        health.last_error = None;
        health.status = HealthStatus::Healthy;

        // Stage 2: Fetch detail page ONLY for unseen `(platform, external_id)` pairs.
        let mut inserted_jobs = Vec::new();
        let mut inserted_details = Vec::new();
        for stub in stubs {
            if store.has_job(platform, &stub.external_id) {
                continue;
            }

            let attempt_at = self.clock.now_utc();
            let (detail, detail_meta) = match self.transport.get(HttpRequest::get(&stub.url)).await
            {
                Ok(detail_resp)
                    if (200..300).contains(&detail_resp.status)
                        && !is_anti_bot_block(&detail_resp) =>
                {
                    let parsed = parser.parse_detail(&detail_resp.body);
                    drop(detail_resp); // Raw detail HTML discarded immediately.
                    if has_usable_detail(&parsed) {
                        (Some(parsed), DetailFetchMeta::ready_at(attempt_at))
                    } else {
                        (
                            Some(parsed),
                            DetailFetchMeta::failed_at(attempt_at, "parsed empty detail page"),
                        )
                    }
                }
                Ok(detail_resp) => {
                    let status = detail_resp.status;
                    debug!(
                        platform = %platform,
                        external_id = %stub.external_id,
                        status,
                        "detail fetch skipped due to non-2xx or challenge response"
                    );
                    (
                        None,
                        DetailFetchMeta::failed_at(
                            attempt_at,
                            format!("HTTP {status} during initial detail fetch"),
                        ),
                    )
                }
                Err(err) => {
                    debug!(
                        platform = %platform,
                        external_id = %stub.external_id,
                        error = %err,
                        "detail fetch failed; keeping listing stub metadata"
                    );
                    (
                        None,
                        DetailFetchMeta::failed_at(attempt_at, err.to_string()),
                    )
                }
            };

            let scraped_at = self.clock.now_utc();
            let job = ScrapedJob::merge(stub, detail, scraped_at);
            match store.insert_job_with_detail(&job, &detail_meta) {
                Ok(true) => {
                    health.total_inserted = health.total_inserted.saturating_add(1);
                    inserted_jobs.push(job);
                    inserted_details.push(detail_meta);
                }
                Ok(false) => {}
                Err(err) => {
                    warn!(platform = %platform, error = %err, "failed to persist scraped job");
                }
            }
        }

        let _ = store.save_health(health);
        PollCycleResult {
            platform,
            skipped_reason: None,
            inserted_jobs,
            inserted_details,
            health: health.clone(),
            warning: None,
        }
    }
}

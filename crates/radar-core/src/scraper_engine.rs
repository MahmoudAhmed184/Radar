use crate::browser_fallback::MoliPriority;
use crate::model::{
    CoverageGapKind, CoverageWarning, DetailFetchMeta, HealthStatus, HealthWarning, JobDetailData,
    ListingSourceMode, Platform, PlatformHealth, ScrapedJob, WarningKind, has_usable_detail,
};
use crate::platforms::{PlatformParser, is_anti_bot_block, is_private_or_removed_403, parser_for};
use crate::schedule::{compute_backoff, is_within_cairo_window};
use crate::seams::{Clock, HttpRequest, HttpTransport};
use crate::tracking::{TrackingFetchOutcome, is_soft_404_or_login_redirect};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;
use tracing::{debug, info, warn};

/// Minimum outage gap threshold in seconds (5 minutes) per issue #27.
pub const DEFAULT_COVERAGE_GAP_MIN_SECS: u64 = 300;
/// Minimum non-pinned listing count required in both consecutive polls before firing `ZeroOverlap`.
pub const MIN_ZERO_OVERLAP_LISTINGS: usize = 10;
/// Default maximum listing pages inspected during bounded paginated catch-up (#80).
pub const DEFAULT_CATCHUP_MAX_PAGES: usize = 3;
/// Default polite delay inserted between consecutive paginated catch-up page requests (#80).
pub const DEFAULT_CATCHUP_INTER_PAGE_DELAY: Duration = Duration::from_secs(2);
/// Default maximum Stage 2 detail HTTP requests issued during a catch-up poll (#80).
pub const DEFAULT_CATCHUP_MAX_DETAIL_FETCHES: usize = 15;
/// Consecutive HTML anti-bot blocks required before `rss_fallback` activates RSS discovery (#82).
pub const RSS_FALLBACK_BLOCK_THRESHOLD: u32 = 3;
/// Cap on persisted listing IDs used for zero-overlap detection.
const MAX_LISTING_IDS_BASELINE: usize = 200;

/// Configuration for bounded paginated listing catch-up (enabled for Kafiil, #80).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaginatedCatchUpConfig {
    /// Maximum pages fetched including page 1 (clamped to at least 1).
    pub max_pages: usize,
    /// Delay inserted between page `N` and page `N + 1` during catch-up (`Duration::ZERO` in tests).
    pub inter_page_delay: Duration,
    /// Maximum Stage 2 detail HTTP requests attempted during a catch-up poll.
    pub max_detail_fetches: usize,
}

impl Default for PaginatedCatchUpConfig {
    fn default() -> Self {
        Self {
            max_pages: DEFAULT_CATCHUP_MAX_PAGES,
            inter_page_delay: DEFAULT_CATCHUP_INTER_PAGE_DELAY,
            max_detail_fetches: DEFAULT_CATCHUP_MAX_DETAIL_FETCHES,
        }
    }
}

/// Computes the outage-gap threshold: `max(min_outage_secs, 3 * configured_poll_interval)`.
pub fn coverage_gap_threshold_secs_with_min(
    configured_poll_interval: Duration,
    min_outage_secs: u64,
) -> u64 {
    configured_poll_interval
        .as_secs()
        .saturating_mul(3)
        .max(min_outage_secs)
}

/// Computes the outage-gap threshold: `max(5 minutes, 3 * configured_poll_interval)`.
pub fn coverage_gap_threshold_secs(configured_poll_interval: Duration) -> u64 {
    coverage_gap_threshold_secs_with_min(configured_poll_interval, DEFAULT_COVERAGE_GAP_MIN_SECS)
}

/// Per-poll configuration controlling coverage-gap detection (#27, #77, #96).
#[derive(Debug, Clone, Copy)]
pub struct CoverageCheckConfig {
    pub configured_poll_interval: Duration,
    /// Set to `false` immediately after global resume / platform re-enable,
    /// or on the first poll after a desktop restart in `Local` mode.
    pub check_outage_gap: bool,
    /// Total seconds inside `[prev_success_at, now]` attributable to recorded system suspend,
    /// subtracted before evaluating `OutageGap` (#77).
    pub sleep_span_secs: u64,
    /// Minimum elapsed seconds before firing `OutageGap` (default 300s / 5m).
    pub outage_threshold_min_secs: u64,
    /// Minimum non-pinned listing count required before firing `ZeroOverlap` (default 10).
    pub min_zero_overlap_listings: usize,
}

impl Default for CoverageCheckConfig {
    fn default() -> Self {
        Self {
            configured_poll_interval: Duration::from_secs(45),
            check_outage_gap: true,
            sleep_span_secs: 0,
            outage_threshold_min_secs: DEFAULT_COVERAGE_GAP_MIN_SECS,
            min_zero_overlap_listings: MIN_ZERO_OVERLAP_LISTINGS,
        }
    }
}

impl CoverageCheckConfig {
    pub fn from_tuning(
        tuning: &crate::tuning::ServerTuning,
        check_outage_gap: bool,
        sleep_span_secs: u64,
    ) -> Self {
        let t = tuning.clamped();
        Self {
            configured_poll_interval: Duration::from_secs(t.discovery_poll_max_secs),
            check_outage_gap,
            sleep_span_secs,
            outage_threshold_min_secs: t.coverage_gap_outage_min_secs(),
            min_zero_overlap_listings: t.coverage_gap_min_listings as usize,
        }
    }
}

fn format_gap_duration(secs: u64) -> String {
    if secs >= 3600 {
        let hrs = secs / 3600;
        let mins = (secs % 3600) / 60;
        if mins > 0 {
            format!("{hrs}h {mins}m")
        } else {
            format!("{hrs}h")
        }
    } else if secs >= 60 {
        format!("{}m", secs / 60)
    } else {
        format!("{secs}s")
    }
}

fn evaluate_outage_gap(
    health: &mut PlatformHealth,
    prev_status: HealthStatus,
    prev_success_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
    cfg: CoverageCheckConfig,
) -> Option<CoverageWarning> {
    if !cfg.check_outage_gap {
        return None;
    }
    // Suppress false alarms on first poll, coming out of quiet hours (`Idle`),
    // or coming out of a `#11` disabled period (`Disabled`).
    if matches!(prev_status, HealthStatus::Idle | HealthStatus::Disabled) {
        return None;
    }
    let prev = prev_success_at?;
    let elapsed = now.signed_duration_since(prev);
    let raw_gap_secs = u64::try_from(elapsed.num_seconds()).ok()?;
    let gap_secs = raw_gap_secs.saturating_sub(cfg.sleep_span_secs);
    let threshold_secs = coverage_gap_threshold_secs_with_min(
        cfg.configured_poll_interval,
        cfg.outage_threshold_min_secs,
    );
    if gap_secs <= threshold_secs {
        return None;
    }
    let warning = CoverageWarning {
        kind: CoverageGapKind::OutageGap,
        platform: health.platform,
        detected_at: now,
        previous_success_at: Some(prev),
        gap_secs: Some(gap_secs),
        message: format!(
            "Possible gap on {}: {} elapsed between successful polls.",
            health.platform.display_name(),
            format_gap_duration(gap_secs)
        ),
        acknowledged: false,
    };
    health.coverage_warning = Some(warning.clone());
    Some(warning)
}

fn collect_non_pinned_ids(stubs: &[crate::model::ListingStub]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    for stub in stubs {
        if stub.is_pinned {
            continue;
        }
        if seen.insert(stub.external_id.as_str()) {
            ids.push(stub.external_id.clone());
            if ids.len() >= MAX_LISTING_IDS_BASELINE {
                break;
            }
        }
    }
    ids
}

fn exceeds_catchup_window(
    prev_success_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
    cfg: CoverageCheckConfig,
) -> bool {
    let Some(prev) = prev_success_at else {
        return false;
    };
    let Ok(raw_gap_secs) = u64::try_from(now.signed_duration_since(prev).num_seconds()) else {
        return false;
    };
    let threshold_secs = coverage_gap_threshold_secs_with_min(
        cfg.configured_poll_interval,
        cfg.outage_threshold_min_secs,
    );
    raw_gap_secs > threshold_secs
}

fn page_has_zero_overlap(prev_ids: &[String], current_ids: &[String], min_listings: usize) -> bool {
    if prev_ids.len() < min_listings || current_ids.len() < min_listings {
        return false;
    }
    let prev_set: HashSet<&str> = prev_ids.iter().map(String::as_str).collect();
    !current_ids.iter().any(|id| prev_set.contains(id.as_str()))
}

fn evaluate_zero_overlap(
    health: &mut PlatformHealth,
    prev_status: HealthStatus,
    current_ids: &[String],
    prev_success_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
    already_raised_outage: bool,
    min_listings: usize,
) -> Option<CoverageWarning> {
    if matches!(prev_status, HealthStatus::Idle | HealthStatus::Disabled) {
        return None;
    }
    if already_raised_outage
        || !page_has_zero_overlap(&health.last_listing_ids, current_ids, min_listings)
    {
        return None;
    }
    let gap_secs = prev_success_at
        .and_then(|prev| u64::try_from(now.signed_duration_since(prev).num_seconds()).ok());
    let warning = CoverageWarning {
        kind: CoverageGapKind::ZeroOverlap,
        platform: health.platform,
        detected_at: now,
        previous_success_at: prev_success_at,
        gap_secs,
        message: format!(
            "Possible gap on {}: entire listing page turned over with 0 shared IDs ({} listings).",
            health.platform.display_name(),
            current_ids.len()
        ),
        acknowledged: false,
    };
    health.coverage_warning = Some(warning.clone());
    Some(warning)
}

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
    /// Verified permanent private or removed error page (e.g., Nafezly/Kafiil HTTP `403`, #79).
    /// Must NOT trigger `moli`, advance platform HTTP failure counters, or start backoff.
    Inaccessible {
        http_status: u16,
        error: String,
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
        message: if from_local_fallback {
            format!(
                "{} returned {} consecutive HTTP blocks (last status {}). Wait for backoff to clear or check moli and your residential network health.",
                health.platform.display_name(),
                health.consecutive_http_failures,
                http_status
            )
        } else {
            format!(
                "{} returned {} consecutive HTTP blocks (last status {}). Switch to local fallback if datacenter IP is blocked.",
                health.platform.display_name(),
                health.consecutive_http_failures,
                http_status
            )
        },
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
    pub coverage_warning: Option<CoverageWarning>,
    pub pages_fetched: usize,
    pub detail_fetches_deferred: usize,
    pub used_rss: bool,
}

fn update_conditional_headers(
    health: &mut PlatformHealth,
    use_rss: bool,
    etag: Option<String>,
    last_modified: Option<String>,
) {
    if use_rss {
        if let Some(etag) = etag {
            health.last_rss_etag = Some(etag);
        }
        if let Some(lm) = last_modified {
            health.last_rss_modified = Some(lm);
        }
    } else {
        if let Some(etag) = etag {
            health.last_etag = Some(etag);
        }
        if let Some(lm) = last_modified {
            health.last_modified = Some(lm);
        }
    }
}

/// Shared two-stage HTTP-only scraper engine using injected `HttpTransport` and `Clock` seams.
/// Raw HTML is discarded immediately at the end of `parse_listing` / `parse_detail`.
pub struct ScraperEngine {
    transport: Arc<dyn HttpTransport>,
    clock: Arc<dyn Clock>,
    from_local_fallback: bool,
    catchup_cfg: PaginatedCatchUpConfig,
}

impl ScraperEngine {
    pub fn new(transport: Arc<dyn HttpTransport>, clock: Arc<dyn Clock>) -> Self {
        Self {
            transport,
            clock,
            from_local_fallback: false,
            catchup_cfg: PaginatedCatchUpConfig::default(),
        }
    }

    pub fn for_local_fallback(transport: Arc<dyn HttpTransport>, clock: Arc<dyn Clock>) -> Self {
        Self {
            transport,
            clock,
            from_local_fallback: true,
            catchup_cfg: PaginatedCatchUpConfig::default(),
        }
    }

    pub fn with_catchup_config(mut self, catchup_cfg: PaginatedCatchUpConfig) -> Self {
        self.catchup_cfg = catchup_cfg;
        self
    }

    /// Runs a single Stage 2 detail fetch with explicit `moli` priority tier.
    pub async fn fetch_job_detail_with_priority(
        &self,
        platform: Platform,
        url: &str,
        priority: MoliPriority,
    ) -> DetailRefreshOutcome {
        let now = self.clock.now_utc();
        let req = HttpRequest::get(url)
            .with_platform(platform)
            .with_moli_priority(priority);
        let resp = match self.transport.get(req).await {
            Ok(r) => r,
            Err(err) => {
                return DetailRefreshOutcome::TransientError {
                    error: err.to_string(),
                };
            }
        };

        if is_private_or_removed_403(&resp, Some(platform)) {
            let status = resp.status;
            drop(resp);
            return DetailRefreshOutcome::Inaccessible {
                http_status: status,
                error: format!("Listing is private or removed (HTTP {status})"),
            };
        }

        if is_anti_bot_block(&resp, Some(platform)) {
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

    /// Runs a single tracked-project detail poll using the shared `HttpTransport`, `Clock`,
    /// platform parser, and soft-404 / redirect / anti-bot classification (#18, #79).
    pub async fn fetch_tracked_detail(
        &self,
        platform: Platform,
        url: &str,
        priority: MoliPriority,
    ) -> TrackingFetchOutcome {
        let now = self.clock.now_utc();
        let req = HttpRequest::get(url)
            .with_platform(platform)
            .with_moli_priority(priority);
        let resp = match self.transport.get(req).await {
            Ok(r) => r,
            Err(err) => return TrackingFetchOutcome::SoftWarning(err.to_string()),
        };

        if matches!(resp.status, 404 | 410) || is_private_or_removed_403(&resp, Some(platform)) {
            return TrackingFetchOutcome::NotFound(resp.status);
        }
        if is_anti_bot_block(&resp, Some(platform)) {
            let retry_after_secs = resp.retry_after_secs(now);
            let status = resp.status;
            drop(resp);
            return TrackingFetchOutcome::Blocked {
                http_status: status,
                retry_after_secs,
                error: format!("HTTP {status} anti-bot/rate-limit block"),
            };
        }
        if let Some(reason) = is_soft_404_or_login_redirect(platform, &resp) {
            return TrackingFetchOutcome::SoftWarning(reason.to_string());
        }
        if !(200..300).contains(&resp.status) {
            return TrackingFetchOutcome::SoftWarning(format!(
                "unexpected HTTP status {}",
                resp.status
            ));
        }

        let parser = parser_for(platform);
        let detail = parser.parse_detail(&resp.body);
        drop(resp);
        if !has_usable_detail(&detail) {
            return TrackingFetchOutcome::SoftWarning(
                "parsed empty detail page (possible soft-404 or challenge)".to_string(),
            );
        }
        TrackingFetchOutcome::Detail(Box::new(detail))
    }

    /// Runs a single poll cycle for `platform`, respecting pause, enabled flag, active Cairo time window,
    /// backoff timestamp, conditional `ETag`/`If-Modified-Since`, two-stage detail fetching,
    /// and default coverage-gap detection.
    #[allow(clippy::too_many_arguments)]
    pub async fn poll_platform(
        &self,
        platform: Platform,
        health: PlatformHealth,
        store: &dyn ScraperStore,
        enabled: bool,
        global_paused: bool,
        window_start_eet: &str,
        window_end_eet: &str,
    ) -> PollCycleResult {
        self.poll_platform_with_coverage(
            platform,
            health,
            store,
            enabled,
            global_paused,
            window_start_eet,
            window_end_eet,
            CoverageCheckConfig::default(),
        )
        .await
    }

    /// Runs a single poll cycle with explicit coverage-gap check configuration (#27).
    #[allow(clippy::too_many_arguments)]
    pub async fn poll_platform_with_coverage(
        &self,
        platform: Platform,
        health: PlatformHealth,
        store: &dyn ScraperStore,
        enabled: bool,
        global_paused: bool,
        window_start_eet: &str,
        window_end_eet: &str,
        coverage_cfg: CoverageCheckConfig,
    ) -> PollCycleResult {
        self.poll_platform_with_source(
            platform,
            health,
            store,
            enabled,
            global_paused,
            window_start_eet,
            window_end_eet,
            coverage_cfg,
            ListingSourceMode::HtmlOnly,
        )
        .await
    }

    /// Runs a single poll cycle with explicit coverage-gap config and listing source mode (#82).
    #[allow(clippy::too_many_arguments)]
    pub async fn poll_platform_with_source(
        &self,
        platform: Platform,
        health: PlatformHealth,
        store: &dyn ScraperStore,
        enabled: bool,
        global_paused: bool,
        window_start_eet: &str,
        window_end_eet: &str,
        coverage_cfg: CoverageCheckConfig,
        source_mode: ListingSourceMode,
    ) -> PollCycleResult {
        let parser = parser_for(platform);
        self.poll_with_parser(
            parser,
            health,
            store,
            enabled,
            global_paused,
            window_start_eet,
            window_end_eet,
            coverage_cfg,
            source_mode,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn poll_with_parser(
        &self,
        parser: &dyn PlatformParser,
        mut health: PlatformHealth,
        store: &dyn ScraperStore,
        enabled: bool,
        global_paused: bool,
        window_start_eet: &str,
        window_end_eet: &str,
        coverage_cfg: CoverageCheckConfig,
        source_mode: ListingSourceMode,
    ) -> PollCycleResult {
        let platform = parser.platform();
        let now = self.clock.now_utc();
        let prev_status = health.status;
        let prev_success_at = health.last_success_at;
        let rss_url = parser.rss_url();
        let effective_mode = if rss_url.is_some() {
            source_mode
        } else {
            ListingSourceMode::HtmlOnly
        };
        if effective_mode != ListingSourceMode::RssFallback {
            health.rss_fallback_active = false;
        }

        if !enabled {
            health.status = HealthStatus::Disabled;
            health.last_listing_ids.clear();
            let _ = store.save_health(&health);
            return PollCycleResult {
                platform,
                skipped_reason: Some("disabled"),
                inserted_jobs: Vec::new(),
                inserted_details: Vec::new(),
                health,
                warning: None,
                coverage_warning: None,
                pages_fetched: 0,
                detail_fetches_deferred: 0,
                used_rss: false,
            };
        }

        if global_paused {
            let _ = store.save_health(&health);
            return PollCycleResult {
                platform,
                skipped_reason: Some("global_paused"),
                inserted_jobs: Vec::new(),
                inserted_details: Vec::new(),
                health,
                warning: None,
                coverage_warning: None,
                pages_fetched: 0,
                detail_fetches_deferred: 0,
                used_rss: false,
            };
        }

        if !is_within_cairo_window(now, window_start_eet, window_end_eet) {
            health.status = HealthStatus::Idle;
            let _ = store.save_health(&health);
            return PollCycleResult {
                platform,
                skipped_reason: Some("outside_window"),
                inserted_jobs: Vec::new(),
                inserted_details: Vec::new(),
                health,
                warning: None,
                coverage_warning: None,
                pages_fetched: 0,
                detail_fetches_deferred: 0,
                used_rss: false,
            };
        }

        let in_backoff = health.backoff_until.is_some_and(|until| now < until);
        let use_rss = match effective_mode {
            ListingSourceMode::HtmlOnly => {
                if in_backoff {
                    health.status = HealthStatus::Backoff;
                    let _ = store.save_health(&health);
                    return PollCycleResult {
                        platform,
                        skipped_reason: Some("backoff"),
                        inserted_jobs: Vec::new(),
                        inserted_details: Vec::new(),
                        health,
                        warning: None,
                        coverage_warning: None,
                        pages_fetched: 0,
                        detail_fetches_deferred: 0,
                        used_rss: false,
                    };
                }
                false
            }
            ListingSourceMode::RssPrimary => {
                if in_backoff {
                    health.status = HealthStatus::Backoff;
                    let _ = store.save_health(&health);
                    return PollCycleResult {
                        platform,
                        skipped_reason: Some("backoff"),
                        inserted_jobs: Vec::new(),
                        inserted_details: Vec::new(),
                        health,
                        warning: None,
                        coverage_warning: None,
                        pages_fetched: 0,
                        detail_fetches_deferred: 0,
                        used_rss: true,
                    };
                }
                true
            }
            ListingSourceMode::RssFallback => {
                if in_backoff {
                    if health.rss_fallback_active {
                        true
                    } else {
                        health.status = HealthStatus::Backoff;
                        let _ = store.save_health(&health);
                        return PollCycleResult {
                            platform,
                            skipped_reason: Some("backoff"),
                            inserted_jobs: Vec::new(),
                            inserted_details: Vec::new(),
                            health,
                            warning: None,
                            coverage_warning: None,
                            pages_fetched: 0,
                            detail_fetches_deferred: 0,
                            used_rss: false,
                        };
                    }
                } else {
                    false
                }
            }
        };
        let keep_html_backoff = use_rss && effective_mode == ListingSourceMode::RssFallback;

        let target_url = if use_rss {
            rss_url.expect("use_rss is only set when rss_url is Some")
        } else {
            parser.listing_url()
        };
        let (req_etag, req_lm) = if use_rss {
            (
                health.last_rss_etag.clone(),
                health.last_rss_modified.clone(),
            )
        } else {
            (health.last_etag.clone(), health.last_modified.clone())
        };

        health.last_check_at = Some(now);
        let req = HttpRequest::get(target_url)
            .with_platform(platform)
            .with_etag(req_etag)
            .with_last_modified(req_lm);

        let resp = match self.transport.get(req).await {
            Ok(r) => r,
            Err(err) => {
                health.last_http_status = None;
                health.last_error = Some(err.to_string());
                health.status = HealthStatus::Warning;
                let _ = store.save_health(&health);
                return PollCycleResult {
                    platform,
                    skipped_reason: None,
                    inserted_jobs: Vec::new(),
                    inserted_details: Vec::new(),
                    health,
                    warning: None,
                    coverage_warning: None,
                    pages_fetched: 0,
                    detail_fetches_deferred: 0,
                    used_rss: use_rss,
                };
            }
        };

        health.last_http_status = Some(resp.status);

        if resp.status == 304 {
            let coverage_warning =
                evaluate_outage_gap(&mut health, prev_status, prev_success_at, now, coverage_cfg);
            health.last_success_at = Some(now);
            if !keep_html_backoff {
                health.consecutive_http_failures = 0;
                health.backoff_until = None;
                health.rss_fallback_active = false;
            }
            health.last_error = None;
            health.status = HealthStatus::Healthy;
            update_conditional_headers(&mut health, use_rss, resp.etag(), resp.last_modified());
            let _ = store.save_health(&health);
            return PollCycleResult {
                platform,
                skipped_reason: None,
                inserted_jobs: Vec::new(),
                inserted_details: Vec::new(),
                health,
                warning: None,
                coverage_warning,
                pages_fetched: 1,
                detail_fetches_deferred: 0,
                used_rss: use_rss,
            };
        }

        if is_anti_bot_block(&resp, Some(platform)) {
            let retry_after = resp.retry_after_secs(now);
            let status = resp.status;
            let (_, warning) = apply_detail_block_to_health(
                &mut health,
                status,
                retry_after,
                now,
                self.from_local_fallback,
            );
            if !use_rss
                && effective_mode == ListingSourceMode::RssFallback
                && health.consecutive_http_failures >= RSS_FALLBACK_BLOCK_THRESHOLD
            {
                health.rss_fallback_active = true;
                if let Some(msg) = health.last_error.as_mut() {
                    msg.push_str(" — switching to RSS fallback");
                }
            } else if keep_html_backoff {
                // RSS fallback itself hit an anti-bot block; pause both until backoff expires.
                health.rss_fallback_active = false;
            }
            let _ = store.save_health(&health);
            // Raw response body is dropped here.
            return PollCycleResult {
                platform,
                skipped_reason: None,
                inserted_jobs: Vec::new(),
                inserted_details: Vec::new(),
                health,
                warning,
                coverage_warning: None,
                pages_fetched: 1,
                detail_fetches_deferred: 0,
                used_rss: use_rss,
            };
        }

        if !(200..300).contains(&resp.status) {
            health.last_error = Some(format!("unexpected HTTP status {}", resp.status));
            health.status = HealthStatus::Warning;
            let _ = store.save_health(&health);
            return PollCycleResult {
                platform,
                skipped_reason: None,
                inserted_jobs: Vec::new(),
                inserted_details: Vec::new(),
                health,
                warning: None,
                coverage_warning: None,
                pages_fetched: 1,
                detail_fetches_deferred: 0,
                used_rss: use_rss,
            };
        }

        let page1_etag = resp.etag();
        let page1_lm = resp.last_modified();

        // Parse Stage 1 synchronously; raw HTML/XML is dropped immediately afterward.
        let page1_stubs = if use_rss {
            match parser.parse_rss(&resp.body) {
                Ok(stubs) => stubs,
                Err(err) => {
                    drop(resp);
                    health.consecutive_zero_parses =
                        health.consecutive_zero_parses.saturating_add(1);
                    health.last_error = Some(err);
                    health.status = HealthStatus::Warning;
                    let _ = store.save_health(&health);
                    return PollCycleResult {
                        platform,
                        skipped_reason: None,
                        inserted_jobs: Vec::new(),
                        inserted_details: Vec::new(),
                        health,
                        warning: None,
                        coverage_warning: None,
                        pages_fetched: 1,
                        detail_fetches_deferred: 0,
                        used_rss: true,
                    };
                }
            }
        } else {
            parser.parse_listing(&resp.body)
        };
        drop(resp);

        if page1_stubs.is_empty() {
            update_conditional_headers(&mut health, use_rss, page1_etag, page1_lm);
            if !keep_html_backoff {
                health.consecutive_http_failures = 0;
                health.backoff_until = None;
                health.rss_fallback_active = false;
            }
            health.consecutive_zero_parses = health.consecutive_zero_parses.saturating_add(1);
            health.last_error = Some(if use_rss {
                "parsed 0 listings from HTTP 200 RSS feed".to_string()
            } else {
                "parsed 0 listings from HTTP 200 response".to_string()
            });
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
            let _ = store.save_health(&health);
            return PollCycleResult {
                platform,
                skipped_reason: None,
                inserted_jobs: Vec::new(),
                inserted_details: Vec::new(),
                health,
                warning,
                coverage_warning: None,
                pages_fetched: 1,
                detail_fetches_deferred: 0,
                used_rss: use_rss,
            };
        }

        let current_ids = collect_non_pinned_ids(&page1_stubs);
        // Compute catch-up trigger independently of suppressed `CoverageWarning` alerts
        // (startup, resume, system sleep span subtraction, or `Idle` / `Disabled` transitions).
        let supports_pagination = !use_rss && parser.paginated_listing_url(2).is_some();
        let raw_gap_triggered = exceeds_catchup_window(prev_success_at, now, coverage_cfg);
        let zero_overlap_triggered = page_has_zero_overlap(
            &health.last_listing_ids,
            &current_ids,
            coverage_cfg.min_zero_overlap_listings,
        );
        let catchup_triggered =
            supports_pagination && (raw_gap_triggered || zero_overlap_triggered);

        let mut pages_fetched = 1usize;
        let mut seen_stub_ids = HashSet::new();
        let mut unseen_stubs = Vec::new();
        let mut page1_has_known = false;
        for stub in page1_stubs {
            if store.has_job(platform, &stub.external_id) {
                if !stub.is_pinned {
                    page1_has_known = true;
                }
                continue;
            }
            if seen_stub_ids.insert(stub.external_id.clone()) {
                unseen_stubs.push(stub);
            }
        }

        // Collect additional catch-up pages BEFORE persisting page 1 or updating page 1 health
        // metadata (ETag / last_listing_ids / last_success_at), so an anti-bot abort on page 2+
        // preserves recovery state for the next retry after backoff clears.
        let max_pages = self.catchup_cfg.max_pages.max(1);
        if catchup_triggered && !page1_has_known && max_pages >= 2 {
            info!(
                platform = %platform,
                raw_gap_triggered,
                zero_overlap_triggered,
                max_pages,
                "starting bounded paginated catch-up"
            );
            for page in 2..=max_pages {
                let Ok(page_u32) = u32::try_from(page) else {
                    break;
                };
                let Some(page_url) = parser.paginated_listing_url(page_u32) else {
                    break;
                };
                if !self.catchup_cfg.inter_page_delay.is_zero() {
                    tokio::time::sleep(self.catchup_cfg.inter_page_delay).await;
                }
                let page_req = HttpRequest::get(page_url).with_platform(platform);
                let page_resp = match self.transport.get(page_req).await {
                    Ok(r) => r,
                    Err(err) => {
                        warn!(
                            platform = %platform,
                            page,
                            error = %err,
                            "catch-up pagination stopped on transport error"
                        );
                        break;
                    }
                };
                pages_fetched = pages_fetched.saturating_add(1);

                if is_anti_bot_block(&page_resp, Some(platform)) {
                    let block_now = self.clock.now_utc();
                    let retry_after = page_resp.retry_after_secs(block_now);
                    let status = page_resp.status;
                    let (_, warning) = apply_detail_block_to_health(
                        &mut health,
                        status,
                        retry_after,
                        block_now,
                        self.from_local_fallback,
                    );
                    let _ = store.save_health(&health);
                    return PollCycleResult {
                        platform,
                        skipped_reason: None,
                        inserted_jobs: Vec::new(),
                        inserted_details: Vec::new(),
                        health,
                        warning,
                        coverage_warning: None,
                        pages_fetched,
                        detail_fetches_deferred: 0,
                        used_rss: use_rss,
                    };
                }

                if !(200..300).contains(&page_resp.status) {
                    warn!(
                        platform = %platform,
                        page,
                        status = page_resp.status,
                        "catch-up pagination stopped on non-2xx response"
                    );
                    break;
                }

                let page_stubs = parser.parse_listing(&page_resp.body);
                drop(page_resp);

                if page_stubs.is_empty() {
                    debug!(
                        platform = %platform,
                        page,
                        "catch-up pagination stopped on empty parse"
                    );
                    break;
                }

                let mut hit_known = false;
                for stub in page_stubs {
                    if store.has_job(platform, &stub.external_id) {
                        if !stub.is_pinned {
                            hit_known = true;
                        }
                        continue;
                    }
                    if seen_stub_ids.insert(stub.external_id.clone()) {
                        unseen_stubs.push(stub);
                    }
                }
                if hit_known {
                    debug!(
                        platform = %platform,
                        page,
                        "catch-up pagination stopped on known external_id"
                    );
                    break;
                }
            }
        }

        update_conditional_headers(&mut health, use_rss, page1_etag, page1_lm);
        if !keep_html_backoff {
            health.consecutive_http_failures = 0;
            health.backoff_until = None;
            health.rss_fallback_active = false;
        }

        let outage_warning =
            evaluate_outage_gap(&mut health, prev_status, prev_success_at, now, coverage_cfg);
        let zero_overlap_warning = evaluate_zero_overlap(
            &mut health,
            prev_status,
            &current_ids,
            prev_success_at,
            now,
            outage_warning.is_some(),
            coverage_cfg.min_zero_overlap_listings,
        );
        let coverage_warning = outage_warning.or(zero_overlap_warning);
        if let Some(cw) = &coverage_warning {
            warn!(platform = %platform, kind = %cw.kind.as_str(), "{}", cw.message);
        }
        health.last_listing_ids = current_ids;

        health.consecutive_zero_parses = 0;
        health.last_success_at = Some(now);
        health.last_error = None;
        health.status = HealthStatus::Healthy;

        // Stage 2: Fetch detail page ONLY for unseen `(platform, external_id)` pairs,
        // capped during paginated catch-up polls so recovery never floods Kafiil.
        let detail_cap = catchup_triggered.then_some(self.catchup_cfg.max_detail_fetches);
        let mut detail_fetches = 0usize;
        let mut detail_fetches_deferred = 0usize;
        let mut inserted_jobs = Vec::new();
        let mut inserted_details = Vec::new();
        for stub in unseen_stubs {
            let attempt_at = self.clock.now_utc();
            let (detail, detail_meta) = if detail_cap.is_some_and(|cap| detail_fetches >= cap) {
                detail_fetches_deferred = detail_fetches_deferred.saturating_add(1);
                (
                    None,
                    DetailFetchMeta::deferred_at(attempt_at, "catch-up detail fetch cap reached"),
                )
            } else {
                detail_fetches = detail_fetches.saturating_add(1);
                match self
                    .transport
                    .get(HttpRequest::get(&stub.url).with_platform(platform))
                    .await
                {
                    Ok(detail_resp)
                        if (200..300).contains(&detail_resp.status)
                            && !is_anti_bot_block(&detail_resp, Some(platform)) =>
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
                    Ok(detail_resp) if is_private_or_removed_403(&detail_resp, Some(platform)) => {
                        let status = detail_resp.status;
                        debug!(
                            platform = %platform,
                            external_id = %stub.external_id,
                            status,
                            "detail fetch returned verified private or removed error page"
                        );
                        (
                            None,
                            DetailFetchMeta::failed_at(
                                attempt_at,
                                format!("Listing is private or removed (HTTP {status})"),
                            ),
                        )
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

        if catchup_triggered {
            info!(
                platform = %platform,
                pages_fetched,
                detail_fetches,
                detail_fetches_deferred,
                inserted = inserted_jobs.len(),
                "completed bounded paginated catch-up"
            );
        }

        if !inserted_jobs.is_empty() {
            health.last_new_job_at = Some(now);
        }

        let _ = store.save_health(&health);
        PollCycleResult {
            platform,
            skipped_reason: None,
            inserted_jobs,
            inserted_details,
            health,
            warning: None,
            coverage_warning,
            pages_fetched,
            detail_fetches_deferred,
            used_rss: use_rss,
        }
    }
}

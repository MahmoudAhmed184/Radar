use crate::bridge::{AuthFetchDispatchResult, BridgeServer};
use crate::engine::DesktopEngine;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use radar_core::{
    AuthFetchStatus, IngestResult, Platform, ProposalStatus, ProposalSyncAuthStatus,
    ProposalSyncOutcome, ProposalSyncPayload, ProposalSyncState, SyncedProposal,
    clamp_proposal_auto_sync_interval_mins, parse_kafiil_my_bids_page,
    parse_khamsat_logged_in_username, parse_khamsat_notification_request_urls,
    parse_khamsat_request_my_proposal, parse_mostaql_bids_page, parse_mostaql_homepage_quota,
    parse_nafezly_dashboard_active_service_deals, parse_nafezly_dashboard_offer_counts,
    parse_nafezly_deals_page, parse_nafezly_offers_page,
};
use radar_storage::{DesktopStore, JobListFilter};
use std::collections::{BTreeMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{mpsc, watch};
use tracing::{debug, info, warn};

pub const MOSTAQL_BIDS_MAX_PAGES: u32 = 20;
pub const NAFEZLY_OFFERS_MAX_PAGES: u32 = 10;
pub const KAFIIL_BIDS_MAX_PAGES: u32 = 10;
pub const KHAMSAT_MAX_CANDIDATE_REQUESTS: usize = 10;
pub const PROPOSAL_AUTO_SYNC_INTERVAL: Duration = Duration::from_secs(15 * 60);
pub const PROPOSAL_AUTO_SYNC_MIN_STALE_SECS: i64 = 120;
pub const PROPOSAL_POST_PREFILL_DELAY: Duration = Duration::from_secs(90);

/// Boxed `Send` future returned by [`AuthFetchPort::auth_fetch`].
pub type AuthFetchFuture<'a> = Pin<Box<dyn Future<Output = AuthFetchDispatchResult> + Send + 'a>>;

/// Transport-agnostic boundary wrapping `#14`'s `auth_fetch` command for proposal sync (`#13`).
pub trait AuthFetchPort: Send + Sync {
    fn is_connected(&self) -> bool;
    fn auth_fetch<'a>(
        &'a self,
        request_id: &'a str,
        platform: Platform,
        url: &'a str,
    ) -> AuthFetchFuture<'a>;
}

impl AuthFetchPort for BridgeServer {
    fn is_connected(&self) -> bool {
        BridgeServer::is_connected(self)
    }

    fn auth_fetch<'a>(
        &'a self,
        request_id: &'a str,
        platform: Platform,
        url: &'a str,
    ) -> AuthFetchFuture<'a> {
        Box::pin(self.dispatch_auth_fetch_async(request_id, platform, url))
    }
}

/// Summary returned after running a platform proposal sync.
#[derive(Debug, Clone)]
pub struct ProposalSyncRunResult {
    pub ingest: IngestResult,
    pub sync_state: ProposalSyncState,
    pub outcome: ProposalSyncOutcome,
}

/// Shared single-flight gate ensuring background auto-sync and manual "Sync now"
/// never run concurrent sync cycles for the same platform.
#[derive(Clone, Default)]
pub struct ProposalSyncGate {
    in_flight: Arc<Mutex<HashSet<Platform>>>,
}

pub struct ProposalSyncPermit {
    platform: Platform,
    in_flight: Arc<Mutex<HashSet<Platform>>>,
}

impl Drop for ProposalSyncPermit {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.in_flight.lock() {
            guard.remove(&self.platform);
        }
    }
}

impl ProposalSyncGate {
    pub fn try_acquire(&self, platform: Platform) -> Option<ProposalSyncPermit> {
        let mut guard = self.in_flight.lock().ok()?;
        if guard.insert(platform) {
            Some(ProposalSyncPermit {
                platform,
                in_flight: Arc::clone(&self.in_flight),
            })
        } else {
            None
        }
    }
}

fn classify_auth_fetch_error(platform: Platform, res: AuthFetchDispatchResult) -> (bool, String) {
    let name = platform.display_name();
    match res {
        AuthFetchDispatchResult::Offline => (false, "Extension is not connected".to_string()),
        AuthFetchDispatchResult::Expired => {
            (false, "Extension bridge request timed out".to_string())
        }
        AuthFetchDispatchResult::Response {
            status,
            http_status,
            login_detected,
            challenge_detected,
            error,
            ..
        } => {
            let is_login = status == AuthFetchStatus::LoginRequired
                || login_detected
                || (status == AuthFetchStatus::RedirectBlocked && http_status == Some(0));
            if is_login {
                return (
                    true,
                    error.unwrap_or_else(|| {
                        format!("{name} session expired — sign in in your browser")
                    }),
                );
            }
            if challenge_detected || status == AuthFetchStatus::ChallengeRequired {
                return (
                    false,
                    error.unwrap_or_else(|| {
                        format!("{name} requested a browser verification check")
                    }),
                );
            }
            if status == AuthFetchStatus::PermissionRequired {
                return (
                    false,
                    error.unwrap_or_else(|| {
                        format!("Grant {name} permission in the Radar Companion popup")
                    }),
                );
            }
            if status == AuthFetchStatus::RateLimited {
                return (
                    false,
                    error.unwrap_or_else(|| format!("{name} rate-limited the request (HTTP 429)")),
                );
            }
            if let Some(msg) = error.filter(|m| !m.trim().is_empty()) {
                (false, msg)
            } else if let Some(code) = http_status {
                (false, format!("HTTP {code} while fetching {name} bids"))
            } else {
                (false, format!("auth_fetch failed ({status:?})"))
            }
        }
    }
}

pub(crate) async fn fetch_ok_body(
    port: &dyn AuthFetchPort,
    req_id: &str,
    platform: Platform,
    url: &str,
) -> Result<String, (bool, String)> {
    match port.auth_fetch(req_id, platform, url).await {
        AuthFetchDispatchResult::Response {
            status: AuthFetchStatus::Ok,
            login_detected: false,
            challenge_detected: false,
            body: Some(body),
            ..
        } => Ok(body),
        other => Err(classify_auth_fetch_error(platform, other)),
    }
}

fn finalize_sync(
    store: &DesktopStore,
    platform: Platform,
    proposals: Vec<SyncedProposal>,
    quota: Option<radar_core::PlatformQuota>,
    outcome: ProposalSyncOutcome,
    quota_warning: Option<String>,
    parse_warnings: Vec<String>,
) -> Result<ProposalSyncRunResult, String> {
    let payload = ProposalSyncPayload {
        platform,
        proposals,
        quota,
        outcome: outcome.clone(),
        quota_warning,
    };
    let mut ingest = store
        .ingest_synced_proposals(&payload)
        .map_err(|e| e.to_string())?;
    ingest.warnings.extend(parse_warnings);
    let sync_state = store
        .get_proposal_sync_state(platform)
        .map_err(|e| e.to_string())?;
    Ok(ProposalSyncRunResult {
        ingest,
        sync_state,
        outcome,
    })
}

/// Fetches Mostaql submitted bids (`/dashboard/bids?page=1..=20`) and optional homepage
/// `available_bids` via `#14`'s `auth_fetch`, parses responses in pure Rust, and ingests
/// atomically into `DesktopStore`.
pub async fn sync_mostaql_proposals(
    port: &dyn AuthFetchPort,
    store: &DesktopStore,
    now: DateTime<Utc>,
) -> Result<ProposalSyncRunResult, String> {
    let ts = now.timestamp_millis();
    let mut collected = Vec::new();
    let mut outcome = ProposalSyncOutcome::Full;
    let mut parse_warnings: Vec<String> = Vec::new();

    let max_pages = store
        .get_tuning()
        .map(|t| t.mostaql_bids_max_pages)
        .unwrap_or(MOSTAQL_BIDS_MAX_PAGES);
    for page_num in 1..=max_pages {
        let req_id = format!("mostaql-bids-{ts}-p{page_num}");
        let url = format!("https://mostaql.com/dashboard/bids?page={page_num}");
        let body = match fetch_ok_body(port, &req_id, Platform::Mostaql, &url).await {
            Ok(body) => body,
            Err((is_auth_expired, reason)) => {
                outcome = if is_auth_expired {
                    ProposalSyncOutcome::AuthExpired { reason }
                } else if page_num == 1 {
                    ProposalSyncOutcome::Failed { error: reason }
                } else {
                    ProposalSyncOutcome::Partial {
                        warning: format!("Page {page_num} failed: {reason}"),
                    }
                };
                break;
            }
        };

        let parsed = match parse_mostaql_bids_page(&body) {
            Ok(p) => p,
            Err(err) => {
                outcome = if page_num == 1 {
                    ProposalSyncOutcome::Failed { error: err }
                } else {
                    ProposalSyncOutcome::Partial {
                        warning: format!("Page {page_num} parse failed: {err}"),
                    }
                };
                break;
            }
        };

        let raw_len = parsed.raw_collection_len;
        let total_count = parsed.total_count;
        let next_hint = parsed.has_next_page_hint;
        parse_warnings.extend(parsed.warnings);
        collected.extend(parsed.proposals);

        if raw_len == 0
            || next_hint == Some(false)
            || total_count.is_some_and(|total| collected.len() >= total as usize)
        {
            break;
        }
    }

    let mut quota = None;
    let mut quota_warning = None;
    if matches!(
        outcome,
        ProposalSyncOutcome::Full | ProposalSyncOutcome::Partial { .. }
    ) {
        let q_req_id = format!("mostaql-quota-{ts}");
        match fetch_ok_body(port, &q_req_id, Platform::Mostaql, "https://mostaql.com/").await {
            Ok(html) => {
                if let Some(parsed_q) = parse_mostaql_homepage_quota(&html, now) {
                    quota = Some(parsed_q);
                } else {
                    quota_warning = Some(
                        "Could not read available bids count from Mostaql homepage.".to_string(),
                    );
                }
            }
            Err((_, reason)) => {
                quota_warning = Some(format!("Quota refresh failed: {reason}"));
            }
        }

        // Fall back directly to `/dashboard/bids?status=processing` when homepage HTML omits active counts (`#90`).
        if quota
            .as_ref()
            .and_then(|q| q.active_projects_count)
            .is_none()
        {
            let proc_req_id = format!("mostaql-active-{ts}");
            let proc_url = "https://mostaql.com/dashboard/bids?status=processing";
            match fetch_ok_body(port, &proc_req_id, Platform::Mostaql, proc_url).await {
                Ok(proc_body) => match parse_mostaql_bids_page(&proc_body) {
                    Ok(parsed_proc) => {
                        let active_opt = parsed_proc.total_count.or_else(|| {
                            (parsed_proc.has_next_page_hint != Some(true))
                                .then_some(parsed_proc.raw_collection_len as u32)
                        });
                        if let Some(active_count) = active_opt {
                            if let Some(ref mut q) = quota {
                                q.active_projects_count = Some(active_count);
                            } else {
                                quota = Some(radar_core::PlatformQuota {
                                    available_bids: None,
                                    fetched_at: now,
                                    active_projects_count: Some(active_count),
                                    total_bids_count: None,
                                    waiting_bids_count: None,
                                    max_bids_limit: None,
                                });
                            }
                        } else {
                            let warn =
                                "Active projects list spans multiple pages without a total count.";
                            quota_warning = Some(match quota_warning {
                                Some(prev) => format!("{prev} {warn}"),
                                None => warn.to_string(),
                            });
                        }
                    }
                    Err(err) => {
                        let warn = format!("Active projects parse failed: {err}");
                        quota_warning = Some(match quota_warning {
                            Some(prev) => format!("{prev} {warn}"),
                            None => warn,
                        });
                    }
                },
                Err((_, reason)) => {
                    let warn = format!("Active projects check failed: {reason}");
                    quota_warning = Some(match quota_warning {
                        Some(prev) => format!("{prev} {warn}"),
                        None => warn,
                    });
                }
            }
        }
    }

    finalize_sync(
        store,
        Platform::Mostaql,
        collected,
        quota,
        outcome,
        quota_warning,
        parse_warnings,
    )
}

/// Fetches Nafezly submitted offers via `#14`'s `auth_fetch`, checking the dashboard
/// (`https://nafezly.com/`) first so empty `/my/offers/{waiting,underway,rejected,finished}`
/// buckets are skipped cleanly, then parses responses in pure Rust and ingests atomically.
pub async fn sync_nafezly_proposals(
    port: &dyn AuthFetchPort,
    store: &DesktopStore,
    now: DateTime<Utc>,
) -> Result<ProposalSyncRunResult, String> {
    const ALL_BUCKETS: [(&str, ProposalStatus); 4] = [
        ("waiting", ProposalStatus::Pending),
        ("underway", ProposalStatus::InProgress),
        ("rejected", ProposalStatus::Excluded),
        ("finished", ProposalStatus::Completed),
    ];

    let ts = now.timestamp_millis();
    let mut collected = Vec::new();
    let mut quota = None;
    let mut outcome = ProposalSyncOutcome::Full;
    let mut parse_warnings: Vec<String> = Vec::new();
    let mut any_page_succeeded = false;

    let mut buckets_to_fetch: Vec<(&str, ProposalStatus)> = ALL_BUCKETS.to_vec();
    let dash_req_id = format!("nafezly-dash-{ts}");
    match fetch_ok_body(
        port,
        &dash_req_id,
        Platform::Nafezly,
        "https://nafezly.com/",
    )
    .await
    {
        Ok(dash_html) => {
            let service_deals_pending = parse_nafezly_dashboard_active_service_deals(&dash_html);
            if let Some(counts) = parse_nafezly_dashboard_offer_counts(&dash_html) {
                any_page_succeeded = true;
                quota = Some(radar_core::PlatformQuota {
                    available_bids: None,
                    fetched_at: now,
                    active_projects_count: Some(counts.underway),
                    total_bids_count: None,
                    waiting_bids_count: None,
                    max_bids_limit: None,
                });
                if let Some(pending_svc) = service_deals_pending
                    && pending_svc > 0
                {
                    parse_warnings.push(format!(
                        "Nafezly dashboard reports {pending_svc} active service sale deal(s) (tracked separately from project offers)."
                    ));
                }
                buckets_to_fetch = [
                    ("waiting", ProposalStatus::Pending, counts.waiting),
                    ("underway", ProposalStatus::InProgress, counts.underway),
                    ("rejected", ProposalStatus::Excluded, counts.rejected),
                    ("finished", ProposalStatus::Completed, counts.finished),
                ]
                .into_iter()
                .filter(|(_, _, count)| *count > 0)
                .map(|(bucket, status, _)| (bucket, status))
                .collect();
            }
        }
        Err((is_auth_expired, reason)) => {
            if is_auth_expired {
                outcome = ProposalSyncOutcome::AuthExpired { reason };
                buckets_to_fetch.clear();
            }
        }
    }

    let max_pages = store
        .get_tuning()
        .map(|t| t.nafezly_offers_max_pages)
        .unwrap_or(NAFEZLY_OFFERS_MAX_PAGES);
    'buckets: for (bucket, default_status) in buckets_to_fetch {
        for page_num in 1..=max_pages {
            let req_id = format!("nafezly-offers-{ts}-{bucket}-p{page_num}");
            let url = if page_num == 1 {
                format!("https://nafezly.com/my/offers/{bucket}")
            } else {
                format!("https://nafezly.com/my/offers/{bucket}?page={page_num}")
            };
            let body = match fetch_ok_body(port, &req_id, Platform::Nafezly, &url).await {
                Ok(body) => body,
                Err((is_auth_expired, reason)) => {
                    outcome = if is_auth_expired {
                        ProposalSyncOutcome::AuthExpired { reason }
                    } else if !any_page_succeeded {
                        ProposalSyncOutcome::Failed { error: reason }
                    } else {
                        ProposalSyncOutcome::Partial {
                            warning: format!("Nafezly {bucket} page {page_num} failed: {reason}"),
                        }
                    };
                    break 'buckets;
                }
            };

            let parsed = match parse_nafezly_offers_page(&body, default_status) {
                Ok(p) => p,
                Err(err) => {
                    outcome = if !any_page_succeeded {
                        ProposalSyncOutcome::Failed { error: err }
                    } else {
                        ProposalSyncOutcome::Partial {
                            warning: format!(
                                "Nafezly {bucket} page {page_num} parse failed: {err}"
                            ),
                        }
                    };
                    break 'buckets;
                }
            };

            any_page_succeeded = true;
            let page_empty = parsed.proposals.is_empty();
            let has_next = parsed.has_next_page_hint;
            parse_warnings.extend(parsed.warnings);
            collected.extend(parsed.proposals);

            if page_empty || !has_next {
                break;
            }
        }
    }

    // Cross-check `/deals/list?self=2&type=all` for freelancer-side active/completed/cancelled deals.
    // Note: `/my/projects/all` was verified buyer-only (`fixtures/nafezly/my_projects_all.html`) and is intentionally skipped.
    if matches!(
        outcome,
        ProposalSyncOutcome::Full | ProposalSyncOutcome::Partial { .. }
    ) {
        let deals_req_id = format!("nafezly-deals-{ts}");
        match fetch_ok_body(
            port,
            &deals_req_id,
            Platform::Nafezly,
            "https://nafezly.com/deals/list?self=2&type=all",
        )
        .await
        {
            Ok(deals_html) => match parse_nafezly_deals_page(&deals_html) {
                Ok(deals_page) => {
                    parse_warnings.extend(deals_page.warnings);
                    for deal in deals_page.proposals {
                        if let Some(existing) = collected.iter_mut().find(|p| {
                            (deal.external_job_id.is_some()
                                && p.external_job_id == deal.external_job_id)
                                || (deal.external_bid_id.is_some()
                                    && p.external_bid_id == deal.external_bid_id)
                        }) {
                            let upgrade_status = matches!(
                                existing.status,
                                ProposalStatus::Unknown | ProposalStatus::Pending
                            ) && matches!(
                                deal.status,
                                ProposalStatus::InProgress
                                    | ProposalStatus::Completed
                                    | ProposalStatus::Cancelled
                            );
                            if upgrade_status {
                                existing.status = deal.status;
                                if deal.raw_status.is_some() {
                                    existing.raw_status = deal.raw_status;
                                }
                            }
                            if existing.bid_amount.is_none() {
                                existing.bid_amount = deal.bid_amount;
                                existing.currency = deal.currency;
                            }
                            if existing.duration_days.is_none() {
                                existing.duration_days = deal.duration_days;
                            }
                            if existing.submitted_at.is_none() {
                                existing.submitted_at = deal.submitted_at;
                            }
                        } else {
                            collected.push(deal);
                        }
                    }
                    if deals_page.active_deals_count > 0 {
                        if let Some(ref mut q) = quota {
                            let prev = q.active_projects_count.unwrap_or(0);
                            q.active_projects_count = Some(prev.max(deals_page.active_deals_count));
                        } else {
                            quota = Some(radar_core::PlatformQuota {
                                available_bids: None,
                                fetched_at: now,
                                active_projects_count: Some(deals_page.active_deals_count),
                                total_bids_count: None,
                                waiting_bids_count: None,
                                max_bids_limit: None,
                            });
                        }
                    }
                }
                Err(err) => {
                    parse_warnings.push(format!("Nafezly deals parse warning: {err}"));
                }
            },
            Err((true, reason)) => {
                outcome = ProposalSyncOutcome::AuthExpired { reason };
            }
            Err((false, reason)) => {
                parse_warnings.push(format!("Nafezly deals cross-check skipped: {reason}"));
            }
        }
    }

    finalize_sync(
        store,
        Platform::Nafezly,
        collected,
        quota,
        outcome,
        None,
        parse_warnings,
    )
}

/// Fetches Kafiil submitted bids and remaining bid quota from `/project/my-bids`
/// via `#14`'s `auth_fetch`, parses responses in pure Rust, and ingests atomically.
pub async fn sync_kafiil_proposals(
    port: &dyn AuthFetchPort,
    store: &DesktopStore,
    now: DateTime<Utc>,
) -> Result<ProposalSyncRunResult, String> {
    let ts = now.timestamp_millis();
    let mut collected = Vec::new();
    let mut quota = None;
    let mut outcome = ProposalSyncOutcome::Full;
    let mut parse_warnings: Vec<String> = Vec::new();

    let max_pages = store
        .get_tuning()
        .map(|t| t.kafiil_bids_max_pages)
        .unwrap_or(KAFIIL_BIDS_MAX_PAGES);
    for page_num in 1..=max_pages {
        let req_id = format!("kafiil-bids-{ts}-p{page_num}");
        let url = if page_num == 1 {
            "https://kafiil.com/project/my-bids".to_string()
        } else {
            format!("https://kafiil.com/project/my-bids?page={page_num}")
        };
        let body = match fetch_ok_body(port, &req_id, Platform::Kafiil, &url).await {
            Ok(body) => body,
            Err((is_auth_expired, reason)) => {
                outcome = if is_auth_expired {
                    ProposalSyncOutcome::AuthExpired { reason }
                } else if page_num == 1 {
                    ProposalSyncOutcome::Failed { error: reason }
                } else {
                    ProposalSyncOutcome::Partial {
                        warning: format!("Kafiil page {page_num} failed: {reason}"),
                    }
                };
                break;
            }
        };

        let parsed = match parse_kafiil_my_bids_page(&body, now) {
            Ok(p) => p,
            Err(err) => {
                outcome = if page_num == 1 {
                    ProposalSyncOutcome::Failed { error: err }
                } else {
                    ProposalSyncOutcome::Partial {
                        warning: format!("Kafiil page {page_num} parse failed: {err}"),
                    }
                };
                break;
            }
        };

        if quota.is_none() {
            quota = parsed.quota;
        }
        let page_empty = parsed.proposals.is_empty();
        let has_next = parsed.has_next_page_hint;
        parse_warnings.extend(parsed.warnings);
        collected.extend(parsed.proposals);

        if page_empty || !has_next {
            break;
        }
    }

    finalize_sync(
        store,
        Platform::Kafiil,
        collected,
        quota,
        outcome,
        None,
        parse_warnings,
    )
}

fn collect_khamsat_candidate_urls(
    store: &DesktopStore,
    notification_urls: &[String],
    max_candidates: usize,
) -> Vec<String> {
    let mut urls = Vec::new();
    let mut seen = HashSet::new();
    let mut push_url = |raw: &str| {
        let trimmed = raw.trim();
        if urls.len() >= max_candidates {
            return;
        }
        if radar_core::is_allowed_auth_fetch(Platform::Khamsat, trimmed, "GET")
            && radar_core::extract_job_id_from_url(Platform::Khamsat, trimmed).is_some()
            && seen.insert(trimmed.to_string())
        {
            urls.push(trimmed.to_string());
        }
    };

    // 1. Khamsat drafts (highest probability of having been submitted).
    if let Ok(drafts) = store.list_drafts() {
        for d in drafts {
            if d.platform != Platform::Khamsat {
                continue;
            }
            if let Some(ext_id) = d.external_job_id.as_deref() {
                if let Ok(Some(job)) = store.get_job_by_composite_key(Platform::Khamsat, ext_id) {
                    push_url(&job.job.url);
                } else {
                    push_url(&format!("https://khamsat.com/requests/{ext_id}"));
                }
            }
        }
    }

    // 2. Notification-discovered request links (best-effort off-Radar proposal discovery, #90).
    for url in notification_urls {
        push_url(url);
    }

    // 3. Existing non-closed Khamsat proposals to refresh status/body.
    if let Ok(props) = store.list_proposals(true) {
        for p in props {
            if p.platform == Platform::Khamsat
                && p.status != ProposalStatus::Closed
                && !p.project_url.trim().is_empty()
            {
                push_url(&p.project_url);
            }
        }
    }

    // 3. Bookmarked and tracked Khamsat requests.
    if let Ok(bookmarked) = store.list_jobs(JobListFilter::Bookmarked, Some(Platform::Khamsat), 10)
    {
        for j in bookmarked {
            push_url(&j.job.url);
        }
    }
    if let Ok(tracked) = store.list_tracked(false) {
        for t in tracked {
            if t.platform == Platform::Khamsat {
                if let Ok(Some(job)) =
                    store.get_job_by_composite_key(Platform::Khamsat, &t.external_id)
                {
                    push_url(&job.job.url);
                } else {
                    push_url(&format!("https://khamsat.com/requests/{}", t.external_id));
                }
            }
        }
    }

    urls
}

/// Verifies the authenticated Khamsat session via `/requests`, extracts the logged-in username,
/// and scans candidate Khamsat request pages (`#proposals li.note`) for proposals authored by
/// the logged-in user, ingesting any matches atomically into `DesktopStore`.
pub async fn sync_khamsat_proposals(
    port: &dyn AuthFetchPort,
    store: &DesktopStore,
    now: DateTime<Utc>,
) -> Result<ProposalSyncRunResult, String> {
    let ts = now.timestamp_millis();
    let req_id = format!("khamsat-session-{ts}");
    let session_html = match fetch_ok_body(
        port,
        &req_id,
        Platform::Khamsat,
        "https://khamsat.com/requests",
    )
    .await
    {
        Ok(body) => body,
        Err((is_auth_expired, reason)) => {
            let outcome = if is_auth_expired {
                ProposalSyncOutcome::AuthExpired { reason }
            } else {
                ProposalSyncOutcome::Failed { error: reason }
            };
            return finalize_sync(
                store,
                Platform::Khamsat,
                Vec::new(),
                None,
                outcome,
                None,
                Vec::new(),
            );
        }
    };

    let Some(username) = parse_khamsat_logged_in_username(&session_html) else {
        return finalize_sync(
            store,
            Platform::Khamsat,
            Vec::new(),
            None,
            ProposalSyncOutcome::AuthExpired {
                reason: "Khamsat session expired — sign in in your browser".to_string(),
            },
            None,
            Vec::new(),
        );
    };

    let mut parse_warnings: Vec<String> = Vec::new();
    let mut notification_urls: Vec<String> = Vec::new();
    let notif_req_id = format!("khamsat-notifs-{ts}");
    match fetch_ok_body(
        port,
        &notif_req_id,
        Platform::Khamsat,
        "https://khamsat.com/notifications",
    )
    .await
    {
        Ok(notif_html) => {
            notification_urls = parse_khamsat_notification_request_urls(&notif_html);
        }
        Err((true, reason)) => {
            return finalize_sync(
                store,
                Platform::Khamsat,
                Vec::new(),
                None,
                ProposalSyncOutcome::AuthExpired { reason },
                None,
                Vec::new(),
            );
        }
        Err((false, reason)) => {
            parse_warnings.push(format!("Khamsat notifications check skipped: {reason}"));
        }
    }

    let max_candidates = store
        .get_tuning()
        .map(|t| t.khamsat_max_candidate_requests as usize)
        .unwrap_or(KHAMSAT_MAX_CANDIDATE_REQUESTS);
    let candidates = collect_khamsat_candidate_urls(store, &notification_urls, max_candidates);
    let mut collected = Vec::new();
    let mut outcome = ProposalSyncOutcome::Full;

    for (idx, url) in candidates.iter().enumerate() {
        let c_req_id = format!("khamsat-req-{ts}-{idx}");
        match fetch_ok_body(port, &c_req_id, Platform::Khamsat, url).await {
            Ok(html) => {
                if let Some(prop) = parse_khamsat_request_my_proposal(&html, url, &username) {
                    collected.push(prop);
                }
            }
            Err((is_auth_expired, reason)) => {
                if is_auth_expired {
                    outcome = ProposalSyncOutcome::AuthExpired { reason };
                    break;
                }
                parse_warnings.push(format!("Khamsat request check failed ({url}): {reason}"));
                if matches!(outcome, ProposalSyncOutcome::Full) {
                    outcome = ProposalSyncOutcome::Partial {
                        warning: format!("Some Khamsat requests could not be checked: {reason}"),
                    };
                }
            }
        }
    }

    finalize_sync(
        store,
        Platform::Khamsat,
        collected,
        None,
        outcome,
        None,
        parse_warnings,
    )
}

/// Primary allowlisted authenticated URL used when launching a closed browser for proposal sync.
pub fn primary_sync_launch_url(platform: Platform) -> &'static str {
    match platform {
        Platform::Mostaql => "https://mostaql.com/dashboard/bids",
        Platform::Nafezly => "https://nafezly.com/my/offers/waiting",
        Platform::Kafiil => "https://kafiil.com/project/my-bids",
        Platform::Khamsat => "https://khamsat.com/requests",
    }
}

/// Dispatches proposal sync for any of the four supported marketplaces (`#13`).
pub async fn sync_platform_proposals(
    platform: Platform,
    port: &dyn AuthFetchPort,
    store: &DesktopStore,
    now: DateTime<Utc>,
) -> Result<ProposalSyncRunResult, String> {
    match platform {
        Platform::Mostaql => sync_mostaql_proposals(port, store, now).await,
        Platform::Nafezly => sync_nafezly_proposals(port, store, now).await,
        Platform::Kafiil => sync_kafiil_proposals(port, store, now).await,
        Platform::Khamsat => sync_khamsat_proposals(port, store, now).await,
    }
}

/// Trigger sent to the automatic background proposal-sync coordinator.
#[derive(Debug, Clone, Copy)]
pub enum ProposalSyncTrigger {
    /// Post-prefill follow-up check for a specific platform after a brief delay.
    DelayedPlatform { platform: Platform, delay: Duration },
    /// Wakes the coordinator live when auto-sync toggle or interval settings change (#94).
    SettingsChanged,
}

fn read_auto_sync_config(store: &DesktopStore) -> (bool, Duration) {
    match store.get_ai_settings() {
        Ok(cfg) => {
            let enabled = cfg.bridge_enabled && cfg.proposal_auto_sync_enabled;
            let mins = clamp_proposal_auto_sync_interval_mins(cfg.proposal_auto_sync_interval_mins);
            (enabled, Duration::from_secs(u64::from(mins) * 60))
        }
        Err(_) => (true, PROPOSAL_AUTO_SYNC_INTERVAL),
    }
}

fn should_auto_sync_platform(store: &DesktopStore, platform: Platform, now: DateTime<Utc>) -> bool {
    if !store.is_platform_enabled(platform).unwrap_or(true) {
        return false;
    }
    if let Ok(st) = store.get_proposal_sync_state(platform) {
        if st.auth_status == ProposalSyncAuthStatus::Expired {
            return false;
        }
        if let Some(last) = st.last_synced_at
            && now.signed_duration_since(last)
                < ChronoDuration::seconds(PROPOSAL_AUTO_SYNC_MIN_STALE_SECS)
        {
            return false;
        }
    }
    true
}

/// Runs automatic background proposal sync across all enabled platforms whenever both the
/// companion extension bridge and **Auto-sync proposals** are enabled, on a configurable
/// periodic interval, and shortly after a Prefill completes. Responds live to
/// [`ProposalSyncTrigger::SettingsChanged`] (#94).
pub async fn run_proposal_sync_coordinator(
    engine: DesktopEngine,
    bridge: BridgeServer,
    gate: ProposalSyncGate,
    trigger_rx: mpsc::UnboundedReceiver<ProposalSyncTrigger>,
    shutdown_rx: watch::Receiver<bool>,
) {
    run_proposal_sync_coordinator_with_timing(
        engine,
        bridge,
        gate,
        trigger_rx,
        shutdown_rx,
        Duration::from_secs(2),
        None,
    )
    .await;
}

/// Configurable-timing variant of [`run_proposal_sync_coordinator`] used by integration tests
/// to exercise initial-connect settle, periodic ticks, and multi-platform delayed triggers
/// deterministically without multi-minute wall-clock sleeps.
#[doc(hidden)]
pub async fn run_proposal_sync_coordinator_with_timing(
    engine: DesktopEngine,
    bridge: BridgeServer,
    gate: ProposalSyncGate,
    mut trigger_rx: mpsc::UnboundedReceiver<ProposalSyncTrigger>,
    mut shutdown_rx: watch::Receiver<bool>,
    initial_settle_delay: Duration,
    periodic_interval_override: Option<Duration>,
) {
    let (mut auto_enabled, cfg_interval) = read_auto_sync_config(&engine.store);
    let mut current_interval = periodic_interval_override.unwrap_or(cfg_interval);
    let mut periodic = tokio::time::interval_at(
        tokio::time::Instant::now() + current_interval,
        current_interval,
    );
    periodic.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let mut initial_connect_synced = false;
    let mut pending_delayed: BTreeMap<Platform, tokio::time::Instant> = BTreeMap::new();

    loop {
        if *shutdown_rx.borrow() {
            break;
        }

        if !auto_enabled {
            pending_delayed.clear();
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
                maybe_trigger = trigger_rx.recv() => {
                    let Some(trigger) = maybe_trigger else {
                        break;
                    };
                    match trigger {
                        ProposalSyncTrigger::SettingsChanged => {
                            let (next_enabled, next_interval) = read_auto_sync_config(&engine.store);
                            if next_interval != current_interval {
                                current_interval = next_interval;
                                periodic = tokio::time::interval_at(
                                    tokio::time::Instant::now() + current_interval,
                                    current_interval,
                                );
                                periodic.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                            }
                            if next_enabled && !auto_enabled {
                                initial_connect_synced = false;
                            }
                            auto_enabled = next_enabled;
                        }
                        ProposalSyncTrigger::DelayedPlatform { platform, delay } if delay.is_zero() => {
                            let bridge_enabled = engine
                                .store
                                .get_ai_settings()
                                .map(|cfg| cfg.bridge_enabled)
                                .unwrap_or(true);
                            if bridge_enabled && bridge.is_connected() {
                                run_auto_sync_cycle(&engine, &bridge, &gate, [platform], true).await;
                            }
                        }
                        ProposalSyncTrigger::DelayedPlatform { .. } => {}
                    }
                }
            }
            continue;
        }

        if !bridge.is_connected() {
            initial_connect_synced = false;
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
                _ = bridge.wait_connected_forever() => {}
                maybe_trigger = trigger_rx.recv() => {
                    let Some(trigger) = maybe_trigger else {
                        break;
                    };
                    match trigger {
                        ProposalSyncTrigger::SettingsChanged => {
                            let (next_enabled, next_interval) = read_auto_sync_config(&engine.store);
                            if next_interval != current_interval {
                                current_interval = next_interval;
                                periodic = tokio::time::interval_at(
                                    tokio::time::Instant::now() + current_interval,
                                    current_interval,
                                );
                                periodic.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                            }
                            auto_enabled = next_enabled;
                        }
                        ProposalSyncTrigger::DelayedPlatform { platform, delay } => {
                            let deadline = tokio::time::Instant::now() + delay;
                            pending_delayed
                                .entry(platform)
                                .and_modify(|existing| {
                                    if deadline < *existing {
                                        *existing = deadline;
                                    }
                                })
                                .or_insert(deadline);
                        }
                    }
                    continue;
                }
            }
        }

        if auto_enabled && !initial_connect_synced && bridge.is_connected() {
            initial_connect_synced = true;
            // Brief settle pause so the extension finishes post-auth startup cleanly.
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
                _ = tokio::time::sleep(initial_settle_delay) => {}
            }
            let (still_enabled, cfg_interval) = read_auto_sync_config(&engine.store);
            let next_interval = periodic_interval_override.unwrap_or(cfg_interval);
            auto_enabled = still_enabled;
            if next_interval != current_interval {
                current_interval = next_interval;
                periodic = tokio::time::interval_at(
                    tokio::time::Instant::now() + current_interval,
                    current_interval,
                );
                periodic.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            }
            if auto_enabled && bridge.is_connected() {
                run_auto_sync_cycle(&engine, &bridge, &gate, Platform::ALL, false).await;
            }
            continue;
        }

        let next_delayed = pending_delayed
            .iter()
            .min_by_key(|(_, deadline)| **deadline)
            .map(|(platform, deadline)| (*platform, *deadline));

        let delayed_sleep = async {
            match next_delayed {
                Some((_, deadline)) => tokio::time::sleep_until(deadline).await,
                None => std::future::pending::<()>().await,
            }
        };

        tokio::select! {
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    break;
                }
            }
            _ = periodic.tick() => {
                let (still_enabled, _) = read_auto_sync_config(&engine.store);
                auto_enabled = still_enabled;
                if auto_enabled && bridge.is_connected() {
                    run_auto_sync_cycle(&engine, &bridge, &gate, Platform::ALL, false).await;
                }
            }
            _ = delayed_sleep => {
                if let Some((platform, _)) = next_delayed {
                    pending_delayed.remove(&platform);
                    let (still_enabled, _) = read_auto_sync_config(&engine.store);
                    auto_enabled = still_enabled;
                    if auto_enabled && bridge.is_connected() {
                        run_auto_sync_cycle(&engine, &bridge, &gate, [platform], true).await;
                    }
                }
            }
            maybe_trigger = trigger_rx.recv() => {
                let Some(trigger) = maybe_trigger else {
                    break;
                };
                match trigger {
                    ProposalSyncTrigger::DelayedPlatform { platform, delay } => {
                        if delay.is_zero() {
                            pending_delayed.remove(&platform);
                            if bridge.is_connected() {
                                run_auto_sync_cycle(&engine, &bridge, &gate, [platform], true).await;
                            }
                        } else {
                            let deadline = tokio::time::Instant::now() + delay;
                            pending_delayed
                                .entry(platform)
                                .and_modify(|existing| {
                                    if deadline < *existing {
                                        *existing = deadline;
                                    }
                                })
                                .or_insert(deadline);
                        }
                    }
                    ProposalSyncTrigger::SettingsChanged => {
                        let (next_enabled, next_interval) = read_auto_sync_config(&engine.store);
                        if next_interval != current_interval {
                            current_interval = next_interval;
                            periodic = tokio::time::interval_at(
                                tokio::time::Instant::now() + current_interval,
                                current_interval,
                            );
                            periodic.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                        }
                        if !next_enabled {
                            pending_delayed.clear();
                        } else if !auto_enabled {
                            initial_connect_synced = false;
                        }
                        auto_enabled = next_enabled;
                    }
                }
            }
        }
    }
}

async fn run_auto_sync_cycle<I>(
    engine: &DesktopEngine,
    bridge: &BridgeServer,
    gate: &ProposalSyncGate,
    platforms: I,
    force_even_if_recent: bool,
) where
    I: IntoIterator<Item = Platform>,
{
    let mut join_set = tokio::task::JoinSet::new();
    for platform in platforms {
        if !bridge.is_connected() {
            break;
        }
        let now = Utc::now();
        if !force_even_if_recent && !should_auto_sync_platform(&engine.store, platform, now) {
            continue;
        }
        let Some(permit) = gate.try_acquire(platform) else {
            debug!(platform = %platform.as_str(), "skipping auto proposal sync: already in flight");
            continue;
        };
        let store = engine.store.clone();
        let port = bridge.clone();
        join_set.spawn(async move {
            let _permit = permit;
            (
                platform,
                sync_platform_proposals(platform, &port, &store, now).await,
            )
        });
    }

    let mut changed = false;
    while let Some(joined) = join_set.join_next().await {
        if let Ok((platform, res)) = joined {
            match res {
                Ok(run) => {
                    info!(
                        platform = %platform.as_str(),
                        inserted = run.ingest.inserted,
                        updated = run.ingest.updated,
                        outcome = ?run.outcome,
                        "background proposal sync finished"
                    );
                    changed = true;
                }
                Err(err) => {
                    warn!(platform = %platform.as_str(), error = %err, "background proposal sync error");
                }
            }
        }
    }
    if changed {
        engine.notify_ui_domains(crate::engine::UiDirty::PROPOSALS | crate::engine::UiDirty::JOBS);
    }
}

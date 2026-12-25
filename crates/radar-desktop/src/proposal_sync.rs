use crate::bridge::{AuthFetchDispatchResult, BridgeServer};
use crate::engine::DesktopEngine;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use radar_core::{
    AuthFetchStatus, IngestResult, Platform, ProposalStatus, ProposalSyncAuthStatus,
    ProposalSyncOutcome, ProposalSyncPayload, ProposalSyncState, parse_kafiil_my_bids_page,
    parse_khamsat_logged_in_username, parse_khamsat_request_my_proposal, parse_mostaql_bids_page,
    parse_mostaql_homepage_quota, parse_nafezly_dashboard_offer_counts, parse_nafezly_offers_page,
};
use radar_storage::{DesktopStore, JobListFilter};
use std::collections::HashSet;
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

    for page_num in 1..=MOSTAQL_BIDS_MAX_PAGES {
        let req_id = format!("mostaql-bids-{ts}-p{page_num}");
        let url = format!("https://mostaql.com/dashboard/bids?page={page_num}");
        let resp = port.auth_fetch(&req_id, Platform::Mostaql, &url).await;

        let body = match resp {
            AuthFetchDispatchResult::Response {
                status: AuthFetchStatus::Ok,
                login_detected: false,
                challenge_detected: false,
                body: Some(body),
                ..
            } => body,
            other => {
                let (is_auth_expired, reason) = classify_auth_fetch_error(Platform::Mostaql, other);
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

        if raw_len == 0 {
            break;
        }
        if let Some(has_next) = next_hint
            && !has_next
        {
            break;
        }
        if let Some(total) = total_count
            && collected.len() >= total as usize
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
        match port
            .auth_fetch(&q_req_id, Platform::Mostaql, "https://mostaql.com/")
            .await
        {
            AuthFetchDispatchResult::Response {
                status: AuthFetchStatus::Ok,
                login_detected: false,
                challenge_detected: false,
                body: Some(html),
                ..
            } => {
                if let Some(parsed_q) = parse_mostaql_homepage_quota(&html, now) {
                    quota = Some(parsed_q);
                } else {
                    quota_warning = Some(
                        "Could not read available bids count from Mostaql homepage.".to_string(),
                    );
                }
            }
            other => {
                let (_, reason) = classify_auth_fetch_error(Platform::Mostaql, other);
                quota_warning = Some(format!("Quota refresh failed: {reason}"));
            }
        }
    }

    let payload = ProposalSyncPayload {
        platform: Platform::Mostaql,
        proposals: collected,
        quota,
        outcome: outcome.clone(),
        quota_warning,
    };
    let mut ingest = store
        .ingest_synced_proposals(&payload)
        .map_err(|e| e.to_string())?;
    ingest.warnings.extend(parse_warnings);
    let sync_state = store
        .get_proposal_sync_state(Platform::Mostaql)
        .map_err(|e| e.to_string())?;

    Ok(ProposalSyncRunResult {
        ingest,
        sync_state,
        outcome,
    })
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
    let mut outcome = ProposalSyncOutcome::Full;
    let mut parse_warnings: Vec<String> = Vec::new();
    let mut any_page_succeeded = false;

    // Fast path: fetch Nafezly's authenticated dashboard (1 request) to read exact offer counts
    // per bucket and skip empty `/my/offers/*` pages entirely.
    let mut buckets_to_fetch: Vec<(&str, ProposalStatus)> = ALL_BUCKETS.to_vec();
    let dash_req_id = format!("nafezly-dash-{ts}");
    match port
        .auth_fetch(&dash_req_id, Platform::Nafezly, "https://nafezly.com/")
        .await
    {
        AuthFetchDispatchResult::Response {
            status: AuthFetchStatus::Ok,
            login_detected: false,
            challenge_detected: false,
            body: Some(dash_html),
            ..
        } => {
            if let Some(counts) = parse_nafezly_dashboard_offer_counts(&dash_html) {
                any_page_succeeded = true;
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
        other => {
            let (is_auth_expired, reason) = classify_auth_fetch_error(Platform::Nafezly, other);
            if is_auth_expired {
                outcome = ProposalSyncOutcome::AuthExpired { reason };
                buckets_to_fetch.clear();
            }
            // On non-auth dashboard errors, fall back to fetching `/my/offers/*` directly.
        }
    }

    'buckets: for (bucket, default_status) in buckets_to_fetch {
        for page_num in 1..=NAFEZLY_OFFERS_MAX_PAGES {
            let req_id = format!("nafezly-offers-{ts}-{bucket}-p{page_num}");
            let url = if page_num == 1 {
                format!("https://nafezly.com/my/offers/{bucket}")
            } else {
                format!("https://nafezly.com/my/offers/{bucket}?page={page_num}")
            };
            let resp = port.auth_fetch(&req_id, Platform::Nafezly, &url).await;
            let body = match resp {
                AuthFetchDispatchResult::Response {
                    status: AuthFetchStatus::Ok,
                    login_detected: false,
                    challenge_detected: false,
                    body: Some(body),
                    ..
                } => body,
                other => {
                    let (is_auth_expired, reason) =
                        classify_auth_fetch_error(Platform::Nafezly, other);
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

    let payload = ProposalSyncPayload {
        platform: Platform::Nafezly,
        proposals: collected,
        quota: None,
        outcome: outcome.clone(),
        quota_warning: None,
    };
    let mut ingest = store
        .ingest_synced_proposals(&payload)
        .map_err(|e| e.to_string())?;
    ingest.warnings.extend(parse_warnings);
    let sync_state = store
        .get_proposal_sync_state(Platform::Nafezly)
        .map_err(|e| e.to_string())?;

    Ok(ProposalSyncRunResult {
        ingest,
        sync_state,
        outcome,
    })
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

    for page_num in 1..=KAFIIL_BIDS_MAX_PAGES {
        let req_id = format!("kafiil-bids-{ts}-p{page_num}");
        let url = if page_num == 1 {
            "https://kafiil.com/project/my-bids".to_string()
        } else {
            format!("https://kafiil.com/project/my-bids?page={page_num}")
        };
        let resp = port.auth_fetch(&req_id, Platform::Kafiil, &url).await;
        let body = match resp {
            AuthFetchDispatchResult::Response {
                status: AuthFetchStatus::Ok,
                login_detected: false,
                challenge_detected: false,
                body: Some(body),
                ..
            } => body,
            other => {
                let (is_auth_expired, reason) = classify_auth_fetch_error(Platform::Kafiil, other);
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

    let payload = ProposalSyncPayload {
        platform: Platform::Kafiil,
        proposals: collected,
        quota,
        outcome: outcome.clone(),
        quota_warning: None,
    };
    let mut ingest = store
        .ingest_synced_proposals(&payload)
        .map_err(|e| e.to_string())?;
    ingest.warnings.extend(parse_warnings);
    let sync_state = store
        .get_proposal_sync_state(Platform::Kafiil)
        .map_err(|e| e.to_string())?;

    Ok(ProposalSyncRunResult {
        ingest,
        sync_state,
        outcome,
    })
}

fn collect_khamsat_candidate_urls(store: &DesktopStore) -> Vec<String> {
    let mut urls = Vec::new();
    let mut seen = HashSet::new();
    let mut push_url = |raw: &str| {
        let trimmed = raw.trim();
        if urls.len() >= KHAMSAT_MAX_CANDIDATE_REQUESTS {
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

    // 2. Existing non-closed Khamsat proposals to refresh status/body.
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
    let session_resp = port
        .auth_fetch(&req_id, Platform::Khamsat, "https://khamsat.com/requests")
        .await;

    let session_html = match session_resp {
        AuthFetchDispatchResult::Response {
            status: AuthFetchStatus::Ok,
            login_detected: false,
            challenge_detected: false,
            body: Some(body),
            ..
        } => body,
        other => {
            let (is_auth_expired, reason) = classify_auth_fetch_error(Platform::Khamsat, other);
            let outcome = if is_auth_expired {
                ProposalSyncOutcome::AuthExpired { reason }
            } else {
                ProposalSyncOutcome::Failed { error: reason }
            };
            let payload = ProposalSyncPayload {
                platform: Platform::Khamsat,
                proposals: Vec::new(),
                quota: None,
                outcome: outcome.clone(),
                quota_warning: None,
            };
            let ingest = store
                .ingest_synced_proposals(&payload)
                .map_err(|e| e.to_string())?;
            let sync_state = store
                .get_proposal_sync_state(Platform::Khamsat)
                .map_err(|e| e.to_string())?;
            return Ok(ProposalSyncRunResult {
                ingest,
                sync_state,
                outcome,
            });
        }
    };

    let Some(username) = parse_khamsat_logged_in_username(&session_html) else {
        let outcome = ProposalSyncOutcome::AuthExpired {
            reason: "Khamsat session expired — sign in in your browser".to_string(),
        };
        let payload = ProposalSyncPayload {
            platform: Platform::Khamsat,
            proposals: Vec::new(),
            quota: None,
            outcome: outcome.clone(),
            quota_warning: None,
        };
        let ingest = store
            .ingest_synced_proposals(&payload)
            .map_err(|e| e.to_string())?;
        let sync_state = store
            .get_proposal_sync_state(Platform::Khamsat)
            .map_err(|e| e.to_string())?;
        return Ok(ProposalSyncRunResult {
            ingest,
            sync_state,
            outcome,
        });
    };

    let candidates = collect_khamsat_candidate_urls(store);
    let mut collected = Vec::new();
    let mut outcome = ProposalSyncOutcome::Full;
    let mut parse_warnings: Vec<String> = Vec::new();

    for (idx, url) in candidates.iter().enumerate() {
        let c_req_id = format!("khamsat-req-{ts}-{idx}");
        let resp = port.auth_fetch(&c_req_id, Platform::Khamsat, url).await;
        match resp {
            AuthFetchDispatchResult::Response {
                status: AuthFetchStatus::Ok,
                login_detected: false,
                challenge_detected: false,
                body: Some(html),
                ..
            } => {
                if let Some(prop) = parse_khamsat_request_my_proposal(&html, url, &username) {
                    collected.push(prop);
                }
            }
            other => {
                let (is_auth_expired, reason) = classify_auth_fetch_error(Platform::Khamsat, other);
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

    let payload = ProposalSyncPayload {
        platform: Platform::Khamsat,
        proposals: collected,
        quota: None,
        outcome: outcome.clone(),
        quota_warning: None,
    };
    let mut ingest = store
        .ingest_synced_proposals(&payload)
        .map_err(|e| e.to_string())?;
    ingest.warnings.extend(parse_warnings);
    let sync_state = store
        .get_proposal_sync_state(Platform::Khamsat)
        .map_err(|e| e.to_string())?;

    Ok(ProposalSyncRunResult {
        ingest,
        sync_state,
        outcome,
    })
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
}

fn should_auto_sync_platform(store: &DesktopStore, platform: Platform, now: DateTime<Utc>) -> bool {
    if let Ok(prefs) = store.list_platform_preferences()
        && let Some(pref) = prefs.iter().find(|p| p.platform == platform)
        && !pref.enabled
    {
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

/// Runs automatic background proposal sync across all enabled platforms whenever the companion
/// extension is connected, on a gentle periodic interval, and shortly after a Prefill completes.
pub async fn run_proposal_sync_coordinator(
    engine: DesktopEngine,
    bridge: BridgeServer,
    gate: ProposalSyncGate,
    mut trigger_rx: mpsc::UnboundedReceiver<ProposalSyncTrigger>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let mut periodic = tokio::time::interval(PROPOSAL_AUTO_SYNC_INTERVAL);
    periodic.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    // Consume the immediate first tick; initial sync runs reactively as soon as bridge connects.
    periodic.tick().await;

    let mut initial_connect_synced = false;

    loop {
        if *shutdown_rx.borrow() {
            break;
        }

        if !bridge.is_connected() {
            initial_connect_synced = false;
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
                connected = bridge.wait_connected(Duration::from_secs(30)) => {
                    if !connected {
                        continue;
                    }
                }
                _ = trigger_rx.recv() => {
                    // Wait until extension connects before syncing.
                    continue;
                }
            }
        }

        if !initial_connect_synced && bridge.is_connected() {
            initial_connect_synced = true;
            // Brief settle pause so the extension finishes post-auth startup cleanly.
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
                _ = tokio::time::sleep(Duration::from_secs(2)) => {}
            }
            if bridge.is_connected() {
                run_auto_sync_cycle(&engine, &bridge, &gate, Platform::ALL, false).await;
            }
        }

        tokio::select! {
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    break;
                }
            }
            _ = periodic.tick() => {
                if bridge.is_connected() {
                    run_auto_sync_cycle(&engine, &bridge, &gate, Platform::ALL, false).await;
                }
            }
            maybe_trigger = trigger_rx.recv() => {
                let Some(trigger) = maybe_trigger else {
                    break;
                };
                match trigger {
                    ProposalSyncTrigger::DelayedPlatform { platform, delay } => {
                        tokio::select! {
                            _ = shutdown_rx.changed() => {
                                if *shutdown_rx.borrow() {
                                    break;
                                }
                            }
                            _ = tokio::time::sleep(delay) => {}
                        }
                        if bridge.is_connected() {
                            run_auto_sync_cycle(&engine, &bridge, &gate, [platform], true).await;
                        }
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
        engine.notify_ui();
    }
}

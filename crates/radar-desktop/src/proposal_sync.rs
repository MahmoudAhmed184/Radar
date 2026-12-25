use crate::bridge::{AuthFetchDispatchResult, BridgeServer};
use chrono::{DateTime, Utc};
use radar_core::{
    AuthFetchStatus, IngestResult, Platform, ProposalSyncOutcome, ProposalSyncPayload,
    ProposalSyncState, parse_mostaql_bids_page, parse_mostaql_homepage_quota,
};
use radar_storage::DesktopStore;
use std::future::Future;
use std::pin::Pin;

pub const MOSTAQL_BIDS_MAX_PAGES: u32 = 20;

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

/// Summary returned after running [`sync_mostaql_proposals`].
#[derive(Debug, Clone)]
pub struct ProposalSyncRunResult {
    pub ingest: IngestResult,
    pub sync_state: ProposalSyncState,
    pub outcome: ProposalSyncOutcome,
}

fn classify_auth_fetch_error(res: AuthFetchDispatchResult) -> (bool, String) {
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
                        "Mostaql session expired — sign in in your browser".into()
                    }),
                );
            }
            if challenge_detected || status == AuthFetchStatus::ChallengeRequired {
                return (
                    false,
                    error
                        .unwrap_or_else(|| "Mostaql requested a browser verification check".into()),
                );
            }
            if status == AuthFetchStatus::PermissionRequired {
                return (
                    false,
                    error.unwrap_or_else(|| {
                        "Grant Mostaql permission in the Radar Companion popup".into()
                    }),
                );
            }
            if status == AuthFetchStatus::RateLimited {
                return (
                    false,
                    error.unwrap_or_else(|| "Mostaql rate-limited the request (HTTP 429)".into()),
                );
            }
            if let Some(msg) = error.filter(|m| !m.trim().is_empty()) {
                (false, msg)
            } else if let Some(code) = http_status {
                (false, format!("HTTP {code} while fetching Mostaql bids"))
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
                let (is_auth_expired, reason) = classify_auth_fetch_error(other);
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
                let (_, reason) = classify_auth_fetch_error(other);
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

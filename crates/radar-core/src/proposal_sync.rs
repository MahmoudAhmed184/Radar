use crate::model::Platform;
use crate::platforms::{element_text, parse_datetime_opt, resolve_platform_url, selector};
use crate::proposal::{ProposalRecord, ProposalStatus};
use crate::text::{
    clean_display_text, fold_digits, normalize_text, parse_budget_details, parse_duration_days,
};
use chrono::{DateTime, Duration, Utc};
use regex::Regex;
use scraper::{ElementRef, Html, Selector};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::str::FromStr;
use std::sync::LazyLock;
use url::Url;

static MOSTAQL_BASE_URL: LazyLock<Url> =
    LazyLock::new(|| Url::parse("https://mostaql.com").expect("valid mostaql base url"));
static MOSTAQL_JOB_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"/projects?/(\d+)").expect("valid mostaql job id regex"));
static KHAMSAT_JOB_ID_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"/(?:community/)?requests/(\d+)").expect("valid khamsat job id regex")
});
static NAFEZLY_JOB_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"/project/(\d+)").expect("valid nafezly job id regex"));
static KAFIIL_JOB_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"/project/(\d+)").expect("valid kafiil job id regex"));
static FIRST_UINT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(\d+)").expect("valid uint regex"));
static FIRST_NUMBER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(\d+(?:\.\d+)?)").expect("valid number regex"));

static BID_ROW_SEL: LazyLock<Selector> = LazyLock::new(|| selector("tr.bid-row"));
static TR_SEL: LazyLock<Selector> = LazyLock::new(|| selector("tr"));
static TITLE_LINK_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("h2 a, a[href*='/project/']:not([href*='create'])"));
static STATUS_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("[class*='label-prj-'], [class*='label-bid-'], .label, .badge"));
static TIME_DT_SEL: LazyLock<Selector> = LazyLock::new(|| selector("time[datetime]"));
static META_LI_SEL: LazyLock<Selector> = LazyLock::new(|| selector(".project__meta li"));
static MONEY_ICON_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector(".fa-money, .fa-dollar, [data-type='bid-amount']"));
static TIME_SEL: LazyLock<Selector> = LazyLock::new(|| selector("time"));
static BID_BODY_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector(".bid__brief, .bid-details, p.bid-text"));
static NEXT_PAGE_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("a[rel='next'], a[href*='dashboard/bids'][href*='page=']"));
static QUOTA_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("a[href*='dashboard/bids'] .text-alpha"));

/// Persisted authentication/sync status for `proposal_sync_state` (`#13`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProposalSyncAuthStatus {
    #[default]
    NotConnected,
    Ok,
    Expired,
    Error,
}

impl ProposalSyncAuthStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            ProposalSyncAuthStatus::NotConnected => "not_connected",
            ProposalSyncAuthStatus::Ok => "ok",
            ProposalSyncAuthStatus::Expired => "expired",
            ProposalSyncAuthStatus::Error => "error",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            ProposalSyncAuthStatus::NotConnected => "Not connected",
            ProposalSyncAuthStatus::Ok => "Connected",
            ProposalSyncAuthStatus::Expired => "Session expired",
            ProposalSyncAuthStatus::Error => "Sync failed",
        }
    }
}

impl FromStr for ProposalSyncAuthStatus {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "not_connected" => Ok(ProposalSyncAuthStatus::NotConnected),
            "ok" => Ok(ProposalSyncAuthStatus::Ok),
            "expired" => Ok(ProposalSyncAuthStatus::Expired),
            "error" => Ok(ProposalSyncAuthStatus::Error),
            other => Err(format!("unknown proposal sync auth status: {other}")),
        }
    }
}

/// Snapshot row from local desktop SQLite `proposal_sync_state` (`#13`, ADR 0001).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposalSyncState {
    pub platform: Platform,
    pub auth_status: ProposalSyncAuthStatus,
    pub last_attempted_at: Option<DateTime<Utc>>,
    pub last_synced_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    pub available_bids: Option<u32>,
    pub active_projects_count: Option<u32>,
    pub quota_fetched_at: Option<DateTime<Utc>>,
    pub quota_warning: Option<String>,
}

impl ProposalSyncState {
    pub fn not_connected(platform: Platform) -> Self {
        Self {
            platform,
            auth_status: ProposalSyncAuthStatus::NotConnected,
            last_attempted_at: None,
            last_synced_at: None,
            last_error: None,
            available_bids: None,
            active_projects_count: None,
            quota_fetched_at: None,
            quota_warning: None,
        }
    }
}

/// Outcome of a platform proposal sync run (`#13`, ADR 0001).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProposalSyncOutcome {
    Full,
    Partial { warning: String },
    AuthExpired { reason: String },
    Failed { error: String },
}

/// Transport-agnostic synced proposal row fed into `DesktopStore::ingest_synced_proposals`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyncedProposal {
    pub external_bid_id: Option<String>,
    pub external_job_id: Option<String>,
    pub project_title: Option<String>,
    pub project_url: Option<String>,
    pub status: ProposalStatus,
    pub raw_status: Option<String>,
    pub bid_amount: Option<f64>,
    pub currency: Option<String>,
    pub duration_days: Option<u32>,
    pub body: Option<String>,
    pub submitted_at: Option<DateTime<Utc>>,
}

/// Optional platform quota snapshot (Mostaql 30-day rolling bids; `None` on other platforms).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformQuota {
    pub available_bids: u32,
    pub fetched_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_projects_count: Option<u32>,
}

/// Normalized batch handed to `DesktopStore::ingest_synced_proposals`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProposalSyncPayload {
    pub platform: Platform,
    pub proposals: Vec<SyncedProposal>,
    pub quota: Option<PlatformQuota>,
    pub outcome: ProposalSyncOutcome,
    pub quota_warning: Option<String>,
}

/// Transactional summary returned by `DesktopStore::ingest_synced_proposals`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IngestResult {
    pub inserted: usize,
    pub updated: usize,
    pub skipped: usize,
    pub warnings: Vec<String>,
}

/// Result of parsing a single Mostaql `/dashboard/bids` page payload.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MostaqlBidsPage {
    pub proposals: Vec<SyncedProposal>,
    pub total_count: Option<u32>,
    pub raw_collection_len: usize,
    pub has_next_page_hint: Option<bool>,
    pub warnings: Vec<String>,
}

/// Computed Mostaql 30-day rolling quota metrics for Applications UI (`#13`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MostaqlQuotaSummary {
    pub used_30d: usize,
    pub available_bids: Option<u32>,
    pub quota_fetched_at: Option<DateTime<Utc>>,
    pub quota_warning: Option<String>,
    pub next_slot_at: Option<DateTime<Utc>>,
}

/// Computed summary strip counts for visible (non-hidden) Sent applications (`#13`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ApplicationsSummary {
    pub total: usize,
    pub last_24h: usize,
    pub counts: BTreeMap<String, usize>,
}

fn platform_expected_host(platform: Platform) -> &'static str {
    match platform {
        Platform::Mostaql => "mostaql.com",
        Platform::Khamsat => "khamsat.com",
        Platform::Nafezly => "nafezly.com",
        Platform::Kafiil => "kafiil.com",
    }
}

fn host_matches_platform(host: &str, expected: &str) -> bool {
    let h = host.trim().to_ascii_lowercase();
    h == expected || h == format!("www.{expected}")
}

fn is_create_project_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower == "/project/create"
        || lower.starts_with("/project/create/")
        || lower == "/projects/create"
        || lower.starts_with("/projects/create/")
}

/// Extracts the bare numeric job ID matching `jobs.external_id` using the exact regexes
/// from Radar's four platform scrapers. Accepts absolute `http`/`https` URLs on the matching
/// platform host (or `www.`), or relative paths beginning with `/`.
pub fn extract_job_id_from_url(platform: Platform, raw_url: &str) -> Option<String> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() {
        return None;
    }

    let path = if trimmed.starts_with('/') {
        if trimmed.starts_with("//") {
            return None;
        }
        trimmed.split(['?', '#']).next().unwrap_or(trimmed)
    } else {
        let parsed = Url::parse(trimmed).ok()?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return None;
        }
        if !parsed.username().is_empty() || parsed.password().is_some() {
            return None;
        }
        let host = parsed.host_str()?;
        if !host_matches_platform(host, platform_expected_host(platform)) {
            return None;
        }
        let p = parsed.path();
        if is_create_project_path(p) {
            return None;
        }
        return match platform {
            Platform::Mostaql => MOSTAQL_JOB_ID_RE.captures(p),
            Platform::Khamsat => KHAMSAT_JOB_ID_RE.captures(p),
            Platform::Nafezly => NAFEZLY_JOB_ID_RE.captures(p),
            Platform::Kafiil => KAFIIL_JOB_ID_RE.captures(p),
        }
        .map(|caps| caps[1].to_string());
    };

    if is_create_project_path(path) {
        return None;
    }

    match platform {
        Platform::Mostaql => MOSTAQL_JOB_ID_RE.captures(path),
        Platform::Khamsat => KHAMSAT_JOB_ID_RE.captures(path),
        Platform::Nafezly => NAFEZLY_JOB_ID_RE.captures(path),
        Platform::Kafiil => KAFIIL_JOB_ID_RE.captures(path),
    }
    .map(|caps| caps[1].to_string())
}

/// Normalizes Arabic or English platform proposal statuses into canonical `ProposalStatus`.
/// Unrecognized non-empty labels map to `ProposalStatus::Unknown` so callers can keep `raw_status`
/// verbatim. When `raw` is empty/missing, returns `Pending` only if `active_default` is true.
pub fn normalize_proposal_status(raw: Option<&str>, active_default: bool) -> ProposalStatus {
    let Some(text) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return if active_default {
            ProposalStatus::Pending
        } else {
            ProposalStatus::Unknown
        };
    };

    let norm = normalize_text(text);
    if norm.is_empty() {
        return if active_default {
            ProposalStatus::Pending
        } else {
            ProposalStatus::Unknown
        };
    }

    if norm.contains("سحب") || norm.contains("منسحب") || norm.contains("withdrawn") {
        ProposalStatus::Withdrawn
    } else if norm.contains("ملغي") || norm.contains("cancel") {
        ProposalStatus::Cancelled
    } else if norm.contains("مستبعد") || norm.contains("excluded") {
        ProposalStatus::Excluded
    } else if norm.contains("مكتمل") || norm.contains("completed") {
        ProposalStatus::Completed
    } else if norm.contains("قيد التنفيذ") || norm.contains("جاري") || norm.contains("in progress")
    {
        ProposalStatus::InProgress
    } else if norm.contains("مغلق") || norm.contains("closed") {
        ProposalStatus::Closed
    } else if norm.contains("انتظار")
        || norm.contains("موافقه")
        || norm.contains("pending")
        || norm.contains("awaiting")
    {
        ProposalStatus::Pending
    } else {
        ProposalStatus::Unknown
    }
}

fn value_to_id_string(val: Option<&Value>) -> Option<String> {
    match val? {
        Value::String(s) => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        }
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn value_to_u32(val: Option<&Value>) -> Option<u32> {
    match val? {
        Value::Number(n) => n.as_u64().and_then(|v| u32::try_from(v).ok()),
        Value::String(s) => {
            let folded = fold_digits(s);
            let caps = FIRST_UINT_RE.captures(&folded)?;
            caps[1].parse::<u32>().ok()
        }
        _ => None,
    }
}

fn extract_bid_id_from_row(row: ElementRef<'_>) -> Option<String> {
    for attr in ["data-bid", "data-bid-id", "data-id"] {
        if let Some(val) = row.value().attr(attr).map(str::trim)
            && !val.is_empty()
        {
            return Some(val.to_string());
        }
    }
    if let Some(id_attr) = row.value().attr("id").map(str::trim) {
        if let Some(rest) = id_attr.strip_prefix("bid-") {
            let trimmed = rest.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
        if let Some(caps) = FIRST_UINT_RE.captures(id_attr) {
            return Some(caps[1].to_string());
        }
    }
    None
}

fn parse_mostaql_bid_amount(text: &str) -> (Option<f64>, Option<String>) {
    let cleaned = clean_display_text(text);
    if cleaned.is_empty() {
        return (None, None);
    }
    let parsed = parse_budget_details(&cleaned);
    if let Some(amount) = parsed.min.or(parsed.max) {
        return (
            Some(amount),
            Some(parsed.currency.unwrap_or_else(|| "USD".to_string())),
        );
    }
    let folded = fold_digits(&cleaned).replace(',', "");
    if let Some(caps) = FIRST_NUMBER_RE.captures(&folded)
        && let Ok(val) = caps[1].parse::<f64>()
        && val.is_finite()
        && val > 0.0
    {
        return (
            Some(val),
            Some(parsed.currency.unwrap_or_else(|| "USD".to_string())),
        );
    }
    (None, parsed.currency)
}

fn parse_mostaql_bid_row(
    row: ElementRef<'_>,
    json_bid_id: Option<String>,
    row_label: &str,
) -> Result<SyncedProposal, String> {
    let external_bid_id = json_bid_id.or_else(|| extract_bid_id_from_row(row));

    let link = row
        .select(&TITLE_LINK_SEL)
        .next()
        .ok_or_else(|| format!("{row_label}: missing project link"))?;
    let href = link
        .value()
        .attr("href")
        .ok_or_else(|| format!("{row_label}: missing project href"))?;
    let project_url = resolve_platform_url(&MOSTAQL_BASE_URL, "mostaql.com", Some(href))
        .ok_or_else(|| format!("{row_label}: invalid Mostaql project URL '{href}'"))?;
    let parsed_url = Url::parse(&project_url)
        .map_err(|e| format!("{row_label}: invalid URL '{project_url}': {e}"))?;
    if !parsed_url
        .host_str()
        .is_some_and(|h| host_matches_platform(h, "mostaql.com"))
        || is_create_project_path(parsed_url.path())
    {
        return Err(format!(
            "{row_label}: URL '{project_url}' is not a valid Mostaql project path"
        ));
    }
    let external_job_id = extract_job_id_from_url(Platform::Mostaql, &project_url)
        .ok_or_else(|| format!("{row_label}: could not extract job ID from '{project_url}'"))?;

    let title_clean = clean_display_text(&element_text(link));
    let project_title = (!title_clean.is_empty()).then_some(title_clean);

    let raw_status = row
        .select(&STATUS_SEL)
        .next()
        .map(|el| clean_display_text(&element_text(el)))
        .filter(|s| !s.is_empty());
    let status = normalize_proposal_status(raw_status.as_deref(), false);

    let submitted_at = row
        .select(&TIME_DT_SEL)
        .next()
        .and_then(|el| parse_datetime_opt(el.value().attr("datetime")));

    let mut bid_amount = None;
    let mut currency = None;
    let mut duration_days = None;
    for li in row.select(&META_LI_SEL) {
        if bid_amount.is_none() && li.select(&MONEY_ICON_SEL).next().is_some() {
            let (amt, cur) = parse_mostaql_bid_amount(&element_text(li));
            bid_amount = amt;
            currency = cur;
            continue;
        }
        if duration_days.is_none() && li.select(&TIME_SEL).next().is_none() {
            let txt = element_text(li);
            if let Some(days) = parse_duration_days(&txt) {
                duration_days = Some(days);
            }
        }
    }

    let body = row
        .select(&BID_BODY_SEL)
        .next()
        .map(|el| clean_display_text(&element_text(el)))
        .filter(|s| !s.is_empty());

    Ok(SyncedProposal {
        external_bid_id,
        external_job_id: Some(external_job_id),
        project_title,
        project_url: Some(project_url),
        status,
        raw_status,
        bid_amount,
        currency,
        duration_days,
        body,
        submitted_at,
    })
}

fn wrap_tr_fragment(rendered: &str) -> String {
    let lower = rendered.to_ascii_lowercase();
    if lower.contains("<table") {
        rendered.to_string()
    } else {
        format!("<table><tbody>{rendered}</tbody></table>")
    }
}

/// Pure parser for Mostaql's `/dashboard/bids` payload (JSON `collection`/`count` contract
/// matching Rasid's `bid-tracker.ts`, with graceful HTML document fallback).
pub fn parse_mostaql_bids_page(body: &str) -> Result<MostaqlBidsPage, String> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Err("Mostaql /dashboard/bids response body is empty".into());
    }

    if trimmed.starts_with('<') {
        let doc = Html::parse_document(trimmed);
        let mut page = MostaqlBidsPage {
            has_next_page_hint: Some(doc.select(&NEXT_PAGE_SEL).next().is_some()),
            ..MostaqlBidsPage::default()
        };
        let rows: Vec<_> = doc.select(&BID_ROW_SEL).collect();
        page.raw_collection_len = rows.len();
        for (idx, row) in rows.into_iter().enumerate() {
            match parse_mostaql_bid_row(row, None, &format!("html row {idx}")) {
                Ok(prop) => page.proposals.push(prop),
                Err(warn) => page.warnings.push(warn),
            }
        }
        return Ok(page);
    }

    let root: Value = serde_json::from_str(trimmed)
        .map_err(|e| format!("Failed to parse Mostaql /dashboard/bids JSON: {e}"))?;
    let obj = root
        .as_object()
        .ok_or_else(|| "Mostaql /dashboard/bids JSON root must be an object".to_string())?;
    let collection = obj
        .get("collection")
        .and_then(Value::as_array)
        .ok_or_else(|| "Mostaql /dashboard/bids JSON missing 'collection' array".to_string())?;

    let mut page = MostaqlBidsPage {
        total_count: value_to_u32(obj.get("count")),
        raw_collection_len: collection.len(),
        has_next_page_hint: None,
        ..MostaqlBidsPage::default()
    };

    for (idx, item) in collection.iter().enumerate() {
        let Some(entry) = item.as_object() else {
            page.warnings
                .push(format!("collection[{idx}]: expected object entry"));
            continue;
        };
        let json_bid_id = value_to_id_string(entry.get("id"));
        let Some(rendered) = entry.get("rendered").and_then(Value::as_str) else {
            page.warnings
                .push(format!("collection[{idx}]: missing 'rendered' HTML string"));
            continue;
        };
        if rendered.trim().is_empty() {
            page.warnings
                .push(format!("collection[{idx}]: empty 'rendered' HTML string"));
            continue;
        }
        let wrapped = wrap_tr_fragment(rendered);
        let doc = Html::parse_document(&wrapped);
        let row = doc
            .select(&BID_ROW_SEL)
            .next()
            .or_else(|| doc.select(&TR_SEL).next());
        let Some(row) = row else {
            page.warnings
                .push(format!("collection[{idx}]: missing bid row element"));
            continue;
        };
        match parse_mostaql_bid_row(row, json_bid_id, &format!("collection[{idx}]")) {
            Ok(prop) => page.proposals.push(prop),
            Err(warn) => page.warnings.push(warn),
        }
    }

    Ok(page)
}

/// Pure parser for Mostaql's homepage HTML quota indicator (`a[href*="dashboard/bids"] .text-alpha`).
pub fn parse_mostaql_homepage_quota(
    html: &str,
    fetched_at: DateTime<Utc>,
) -> Option<PlatformQuota> {
    let doc = Html::parse_document(html);
    let el = doc.select(&QUOTA_SEL).next()?;
    let folded = fold_digits(&element_text(el));
    let caps = FIRST_UINT_RE.captures(&folded)?;
    let available_bids = caps[1].parse::<u32>().ok()?;
    Some(PlatformQuota {
        available_bids,
        fetched_at,
        active_projects_count: None,
    })
}

/// Computes Mostaql's 30-day rolling quota strictly from all local Mostaql proposals
/// (including `manual`, `extension`, `both`, migrated, and `is_hidden = true` rows).
/// Excludes rows where `submitted_at` is `None` or in the future relative to `now`.
pub fn compute_mostaql_quota_summary(
    proposals: &[ProposalRecord],
    sync_state: Option<&ProposalSyncState>,
    now: DateTime<Utc>,
) -> MostaqlQuotaSummary {
    let window_start = now - Duration::days(30);
    let mut used_30d = 0usize;
    let mut oldest_in_window: Option<DateTime<Utc>> = None;

    for p in proposals {
        if p.platform != Platform::Mostaql {
            continue;
        }
        let Some(ts) = p.submitted_at else {
            continue;
        };
        if ts < window_start || ts > now {
            continue;
        }
        used_30d += 1;
        oldest_in_window = Some(match oldest_in_window {
            Some(cur) if cur <= ts => cur,
            _ => ts,
        });
    }

    let next_slot_at = oldest_in_window.map(|oldest| oldest + Duration::days(30));

    MostaqlQuotaSummary {
        used_30d,
        available_bids: sync_state.and_then(|s| s.available_bids),
        quota_fetched_at: sync_state.and_then(|s| s.quota_fetched_at),
        quota_warning: sync_state.and_then(|s| s.quota_warning.clone()),
        next_slot_at,
    }
}

/// Formats a countdown until `target` at minute granularity (`Xd Xh Xm` / `Xh Xm` / `Xm` / `<1m`).
/// Never emits seconds so UI surfaces only need 1-minute wake ticks.
pub fn format_countdown_minutes(target: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let diff = target.signed_duration_since(now);
    if diff.num_seconds() <= 0 {
        return "now".to_string();
    }
    let total_mins = diff.num_minutes();
    if total_mins == 0 {
        return "<1m".to_string();
    }
    let days = total_mins / (24 * 60);
    let hours = (total_mins % (24 * 60)) / 60;
    let mins = total_mins % 60;
    if days > 0 {
        format!("{days}d {hours}h {mins}m")
    } else if hours > 0 {
        format!("{hours}h {mins}m")
    } else {
        format!("{mins}m")
    }
}

/// Computes the Sent Applications summary strip (`Last 24h` + canonical status counts).
/// Excludes `is_hidden = true` rows and respects `platform_filter`, independent of any active
/// canonical status filter.
pub fn compute_applications_summary(
    proposals: &[ProposalRecord],
    platform_filter: Option<Platform>,
    now: DateTime<Utc>,
) -> ApplicationsSummary {
    let day_ago = now - Duration::hours(24);
    let mut summary = ApplicationsSummary::default();

    for p in proposals {
        if p.is_hidden {
            continue;
        }
        if !platform_filter.is_none_or(|pf| pf == p.platform) {
            continue;
        }
        summary.total += 1;
        if let Some(ts) = p.submitted_at
            && ts >= day_ago
            && ts <= now
        {
            summary.last_24h += 1;
        }
        *summary
            .counts
            .entry(p.status.as_str().to_string())
            .or_insert(0) += 1;
    }

    summary
}

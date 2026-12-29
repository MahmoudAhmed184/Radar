use crate::bridge_protocol::is_allowed_auth_fetch;
use crate::model::Platform;
use crate::persona::PERSONA_PORTFOLIO_MAX_CHARS;
use crate::platforms::{
    element_text, parse_datetime_opt, resolve_platform_url, resolve_platform_url_parsed, selector,
};
use crate::proposal::{ProposalOutcome, ProposalRecord, ProposalStatus};
use crate::text::{
    clean_display_text, fold_digits, normalize_text, parse_budget_details, parse_duration_days,
};
use chrono::{DateTime, Duration, Utc};
use regex::Regex;
use scraper::{ElementRef, Html, Selector};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::str::FromStr;
use std::sync::LazyLock;
use url::Url;

static MOSTAQL_BASE_URL: LazyLock<Url> =
    LazyLock::new(|| Url::parse("https://mostaql.com").expect("valid mostaql base url"));
static KHAMSAT_BASE_URL: LazyLock<Url> =
    LazyLock::new(|| Url::parse("https://khamsat.com").expect("valid khamsat base url"));
static NAFEZLY_BASE_URL: LazyLock<Url> =
    LazyLock::new(|| Url::parse("https://nafezly.com").expect("valid nafezly base url"));
static KAFIIL_BASE_URL: LazyLock<Url> =
    LazyLock::new(|| Url::parse("https://kafiil.com").expect("valid kafiil base url"));
static MOSTAQL_JOB_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"/projects?/(\d+)").expect("valid mostaql job id regex"));
static KHAMSAT_JOB_ID_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"/(?:community/)?requests/(\d+)").expect("valid khamsat job id regex")
});
static NAFEZLY_JOB_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"/project/(\d+)").expect("valid nafezly job id regex"));
static KAFIIL_JOB_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"/project/(\d+)").expect("valid kafiil job id regex"));
static KHAMSAT_USER_HANDLE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^/user/([a-z0-9_.-]+)(?:/|$)").expect("valid khamsat user regex")
});
static MOSTAQL_USER_HANDLE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^/u/([a-z0-9_.-]+)(?:/|$)").expect("valid mostaql user regex")
});
static NAFEZLY_USER_HANDLE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^/u/([a-z0-9_.-]+)(?:/|$)").expect("valid nafezly user regex")
});
static KAFIIL_USER_HANDLE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^/u(?:ser)?/([a-z0-9_.-]+)(?:/|$)").expect("valid kafiil user regex")
});
static FIRST_UINT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(\d+)").expect("valid uint regex"));
static FIRST_NUMBER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(\d+(?:\.\d+)?)").expect("valid number regex"));

static BID_ROW_SEL: LazyLock<Selector> = LazyLock::new(|| selector("tr.bid-row"));
static TR_SEL: LazyLock<Selector> = LazyLock::new(|| selector("tr"));
static TITLE_LINK_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("h2 a, a[href*='/project/']:not([href*='create'])"));
static STATUS_SEL: LazyLock<Selector> = LazyLock::new(|| {
    selector("[class*='label-prj-'], [class*='label-bid-'], .label, .badge, .tag")
});
static TIME_DT_SEL: LazyLock<Selector> = LazyLock::new(|| selector("time[datetime]"));
static META_LI_SEL: LazyLock<Selector> = LazyLock::new(|| selector(".project__meta li"));
static MONEY_ICON_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector(".fa-money, .fa-dollar, [data-type='bid-amount']"));
static TIME_SEL: LazyLock<Selector> = LazyLock::new(|| selector("time"));
static BID_BODY_SEL: LazyLock<Selector> = LazyLock::new(|| {
    selector(".bid__brief, .bid-details, p.bid-text, p.project__brief, .project__brief")
});
static NEXT_PAGE_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("a[rel='next'], a[href*='dashboard/bids'][href*='page=']"));
static GENERIC_NEXT_PAGE_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("a[rel='next'], .pagination li.next a[href]"));
static QUOTA_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("a[href*='dashboard/bids'] .text-alpha"));
static MOSTAQL_ACTIVE_PROJECTS_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("a[href*='dashboard/bids?status=processing']"));

static NAFEZLY_OFFER_COUNT_LINK_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("a[href*='/my/offers/']"));
static NAFEZLY_MAIN_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector(".col-lg-9, .col-md-8, #main-content"));
static NAFEZLY_CARD_SEL: LazyLock<Selector> = LazyLock::new(|| {
    selector(".project-box, .offer-box, .deal-box, tr.offer-row, .card, .main-nafez-box-styles")
});
static NAFEZLY_PROJECT_LINK_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("a[href*='/project/']:not([href*='create']):not([href*='my/'])"));
static NAFEZLY_BODY_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector(".offer-description, .offer-body, .bid-text, h3.naskh, p"));

static KAFIIL_STAT_BOX_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector(".services-percentage-box"));
static KAFIIL_STAT_NUM_SEL: LazyLock<Selector> = LazyLock::new(|| selector(".number"));
static KAFIIL_STAT_TITLE_SEL: LazyLock<Selector> = LazyLock::new(|| selector(".title"));
static KAFIIL_PROJECTS_CONTAINER_SEL: LazyLock<Selector> = LazyLock::new(|| selector("#projects"));
static KAFIIL_CARD_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector(".project-box, .bid-box, .offer-box, tr"));
static KAFIIL_PROJECT_LINK_SEL: LazyLock<Selector> = LazyLock::new(|| {
    selector(
        "a[href*='/project/']:not([href*='create']):not([href*='my-projects']):not([href*='my-bids'])",
    )
});
static KAFIIL_REPORT_BID_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("[reportable_type='projectBid'][reportable_id]"));
static KAFIIL_PRICE_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector(".price, .bid-price, [class*='price']"));
static KAFIIL_BODY_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector(".info-content, .offer-body, .bid-description, p"));

static KHAMSAT_USER_LINK_SEL: LazyLock<Selector> = LazyLock::new(|| selector("a[href*='/user/']"));
static KHAMSAT_PROPOSAL_NOTE_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("#proposals li.note, .replies li.note, li[id^='proposal-']"));
static KHAMSAT_NOTE_USER_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("a.user-link[href*='/user/'], .note-head a[href*='/user/']"));
static KHAMSAT_NOTE_PRICE_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector(".proposed-service .price, .price"));
static KHAMSAT_NOTE_BODY_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector(".post-text .folded-text, .post-text"));
static KHAMSAT_H1_SEL: LazyLock<Selector> = LazyLock::new(|| selector("h1"));
static KHAMSAT_CAT_MENU_LINK_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("#categories-menu h3 a[href]"));
static KHAMSAT_SERVICE_LINK_SEL: LazyLock<Selector> = LazyLock::new(|| {
    selector("#services .service-grid li.service-card h3.service-card-title a[href]")
});
static KHAMSAT_OWN_TITLE_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector(".profile-intro .profile-facts bdi, .profile-facts bdi"));
static KHAMSAT_OWN_BIO_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("#about #profile-bio .folded-text, #profile-bio .folded-text"));
static KHAMSAT_NOTIF_REQ_LINK_SEL: LazyLock<Selector> = LazyLock::new(|| {
    selector(
        "#notifications li.notif-row a[href*='/requests/'], #notifications a[href*='/requests/']",
    )
});

static MOSTAQL_OWN_USER_LINK_SEL: LazyLock<Selector> = LazyLock::new(|| {
    selector(
        "a.hsoub-dropdown-item-link[href*='/u/'], a.hsoub-sidebar-menu-item-link[href*='/u/'], .profile__card .profile-name a[href*='/u/'], .profile__card .profile-card--avatar a[href*='/u/']",
    )
});
static MOSTAQL_OWN_SPEC_SEL: LazyLock<Selector> = LazyLock::new(|| {
    selector(".profile-header a.go-back .go-back-label, a.go-back .go-back-label")
});
static MOSTAQL_OWN_TITLE_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector(".profile-header .profile-title a, .profile-title a"));
static MOSTAQL_OWN_BIO_SEL: LazyLock<Selector> = LazyLock::new(|| {
    selector("#about_content-panel #about_content .carda__content, #about_content .carda__content")
});
static MOSTAQL_OWN_SKILL_SEL: LazyLock<Selector> = LazyLock::new(|| {
    selector(
        "#user_skills-panel ul.skills li.skills__item a.tag bdi, #user_skills ul.skills li.skills__item a.tag",
    )
});
static MOSTAQL_PORTFOLIO_LINK_SEL: LazyLock<Selector> = LazyLock::new(|| {
    selector(
        "#portfolio-grid .postcard__title a[href*='/portfolio/'], .postcard__title a[href*='/portfolio/']",
    )
});

static NAFEZLY_OWN_USER_LINK_SEL: LazyLock<Selector> = LazyLock::new(|| selector("a[href*='/u/']"));
static NAFEZLY_SERVICE_DEALS_PENDING_SEL: LazyLock<Selector> = LazyLock::new(|| {
    selector("a[href*='/deals/list'][href*='self=1'][href*='type=service'][href*='status=pending']")
});
static NAFEZLY_DEALS_MAIN_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("#main-content, main"));
static NAFEZLY_OWN_TITLE_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("#main-content h3.kufi, .profile-header h3.kufi"));
static NAFEZLY_OWN_BIO_SEL: LazyLock<Selector> = LazyLock::new(|| selector(".bio-old"));
static NAFEZLY_OWN_SKILL_SEL: LazyLock<Selector> = LazyLock::new(|| {
    selector("#profile-stats a[href*='/freelancers/skill/'], a[href*='/freelancers/skill/']")
});
static NAFEZLY_PORTFOLIO_LINK_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("#main-content a[href*='/portfolio/']"));
static NAFEZLY_PORTFOLIO_SPEC_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("#main-content a[href*='/portfolios?specialize=']"));

static KAFIIL_HEADER_USER_LINK_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("a.link[href*='/u/'], a.link[href*='/user/']"));
static KAFIIL_SIDEBAR_USER_LINK_SEL: LazyLock<Selector> = LazyLock::new(|| {
    selector(
        ".user-info-column .name a.black-anchor[href*='/u/'], .user-info-column .name a[href*='/u/']",
    )
});
static KAFIIL_OWN_SPEC_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector(".user-info-column .dashboard-sidebar-tag .theme-color"));
static KAFIIL_OWN_INFO_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector(".user-info-column p.info-content span"));
static KAFIIL_OWN_BIO_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector(".col-12.col-lg-9 .block .desc-font"));
static KAFIIL_OWN_SKILL_SEL: LazyLock<Selector> = LazyLock::new(|| selector(".hashtags a.hashtag"));
static KAFIIL_PORTFOLIO_LINK_SEL: LazyLock<Selector> = LazyLock::new(|| {
    selector(".transformer-area .service-slider-box .info a.desc[href*='/portfolio/']")
});
static P_SEL: LazyLock<Selector> = LazyLock::new(|| selector("p"));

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

/// Snapshot row from local desktop SQLite `proposal_sync_state` (`#13`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposalSyncState {
    pub platform: Platform,
    pub auth_status: ProposalSyncAuthStatus,
    pub last_attempted_at: Option<DateTime<Utc>>,
    pub last_synced_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    pub available_bids: Option<u32>,
    pub active_projects_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_bids_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_bids_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_bids_limit: Option<u32>,
    #[serde(default)]
    pub active_projects_is_manual: bool,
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
            total_bids_count: None,
            waiting_bids_count: None,
            max_bids_limit: None,
            active_projects_is_manual: false,
            quota_fetched_at: None,
            quota_warning: None,
        }
    }
}

/// Outcome of a platform proposal sync run (`#13`).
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

/// Optional platform quota snapshot (Mostaql rolling bids, Kafiil bid stats, Nafezly underway).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformQuota {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub available_bids: Option<u32>,
    pub fetched_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_projects_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_bids_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_bids_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_bids_limit: Option<u32>,
}

/// Derives a canonical [`ProposalOutcome`] from unambiguous platform proposal statuses.
/// Ambiguous statuses (`Pending`, `Closed`, `Cancelled`, `Unknown`) return `None`.
pub fn derive_outcome_from_status(status: ProposalStatus) -> Option<ProposalOutcome> {
    match status {
        ProposalStatus::InProgress | ProposalStatus::Completed => Some(ProposalOutcome::Won),
        ProposalStatus::Excluded => Some(ProposalOutcome::Lost),
        ProposalStatus::Withdrawn => Some(ProposalOutcome::Withdrawn),
        ProposalStatus::Pending
        | ProposalStatus::Closed
        | ProposalStatus::Cancelled
        | ProposalStatus::Unknown => None,
    }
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

/// Result of parsing a Nafezly `/my/offers/{tab}` page.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NafezlyOffersPage {
    pub proposals: Vec<SyncedProposal>,
    pub has_next_page_hint: bool,
    pub warnings: Vec<String>,
}

/// Per-bucket offer counts extracted from the authenticated Nafezly dashboard (`https://nafezly.com/`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NafezlyDashboardOfferCounts {
    pub waiting: u32,
    pub underway: u32,
    pub rejected: u32,
    pub finished: u32,
}

/// Result of parsing a Kafiil `/project/my-bids` page (including inline quota summary boxes).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct KafiilBidsPage {
    pub proposals: Vec<SyncedProposal>,
    pub quota: Option<PlatformQuota>,
    pub has_next_page_hint: bool,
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

fn host_matches_platform(host: &str, expected: &str) -> bool {
    let h = host.trim();
    h.eq_ignore_ascii_case(expected)
        || (h.len() == expected.len() + 4
            && h[..4].eq_ignore_ascii_case("www.")
            && h[4..].eq_ignore_ascii_case(expected))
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
        if !host_matches_platform(host, platform.host()) {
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
    } else if norm.contains("مستبعد")
        || norm.contains("مرفوض")
        || norm.contains("excluded")
        || norm.contains("rejected")
    {
        ProposalStatus::Excluded
    } else if norm.contains("مكتمل")
        || norm.contains("منجز")
        || norm.contains("انجزتها")
        || norm.contains("completed")
        || norm.contains("finished")
    {
        ProposalStatus::Completed
    } else if norm.contains("قيد التنفيذ")
        || norm.contains("تحت التنفيذ")
        || norm.contains("قيد الانجاز")
        || norm.contains("تقوم بتنفيذ")
        || norm.contains("جاري")
        || norm.contains("مقبول")
        || norm.contains("accepted")
        || norm.contains("underway")
        || norm.contains("in progress")
    {
        ProposalStatus::InProgress
    } else if norm.contains("مغلق") || norm.contains("closed") {
        ProposalStatus::Closed
    } else if norm.contains("انتظار")
        || norm.contains("موافقه")
        || norm.contains("مفتوح")
        || norm.contains("pending")
        || norm.contains("awaiting")
        || norm.contains("waiting")
    {
        ProposalStatus::Pending
    } else {
        ProposalStatus::Unknown
    }
}

/// Parses proposal execution duration from metadata labels like
/// `"مدة التنفيذ 10 أيام"`, `"مدة التنفيذ يوم"`, `"مدة التسليم: 5 أيام"`, or `"7 days"`.
fn parse_proposal_duration_days(raw: &str) -> Option<u32> {
    let cleaned = clean_display_text(raw);
    if cleaned.is_empty() {
        return None;
    }
    if let Some(days) = parse_duration_days(&cleaned) {
        return Some(days);
    }
    let norm = normalize_text(&cleaned);
    for prefix in [
        "مده التنفيذ",
        "مده التسليم",
        "التنفيذ",
        "التسليم",
        "المده",
        "duration",
        "delivery time",
        "delivery",
    ] {
        if let Some(rest) = norm.strip_prefix(prefix) {
            let trimmed = rest.trim_start_matches([':', '-', ' ']);
            if let Some(days) = parse_duration_days(trimmed) {
                return Some(days);
            }
        }
    }
    None
}

fn extract_numeric_query_param(url: &Url, key: &str) -> Option<String> {
    url.query_pairs().find_map(|(k, v)| {
        if k.eq_ignore_ascii_case(key) {
            let trimmed = v.trim();
            if !trimmed.is_empty() && trimmed.chars().all(|c| c.is_ascii_digit()) {
                return Some(trimmed.to_string());
            }
        }
        None
    })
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

fn parse_bid_amount(text: &str) -> (Option<f64>, Option<String>) {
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
    let link = row
        .select(&TITLE_LINK_SEL)
        .next()
        .ok_or_else(|| format!("{row_label}: missing project link"))?;
    let href = link
        .value()
        .attr("href")
        .ok_or_else(|| format!("{row_label}: missing project href"))?;
    let parsed_url = resolve_platform_url_parsed(&MOSTAQL_BASE_URL, "mostaql.com", Some(href))
        .ok_or_else(|| format!("{row_label}: invalid Mostaql project URL '{href}'"))?;
    let project_url = parsed_url.as_str();
    if is_create_project_path(parsed_url.path()) {
        return Err(format!(
            "{row_label}: URL '{project_url}' is not a valid Mostaql project path"
        ));
    }
    let external_job_id = extract_job_id_from_url(Platform::Mostaql, project_url)
        .ok_or_else(|| format!("{row_label}: could not extract job ID from '{project_url}'"))?;
    let external_bid_id = json_bid_id
        .or_else(|| extract_bid_id_from_row(row))
        .or_else(|| extract_numeric_query_param(&parsed_url, "bid"));

    let title_clean = element_text(link);
    let project_title = (!title_clean.is_empty()).then_some(title_clean);

    let raw_status = row
        .select(&STATUS_SEL)
        .next()
        .map(element_text)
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
            let (amt, cur) = parse_bid_amount(&element_text(li));
            bid_amount = amt;
            currency = cur;
            continue;
        }
        if duration_days.is_none() && li.select(&TIME_SEL).next().is_none() {
            let txt = element_text(li);
            if let Some(days) = parse_proposal_duration_days(&txt) {
                duration_days = Some(days);
            }
        }
    }

    let body = row
        .select(&BID_BODY_SEL)
        .next()
        .map(element_text)
        .filter(|s| !s.is_empty());
    let project_url = parsed_url.into();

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

/// Pure parser for Mostaql's homepage HTML quota indicator (`a[href*="dashboard/bids"] .text-alpha`)
/// and optional active projects counter (`a[href*="dashboard/bids?status=processing"]`).
pub fn parse_mostaql_homepage_quota(
    html: &str,
    fetched_at: DateTime<Utc>,
) -> Option<PlatformQuota> {
    let doc = Html::parse_document(html);
    let el = doc.select(&QUOTA_SEL).next()?;
    let folded = fold_digits(&element_text(el));
    let caps = FIRST_UINT_RE.captures(&folded)?;
    let available_bids = caps[1].parse::<u32>().ok()?;
    let active_projects_count =
        doc.select(&MOSTAQL_ACTIVE_PROJECTS_SEL)
            .next()
            .and_then(|active_el| {
                let f = fold_digits(&element_text(active_el));
                FIRST_UINT_RE
                    .captures(&f)?
                    .get(1)?
                    .as_str()
                    .parse::<u32>()
                    .ok()
            });
    Some(PlatformQuota {
        available_bids: Some(available_bids),
        fetched_at,
        active_projects_count,
        total_bids_count: None,
        waiting_bids_count: None,
        max_bids_limit: None,
    })
}

fn extract_bid_id_from_attrs(el: ElementRef<'_>, url: &Url) -> Option<String> {
    for attr in [
        "data-offer-id",
        "data-bid-id",
        "data-bid",
        "data-id",
        "reportable_id",
    ] {
        if let Some(val) = el.value().attr(attr).map(str::trim)
            && !val.is_empty()
        {
            return Some(val.to_string());
        }
    }
    if let Some(id_attr) = el.value().attr("id").map(str::trim) {
        for prefix in ["offer-", "bid-", "proposal-"] {
            if let Some(rest) = id_attr.strip_prefix(prefix) {
                let t = rest.trim();
                if !t.is_empty() {
                    return Some(t.to_string());
                }
            }
        }
    }
    extract_numeric_query_param(url, "bid").or_else(|| extract_numeric_query_param(url, "offer"))
}

fn extract_duration_from_card(card: ElementRef<'_>) -> Option<u32> {
    for raw_node in card.text() {
        for segment in raw_node.split(['\n', '|', '•', '·', '،']) {
            let trimmed = segment.trim();
            if trimmed.is_empty() {
                continue;
            }
            let norm = normalize_text(trimmed);
            if norm.starts_with("منذ") || norm.contains("ago") {
                continue;
            }
            if let Some(days) = parse_proposal_duration_days(trimmed) {
                return Some(days);
            }
        }
    }
    None
}

/// Pure parser for Nafezly's authenticated dashboard (`https://nafezly.com/`) offer count links
/// (`/my/offers/{waiting,underway,rejected,finished}`), allowing sync to skip empty buckets.
pub fn parse_nafezly_dashboard_offer_counts(html: &str) -> Option<NafezlyDashboardOfferCounts> {
    let doc = Html::parse_document(html);
    let mut counts = NafezlyDashboardOfferCounts::default();
    let mut found_any = false;
    for a in doc.select(&NAFEZLY_OFFER_COUNT_LINK_SEL) {
        let Some(href) = a.value().attr("href") else {
            continue;
        };
        let folded = fold_digits(&element_text(a));
        let Some(num) = FIRST_UINT_RE
            .captures(&folded)
            .and_then(|c| c[1].parse::<u32>().ok())
        else {
            continue;
        };
        if href.contains("/my/offers/waiting") {
            counts.waiting = num;
            found_any = true;
        } else if href.contains("/my/offers/underway") {
            counts.underway = num;
            found_any = true;
        } else if href.contains("/my/offers/rejected") {
            counts.rejected = num;
            found_any = true;
        } else if href.contains("/my/offers/finished") {
            counts.finished = num;
            found_any = true;
        }
    }
    found_any.then_some(counts)
}

/// Pure parser for Nafezly's authenticated `/my/offers/{waiting,underway,rejected,finished}` HTML.
pub fn parse_nafezly_offers_page(
    html: &str,
    default_status: ProposalStatus,
) -> Result<NafezlyOffersPage, String> {
    let trimmed = html.trim();
    if trimmed.is_empty() {
        return Err("Nafezly offers response body is empty".into());
    }
    let doc = Html::parse_document(trimmed);
    let has_next_page_hint = doc.select(&GENERIC_NEXT_PAGE_SEL).next().is_some();

    let scope = doc
        .select(&NAFEZLY_MAIN_SEL)
        .next()
        .unwrap_or_else(|| doc.root_element());

    let mut page = NafezlyOffersPage {
        has_next_page_hint,
        ..NafezlyOffersPage::default()
    };
    let mut seen_keys = HashSet::new();

    // Inspect structured cards in a single pass; skip outer wrapper containers holding multiple distinct jobs.
    for card in scope.select(&NAFEZLY_CARD_SEL) {
        let mut first_link = None;
        let mut first_parsed_url: Option<Url> = None;
        let mut first_job_id: Option<String> = None;
        let mut distinct_jobs = 0usize;
        for a in card.select(&NAFEZLY_PROJECT_LINK_SEL) {
            let Some(parsed) = resolve_platform_url_parsed(
                &NAFEZLY_BASE_URL,
                "nafezly.com",
                a.value().attr("href"),
            ) else {
                continue;
            };
            let Some(jid) = extract_job_id_from_url(Platform::Nafezly, parsed.as_str()) else {
                continue;
            };
            match &first_job_id {
                None => {
                    first_link = Some(a);
                    first_parsed_url = Some(parsed);
                    first_job_id = Some(jid);
                    distinct_jobs = 1;
                }
                Some(prev) if prev != &jid => {
                    distinct_jobs = 2;
                    break;
                }
                _ => {}
            }
        }
        if distinct_jobs != 1 {
            continue;
        }
        let (Some(link), Some(parsed_url), Some(external_job_id)) =
            (first_link, first_parsed_url, first_job_id)
        else {
            continue;
        };
        let external_bid_id = extract_bid_id_from_attrs(card, &parsed_url);
        let dedup_key = (external_bid_id.clone(), external_job_id.clone());
        if !seen_keys.insert(dedup_key) {
            continue;
        }
        let project_url: String = parsed_url.into();

        let title_clean = element_text(link);
        let project_title = (!title_clean.is_empty()).then_some(title_clean);
        let raw_status = card
            .select(&STATUS_SEL)
            .next()
            .map(element_text)
            .filter(|s| !s.is_empty());
        let status = match raw_status.as_deref() {
            Some(raw) => {
                let norm = normalize_proposal_status(Some(raw), false);
                if norm == ProposalStatus::Unknown {
                    default_status
                } else {
                    norm
                }
            }
            None => default_status,
        };
        let card_text = element_text(card);
        let (bid_amount, currency) = parse_bid_amount(&card_text);
        let duration_days = extract_duration_from_card(card);
        let submitted_at = card
            .select(&TIME_DT_SEL)
            .next()
            .and_then(|el| parse_datetime_opt(el.value().attr("datetime")));
        let body = card
            .select(&NAFEZLY_BODY_SEL)
            .filter_map(|el| {
                let t = clean_display_text(&element_text(el));
                (t.len() >= 12 && project_title.as_deref() != Some(t.as_str())).then_some(t)
            })
            .next();

        page.proposals.push(SyncedProposal {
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
        });
    }

    Ok(page)
}

/// Pure parser for Kafiil's authenticated `/project/my-bids` HTML (bid list + inline quota boxes).
pub fn parse_kafiil_my_bids_page(
    html: &str,
    fetched_at: DateTime<Utc>,
) -> Result<KafiilBidsPage, String> {
    let trimmed = html.trim();
    if trimmed.is_empty() {
        return Err("Kafiil /project/my-bids response body is empty".into());
    }
    let doc = Html::parse_document(trimmed);
    let has_next_page_hint = doc.select(&GENERIC_NEXT_PAGE_SEL).next().is_some();

    let mut available_bids: Option<u32> = None;
    let mut active_projects_count: Option<u32> = None;
    let mut total_bids_count: Option<u32> = None;
    let mut waiting_bids_count: Option<u32> = None;
    let mut max_bids_limit: Option<u32> = None;
    for box_el in doc.select(&KAFIIL_STAT_BOX_SEL) {
        let num_txt = box_el
            .select(&KAFIIL_STAT_NUM_SEL)
            .next()
            .map(|el| fold_digits(&element_text(el)))
            .unwrap_or_default();
        let title_norm = box_el
            .select(&KAFIIL_STAT_TITLE_SEL)
            .next()
            .map(|el| normalize_text(&element_text(el)))
            .unwrap_or_default();
        let parsed_num = FIRST_UINT_RE
            .captures(&num_txt)
            .and_then(|c| c[1].parse::<u32>().ok());
        if let Some(n) = parsed_num {
            if title_norm.contains("العروض المتبقيه") || title_norm.contains("remaining")
            {
                available_bids = Some(n);
            } else if title_norm == "مقبول"
                || title_norm.contains("قيد التنفيذ")
                || title_norm.contains("accepted")
            {
                active_projects_count = Some(n);
            } else if title_norm.contains("مجموع العروض")
                || title_norm.contains("اجمالي العروض")
                || title_norm.contains("total bids")
                || title_norm == "total"
            {
                total_bids_count = Some(n);
            } else if title_norm.contains("بانتظار الاختيار")
                || title_norm.contains("بانتظار")
                || title_norm.contains("waiting")
            {
                waiting_bids_count = Some(n);
            } else if title_norm.contains("الحد الاقصي للعروض")
                || title_norm.contains("الحد الاقصي")
                || title_norm.contains("max bids")
                || title_norm.contains("bid limit")
            {
                max_bids_limit = Some(n);
            }
        }
    }
    let has_any_quota = available_bids.is_some()
        || active_projects_count.is_some()
        || total_bids_count.is_some()
        || waiting_bids_count.is_some()
        || max_bids_limit.is_some();
    let quota = has_any_quota.then_some(PlatformQuota {
        available_bids,
        fetched_at,
        active_projects_count,
        total_bids_count,
        waiting_bids_count,
        max_bids_limit,
    });

    let mut page = KafiilBidsPage {
        quota,
        has_next_page_hint,
        ..KafiilBidsPage::default()
    };

    let Some(container) = doc.select(&KAFIIL_PROJECTS_CONTAINER_SEL).next() else {
        return Ok(page);
    };

    let mut seen_keys = HashSet::new();
    for card in container.select(&KAFIIL_CARD_SEL) {
        let Some(link) = card.select(&KAFIIL_PROJECT_LINK_SEL).next() else {
            continue;
        };
        let Some(href) = link.value().attr("href") else {
            continue;
        };
        let Some(parsed_url) =
            resolve_platform_url_parsed(&KAFIIL_BASE_URL, "kafiil.com", Some(href))
        else {
            continue;
        };
        let Some(external_job_id) = extract_job_id_from_url(Platform::Kafiil, parsed_url.as_str())
        else {
            continue;
        };
        let external_bid_id = card
            .select(&KAFIIL_REPORT_BID_SEL)
            .next()
            .and_then(|el| el.value().attr("reportable_id").map(str::trim))
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| extract_bid_id_from_attrs(card, &parsed_url));
        let dedup_key = (external_bid_id.clone(), external_job_id.clone());
        if !seen_keys.insert(dedup_key) {
            continue;
        }
        let project_url: String = parsed_url.into();

        let raw_status = card
            .select(&STATUS_SEL)
            .next()
            .map(element_text)
            .filter(|s| !s.is_empty());
        let status = normalize_proposal_status(raw_status.as_deref(), true);

        // Strip inline status badge text if it sits inside the title anchor (Kafiil `.name` wraps `.tag`).
        let mut title_raw = element_text(link);
        if let Some(ref badge) = raw_status
            && let Some(stripped) = title_raw.strip_prefix(badge.as_str())
        {
            title_raw = stripped.trim().to_string();
        }
        let project_title = (!title_raw.is_empty()).then_some(title_raw);

        let (bid_amount, currency) = card
            .select(&KAFIIL_PRICE_SEL)
            .next()
            .map(|el| parse_bid_amount(&element_text(el)))
            .unwrap_or((None, None));
        let duration_days = extract_duration_from_card(card);
        let submitted_at = card
            .select(&TIME_DT_SEL)
            .next()
            .and_then(|el| parse_datetime_opt(el.value().attr("datetime")));
        let body = card
            .select(&KAFIIL_BODY_SEL)
            .filter_map(|el| {
                let t = element_text(el);
                (t.len() >= 10 && project_title.as_deref() != Some(t.as_str())).then_some(t)
            })
            .next();

        page.proposals.push(SyncedProposal {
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
        });
    }

    Ok(page)
}

/// Result of parsing Nafezly's authenticated `/deals/list?self=2&type=all` page (`#90`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NafezlyDealsPage {
    pub proposals: Vec<SyncedProposal>,
    pub active_deals_count: u32,
    pub has_next_page_hint: bool,
    pub warnings: Vec<String>,
}

/// Extracted portfolio item or service listing from an authenticated freelancer profile (`#90`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectedPortfolioItem {
    pub title: String,
    pub url: String,
}

/// Parsed defaults extracted from one platform's authenticated freelancer profile (`#90`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectedPlatformProfile {
    pub platform: Platform,
    pub handle: String,
    pub job_title: Option<String>,
    pub specialization: Option<String>,
    pub bio: Option<String>,
    pub skills: Vec<String>,
    pub languages: Vec<String>,
    pub khamsat_categories: Vec<String>,
    pub portfolio_items: Vec<DetectedPortfolioItem>,
}

impl DetectedPlatformProfile {
    pub fn new(platform: Platform, handle: impl Into<String>) -> Self {
        Self {
            platform,
            handle: handle.into(),
            job_title: None,
            specialization: None,
            bio: None,
            skills: Vec::new(),
            languages: Vec::new(),
            khamsat_categories: Vec::new(),
            portfolio_items: Vec::new(),
        }
    }
}

/// Aggregated suggestions across all connected marketplace accounts (`#90`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectedAccountDefaults {
    pub handles: BTreeMap<Platform, String>,
    pub target_skills: Vec<String>,
    pub preferred_languages: Vec<String>,
    pub khamsat_categories: Vec<String>,
    pub bio_seed: Option<String>,
    pub portfolio_seed: Option<String>,
    pub platform_profiles: Vec<DetectedPlatformProfile>,
    pub errors: Vec<(Platform, String)>,
}

fn extract_platform_handle_from_href(
    expected_host: &str,
    re: &Regex,
    href: &str,
) -> Option<String> {
    let trimmed = href.trim();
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
        if !parsed
            .host_str()
            .is_some_and(|h| host_matches_platform(h, expected_host))
        {
            return None;
        }
        return re.captures(parsed.path()).map(|c| c[1].to_string());
    };
    re.captures(path).map(|c| c[1].to_string())
}

fn extract_khamsat_handle_from_href(href: &str) -> Option<String> {
    extract_platform_handle_from_href("khamsat.com", &KHAMSAT_USER_HANDLE_RE, href)
}

/// Extracts the currently authenticated Khamsat user handle from an authenticated Khamsat page
/// (e.g. `https://khamsat.com/requests`). Returns `None` if the page is not signed in.
pub fn parse_khamsat_logged_in_username(html: &str) -> Option<String> {
    let doc = Html::parse_document(html);
    for a in doc.select(&KHAMSAT_USER_LINK_SEL) {
        let Some(href) = a.value().attr("href") else {
            continue;
        };
        let norm_text = normalize_text(&element_text(a));
        if ((href.contains("/services") && norm_text.contains("خدماتي"))
            || norm_text.contains("صفحتك في خمسات")
            || norm_text.contains("حسابي الشخصي"))
            && let Some(handle) = extract_khamsat_handle_from_href(href)
        {
            return Some(handle);
        }
    }
    None
}

/// Extracts the currently authenticated Mostaql user handle from dashboard/header HTML (`#90`).
pub fn parse_mostaql_logged_in_username(html: &str) -> Option<String> {
    let doc = Html::parse_document(html);
    for a in doc.select(&MOSTAQL_OWN_USER_LINK_SEL) {
        let Some(href) = a.value().attr("href") else {
            continue;
        };
        if let Some(handle) =
            extract_platform_handle_from_href("mostaql.com", &MOSTAQL_USER_HANDLE_RE, href)
        {
            return Some(handle);
        }
    }
    None
}

/// Extracts the currently authenticated Nafezly user handle from dashboard/header HTML (`#90`).
pub fn parse_nafezly_logged_in_username(html: &str) -> Option<String> {
    let doc = Html::parse_document(html);
    for a in doc.select(&NAFEZLY_OWN_USER_LINK_SEL) {
        let Some(href) = a.value().attr("href") else {
            continue;
        };
        let norm_text = normalize_text(&element_text(a));
        if norm_text.contains("حسابي الشخصي")
            && let Some(handle) =
                extract_platform_handle_from_href("nafezly.com", &NAFEZLY_USER_HANDLE_RE, href)
        {
            return Some(handle);
        }
    }
    None
}

/// Extracts the currently authenticated Kafiil user handle from dashboard or `/project/my-bids` HTML (`#90`).
pub fn parse_kafiil_logged_in_username(html: &str) -> Option<String> {
    let doc = Html::parse_document(html);
    for a in doc.select(&KAFIIL_HEADER_USER_LINK_SEL) {
        let Some(href) = a.value().attr("href") else {
            continue;
        };
        let norm_text = normalize_text(&element_text(a));
        if norm_text.contains("الملف الشخصي")
            && let Some(handle) =
                extract_platform_handle_from_href("kafiil.com", &KAFIIL_USER_HANDLE_RE, href)
        {
            return Some(handle);
        }
    }
    for a in doc.select(&KAFIIL_SIDEBAR_USER_LINK_SEL) {
        let Some(href) = a.value().attr("href") else {
            continue;
        };
        if let Some(handle) =
            extract_platform_handle_from_href("kafiil.com", &KAFIIL_USER_HANDLE_RE, href)
        {
            return Some(handle);
        }
    }
    None
}

/// Dispatches signed-in handle extraction for any supported marketplace (`#90`).
pub fn parse_logged_in_username(platform: Platform, html: &str) -> Option<String> {
    match platform {
        Platform::Mostaql => parse_mostaql_logged_in_username(html),
        Platform::Khamsat => parse_khamsat_logged_in_username(html),
        Platform::Nafezly => parse_nafezly_logged_in_username(html),
        Platform::Kafiil => parse_kafiil_logged_in_username(html),
    }
}

fn join_paragraphs(container: ElementRef<'_>) -> Option<String> {
    let paragraphs: Vec<String> = container
        .select(&P_SEL)
        .map(|p| clean_display_text(&element_text(p)))
        .filter(|s| !s.is_empty())
        .collect();
    if !paragraphs.is_empty() {
        return Some(paragraphs.join("\n"));
    }
    let flat = clean_display_text(&element_text(container));
    (!flat.is_empty()).then_some(flat)
}

fn dedup_push(target: &mut Vec<String>, seen: &mut HashSet<String>, raw: &str) {
    let cleaned = clean_display_text(raw);
    if cleaned.is_empty() {
        return;
    }
    let key = normalize_text(&cleaned);
    if !key.is_empty() && seen.insert(key) {
        target.push(cleaned);
    }
}

/// Detects candidate preferred languages (`"ar"`, `"en"`) from profile bio text without
/// falsely adding `"en"` solely for isolated technology names like `HTML`, `MySQL`, or `React`.
pub fn detect_languages_from_text(text: &str) -> Vec<String> {
    let mut langs = Vec::new();
    if text.chars().any(|c| ('\u{0600}'..='\u{06FF}').contains(&c)) {
        langs.push("ar".to_string());
    }
    let norm = normalize_text(text);
    let explicit_en = norm.contains("english")
        || norm.contains("انجليزي")
        || norm.contains("انكليزي")
        || norm.contains("الانجليزيه")
        || norm.contains("الانكليزيه");
    const EN_PROSE_WORDS: &[&str] = &[
        "the",
        "and",
        "with",
        "for",
        "from",
        "build",
        "building",
        "developer",
        "engineer",
        "software",
        "experience",
        "projects",
        "years",
        "help",
        "team",
        "systems",
        "design",
        "that",
        "this",
        "your",
        "have",
        "will",
        "using",
        "into",
        "scalable",
        "reliable",
        "backend",
        "frontend",
        "working",
        "create",
    ];
    let mut prose_hits = HashSet::new();
    for token in text.split(|c: char| !c.is_ascii_alphabetic()) {
        if token.len() < 3 {
            continue;
        }
        let lower = token.to_ascii_lowercase();
        if EN_PROSE_WORDS.contains(&lower.as_str()) {
            prose_hits.insert(lower);
        }
    }
    if explicit_en || prose_hits.len() >= 4 {
        langs.push("en".to_string());
    }
    langs
}

fn default_khamsat_category_label(slug: &str) -> Option<&'static str> {
    match slug {
        "designing" => Some("تصميم"),
        "programming" => Some("برمجة وتطوير"),
        "video-design" => Some("فيديو وأنيميشن"),
        "ai-machine-learning" => Some("ذكاء اصطناعي وتعلم الآلة"),
        "engineering" => Some("هندسة وعمارة"),
        "marketing" => Some("تسويق رقمي"),
        "business" => Some("أعمال"),
        "audio" => Some("صوتيات"),
        "writing" => Some("كتابة وترجمة"),
        "lifestyle" => Some("تنمية شخصية وهوايات"),
        _ => None,
    }
}

/// Parses the signed-in user's Mostaql own profile page (`/u/<handle>`) (`#90`).
pub fn parse_mostaql_own_profile(html: &str, handle: &str) -> DetectedPlatformProfile {
    let doc = Html::parse_document(html);
    let mut out = DetectedPlatformProfile::new(Platform::Mostaql, handle.trim());
    out.specialization = doc
        .select(&MOSTAQL_OWN_SPEC_SEL)
        .next()
        .map(element_text)
        .filter(|s| !s.is_empty());
    out.job_title = doc
        .select(&MOSTAQL_OWN_TITLE_SEL)
        .next()
        .map(element_text)
        .filter(|s| !s.is_empty());
    out.bio = doc
        .select(&MOSTAQL_OWN_BIO_SEL)
        .next()
        .and_then(join_paragraphs);

    let mut seen_skills = HashSet::new();
    for el in doc.select(&MOSTAQL_OWN_SKILL_SEL) {
        dedup_push(&mut out.skills, &mut seen_skills, &element_text(el));
    }
    if let Some(bio) = out.bio.as_deref() {
        out.languages = detect_languages_from_text(bio);
    }
    out
}

/// Parses Mostaql's own portfolio grid page (`/u/<handle>/portfolio`) (`#90`).
pub fn parse_mostaql_own_portfolio(html: &str) -> Vec<DetectedPortfolioItem> {
    let doc = Html::parse_document(html);
    let mut items = Vec::new();
    let mut seen_urls = HashSet::new();
    for a in doc.select(&MOSTAQL_PORTFOLIO_LINK_SEL) {
        let Some(url) =
            resolve_platform_url(&MOSTAQL_BASE_URL, "mostaql.com", a.value().attr("href"))
        else {
            continue;
        };
        if url.contains("/portfolio/create") {
            continue;
        }
        let title = clean_display_text(&element_text(a));
        if title.is_empty() || !seen_urls.insert(url.clone()) {
            continue;
        }
        items.push(DetectedPortfolioItem { title, url });
    }
    items
}

/// Parses the signed-in user's Khamsat own profile page (`/user/<handle>`) (`#90`).
pub fn parse_khamsat_own_profile(html: &str, handle: &str) -> DetectedPlatformProfile {
    let doc = Html::parse_document(html);
    let mut out = DetectedPlatformProfile::new(Platform::Khamsat, handle.trim());
    out.job_title = doc
        .select(&KHAMSAT_OWN_TITLE_SEL)
        .next()
        .map(element_text)
        .filter(|s| !s.is_empty());
    out.bio = doc
        .select(&KHAMSAT_OWN_BIO_SEL)
        .next()
        .and_then(join_paragraphs);
    if let Some(bio) = out.bio.as_deref() {
        out.languages = detect_languages_from_text(bio);
    }
    out
}

/// Parses Khamsat's own services page (`/user/<handle>/services`) to extract service
/// categories (using live `#categories-menu` slug→label mappings with canonical fallback)
/// and service listing titles/URLs for persona portfolio seed text (`#90`).
pub fn parse_khamsat_own_services(html: &str) -> (Vec<String>, Vec<DetectedPortfolioItem>) {
    let doc = Html::parse_document(html);
    let mut slug_to_label: BTreeMap<String, String> = BTreeMap::new();
    for a in doc.select(&KHAMSAT_CAT_MENU_LINK_SEL) {
        let Some(href) = a.value().attr("href") else {
            continue;
        };
        let label = clean_display_text(&element_text(a));
        if label.is_empty() {
            continue;
        }
        let trimmed = href.trim().trim_matches('/');
        if !trimmed.is_empty() && !trimmed.contains('/') {
            slug_to_label.insert(trimmed.to_ascii_lowercase(), label);
        }
    }

    let mut categories = Vec::new();
    let mut seen_cats = HashSet::new();
    let mut items = Vec::new();
    let mut seen_urls = HashSet::new();

    for a in doc.select(&KHAMSAT_SERVICE_LINK_SEL) {
        let Some(href) = a.value().attr("href") else {
            continue;
        };
        let Some(parsed_url) =
            resolve_platform_url_parsed(&KHAMSAT_BASE_URL, "khamsat.com", Some(href))
        else {
            continue;
        };
        if let Some(first_seg) = parsed_url
            .path()
            .split('/')
            .find(|seg| !seg.trim().is_empty())
        {
            let slug = first_seg.to_ascii_lowercase();
            let label = slug_to_label
                .get(&slug)
                .map(String::as_str)
                .or_else(|| default_khamsat_category_label(&slug));
            if let Some(cat_label) = label {
                dedup_push(&mut categories, &mut seen_cats, cat_label);
            }
        }
        let title = clean_display_text(&element_text(a));
        let url: String = parsed_url.into();
        if !title.is_empty() && seen_urls.insert(url.clone()) {
            items.push(DetectedPortfolioItem { title, url });
        }
    }

    (categories, items)
}

/// Parses the signed-in user's Nafezly own profile page (`/u/<handle>`), reading `.bio-old`
/// to avoid duplicating the hidden `.bio-new` edit textarea (`#90`).
pub fn parse_nafezly_own_profile(html: &str, handle: &str) -> DetectedPlatformProfile {
    let doc = Html::parse_document(html);
    let mut out = DetectedPlatformProfile::new(Platform::Nafezly, handle.trim());
    out.job_title = doc.select(&NAFEZLY_OWN_TITLE_SEL).next().and_then(|el| {
        // Live Nafezly separates job title and country with `&nbsp;` (NBSP) and icon spans.
        el.text()
            .map(|seg| seg.replace('\u{00a0}', " "))
            .map(|seg| clean_display_text(&seg))
            .find(|s| !s.is_empty())
    });
    out.bio = doc
        .select(&NAFEZLY_OWN_BIO_SEL)
        .next()
        .map(|el| {
            let raw = element_text(el);
            clean_display_text(&raw)
        })
        .filter(|s| !s.is_empty());

    let mut seen_skills = HashSet::new();
    for el in doc.select(&NAFEZLY_OWN_SKILL_SEL) {
        dedup_push(&mut out.skills, &mut seen_skills, &element_text(el));
    }
    if let Some(bio) = out.bio.as_deref() {
        out.languages = detect_languages_from_text(bio);
    }
    out
}

/// Parses Nafezly's own portfolio grid page (`/u/<handle>/portfolio`), strictly scoped to
/// `#main-content` so header notification links are excluded (`#90`).
pub fn parse_nafezly_own_portfolio(html: &str) -> (Option<String>, Vec<DetectedPortfolioItem>) {
    let doc = Html::parse_document(html);
    let specialization = doc
        .select(&NAFEZLY_PORTFOLIO_SPEC_SEL)
        .next()
        .map(element_text)
        .filter(|s| !s.is_empty());
    let mut items = Vec::new();
    let mut seen_urls = HashSet::new();
    for a in doc.select(&NAFEZLY_PORTFOLIO_LINK_SEL) {
        let Some(url) =
            resolve_platform_url(&NAFEZLY_BASE_URL, "nafezly.com", a.value().attr("href"))
        else {
            continue;
        };
        let title = clean_display_text(&element_text(a));
        if title.is_empty() || !seen_urls.insert(url.clone()) {
            continue;
        }
        items.push(DetectedPortfolioItem { title, url });
    }
    (specialization, items)
}

/// Parses the signed-in user's Kafiil own profile page (`/u/<handle>`), preferring the full
/// main-column bio over the truncated sidebar summary (`#90`).
pub fn parse_kafiil_own_profile(html: &str, handle: &str) -> DetectedPlatformProfile {
    let doc = Html::parse_document(html);
    let mut out = DetectedPlatformProfile::new(Platform::Kafiil, handle.trim());
    out.specialization = doc
        .select(&KAFIIL_OWN_SPEC_SEL)
        .next()
        .map(element_text)
        .filter(|s| !s.is_empty());
    out.job_title = doc
        .select(&KAFIIL_OWN_INFO_SEL)
        .map(element_text)
        .find(|s| !s.is_empty() && !s.contains("بائع مستوي") && !s.contains("مستوى"));
    out.bio = doc
        .select(&KAFIIL_OWN_BIO_SEL)
        .next()
        .map(element_text)
        .filter(|s| !s.is_empty());

    let mut seen_skills = HashSet::new();
    for el in doc.select(&KAFIIL_OWN_SKILL_SEL) {
        dedup_push(&mut out.skills, &mut seen_skills, &element_text(el));
    }
    if let Some(bio) = out.bio.as_deref() {
        out.languages = detect_languages_from_text(bio);
    }
    out
}

/// Parses Kafiil's own portfolios page (`/u/<handle>/portfolios`) (`#90`).
pub fn parse_kafiil_own_portfolios(html: &str) -> Vec<DetectedPortfolioItem> {
    let doc = Html::parse_document(html);
    let mut items = Vec::new();
    let mut seen_urls = HashSet::new();
    for a in doc.select(&KAFIIL_PORTFOLIO_LINK_SEL) {
        let Some(url) =
            resolve_platform_url(&KAFIIL_BASE_URL, "kafiil.com", a.value().attr("href"))
        else {
            continue;
        };
        let title = clean_display_text(&element_text(a));
        if title.is_empty() || !seen_urls.insert(url.clone()) {
            continue;
        }
        items.push(DetectedPortfolioItem { title, url });
    }
    items
}

/// Merges detected freelancer profiles across platforms into deduplicated default suggestions (`#90`).
pub fn merge_detected_account_defaults(
    profiles: Vec<DetectedPlatformProfile>,
    errors: Vec<(Platform, String)>,
) -> DetectedAccountDefaults {
    let mut out = DetectedAccountDefaults {
        errors,
        ..DetectedAccountDefaults::default()
    };
    let mut seen_skills = HashSet::new();
    let mut seen_langs = HashSet::new();
    let mut seen_cats = HashSet::new();
    let mut seen_port_keys = HashSet::new();
    let mut portfolio_lines = Vec::new();
    let mut best_bio: Option<String> = None;

    for prof in &profiles {
        if !prof.handle.trim().is_empty() {
            out.handles.insert(prof.platform, prof.handle.clone());
        }
        for skill in &prof.skills {
            dedup_push(&mut out.target_skills, &mut seen_skills, skill);
        }
        for lang in &prof.languages {
            let code = lang.trim().to_ascii_lowercase();
            if matches!(code.as_str(), "ar" | "en") && seen_langs.insert(code.clone()) {
                out.preferred_languages.push(code);
            }
        }
        for cat in &prof.khamsat_categories {
            dedup_push(&mut out.khamsat_categories, &mut seen_cats, cat);
        }
        if let Some(bio) = prof.bio.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let replace = best_bio
                .as_deref()
                .is_none_or(|prev| bio.chars().count() > prev.chars().count());
            if replace {
                best_bio = Some(bio.to_string());
            }
        }
        for item in &prof.portfolio_items {
            let norm_title = normalize_text(&item.title);
            let key = if norm_title.is_empty() {
                item.url.to_ascii_lowercase()
            } else {
                norm_title
            };
            if seen_port_keys.insert(key) {
                portfolio_lines.push(format!("- {} ({})", item.title, item.url));
            }
        }
    }

    out.bio_seed = best_bio;
    if !portfolio_lines.is_empty() {
        let mut joined = String::new();
        for line in portfolio_lines {
            let added = if joined.is_empty() {
                line.chars().count()
            } else {
                1 + line.chars().count()
            };
            if joined.chars().count() + added > PERSONA_PORTFOLIO_MAX_CHARS {
                break;
            }
            if !joined.is_empty() {
                joined.push('\n');
            }
            joined.push_str(&line);
        }
        if !joined.is_empty() {
            out.portfolio_seed = Some(joined);
        }
    }
    out.platform_profiles = profiles;
    out
}

/// Extracts the freelancer-side pending service deals counter exposed on the Nafezly dashboard
/// (`a[href*="/deals/list"][href*="self=1"][href*="type=service"][href*="status=pending"]`).
pub fn parse_nafezly_dashboard_active_service_deals(html: &str) -> Option<u32> {
    let doc = Html::parse_document(html);
    let el = doc.select(&NAFEZLY_SERVICE_DEALS_PENDING_SEL).next()?;
    let folded = fold_digits(&element_text(el));
    FIRST_UINT_RE
        .captures(&folded)
        .and_then(|c| c[1].parse::<u32>().ok())
}

/// Pure parser for Nafezly's authenticated `/deals/list?self=2&type=all` page (`#90`).
/// Skips buyer-only entries (`self=0` or explicit buyer badges) and returns an empty result
/// cleanly on the verified empty-state page.
pub fn parse_nafezly_deals_page(html: &str) -> Result<NafezlyDealsPage, String> {
    let trimmed = html.trim();
    if trimmed.is_empty() {
        return Err("Nafezly deals response body is empty".into());
    }
    let doc = Html::parse_document(trimmed);
    let has_next_page_hint = doc.select(&GENERIC_NEXT_PAGE_SEL).next().is_some();
    let scope = doc
        .select(&NAFEZLY_DEALS_MAIN_SEL)
        .next()
        .unwrap_or_else(|| doc.root_element());

    let mut page = NafezlyDealsPage {
        has_next_page_hint,
        ..NafezlyDealsPage::default()
    };
    let mut seen_keys = HashSet::new();

    for card in scope.select(&NAFEZLY_CARD_SEL) {
        let mut first_link = None;
        let mut first_parsed_url: Option<Url> = None;
        let mut first_job_id: Option<String> = None;
        let mut distinct_jobs = 0usize;
        for a in card.select(&NAFEZLY_PROJECT_LINK_SEL) {
            let Some(parsed) = resolve_platform_url_parsed(
                &NAFEZLY_BASE_URL,
                "nafezly.com",
                a.value().attr("href"),
            ) else {
                continue;
            };
            let Some(jid) = extract_job_id_from_url(Platform::Nafezly, parsed.as_str()) else {
                continue;
            };
            match &first_job_id {
                None => {
                    first_link = Some(a);
                    first_parsed_url = Some(parsed);
                    first_job_id = Some(jid);
                    distinct_jobs = 1;
                }
                Some(prev) if prev != &jid => {
                    distinct_jobs = 2;
                    break;
                }
                _ => {}
            }
        }
        if distinct_jobs != 1 {
            continue;
        }
        let card_html = card.html();
        let card_norm = normalize_text(&element_text(card));
        let is_buyer_card = (card_html.contains("self=0") && !card_html.contains("self=1"))
            || (card_norm.contains("كمشتري") && !card_norm.contains("كمنفذ"));
        if is_buyer_card {
            continue;
        }
        let (Some(link), Some(parsed_url), Some(external_job_id)) =
            (first_link, first_parsed_url, first_job_id)
        else {
            continue;
        };
        let external_bid_id = extract_bid_id_from_attrs(card, &parsed_url);
        if !seen_keys.insert((external_bid_id.clone(), external_job_id.clone())) {
            continue;
        }
        let raw_status = card
            .select(&STATUS_SEL)
            .next()
            .map(element_text)
            .filter(|s| !s.is_empty());
        let status = normalize_proposal_status(raw_status.as_deref(), false);
        if status == ProposalStatus::InProgress {
            page.active_deals_count += 1;
        }
        let title_clean = element_text(link);
        let project_title = (!title_clean.is_empty()).then_some(title_clean);
        let (bid_amount, currency) = parse_bid_amount(&element_text(card));
        let duration_days = extract_duration_from_card(card);
        let submitted_at = card
            .select(&TIME_DT_SEL)
            .next()
            .and_then(|el| parse_datetime_opt(el.value().attr("datetime")));
        page.proposals.push(SyncedProposal {
            external_bid_id,
            external_job_id: Some(external_job_id),
            project_title,
            project_url: Some(parsed_url.into()),
            status,
            raw_status,
            bid_amount,
            currency,
            duration_days,
            body: None,
            submitted_at,
        });
    }

    Ok(page)
}

/// Extracts unique allowlisted `/requests/<id>` URLs from Khamsat's authenticated
/// `/notifications` page for best-effort off-Radar proposal discovery (`#90`).
pub fn parse_khamsat_notification_request_urls(html: &str) -> Vec<String> {
    let doc = Html::parse_document(html);
    let mut urls = Vec::new();
    let mut seen_ids = HashSet::new();
    for a in doc.select(&KHAMSAT_NOTIF_REQ_LINK_SEL) {
        let Some(resolved) =
            resolve_platform_url(&KHAMSAT_BASE_URL, "khamsat.com", a.value().attr("href"))
        else {
            continue;
        };
        if !is_allowed_auth_fetch(Platform::Khamsat, &resolved, "GET") {
            continue;
        }
        let Some(job_id) = extract_job_id_from_url(Platform::Khamsat, &resolved) else {
            continue;
        };
        if seen_ids.insert(job_id) {
            urls.push(resolved);
        }
    }
    urls
}

/// Pure parser that scans a Khamsat service request page (`https://khamsat.com/requests/<id>-...`)
/// for a submitted proposal comment authored by `username` inside `#proposals li.note`.
pub fn parse_khamsat_request_my_proposal(
    html: &str,
    request_url: &str,
    username: &str,
) -> Option<SyncedProposal> {
    let target_user = username.trim();
    if target_user.is_empty() || html.trim().is_empty() {
        return None;
    }
    let project_url = resolve_platform_url(&KHAMSAT_BASE_URL, "khamsat.com", Some(request_url))?;
    let external_job_id = extract_job_id_from_url(Platform::Khamsat, &project_url)?;
    let doc = Html::parse_document(html);

    let project_title = doc
        .select(&KHAMSAT_H1_SEL)
        .next()
        .map(|el| {
            let raw = clean_display_text(&element_text(el));
            raw.strip_suffix("- خمسات")
                .or_else(|| raw.strip_suffix("| خمسات"))
                .unwrap_or(&raw)
                .trim()
                .to_string()
        })
        .filter(|s| !s.is_empty());

    let request_closed = doc.select(&STATUS_SEL).any(|el| {
        normalize_proposal_status(Some(&element_text(el)), false) == ProposalStatus::Closed
    });

    for note in doc.select(&KHAMSAT_PROPOSAL_NOTE_SEL) {
        let authored_by_me = note.select(&KHAMSAT_NOTE_USER_SEL).any(|a| {
            a.value()
                .attr("href")
                .and_then(extract_khamsat_handle_from_href)
                .is_some_and(|h| h.eq_ignore_ascii_case(target_user))
        });
        if !authored_by_me {
            continue;
        }
        let external_bid_id = note
            .value()
            .attr("id")
            .and_then(|id| id.strip_prefix("proposal-"))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let submitted_at = note
            .select(&TIME_DT_SEL)
            .next()
            .and_then(|el| parse_datetime_opt(el.value().attr("datetime")));
        let (bid_amount, currency) = note
            .select(&KHAMSAT_NOTE_PRICE_SEL)
            .next()
            .map(|el| parse_bid_amount(&element_text(el)))
            .unwrap_or((None, None));
        let body = note
            .select(&KHAMSAT_NOTE_BODY_SEL)
            .next()
            .map(|el| clean_display_text(&element_text(el)))
            .filter(|s| !s.is_empty());

        let (status, raw_status) = if request_closed {
            (ProposalStatus::Closed, Some("مغلق".to_string()))
        } else {
            (ProposalStatus::Pending, Some("تم التقديم".to_string()))
        };

        return Some(SyncedProposal {
            external_bid_id,
            external_job_id: Some(external_job_id),
            project_title,
            project_url: Some(project_url),
            status,
            raw_status,
            bid_amount,
            currency,
            duration_days: None,
            body,
            submitted_at,
        });
    }

    None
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

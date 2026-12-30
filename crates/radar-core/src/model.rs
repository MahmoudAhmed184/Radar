use crate::text::{parse_budget_details, parse_duration_days, parse_relative_datetime};
use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

/// Schema version for `jobs.client_metrics_json`.
pub const CLIENT_METRICS_SCHEMA_VERSION: u32 = 1;

/// Formats a UTC timestamp to fixed-width `YYYY-MM-DDTHH:MM:SSZ`.
pub fn format_utc_secs(dt: DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(SecondsFormat::Secs, true)
}

/// Truncates a UTC timestamp to whole seconds (matching `YYYY-MM-DDTHH:MM:SSZ`).
pub fn truncate_utc_secs(dt: DateTime<Utc>) -> DateTime<Utc> {
    DateTime::from_timestamp(dt.timestamp(), 0).unwrap_or(dt)
}

/// Mostaql contract type extracted strictly from Stage 2 detail pages (#24).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProjectType {
    Fixed,
    Recurring,
}

impl ProjectType {
    pub fn as_str(self) -> &'static str {
        match self {
            ProjectType::Fixed => "fixed",
            ProjectType::Recurring => "recurring",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            ProjectType::Fixed => "Fixed",
            ProjectType::Recurring => "Recurring",
        }
    }
}

impl fmt::Display for ProjectType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ProjectType {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "fixed" => Ok(ProjectType::Fixed),
            "recurring" => Ok(ProjectType::Recurring),
            other => Err(format!("unknown project type: {other}")),
        }
    }
}

/// Renewal cadence for recurring Mostaql contracts (#24).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RenewalPeriod {
    Week,
    Month,
    Quarter,
}

impl RenewalPeriod {
    pub fn as_str(self) -> &'static str {
        match self {
            RenewalPeriod::Week => "week",
            RenewalPeriod::Month => "month",
            RenewalPeriod::Quarter => "quarter",
        }
    }

    pub fn budget_suffix(self) -> &'static str {
        match self {
            RenewalPeriod::Week => "/ week",
            RenewalPeriod::Month => "/ month",
            RenewalPeriod::Quarter => "/ 3 months",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            RenewalPeriod::Week => "Weekly",
            RenewalPeriod::Month => "Monthly",
            RenewalPeriod::Quarter => "Every 3 months",
        }
    }
}

impl fmt::Display for RenewalPeriod {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for RenewalPeriod {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "week" => Ok(RenewalPeriod::Week),
            "month" => Ok(RenewalPeriod::Month),
            "quarter" => Ok(RenewalPeriod::Quarter),
            other => Err(format!("unknown renewal period: {other}")),
        }
    }
}

/// Filter selector for Mostaql contract types inside `FilterProfile` and the Inbox filter bar (#24).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProjectTypeFilter {
    #[default]
    All,
    Fixed,
    Recurring,
}

impl ProjectTypeFilter {
    pub const ALL: [ProjectTypeFilter; 3] = [
        ProjectTypeFilter::All,
        ProjectTypeFilter::Fixed,
        ProjectTypeFilter::Recurring,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            ProjectTypeFilter::All => "all",
            ProjectTypeFilter::Fixed => "fixed",
            ProjectTypeFilter::Recurring => "recurring",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            ProjectTypeFilter::All => "All",
            ProjectTypeFilter::Fixed => "Fixed",
            ProjectTypeFilter::Recurring => "Recurring",
        }
    }

    pub fn index(self) -> usize {
        match self {
            ProjectTypeFilter::All => 0,
            ProjectTypeFilter::Fixed => 1,
            ProjectTypeFilter::Recurring => 2,
        }
    }

    pub fn from_index(idx: usize) -> Self {
        match idx {
            1 => ProjectTypeFilter::Fixed,
            2 => ProjectTypeFilter::Recurring,
            _ => ProjectTypeFilter::All,
        }
    }
}

impl fmt::Display for ProjectTypeFilter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ProjectTypeFilter {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "all" => Ok(ProjectTypeFilter::All),
            "fixed" => Ok(ProjectTypeFilter::Fixed),
            "recurring" => Ok(ProjectTypeFilter::Recurring),
            other => Err(format!("unknown project type filter: {other}")),
        }
    }
}

/// Normalized project lifecycle status across marketplaces (#18).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectStatus {
    Open,
    InProgress,
    Completed,
    Closed,
    Unknown,
}

impl ProjectStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            ProjectStatus::Open => "open",
            ProjectStatus::InProgress => "in_progress",
            ProjectStatus::Completed => "completed",
            ProjectStatus::Closed => "closed",
            ProjectStatus::Unknown => "unknown",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            ProjectStatus::Open => "Open",
            ProjectStatus::InProgress => "In progress",
            ProjectStatus::Completed => "Completed",
            ProjectStatus::Closed => "Closed",
            ProjectStatus::Unknown => "Unknown",
        }
    }
}

impl fmt::Display for ProjectStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ProjectStatus {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "open" => Ok(ProjectStatus::Open),
            "in_progress" => Ok(ProjectStatus::InProgress),
            "completed" => Ok(ProjectStatus::Completed),
            "closed" => Ok(ProjectStatus::Closed),
            "unknown" => Ok(ProjectStatus::Unknown),
            other => Err(format!("unknown project status: {other}")),
        }
    }
}

/// Three-state wrapper for client and project metadata metrics.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", content = "value", rename_all = "snake_case")]
pub enum MetricValue<T> {
    Value(T),
    NotCalculated,
    #[default]
    Missing,
}

impl<T> MetricValue<T> {
    pub fn is_missing(&self) -> bool {
        matches!(self, MetricValue::Missing)
    }

    pub fn as_value(&self) -> Option<&T> {
        match self {
            MetricValue::Value(v) => Some(v),
            MetricValue::NotCalculated | MetricValue::Missing => None,
        }
    }
}

/// Sanitized attachment link extracted from a marketplace detail page (#85).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobAttachment {
    pub name: String,
    pub url: String,
}

/// Versioned Stage 2 client/project metadata persisted in `jobs.client_metrics_json`
/// (shared by #18, #21, #23, and #29).
///
/// Includes both inline project-card metrics and optional profile-level trust signals so
/// future Khamsat/Kafiil profile parsers plug in without schema migrations.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClientMetrics {
    pub schema_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_profile_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_joined: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_joined_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_country: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_status_raw: Option<String>,
    #[serde(default, skip_serializing_if = "MetricValue::is_missing")]
    pub hiring_rate: MetricValue<f64>,
    #[serde(default, skip_serializing_if = "MetricValue::is_missing")]
    pub open_projects: MetricValue<u32>,
    #[serde(default, skip_serializing_if = "MetricValue::is_missing")]
    pub in_progress_projects: MetricValue<u32>,
    #[serde(default, skip_serializing_if = "MetricValue::is_missing")]
    pub ongoing_communications: MetricValue<u32>,
    #[serde(default, skip_serializing_if = "MetricValue::is_missing")]
    pub avg_offer_amount: MetricValue<f64>,
    #[serde(default, skip_serializing_if = "MetricValue::is_missing")]
    pub completed_projects: MetricValue<u32>,
    // Optional profile-level trust signals for lazy client-profile fetches (#23, #89).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email_verified: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phone_verified: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity_verified: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payment_verified: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buyer_level: Option<String>,
    #[serde(default, skip_serializing_if = "MetricValue::is_missing")]
    pub rating: MetricValue<f64>,
    #[serde(default, skip_serializing_if = "MetricValue::is_missing")]
    pub rating_count: MetricValue<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen_at: Option<DateTime<Utc>>,
}

impl Default for ClientMetrics {
    fn default() -> Self {
        Self {
            schema_version: CLIENT_METRICS_SCHEMA_VERSION,
            client_id: None,
            client_name: None,
            client_profile_url: None,
            client_type: None,
            client_joined: None,
            client_joined_at: None,
            client_country: None,
            project_status_raw: None,
            hiring_rate: MetricValue::Missing,
            open_projects: MetricValue::Missing,
            in_progress_projects: MetricValue::Missing,
            ongoing_communications: MetricValue::Missing,
            avg_offer_amount: MetricValue::Missing,
            completed_projects: MetricValue::Missing,
            email_verified: None,
            phone_verified: None,
            identity_verified: None,
            payment_verified: None,
            buyer_level: None,
            rating: MetricValue::Missing,
            rating_count: MetricValue::Missing,
            last_seen_at: None,
        }
    }
}

impl ClientMetrics {
    pub fn is_empty(&self) -> bool {
        self.client_id.is_none()
            && self.client_name.is_none()
            && self.client_profile_url.is_none()
            && self.client_type.is_none()
            && self.client_joined.is_none()
            && self.client_joined_at.is_none()
            && self.client_country.is_none()
            && self.project_status_raw.is_none()
            && self.hiring_rate.is_missing()
            && self.open_projects.is_missing()
            && self.in_progress_projects.is_missing()
            && self.ongoing_communications.is_missing()
            && self.avg_offer_amount.is_missing()
            && self.completed_projects.is_missing()
            && self.email_verified.is_none()
            && self.phone_verified.is_none()
            && self.identity_verified.is_none()
            && self.payment_verified.is_none()
            && self.buyer_level.is_none()
            && self.rating.is_missing()
            && self.rating_count.is_missing()
            && self.last_seen_at.is_none()
    }

    pub fn to_json_if_non_empty(&self) -> Option<String> {
        if self.is_empty() {
            None
        } else {
            serde_json::to_string(self).ok()
        }
    }

    pub fn from_json_str(raw: &str) -> Option<Self> {
        serde_json::from_str(raw).ok()
    }

    /// Non-destructively merges `incoming` into `self`, preserving existing non-empty fields
    /// (such as listing-extracted `client_id` and `client_profile_url`) when `incoming` omits them.
    pub fn merge(&mut self, incoming: &ClientMetrics) {
        fn merge_opt_str(dst: &mut Option<String>, src: &Option<String>) {
            if let Some(s) = src
                && !s.trim().is_empty()
            {
                *dst = Some(s.clone());
            }
        }
        fn merge_metric<T: Clone>(dst: &mut MetricValue<T>, src: &MetricValue<T>) {
            match (&*dst, src) {
                (_, MetricValue::Value(v)) => *dst = MetricValue::Value(v.clone()),
                (MetricValue::Missing, MetricValue::NotCalculated) => {
                    *dst = MetricValue::NotCalculated;
                }
                _ => {}
            }
        }
        self.schema_version = self.schema_version.max(incoming.schema_version);
        merge_opt_str(&mut self.client_id, &incoming.client_id);
        merge_opt_str(&mut self.client_name, &incoming.client_name);
        merge_opt_str(&mut self.client_profile_url, &incoming.client_profile_url);
        merge_opt_str(&mut self.client_type, &incoming.client_type);
        merge_opt_str(&mut self.client_joined, &incoming.client_joined);
        if let Some(v) = incoming.client_joined_at {
            self.client_joined_at = Some(v);
        }
        merge_opt_str(&mut self.client_country, &incoming.client_country);
        merge_opt_str(&mut self.project_status_raw, &incoming.project_status_raw);
        merge_metric(&mut self.hiring_rate, &incoming.hiring_rate);
        merge_metric(&mut self.open_projects, &incoming.open_projects);
        merge_metric(
            &mut self.in_progress_projects,
            &incoming.in_progress_projects,
        );
        merge_metric(
            &mut self.ongoing_communications,
            &incoming.ongoing_communications,
        );
        merge_metric(&mut self.avg_offer_amount, &incoming.avg_offer_amount);
        merge_metric(&mut self.completed_projects, &incoming.completed_projects);
        if let Some(v) = incoming.email_verified {
            self.email_verified = Some(v);
        }
        if let Some(v) = incoming.phone_verified {
            self.phone_verified = Some(v);
        }
        if let Some(v) = incoming.identity_verified {
            self.identity_verified = Some(v);
        }
        if let Some(v) = incoming.payment_verified {
            self.payment_verified = Some(v);
        }
        merge_opt_str(&mut self.buyer_level, &incoming.buyer_level);
        merge_metric(&mut self.rating, &incoming.rating);
        merge_metric(&mut self.rating_count, &incoming.rating_count);
        if let Some(v) = incoming.last_seen_at {
            self.last_seen_at = Some(v);
        }
    }
}

/// Non-destructively merges two optional `client_metrics_json` payloads.
pub fn merge_client_metrics_json(
    existing: Option<String>,
    incoming: Option<String>,
) -> Option<String> {
    let existing = existing.filter(|s| !s.trim().is_empty());
    let incoming = incoming.filter(|s| !s.trim().is_empty());
    match (existing, incoming) {
        (None, None) => None,
        (Some(e), None) => Some(e),
        (None, Some(i)) => Some(i),
        (Some(e), Some(i)) => match (
            ClientMetrics::from_json_str(&e),
            ClientMetrics::from_json_str(&i),
        ) {
            (Some(mut base), Some(inc)) => {
                base.merge(&inc);
                base.to_json_if_non_empty()
            }
            (Some(_), None) => Some(e),
            (None, Some(_)) | (None, None) => Some(i),
        },
    }
}

/// The four freelance marketplaces monitored in Radar v1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    Mostaql,
    Khamsat,
    Nafezly,
    Kafiil,
}

impl Platform {
    pub const ALL: [Platform; 4] = [
        Platform::Mostaql,
        Platform::Khamsat,
        Platform::Nafezly,
        Platform::Kafiil,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Platform::Mostaql => "mostaql",
            Platform::Khamsat => "khamsat",
            Platform::Nafezly => "nafezly",
            Platform::Kafiil => "kafiil",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Platform::Mostaql => "Mostaql",
            Platform::Khamsat => "Khamsat",
            Platform::Nafezly => "Nafezly",
            Platform::Kafiil => "Kafiil",
        }
    }

    /// Whether this marketplace enforces a finite bid quota (`Mostaql`, `Kafiil`).
    pub fn has_bid_quota(self) -> bool {
        matches!(self, Platform::Mostaql | Platform::Kafiil)
    }

    /// Whether live proposal form and submit-button selectors are verified for guarded auto-submit (`#166`).
    /// Khamsat remains disabled until `#48` verifies live selectors.
    pub fn supports_auto_submit(self) -> bool {
        matches!(
            self,
            Platform::Mostaql | Platform::Nafezly | Platform::Kafiil
        )
    }

    pub fn listing_url(self) -> &'static str {
        match self {
            Platform::Mostaql => "https://mostaql.com/projects",
            Platform::Khamsat => "https://khamsat.com/requests",
            Platform::Nafezly => "https://nafezly.com/projects",
            Platform::Kafiil => "https://kafiil.com/projects",
        }
    }

    /// Returns the public RSS 2.0 listing feed URL when supported by this marketplace (#82).
    pub fn rss_url(self) -> Option<&'static str> {
        match self {
            Platform::Mostaql => Some("https://mostaql.com/rss"),
            Platform::Nafezly => Some("https://nafezly.com/feed"),
            Platform::Khamsat | Platform::Kafiil => None,
        }
    }

    /// Whether this marketplace exposes a supported public RSS listing feed (#82).
    pub fn supports_rss(self) -> bool {
        self.rss_url().is_some()
    }

    pub fn host(self) -> &'static str {
        match self {
            Platform::Mostaql => "mostaql.com",
            Platform::Khamsat => "khamsat.com",
            Platform::Nafezly => "nafezly.com",
            Platform::Kafiil => "kafiil.com",
        }
    }

    /// Derives the marketplace [`Platform`] from an `http`/`https` URL's host
    /// (exact match or subdomain), returning `None` for unknown or local hosts.
    pub fn from_url(raw_url: &str) -> Option<Self> {
        let parsed = url::Url::parse(raw_url).ok()?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return None;
        }
        let host = parsed.host_str()?;
        Self::ALL
            .into_iter()
            .find(|platform| host_matches_domain(host, platform.host()))
    }
}

pub(crate) fn host_matches_domain(host: &str, expected_host: &str) -> bool {
    host.eq_ignore_ascii_case(expected_host)
        || (host.len() > expected_host.len() + 1
            && host.as_bytes()[host.len() - expected_host.len() - 1] == b'.'
            && host[host.len() - expected_host.len()..].eq_ignore_ascii_case(expected_host))
}

impl fmt::Display for Platform {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Platform {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "mostaql" => Ok(Platform::Mostaql),
            "khamsat" => Ok(Platform::Khamsat),
            "nafezly" => Ok(Platform::Nafezly),
            "kafiil" | "kaf" => Ok(Platform::Kafiil),
            other => Err(format!("unknown platform: {other}")),
        }
    }
}

/// Lightweight entry extracted from a platform's listing page (Stage 1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ListingStub {
    pub platform: Platform,
    pub external_id: String,
    pub title: String,
    pub url: String,
    pub excerpt: Option<String>,
    pub budget_min: Option<f64>,
    pub budget_max: Option<f64>,
    pub currency: Option<String>,
    #[serde(default)]
    pub budget_raw: Option<String>,
    pub category: Option<String>,
    pub skills: Vec<String>,
    pub offers_count: Option<u32>,
    #[serde(default)]
    pub offers_count_is_lower_bound: bool,
    #[serde(default)]
    pub project_type: Option<ProjectType>,
    #[serde(default)]
    pub renew_every: Option<RenewalPeriod>,
    #[serde(default)]
    pub renew_raw: Option<String>,
    #[serde(default)]
    pub duration_raw: Option<String>,
    #[serde(default)]
    pub duration_days: Option<u32>,
    #[serde(default)]
    pub project_status: Option<ProjectStatus>,
    #[serde(default)]
    pub client_metrics_json: Option<String>,
    #[serde(default)]
    pub attachments_json: Option<String>,
    #[serde(default)]
    pub last_activity_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub agreed_price: Option<f64>,
    #[serde(default)]
    pub agreed_duration_days: Option<u32>,
    #[serde(default)]
    pub views_count: Option<u32>,
    #[serde(default)]
    pub work_started_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub completed_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub category_id: Option<u32>,
    #[serde(default)]
    pub is_pinned: bool,
    pub posted_at: Option<DateTime<Utc>>,
    pub posted_raw: Option<String>,
}

impl ListingStub {
    pub fn new(platform: Platform, external_id: String, title: String, url: String) -> Self {
        Self {
            platform,
            external_id,
            title,
            url,
            excerpt: None,
            budget_min: None,
            budget_max: None,
            currency: None,
            budget_raw: None,
            category: None,
            skills: Vec::new(),
            offers_count: None,
            offers_count_is_lower_bound: false,
            project_type: None,
            renew_every: None,
            renew_raw: None,
            duration_raw: None,
            duration_days: None,
            project_status: None,
            client_metrics_json: None,
            attachments_json: None,
            last_activity_at: None,
            agreed_price: None,
            agreed_duration_days: None,
            views_count: None,
            work_started_at: None,
            completed_at: None,
            category_id: None,
            is_pinned: false,
            posted_at: None,
            posted_raw: None,
        }
    }
}

/// Full metadata extracted from a project's detail page (Stage 2).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct JobDetailData {
    pub description: Option<String>,
    pub budget_min: Option<f64>,
    pub budget_max: Option<f64>,
    pub currency: Option<String>,
    #[serde(default)]
    pub budget_raw: Option<String>,
    pub category: Option<String>,
    pub skills: Vec<String>,
    pub offers_count: Option<u32>,
    #[serde(default)]
    pub offers_count_is_lower_bound: bool,
    #[serde(default)]
    pub project_type: Option<ProjectType>,
    #[serde(default)]
    pub renew_every: Option<RenewalPeriod>,
    #[serde(default)]
    pub renew_raw: Option<String>,
    #[serde(default)]
    pub duration_raw: Option<String>,
    #[serde(default)]
    pub duration_days: Option<u32>,
    #[serde(default)]
    pub project_status: Option<ProjectStatus>,
    #[serde(default)]
    pub client_metrics_json: Option<String>,
    #[serde(default)]
    pub attachments_json: Option<String>,
    #[serde(default)]
    pub last_activity_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub agreed_price: Option<f64>,
    #[serde(default)]
    pub agreed_duration_days: Option<u32>,
    #[serde(default)]
    pub views_count: Option<u32>,
    #[serde(default)]
    pub work_started_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub completed_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub category_id: Option<u32>,
    pub posted_at: Option<DateTime<Utc>>,
    pub posted_raw: Option<String>,
}

/// Structured job record produced after Stage 1 + Stage 2 parsing.
/// Raw HTML is never retained on this struct.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScrapedJob {
    pub platform: Platform,
    pub external_id: String,
    pub title: String,
    pub description: String,
    pub url: String,
    pub budget_min: Option<f64>,
    pub budget_max: Option<f64>,
    pub currency: Option<String>,
    #[serde(default)]
    pub budget_raw: Option<String>,
    pub category: Option<String>,
    pub skills: Vec<String>,
    pub offers_count: Option<u32>,
    #[serde(default)]
    pub offers_count_is_lower_bound: bool,
    #[serde(default)]
    pub project_type: Option<ProjectType>,
    #[serde(default)]
    pub renew_every: Option<RenewalPeriod>,
    #[serde(default)]
    pub renew_raw: Option<String>,
    #[serde(default)]
    pub duration_raw: Option<String>,
    #[serde(default)]
    pub duration_days: Option<u32>,
    #[serde(default)]
    pub project_status: Option<ProjectStatus>,
    #[serde(default)]
    pub client_metrics_json: Option<String>,
    #[serde(default)]
    pub attachments_json: Option<String>,
    #[serde(default)]
    pub last_activity_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub agreed_price: Option<f64>,
    #[serde(default)]
    pub agreed_duration_days: Option<u32>,
    #[serde(default)]
    pub views_count: Option<u32>,
    #[serde(default)]
    pub work_started_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub completed_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub category_id: Option<u32>,
    pub posted_at: Option<DateTime<Utc>>,
    pub posted_raw: Option<String>,
    pub scraped_at: DateTime<Utc>,
}

impl ScrapedJob {
    /// Stable composite key used across storage, sync, and notification click routing.
    pub fn composite_key(&self) -> String {
        format!("{}:{}", self.platform, self.external_id)
    }

    /// Formats `offers_count`, appending `+` when the count is a DOM-cap lower bound (e.g. `50+`).
    pub fn offers_count_label(&self) -> Option<String> {
        self.offers_count.map(|n| {
            if self.offers_count_is_lower_bound {
                format!("{n}+")
            } else {
                n.to_string()
            }
        })
    }

    pub fn merge(
        stub: ListingStub,
        detail: Option<JobDetailData>,
        scraped_at: DateTime<Utc>,
    ) -> Self {
        let scraped_at = truncate_utc_secs(scraped_at);
        let detail = detail.unwrap_or_default();
        let description = detail
            .description
            .filter(|s| !s.trim().is_empty())
            .or(stub.excerpt)
            .unwrap_or_default();
        let mut skills = stub.skills;
        for skill in detail.skills {
            if !skills
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(&skill))
            {
                skills.push(skill);
            }
        }
        let (budget_min, budget_max, currency, budget_raw) =
            if detail.budget_min.is_some() || detail.budget_max.is_some() {
                (
                    detail.budget_min,
                    detail.budget_max,
                    detail.currency.or(stub.currency),
                    detail.budget_raw.or(stub.budget_raw),
                )
            } else if stub.budget_min.is_some() || stub.budget_max.is_some() {
                (
                    stub.budget_min,
                    stub.budget_max,
                    stub.currency,
                    stub.budget_raw,
                )
            } else {
                let raw = detail.budget_raw.or(stub.budget_raw);
                let cur = detail.currency.or(stub.currency).or_else(|| {
                    raw.as_deref()
                        .and_then(|r| parse_budget_details(r).currency)
                });
                (None, None, cur, raw)
            };
        let duration_raw = detail.duration_raw.or(stub.duration_raw);
        let duration_days = detail
            .duration_days
            .or(stub.duration_days)
            .or_else(|| duration_raw.as_deref().and_then(parse_duration_days));
        let posted_at = resolve_posted_at(
            stub.posted_at,
            stub.posted_raw.as_deref(),
            detail.posted_at,
            detail.posted_raw.as_deref(),
            scraped_at,
        )
        .map(truncate_utc_secs);
        let (offers_count, offers_count_is_lower_bound) =
            match (detail.offers_count, stub.offers_count) {
                (Some(d), Some(s))
                    if detail.offers_count_is_lower_bound
                        && !stub.offers_count_is_lower_bound
                        && s >= d =>
                {
                    (Some(s), false)
                }
                (Some(d), _) => (Some(d), detail.offers_count_is_lower_bound),
                (None, Some(s)) => (Some(s), stub.offers_count_is_lower_bound),
                (None, None) => (None, false),
            };
        Self {
            platform: stub.platform,
            external_id: stub.external_id,
            title: stub.title,
            description,
            url: stub.url,
            budget_min,
            budget_max,
            currency,
            budget_raw,
            category: detail.category.or(stub.category),
            skills,
            offers_count,
            offers_count_is_lower_bound,
            project_type: detail.project_type.or(stub.project_type),
            renew_every: detail.renew_every.or(stub.renew_every),
            renew_raw: detail.renew_raw.or(stub.renew_raw),
            duration_raw,
            duration_days,
            project_status: detail.project_status.or(stub.project_status),
            client_metrics_json: merge_client_metrics_json(
                stub.client_metrics_json,
                detail.client_metrics_json,
            ),
            attachments_json: detail
                .attachments_json
                .filter(|s| !s.trim().is_empty())
                .or(stub.attachments_json),
            last_activity_at: detail
                .last_activity_at
                .or(stub.last_activity_at)
                .map(truncate_utc_secs),
            agreed_price: detail.agreed_price.or(stub.agreed_price),
            agreed_duration_days: detail.agreed_duration_days.or(stub.agreed_duration_days),
            views_count: detail.views_count.or(stub.views_count),
            work_started_at: detail
                .work_started_at
                .or(stub.work_started_at)
                .map(truncate_utc_secs),
            completed_at: detail
                .completed_at
                .or(stub.completed_at)
                .map(truncate_utc_secs),
            category_id: detail.category_id.or(stub.category_id),
            posted_at,
            posted_raw: detail.posted_raw.or(stub.posted_raw),
            scraped_at,
        }
    }
}

/// Resolves a real UTC `posted_at` timestamp on ingest from parsed absolute timestamps or
/// relative timestamp strings (Arabic/English) anchored to `scraped_at`.
/// Returns `None` when neither parses — never substitutes `scraped_at`.
pub fn resolve_posted_at(
    stub_posted_at: Option<DateTime<Utc>>,
    stub_posted_raw: Option<&str>,
    detail_posted_at: Option<DateTime<Utc>>,
    detail_posted_raw: Option<&str>,
    scraped_at: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    let parsed_relative = detail_posted_raw
        .and_then(|raw| parse_relative_datetime(raw, scraped_at))
        .or_else(|| stub_posted_raw.and_then(|raw| parse_relative_datetime(raw, scraped_at)));

    match detail_posted_at.or(stub_posted_at) {
        // Date-only values (e.g. Nafezly JSON-LD `"datePosted": "2026-12-23"`) parse as
        // midnight UTC. Prefer the relative timestamp when it falls within the same window
        // (allowing 1 day for UTC midnight rollover).
        Some(dt)
            if dt.time() == NaiveTime::MIN
                && let Some(rel) = parsed_relative
                && (rel.date_naive() - dt.date_naive()).num_days().abs() <= 1 =>
        {
            Some(rel)
        }
        Some(dt) => Some(dt),
        None => parsed_relative,
    }
}

/// Parses a raw `posted_at` string (absolute RFC3339, naive ISO datetime, date-only `YYYY-MM-DD`,
/// or Arabic/English relative timestamp anchored to `scraped_at`).
/// Returns `None` when absent or unparseable instead of substituting `scraped_at`.
pub fn resolve_nullable_posted_at(
    raw_posted_at: Option<&str>,
    scraped_at: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    let trimmed = raw_posted_at?.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.with_timezone(&Utc));
    }
    for fmt in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M",
    ] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(trimmed, fmt) {
            return Some(naive.and_utc());
        }
    }
    if let Ok(date) = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d") {
        return Some(date.and_hms_opt(0, 0, 0)?.and_utc());
    }
    parse_relative_datetime(trimmed, scraped_at)
}

/// Active desktop monitoring source mode (mutually exclusive).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum MonitoringMode {
    #[default]
    Radar,
    Local,
}

impl MonitoringMode {
    pub const ALL: [MonitoringMode; 2] = [MonitoringMode::Radar, MonitoringMode::Local];

    pub fn as_str(self) -> &'static str {
        match self {
            MonitoringMode::Radar => "radar",
            MonitoringMode::Local => "local",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            MonitoringMode::Radar => "Remote",
            MonitoringMode::Local => "Local",
        }
    }

    pub fn index(self) -> usize {
        match self {
            MonitoringMode::Radar => 0,
            MonitoringMode::Local => 1,
        }
    }

    pub fn from_index(idx: usize) -> Self {
        match idx {
            1 => MonitoringMode::Local,
            _ => MonitoringMode::Radar,
        }
    }
}

impl fmt::Display for MonitoringMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for MonitoringMode {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "radar" => Ok(MonitoringMode::Radar),
            "local" => Ok(MonitoringMode::Local),
            other => Err(format!("unknown monitoring mode: {other}")),
        }
    }
}

/// Persisted Stage 2 detail-fetch lifecycle state on stored jobs (#29).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DetailFetchStatus {
    #[default]
    Ready,
    Failed,
    Deferred,
    Unsupported,
}

impl DetailFetchStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            DetailFetchStatus::Ready => "ready",
            DetailFetchStatus::Failed => "failed",
            DetailFetchStatus::Deferred => "deferred",
            DetailFetchStatus::Unsupported => "unsupported",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            DetailFetchStatus::Ready => "Ready",
            DetailFetchStatus::Failed => "Details failed",
            DetailFetchStatus::Deferred => "Deferred",
            DetailFetchStatus::Unsupported => "Unsupported",
        }
    }
}

impl fmt::Display for DetailFetchStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for DetailFetchStatus {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "ready" => Ok(DetailFetchStatus::Ready),
            "failed" => Ok(DetailFetchStatus::Failed),
            "deferred" => Ok(DetailFetchStatus::Deferred),
            "unsupported" => Ok(DetailFetchStatus::Unsupported),
            other => Err(format!("unknown detail fetch status: {other}")),
        }
    }
}

/// Persisted Stage 2 detail-fetch tracking metadata accompanying a stored job write (#29).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetailFetchMeta {
    pub status: DetailFetchStatus,
    pub fetched_at: Option<DateTime<Utc>>,
    pub last_attempt_at: Option<DateTime<Utc>>,
    pub error: Option<String>,
}

impl DetailFetchMeta {
    pub fn ready_at(now: DateTime<Utc>) -> Self {
        let ts = truncate_utc_secs(now);
        Self {
            status: DetailFetchStatus::Ready,
            fetched_at: Some(ts),
            last_attempt_at: Some(ts),
            error: None,
        }
    }

    pub fn failed_at(now: DateTime<Utc>, error: impl Into<String>) -> Self {
        let ts = truncate_utc_secs(now);
        Self {
            status: DetailFetchStatus::Failed,
            fetched_at: None,
            last_attempt_at: Some(ts),
            error: Some(error.into()),
        }
    }

    pub fn deferred_at(now: DateTime<Utc>, reason: impl Into<String>) -> Self {
        let ts = truncate_utc_secs(now);
        Self {
            status: DetailFetchStatus::Deferred,
            fetched_at: None,
            last_attempt_at: Some(ts),
            error: Some(reason.into()),
        }
    }
}

/// Per-job minimum cooldown between manual Stage 2 detail refresh attempts (#29).
pub const DETAIL_REFRESH_COOLDOWN_SECS: u64 = 60;

/// Why a manual Stage 2 detail refresh request was rejected with HTTP 429 (#29).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefreshCooldownReason {
    PlatformBackoff,
    JobCooldown,
}

impl RefreshCooldownReason {
    pub fn as_str(self) -> &'static str {
        match self {
            RefreshCooldownReason::PlatformBackoff => "platform_backoff",
            RefreshCooldownReason::JobCooldown => "job_cooldown",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            RefreshCooldownReason::PlatformBackoff => "platform backoff",
            RefreshCooldownReason::JobCooldown => "job cooldown",
        }
    }
}

impl fmt::Display for RefreshCooldownReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Structured cooldown error shared by `radar-server` and `radar-desktop` (#29).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[error("detail refresh throttled ({reason}): retry after {retry_after_secs}s")]
pub struct RefreshCooldown {
    pub reason: RefreshCooldownReason,
    pub retry_after_secs: u64,
}

/// Shared per-job cooldown + platform backoff guard. When both are active, returns the longer wait.
pub fn check_cooldown(
    last_attempt_at: Option<DateTime<Utc>>,
    backoff_until: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
    cooldown_secs: u64,
) -> Result<(), RefreshCooldown> {
    let ceil_secs = |remaining: chrono::Duration| -> u64 {
        let ms = remaining.num_milliseconds().max(1) as u64;
        ms.div_ceil(1000)
    };

    let platform_wait = backoff_until
        .filter(|until| now < *until)
        .map(|until| ceil_secs(until - now));

    let job_wait = last_attempt_at
        .map(|last| last + chrono::Duration::seconds(cooldown_secs as i64))
        .filter(|until| now < *until)
        .map(|until| ceil_secs(until - now));

    match (platform_wait, job_wait) {
        (Some(p), Some(j)) if p >= j => Err(RefreshCooldown {
            reason: RefreshCooldownReason::PlatformBackoff,
            retry_after_secs: p,
        }),
        (Some(_), Some(j)) => Err(RefreshCooldown {
            reason: RefreshCooldownReason::JobCooldown,
            retry_after_secs: j,
        }),
        (Some(p), None) => Err(RefreshCooldown {
            reason: RefreshCooldownReason::PlatformBackoff,
            retry_after_secs: p,
        }),
        (None, Some(j)) => Err(RefreshCooldown {
            reason: RefreshCooldownReason::JobCooldown,
            retry_after_secs: j,
        }),
        (None, None) => Ok(()),
    }
}

/// Enforces both per-platform `health.backoff_until` and the 60-second per-job cooldown.
pub fn check_detail_refresh_cooldown(
    health: &PlatformHealth,
    detail_last_attempt_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Result<(), RefreshCooldown> {
    check_cooldown(
        detail_last_attempt_at,
        health.backoff_until,
        now,
        DETAIL_REFRESH_COOLDOWN_SECS,
    )
}

/// Returns `true` when a parsed Stage 2 `JobDetailData` contains at least one usable field (#29).
pub fn has_usable_detail(detail: &JobDetailData) -> bool {
    let non_empty = |opt: &Option<String>| opt.as_deref().is_some_and(|s| !s.trim().is_empty());
    non_empty(&detail.description)
        || non_empty(&detail.budget_raw)
        || detail.budget_min.is_some()
        || detail.budget_max.is_some()
        || non_empty(&detail.category)
        || !detail.skills.is_empty()
        || detail.offers_count.is_some()
        || detail.offers_count_is_lower_bound
        || detail.project_type.is_some()
        || detail.renew_every.is_some()
        || non_empty(&detail.renew_raw)
        || non_empty(&detail.duration_raw)
        || detail.duration_days.is_some()
        || detail.project_status.is_some()
        || non_empty(&detail.client_metrics_json)
        || non_empty(&detail.attachments_json)
        || detail.last_activity_at.is_some()
        || detail.agreed_price.is_some()
        || detail.agreed_duration_days.is_some()
        || detail.views_count.is_some()
        || detail.work_started_at.is_some()
        || detail.completed_at.is_some()
        || detail.category_id.is_some()
}

/// Merges a Stage 2 `JobDetailData` response into an existing `ScrapedJob` without ever
/// overwriting cached values with `None` or empty strings/lists (#29).
/// Covers standard job fields plus `#18` (`duration_raw`, `project_status`),
/// `#24` (`project_type`, `renew_every`, `renew_raw`, `budget_raw`, `duration_days`),
/// and `#23` (`client_metrics_json`).
pub fn merge_detail_non_destructive(existing: &mut ScrapedJob, detail: JobDetailData) {
    let non_empty = |opt: Option<String>| opt.filter(|s| !s.trim().is_empty());

    if let Some(desc) = non_empty(detail.description) {
        existing.description = desc;
    }
    if let Some(lo) = detail.budget_min {
        existing.budget_min = Some(lo);
    }
    if let Some(hi) = detail.budget_max {
        existing.budget_max = Some(hi);
    }
    if let Some(cur) = non_empty(detail.currency) {
        existing.currency = Some(cur);
    }
    if let Some(raw) = non_empty(detail.budget_raw) {
        existing.budget_raw = Some(raw);
    }
    if let Some(cat) = non_empty(detail.category) {
        existing.category = Some(cat);
    }
    if !detail.skills.is_empty() {
        for skill in detail.skills {
            if skill.trim().is_empty() {
                continue;
            }
            if !existing
                .skills
                .iter()
                .any(|s| s.eq_ignore_ascii_case(&skill))
            {
                existing.skills.push(skill);
            }
        }
    }
    if let Some(offers) = detail.offers_count {
        if detail.offers_count_is_lower_bound
            && !existing.offers_count_is_lower_bound
            && existing.offers_count.is_some_and(|cur| cur >= offers)
        {
            // Keep existing exact count that already meets or exceeds the DOM cap lower bound.
        } else {
            existing.offers_count = Some(offers);
            existing.offers_count_is_lower_bound = detail.offers_count_is_lower_bound;
        }
    }
    if let Some(pt) = detail.project_type {
        existing.project_type = Some(pt);
    }
    if let Some(re) = detail.renew_every {
        existing.renew_every = Some(re);
    }
    if let Some(rr) = non_empty(detail.renew_raw) {
        existing.renew_raw = Some(rr);
    }
    if let Some(dr) = non_empty(detail.duration_raw) {
        let parsed_days = parse_duration_days(&dr);
        existing.duration_raw = Some(dr);
        if detail.duration_days.is_none() && existing.duration_days.is_none() {
            existing.duration_days = parsed_days;
        }
    }
    if let Some(dd) = detail.duration_days {
        existing.duration_days = Some(dd);
    }
    if let Some(ps) = detail.project_status {
        existing.project_status = Some(ps);
    }
    if detail.client_metrics_json.is_some() {
        existing.client_metrics_json = merge_client_metrics_json(
            existing.client_metrics_json.take(),
            detail.client_metrics_json,
        );
    }
    if let Some(att) = non_empty(detail.attachments_json) {
        existing.attachments_json = Some(att);
    }
    if let Some(last_act) = detail.last_activity_at {
        existing.last_activity_at = Some(truncate_utc_secs(last_act));
    }
    if let Some(ap) = detail.agreed_price {
        existing.agreed_price = Some(ap);
    }
    if let Some(ad) = detail.agreed_duration_days {
        existing.agreed_duration_days = Some(ad);
    }
    if let Some(vc) = detail.views_count {
        existing.views_count = Some(vc);
    }
    if let Some(ws) = detail.work_started_at {
        existing.work_started_at = Some(truncate_utc_secs(ws));
    }
    if let Some(ca) = detail.completed_at {
        existing.completed_at = Some(truncate_utc_secs(ca));
    }
    if let Some(cid) = detail.category_id {
        existing.category_id = Some(cid);
    }
    if let Some(posted_at) = detail.posted_at {
        existing.posted_at = Some(truncate_utc_secs(posted_at));
    }
    if let Some(posted_raw) = non_empty(detail.posted_raw) {
        existing.posted_raw = Some(posted_raw);
    }
}

/// Persisted server-side job carrying its monotonic `seq_id` cursor and Stage 2 detail status.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServerJob {
    pub seq_id: i64,
    #[serde(flatten)]
    pub job: ScrapedJob,
    #[serde(default)]
    pub detail_status: DetailFetchStatus,
    #[serde(default)]
    pub detail_fetched_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub detail_last_attempt_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub detail_error: Option<String>,
}

/// Where a desktop job record originated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobSource {
    Server,
    Local,
    LocalFallback,
}

impl JobSource {
    pub fn as_str(self) -> &'static str {
        match self {
            JobSource::Server => "server",
            JobSource::Local => "local",
            JobSource::LocalFallback => "local_fallback",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            JobSource::Server => "Server sync",
            JobSource::Local => "Local",
            JobSource::LocalFallback => "Local IP",
        }
    }
}

impl FromStr for JobSource {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "server" => Ok(JobSource::Server),
            "local" => Ok(JobSource::Local),
            "local_fallback" => Ok(JobSource::LocalFallback),
            other => Err(format!("unknown job source: {other}")),
        }
    }
}

/// Appearance mode preference persisted in desktop SQLite (`auto` follows system preference).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    #[default]
    Auto,
    Light,
    Dark,
}

impl ThemeMode {
    pub fn as_str(self) -> &'static str {
        match self {
            ThemeMode::Auto => "auto",
            ThemeMode::Light => "light",
            ThemeMode::Dark => "dark",
        }
    }

    pub fn index(self) -> usize {
        match self {
            ThemeMode::Auto => 0,
            ThemeMode::Light => 1,
            ThemeMode::Dark => 2,
        }
    }

    pub fn from_index(idx: usize) -> Self {
        match idx {
            1 => ThemeMode::Light,
            2 => ThemeMode::Dark,
            _ => ThemeMode::Auto,
        }
    }
}

impl FromStr for ThemeMode {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" | "system" => Ok(ThemeMode::Auto),
            "light" => Ok(ThemeMode::Light),
            "dark" => Ok(ThemeMode::Dark),
            other => Err(format!("unknown theme mode: {other}")),
        }
    }
}

/// Tracks whether a desktop popup was sent or permanently suppressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationState {
    NotMatched,
    Dispatched,
    SuppressedQuietHours,
    SuppressedPaused,
    SuppressedPlatformMuted,
    SuppressedStale,
    SuppressedLowQuality,
    SuppressedCatchUp,
    Failed,
}

impl NotificationState {
    pub fn as_str(self) -> &'static str {
        match self {
            NotificationState::NotMatched => "not_matched",
            NotificationState::Dispatched => "dispatched",
            NotificationState::SuppressedQuietHours => "suppressed_quiet_hours",
            NotificationState::SuppressedPaused => "suppressed_paused",
            NotificationState::SuppressedPlatformMuted => "suppressed_platform_muted",
            NotificationState::SuppressedStale => "suppressed_stale",
            NotificationState::SuppressedLowQuality => "suppressed_low_quality",
            NotificationState::SuppressedCatchUp => "suppressed_catch_up",
            NotificationState::Failed => "failed",
        }
    }
}

impl FromStr for NotificationState {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "not_matched" => Ok(NotificationState::NotMatched),
            "dispatched" => Ok(NotificationState::Dispatched),
            "suppressed_quiet_hours" => Ok(NotificationState::SuppressedQuietHours),
            "suppressed_paused" => Ok(NotificationState::SuppressedPaused),
            "suppressed_platform_muted" => Ok(NotificationState::SuppressedPlatformMuted),
            "suppressed_stale" => Ok(NotificationState::SuppressedStale),
            "suppressed_low_quality" => Ok(NotificationState::SuppressedLowQuality),
            "suppressed_catch_up" => Ok(NotificationState::SuppressedCatchUp),
            "failed" => Ok(NotificationState::Failed),
            other => Err(format!("unknown notification state: {other}")),
        }
    }
}

/// Maximum listing age (24 hours) for a Khamsat request to trigger a new-job popup (#80).
pub const KHAMSAT_MAX_NOTIFICATION_AGE_SECS: i64 = 24 * 60 * 60;

/// Returns `true` when `job` is a Khamsat community request whose `posted_at` timestamp is
/// strictly older than 24 hours relative to `now`. Missing `posted_at` returns `false` so
/// alerts are kept rather than silently dropped.
pub fn is_stale_khamsat_listing(job: &ScrapedJob, now: DateTime<Utc>) -> bool {
    if job.platform != Platform::Khamsat {
        return false;
    }
    let Some(posted_at) = job.posted_at else {
        return false;
    };
    now.signed_duration_since(posted_at)
        > chrono::Duration::seconds(KHAMSAT_MAX_NOTIFICATION_AGE_SECS)
}

/// Resolves the [`NotificationState`] for an alert-eligible incoming job in strict
/// precedence order: global pause > quiet hours > per-platform mute > low-quality mute > dispatched.
///
/// Disabled platforms (`#11`) are dropped prior to ingestion/notification evaluation.
pub fn resolve_notification_state(
    alerts_paused: bool,
    in_quiet_hours: bool,
    platform_alerts_muted: bool,
    low_quality_muted: bool,
) -> NotificationState {
    if alerts_paused {
        NotificationState::SuppressedPaused
    } else if in_quiet_hours {
        NotificationState::SuppressedQuietHours
    } else if platform_alerts_muted {
        NotificationState::SuppressedPlatformMuted
    } else if low_quality_muted {
        NotificationState::SuppressedLowQuality
    } else {
        NotificationState::Dispatched
    }
}

/// Controls how job ingestion handles OS notification dispatch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotificationDispatchMode {
    /// Persist missed jobs silently and refresh unread badge; never call the notification sink.
    CatchUp,
    /// Dispatch per-job notifications immediately for alert-eligible live events.
    Live,
    /// Persist first and let the caller dispatch individual or summary notifications for a batch.
    BatchDeferred,
}

/// Full job record mirrored in the desktop SQLite database.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesktopJob {
    pub id: i64,
    pub server_seq_id: Option<i64>,
    pub source: JobSource,
    pub job: ScrapedJob,
    pub is_read: bool,
    pub is_bookmarked: bool,
    /// Surfaced in the UI as **Proposals** (reserved for v2 tracking/analytics).
    pub is_applied: bool,
    /// Soft-hidden so Trash + Undo works and SSE/catch-up sync won't re-insert deleted jobs.
    pub is_hidden: bool,
    pub is_matched: bool,
    pub matched_profile_ids: Vec<i64>,
    pub notification_state: NotificationState,
    #[serde(default)]
    pub detail_status: DetailFetchStatus,
    #[serde(default)]
    pub detail_fetched_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub detail_last_attempt_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub detail_error: Option<String>,
    /// Desktop-only private note stored strictly in local SQLite (`jobs.notes`),
    /// never synced to `radar-server`, indexed in FTS5, or included in AI prompts (#30).
    #[serde(default)]
    pub notes: Option<String>,
}

/// Include keyword matching mode inside a Filter Profile or Apply Rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KeywordMode {
    #[default]
    Any,
    All,
}

impl KeywordMode {
    pub fn as_str(self) -> &'static str {
        match self {
            KeywordMode::Any => "any",
            KeywordMode::All => "all",
        }
    }
}

impl FromStr for KeywordMode {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "any" => Ok(KeywordMode::Any),
            "all" => Ok(KeywordMode::All),
            other => Err(format!("unknown keyword mode: {other}")),
        }
    }
}

/// Canonical job category taxonomy derived from Mostaql's `التصنيف` list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobCategory {
    BusinessConsulting,
    ProgrammingDevelopment,
    AiMachineLearning,
    EngineeringArchitecture,
    DesignVideoAudio,
    MarketingSales,
    WritingTranslation,
    SupportDataEntry,
    TrainingEducation,
}

impl JobCategory {
    pub const ALL: [JobCategory; 9] = [
        JobCategory::BusinessConsulting,
        JobCategory::ProgrammingDevelopment,
        JobCategory::AiMachineLearning,
        JobCategory::EngineeringArchitecture,
        JobCategory::DesignVideoAudio,
        JobCategory::MarketingSales,
        JobCategory::WritingTranslation,
        JobCategory::SupportDataEntry,
        JobCategory::TrainingEducation,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            JobCategory::BusinessConsulting => "business_consulting",
            JobCategory::ProgrammingDevelopment => "programming_development",
            JobCategory::AiMachineLearning => "ai_machine_learning",
            JobCategory::EngineeringArchitecture => "engineering_architecture",
            JobCategory::DesignVideoAudio => "design_video_audio",
            JobCategory::MarketingSales => "marketing_sales",
            JobCategory::WritingTranslation => "writing_translation",
            JobCategory::SupportDataEntry => "support_data_entry",
            JobCategory::TrainingEducation => "training_education",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            JobCategory::BusinessConsulting => "Business & Consulting",
            JobCategory::ProgrammingDevelopment => "Programming, Web & Apps",
            JobCategory::AiMachineLearning => "AI & Machine Learning",
            JobCategory::EngineeringArchitecture => "Engineering & Architecture",
            JobCategory::DesignVideoAudio => "Design, Video & Audio",
            JobCategory::MarketingSales => "Marketing & Sales",
            JobCategory::WritingTranslation => "Writing & Translation",
            JobCategory::SupportDataEntry => "Support & Data Entry",
            JobCategory::TrainingEducation => "Training & Education",
        }
    }
}

impl fmt::Display for JobCategory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for JobCategory {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "business_consulting" => Ok(JobCategory::BusinessConsulting),
            "programming_development" => Ok(JobCategory::ProgrammingDevelopment),
            "ai_machine_learning" => Ok(JobCategory::AiMachineLearning),
            "engineering_architecture" => Ok(JobCategory::EngineeringArchitecture),
            "design_video_audio" => Ok(JobCategory::DesignVideoAudio),
            "marketing_sales" => Ok(JobCategory::MarketingSales),
            "writing_translation" => Ok(JobCategory::WritingTranslation),
            "support_data_entry" => Ok(JobCategory::SupportDataEntry),
            "training_education" => Ok(JobCategory::TrainingEducation),
            other => Err(format!("unknown job category: {other}")),
        }
    }
}

/// Named deterministic Filter Profile stored in local desktop SQLite.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FilterProfile {
    pub id: i64,
    pub name: String,
    pub enabled: bool,
    pub platforms: Vec<Platform>,
    #[serde(default)]
    pub categories: Vec<JobCategory>,
    #[serde(default)]
    pub allow_missing_category: bool,
    #[serde(default)]
    pub project_type_filter: ProjectTypeFilter,
    pub include_keywords: Vec<String>,
    pub include_mode: KeywordMode,
    pub exclude_keywords: Vec<String>,
    pub tags: Vec<String>,
    pub min_budget: Option<f64>,
    pub max_budget: Option<f64>,
    pub allow_missing_budget: bool,
    pub max_offers: Option<u32>,
}

impl Default for FilterProfile {
    fn default() -> Self {
        Self {
            id: 0,
            name: "New Filter Profile".to_string(),
            enabled: true,
            platforms: Platform::ALL.to_vec(),
            categories: Vec::new(),
            allow_missing_category: false,
            project_type_filter: ProjectTypeFilter::All,
            include_keywords: Vec::new(),
            include_mode: KeywordMode::Any,
            exclude_keywords: Vec::new(),
            tags: Vec::new(),
            min_budget: None,
            max_budget: None,
            allow_missing_budget: true,
            max_offers: None,
        }
    }
}

/// Result returned when testing a draft Filter Profile against stored jobs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DryRunReport {
    pub total_evaluated: usize,
    pub matched_count: usize,
    pub samples: Vec<ScrapedJob>,
}

/// Desktop Quiet Hours schedule in Cairo time (`Africa/Cairo`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuietHoursConfig {
    pub enabled: bool,
    pub start_eet: String,
    pub end_eet: String,
}

impl Default for QuietHoursConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            start_eet: "23:00".to_string(),
            end_eet: "07:00".to_string(),
        }
    }
}

/// Per-platform Stage 1 listing discovery source mode (#82).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ListingSourceMode {
    /// Poll HTML listing pages only (default).
    #[default]
    HtmlOnly,
    /// Poll HTML listing pages and switch to RSS after repeated anti-bot blocks, returning to
    /// HTML once healthy.
    RssFallback,
    /// Poll public RSS feed first and rely on Stage 2 detail fetch for budgets, offers, skills,
    /// and client metrics.
    RssPrimary,
}

impl ListingSourceMode {
    pub const ALL: [ListingSourceMode; 3] = [
        ListingSourceMode::HtmlOnly,
        ListingSourceMode::RssFallback,
        ListingSourceMode::RssPrimary,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            ListingSourceMode::HtmlOnly => "html_only",
            ListingSourceMode::RssFallback => "rss_fallback",
            ListingSourceMode::RssPrimary => "rss_primary",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            ListingSourceMode::HtmlOnly => "HTML only",
            ListingSourceMode::RssFallback => "RSS fallback",
            ListingSourceMode::RssPrimary => "RSS primary",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            ListingSourceMode::HtmlOnly => "HTML",
            ListingSourceMode::RssFallback => "Fallback",
            ListingSourceMode::RssPrimary => "RSS",
        }
    }

    pub fn index(self) -> usize {
        match self {
            ListingSourceMode::HtmlOnly => 0,
            ListingSourceMode::RssFallback => 1,
            ListingSourceMode::RssPrimary => 2,
        }
    }

    pub fn from_index(idx: usize) -> Self {
        match idx {
            1 => ListingSourceMode::RssFallback,
            2 => ListingSourceMode::RssPrimary,
            _ => ListingSourceMode::HtmlOnly,
        }
    }

    /// Clamps unsupported platforms to `HtmlOnly`.
    pub fn normalized_for(self, platform: Platform) -> Self {
        if platform.supports_rss() {
            self
        } else {
            ListingSourceMode::HtmlOnly
        }
    }
}

impl fmt::Display for ListingSourceMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ListingSourceMode {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "html_only" => Ok(ListingSourceMode::HtmlOnly),
            "rss_fallback" => Ok(ListingSourceMode::RssFallback),
            "rss_primary" => Ok(ListingSourceMode::RssPrimary),
            other => Err(format!("unknown listing source mode: {other}")),
        }
    }
}

/// Remote server scraping configuration persisted in server SQLite.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerConfig {
    pub window_start_eet: String,
    pub window_end_eet: String,
    pub global_paused: bool,
    pub enabled_platforms: Vec<Platform>,
    #[serde(default = "default_tracked_event_retention_days")]
    pub tracked_event_retention_days: u32,
    #[serde(default)]
    pub tuning: crate::tuning::ServerTuning,
    #[serde(default)]
    pub listing_sources: BTreeMap<Platform, ListingSourceMode>,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            window_start_eet: "09:00".to_string(),
            window_end_eet: "21:00".to_string(),
            global_paused: false,
            enabled_platforms: Platform::ALL.to_vec(),
            tracked_event_retention_days: DEFAULT_TRACKED_EVENT_RETENTION_DAYS,
            tuning: crate::tuning::ServerTuning::default(),
            listing_sources: BTreeMap::new(),
        }
    }
}

impl ServerConfig {
    pub fn is_platform_enabled(&self, platform: Platform) -> bool {
        self.enabled_platforms.contains(&platform)
    }

    pub fn listing_source_for(&self, platform: Platform) -> ListingSourceMode {
        if !platform.supports_rss() {
            return ListingSourceMode::HtmlOnly;
        }
        self.listing_sources
            .get(&platform)
            .copied()
            .unwrap_or(ListingSourceMode::HtmlOnly)
    }

    pub fn set_listing_source(&mut self, platform: Platform, mode: ListingSourceMode) {
        let normalized = mode.normalized_for(platform);
        if normalized == ListingSourceMode::HtmlOnly {
            self.listing_sources.remove(&platform);
        } else {
            self.listing_sources.insert(platform, normalized);
        }
    }
}

/// High-level scraper health state for a platform.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HealthStatus {
    Idle,
    Healthy,
    Backoff,
    Warning,
    Disabled,
}

impl HealthStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            HealthStatus::Idle => "idle",
            HealthStatus::Healthy => "healthy",
            HealthStatus::Backoff => "backoff",
            HealthStatus::Warning => "warning",
            HealthStatus::Disabled => "disabled",
        }
    }
}

impl FromStr for HealthStatus {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "idle" => Ok(HealthStatus::Idle),
            "healthy" => Ok(HealthStatus::Healthy),
            "backoff" => Ok(HealthStatus::Backoff),
            "warning" => Ok(HealthStatus::Warning),
            "disabled" => Ok(HealthStatus::Disabled),
            other => Err(format!("unknown health status: {other}")),
        }
    }
}

/// Classification for a possible scraper coverage gap (#27).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoverageGapKind {
    OutageGap,
    ZeroOverlap,
}

impl CoverageGapKind {
    pub fn as_str(self) -> &'static str {
        match self {
            CoverageGapKind::OutageGap => "outage_gap",
            CoverageGapKind::ZeroOverlap => "zero_overlap",
        }
    }

    pub fn display_label(self) -> &'static str {
        match self {
            CoverageGapKind::OutageGap => "Outage gap",
            CoverageGapKind::ZeroOverlap => "Zero overlap",
        }
    }
}

impl FromStr for CoverageGapKind {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "outage_gap" => Ok(CoverageGapKind::OutageGap),
            "zero_overlap" => Ok(CoverageGapKind::ZeroOverlap),
            other => Err(format!("unknown coverage gap kind: {other}")),
        }
    }
}

/// Persistent possible-gap warning stored on `PlatformHealth` until acknowledged (#27).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoverageWarning {
    pub kind: CoverageGapKind,
    pub platform: Platform,
    pub detected_at: DateTime<Utc>,
    #[serde(default)]
    pub previous_success_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub gap_secs: Option<u64>,
    pub message: String,
    #[serde(default)]
    pub acknowledged: bool,
}

/// Per-platform scraper telemetry and conditional-fetch state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformHealth {
    pub platform: Platform,
    pub status: HealthStatus,
    pub last_check_at: Option<DateTime<Utc>>,
    pub last_success_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub last_new_job_at: Option<DateTime<Utc>>,
    pub last_http_status: Option<u16>,
    pub consecutive_http_failures: u32,
    pub consecutive_zero_parses: u32,
    pub backoff_until: Option<DateTime<Utc>>,
    pub last_etag: Option<String>,
    pub last_modified: Option<String>,
    #[serde(default)]
    pub last_rss_etag: Option<String>,
    #[serde(default)]
    pub last_rss_modified: Option<String>,
    #[serde(default)]
    pub rss_fallback_active: bool,
    pub last_error: Option<String>,
    pub total_inserted: u64,
    #[serde(default)]
    pub coverage_warning: Option<CoverageWarning>,
    #[serde(default)]
    pub last_listing_ids: Vec<String>,
}

impl PlatformHealth {
    pub fn new(platform: Platform) -> Self {
        Self {
            platform,
            status: HealthStatus::Idle,
            last_check_at: None,
            last_success_at: None,
            last_new_job_at: None,
            last_http_status: None,
            consecutive_http_failures: 0,
            consecutive_zero_parses: 0,
            backoff_until: None,
            last_etag: None,
            last_modified: None,
            last_rss_etag: None,
            last_rss_modified: None,
            rss_fallback_active: false,
            last_error: None,
            total_inserted: 0,
            coverage_warning: None,
            last_listing_ids: Vec::new(),
        }
    }

    /// Returns the active coverage warning when it exists and has not been dismissed.
    pub fn unacknowledged_coverage_warning(&self) -> Option<&CoverageWarning> {
        self.coverage_warning.as_ref().filter(|w| !w.acknowledged)
    }
}

/// Reason a Scraper Health Warning notification was emitted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WarningKind {
    ConsecutiveHttpBlocks,
    ConsecutiveZeroParses,
}

/// Structured warning emitted on 3 consecutive 403/429 blocks or 3 consecutive zero-result parses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthWarning {
    pub platform: Platform,
    pub kind: WarningKind,
    pub consecutive_count: u32,
    pub last_http_status: Option<u16>,
    pub message: String,
    pub occurred_at: DateTime<Utc>,
    pub from_local_fallback: bool,
}

/// Response payload for `GET /jobs?since_seq={N}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JobsPage {
    pub jobs: Vec<ServerJob>,
    pub latest_seq_id: i64,
    pub has_more: bool,
}

/// Response payload for `GET /health`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerHealthSnapshot {
    pub config: ServerConfig,
    pub platforms: Vec<PlatformHealth>,
    pub latest_seq_id: i64,
    pub total_jobs: u64,
    pub server_time: DateTime<Utc>,
}

/// Events streamed over `GET /events` (SSE).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerEvent {
    Job {
        job: Box<ServerJob>,
    },
    Health {
        health: Box<PlatformHealth>,
        warning: Option<HealthWarning>,
    },
    Config {
        config: ServerConfig,
    },
    Tracked {
        tracked: Box<crate::tracking::TrackedJob>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        event: Option<Box<crate::tracking::TrackedEvent>>,
    },
}

/// SSE `resync` event payload emitted when a subscriber falls behind the server broadcast buffer (#99).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SseResyncPayload {
    pub reason: String,
    pub skipped: u64,
}

impl SseResyncPayload {
    pub fn lagged(skipped: u64) -> Self {
        Self {
            reason: "lagged".to_string(),
            skipped,
        }
    }
}

/// Mode-scoped local scraper toggle and telemetry persisted in `local_scraper_state`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalScraperEntry {
    pub mode: MonitoringMode,
    pub platform: Platform,
    pub enabled: bool,
    pub health: PlatformHealth,
}

/// Request payload for `PUT /config/schedule`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleUpdateRequest {
    pub window_start_eet: String,
    pub window_end_eet: String,
}

/// Request payload for `PUT /control/platforms/{platform}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformToggleRequest {
    pub enabled: bool,
}

/// Request payload for `PUT /config/platforms/{platform}/source` (#82).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListingSourceUpdateRequest {
    pub listing_source_mode: ListingSourceMode,
}

/// Request payload for `PUT /config/retention` (#95).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetentionUpdateRequest {
    pub tracked_event_retention_days: u32,
}

/// Default and allowed bounds for desktop UI zoom scale (#95).
pub const DEFAULT_UI_ZOOM: f32 = 1.25;
pub const MIN_UI_ZOOM: f32 = 0.75;
pub const MAX_UI_ZOOM: f32 = 2.00;
pub const UI_ZOOM_PRESETS: [f32; 5] = [0.85, 1.00, 1.25, 1.50, 1.75];

/// Clamps a UI zoom value to `[0.75, 2.00]`, falling back to `1.25` when non-finite (#95).
pub fn clamp_ui_zoom(value: f32) -> f32 {
    if !value.is_finite() {
        return DEFAULT_UI_ZOOM;
    }
    value.clamp(MIN_UI_ZOOM, MAX_UI_ZOOM)
}

/// Validates that a UI zoom value is finite and within `0.75..=2.00` (#95).
pub fn validate_ui_zoom(value: f32) -> Result<f32, String> {
    if !value.is_finite() || !(MIN_UI_ZOOM..=MAX_UI_ZOOM).contains(&value) {
        return Err(format!(
            "UI zoom must be between {MIN_UI_ZOOM:.2} and {MAX_UI_ZOOM:.2} (got {value})."
        ));
    }
    Ok(value)
}

/// Time range presets shown in the sticky Analytics filter bar (#17, #95).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum AnalyticsTimeRange {
    #[serde(rename = "7d")]
    Days7,
    #[default]
    #[serde(rename = "30d")]
    Days30,
    #[serde(rename = "90d")]
    Days90,
    #[serde(rename = "all")]
    All,
}

impl AnalyticsTimeRange {
    pub const ALL: [AnalyticsTimeRange; 4] = [
        AnalyticsTimeRange::Days7,
        AnalyticsTimeRange::Days30,
        AnalyticsTimeRange::Days90,
        AnalyticsTimeRange::All,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            AnalyticsTimeRange::Days7 => "7d",
            AnalyticsTimeRange::Days30 => "30d",
            AnalyticsTimeRange::Days90 => "90d",
            AnalyticsTimeRange::All => "all",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            AnalyticsTimeRange::Days7 => "7d",
            AnalyticsTimeRange::Days30 => "30d",
            AnalyticsTimeRange::Days90 => "90d",
            AnalyticsTimeRange::All => "All",
        }
    }

    pub fn span_days(self) -> Option<i64> {
        match self {
            AnalyticsTimeRange::Days7 => Some(7),
            AnalyticsTimeRange::Days30 => Some(30),
            AnalyticsTimeRange::Days90 => Some(90),
            AnalyticsTimeRange::All => None,
        }
    }
}

impl FromStr for AnalyticsTimeRange {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "7d" | "days7" => Ok(Self::Days7),
            "30d" | "days30" => Ok(Self::Days30),
            "90d" | "days90" => Ok(Self::Days90),
            "all" => Ok(Self::All),
            other => Err(format!("unknown analytics time range: {other}")),
        }
    }
}

impl fmt::Display for AnalyticsTimeRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Timezone mode used for Analytics date bucketing and timestamps (#95).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnalyticsTimezone {
    /// Fixed `UTC+02:00` offset (default, DST-invariant).
    #[default]
    UtcPlus2,
    /// DST-aware `Africa/Cairo` timezone.
    AfricaCairo,
}

impl AnalyticsTimezone {
    pub const ALL: [AnalyticsTimezone; 2] =
        [AnalyticsTimezone::UtcPlus2, AnalyticsTimezone::AfricaCairo];

    pub fn as_str(self) -> &'static str {
        match self {
            AnalyticsTimezone::UtcPlus2 => "utc_plus_2",
            AnalyticsTimezone::AfricaCairo => "africa_cairo",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            AnalyticsTimezone::UtcPlus2 => "UTC+2 (fixed)",
            AnalyticsTimezone::AfricaCairo => "Africa/Cairo (DST)",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            AnalyticsTimezone::UtcPlus2 => "UTC+2",
            AnalyticsTimezone::AfricaCairo => "Cairo",
        }
    }

    pub fn index(self) -> usize {
        match self {
            AnalyticsTimezone::UtcPlus2 => 0,
            AnalyticsTimezone::AfricaCairo => 1,
        }
    }

    pub fn from_index(idx: usize) -> Self {
        match idx {
            1 => AnalyticsTimezone::AfricaCairo,
            _ => AnalyticsTimezone::UtcPlus2,
        }
    }
}

impl FromStr for AnalyticsTimezone {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "utc_plus_2" | "utc+2" | "utc2" => Ok(Self::UtcPlus2),
            "africa_cairo" | "africa/cairo" | "cairo" => Ok(Self::AfricaCairo),
            other => Err(format!("unknown analytics timezone: {other}")),
        }
    }
}

impl fmt::Display for AnalyticsTimezone {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Automatic desktop job history prune cadence (#95).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HistoryAutoPruneSchedule {
    #[default]
    Off,
    Daily,
    Weekly,
}

impl HistoryAutoPruneSchedule {
    pub const ALL: [HistoryAutoPruneSchedule; 3] = [
        HistoryAutoPruneSchedule::Off,
        HistoryAutoPruneSchedule::Daily,
        HistoryAutoPruneSchedule::Weekly,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            HistoryAutoPruneSchedule::Off => "off",
            HistoryAutoPruneSchedule::Daily => "daily",
            HistoryAutoPruneSchedule::Weekly => "weekly",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            HistoryAutoPruneSchedule::Off => "Off",
            HistoryAutoPruneSchedule::Daily => "Daily",
            HistoryAutoPruneSchedule::Weekly => "Weekly",
        }
    }

    pub fn index(self) -> usize {
        match self {
            HistoryAutoPruneSchedule::Off => 0,
            HistoryAutoPruneSchedule::Daily => 1,
            HistoryAutoPruneSchedule::Weekly => 2,
        }
    }

    pub fn from_index(idx: usize) -> Self {
        match idx {
            1 => HistoryAutoPruneSchedule::Daily,
            2 => HistoryAutoPruneSchedule::Weekly,
            _ => HistoryAutoPruneSchedule::Off,
        }
    }

    pub fn interval_duration(self) -> Option<chrono::Duration> {
        match self {
            HistoryAutoPruneSchedule::Off => None,
            HistoryAutoPruneSchedule::Daily => Some(chrono::Duration::hours(24)),
            HistoryAutoPruneSchedule::Weekly => Some(chrono::Duration::days(7)),
        }
    }
}

impl FromStr for HistoryAutoPruneSchedule {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "off" => Ok(Self::Off),
            "daily" => Ok(Self::Daily),
            "weekly" => Ok(Self::Weekly),
            other => Err(format!("unknown history auto-prune schedule: {other}")),
        }
    }
}

impl fmt::Display for HistoryAutoPruneSchedule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Default and allowed bounds for desktop job history cleanup cutoff days (#95).
pub const DEFAULT_CLEANUP_CUTOFF_DAYS: u32 = 90;
pub const MIN_CLEANUP_CUTOFF_DAYS: u32 = 1;
pub const MAX_CLEANUP_CUTOFF_DAYS: u32 = 3650;

pub fn clamp_cleanup_cutoff_days(days: u32) -> u32 {
    days.clamp(MIN_CLEANUP_CUTOFF_DAYS, MAX_CLEANUP_CUTOFF_DAYS)
}

pub fn validate_cleanup_cutoff_days(days: u32) -> Result<u32, String> {
    if !(MIN_CLEANUP_CUTOFF_DAYS..=MAX_CLEANUP_CUTOFF_DAYS).contains(&days) {
        return Err(format!(
            "Cleanup window must be between {MIN_CLEANUP_CUTOFF_DAYS} and {MAX_CLEANUP_CUTOFF_DAYS} days (got {days})."
        ));
    }
    Ok(days)
}

/// Automatic desktop SQLite backup cadence (#84).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackupCadence {
    #[default]
    Daily,
    Weekly,
}

impl BackupCadence {
    pub const ALL: [BackupCadence; 2] = [BackupCadence::Daily, BackupCadence::Weekly];

    pub fn as_str(self) -> &'static str {
        match self {
            BackupCadence::Daily => "daily",
            BackupCadence::Weekly => "weekly",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            BackupCadence::Daily => "Daily",
            BackupCadence::Weekly => "Weekly",
        }
    }

    pub fn index(self) -> usize {
        match self {
            BackupCadence::Daily => 0,
            BackupCadence::Weekly => 1,
        }
    }

    pub fn from_index(idx: usize) -> Self {
        match idx {
            1 => BackupCadence::Weekly,
            _ => BackupCadence::Daily,
        }
    }

    pub fn interval_duration(self) -> chrono::Duration {
        match self {
            BackupCadence::Daily => chrono::Duration::hours(24),
            BackupCadence::Weekly => chrono::Duration::days(7),
        }
    }
}

impl FromStr for BackupCadence {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "daily" => Ok(Self::Daily),
            "weekly" => Ok(Self::Weekly),
            other => Err(format!("unknown backup cadence: {other}")),
        }
    }
}

impl fmt::Display for BackupCadence {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Defaults and allowed bounds for automatic desktop SQLite backups (#84).
pub const DEFAULT_AUTO_BACKUP_ENABLED: bool = true;
pub const DEFAULT_BACKUP_RETENTION_COUNT: u32 = 7;
pub const MIN_BACKUP_RETENTION_COUNT: u32 = 1;
pub const MAX_BACKUP_RETENTION_COUNT: u32 = 100;

pub fn clamp_backup_retention_count(count: u32) -> u32 {
    count.clamp(MIN_BACKUP_RETENTION_COUNT, MAX_BACKUP_RETENTION_COUNT)
}

pub fn validate_backup_retention_count(count: u32) -> Result<u32, String> {
    if !(MIN_BACKUP_RETENTION_COUNT..=MAX_BACKUP_RETENTION_COUNT).contains(&count) {
        return Err(format!(
            "Backup retention count must be between {MIN_BACKUP_RETENTION_COUNT} and {MAX_BACKUP_RETENTION_COUNT} snapshots (got {count})."
        ));
    }
    Ok(count)
}

/// Default and allowed bounds for tracked-event retention days (#95).
pub const DEFAULT_TRACKED_EVENT_RETENTION_DAYS: u32 = 90;
pub const MIN_TRACKED_EVENT_RETENTION_DAYS: u32 = 1;
pub const MAX_TRACKED_EVENT_RETENTION_DAYS: u32 = 3650;

pub(crate) fn default_tracked_event_retention_days() -> u32 {
    DEFAULT_TRACKED_EVENT_RETENTION_DAYS
}

pub fn clamp_tracked_event_retention_days(days: u32) -> u32 {
    days.clamp(
        MIN_TRACKED_EVENT_RETENTION_DAYS,
        MAX_TRACKED_EVENT_RETENTION_DAYS,
    )
}

pub fn validate_tracked_event_retention_days(days: u32) -> Result<u32, String> {
    if !(MIN_TRACKED_EVENT_RETENTION_DAYS..=MAX_TRACKED_EVENT_RETENTION_DAYS).contains(&days) {
        return Err(format!(
            "Tracked-event retention must be between {MIN_TRACKED_EVENT_RETENTION_DAYS} and {MAX_TRACKED_EVENT_RETENTION_DAYS} days (got {days})."
        ));
    }
    Ok(days)
}

/// Default batch threshold at which matched job alerts switch from individual popups to a
/// single platform summary popup (`1..threshold` individual, `>= threshold` summary) (#94).
pub const DEFAULT_NOTIFICATION_BATCH_THRESHOLD: u32 = 4;
pub const MIN_NOTIFICATION_BATCH_THRESHOLD: u32 = 2;
pub const MAX_NOTIFICATION_BATCH_THRESHOLD: u32 = 50;

/// Clamps the notification batch summary threshold to `[2, 50]` (#94).
pub fn clamp_notification_batch_threshold(value: u32) -> u32 {
    value.clamp(
        MIN_NOTIFICATION_BATCH_THRESHOLD,
        MAX_NOTIFICATION_BATCH_THRESHOLD,
    )
}

/// Validates a notification batch summary threshold is within `2..=50` (#94).
pub fn validate_notification_batch_threshold(value: u32) -> Result<u32, String> {
    if !(MIN_NOTIFICATION_BATCH_THRESHOLD..=MAX_NOTIFICATION_BATCH_THRESHOLD).contains(&value) {
        return Err(format!(
            "Batch summary threshold must be between {MIN_NOTIFICATION_BATCH_THRESHOLD} and {MAX_NOTIFICATION_BATCH_THRESHOLD} (got {value})."
        ));
    }
    Ok(value)
}

/// Default action executed when clicking a matched job OS notification body (#94).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationClickAction {
    /// Focus and open the Radar desktop window on the job (default).
    #[default]
    OpenWindow,
    /// Open the job's marketplace URL directly in the default browser.
    OpenJobUrl,
}

impl NotificationClickAction {
    pub const ALL: [NotificationClickAction; 2] = [
        NotificationClickAction::OpenWindow,
        NotificationClickAction::OpenJobUrl,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            NotificationClickAction::OpenWindow => "open_window",
            NotificationClickAction::OpenJobUrl => "open_job_url",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            NotificationClickAction::OpenWindow => "Open Radar window",
            NotificationClickAction::OpenJobUrl => "Open job URL in browser",
        }
    }

    pub fn index(self) -> usize {
        match self {
            NotificationClickAction::OpenWindow => 0,
            NotificationClickAction::OpenJobUrl => 1,
        }
    }

    pub fn from_index(idx: usize) -> Self {
        match idx {
            1 => NotificationClickAction::OpenJobUrl,
            _ => NotificationClickAction::OpenWindow,
        }
    }
}

impl FromStr for NotificationClickAction {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "open_window" | "open-window" | "window" => Ok(NotificationClickAction::OpenWindow),
            "open_job_url" | "open-job-url" | "open_url" | "url" | "browser" => {
                Ok(NotificationClickAction::OpenJobUrl)
            }
            other => Err(format!("unknown notification click action: {other}")),
        }
    }
}

/// Granular desktop notification preferences persisted in `DesktopStore` (#94).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationPreferences {
    /// Emit OS popups for high-signal updates on tracked projects.
    pub tracked_alerts_enabled: bool,
    /// Emit OS popups for scraper health warnings (repeated blocks / zero parses).
    pub health_warnings_enabled: bool,
    /// Emit an OS popup (in addition to the in-app toast) for coverage-gap warnings.
    pub coverage_gap_os_alerts: bool,
    /// Play system sound with OS notifications.
    pub sound_enabled: bool,
    /// Display unread count and unread indicator dot on the system tray icon.
    pub tray_unread_badge_enabled: bool,
    /// Group matched job alerts into one summary popup when a batch reaches this count (2..=50).
    pub batch_summary_threshold: u32,
    /// Default action when clicking a job notification body.
    pub default_click_action: NotificationClickAction,
    /// Suppress OS popups for incoming jobs scored as `Low` while still saving them to Inbox (#64).
    #[serde(default)]
    pub mute_low_quality_alerts: bool,
}

impl Default for NotificationPreferences {
    fn default() -> Self {
        Self {
            tracked_alerts_enabled: true,
            health_warnings_enabled: true,
            coverage_gap_os_alerts: false,
            sound_enabled: true,
            tray_unread_badge_enabled: true,
            batch_summary_threshold: DEFAULT_NOTIFICATION_BATCH_THRESHOLD,
            default_click_action: NotificationClickAction::OpenWindow,
            mute_low_quality_alerts: false,
        }
    }
}

/// Default setting for automatic background desktop update checks (#107).
pub const DEFAULT_UPDATE_AUTO_CHECK: bool = true;

/// Release channel selected by the desktop self-updater (#107).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UpdateChannel {
    #[default]
    Stable,
    Beta,
}

impl UpdateChannel {
    pub const ALL: [UpdateChannel; 2] = [UpdateChannel::Stable, UpdateChannel::Beta];

    pub fn as_str(self) -> &'static str {
        match self {
            UpdateChannel::Stable => "stable",
            UpdateChannel::Beta => "beta",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            UpdateChannel::Stable => "Stable",
            UpdateChannel::Beta => "Beta",
        }
    }

    pub fn index(self) -> usize {
        match self {
            UpdateChannel::Stable => 0,
            UpdateChannel::Beta => 1,
        }
    }

    pub fn from_index(idx: usize) -> Self {
        match idx {
            1 => UpdateChannel::Beta,
            _ => UpdateChannel::Stable,
        }
    }
}

impl fmt::Display for UpdateChannel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for UpdateChannel {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "stable" => Ok(UpdateChannel::Stable),
            "beta" => Ok(UpdateChannel::Beta),
            other => Err(format!("unknown update channel: {other}")),
        }
    }
}

/// Validates and normalizes an optional custom Radar update server URL override (#107).
///
/// - Empty or whitespace-only input returns `Ok(String::new())`, clearing the override so the
///   client uses the default update service / GitHub Releases fallback.
/// - Non-empty URLs must use `https://` (or `http://` strictly for loopback hosts during local
///   testing), carry no embedded credentials, query string, or fragment, and have a valid host.
pub fn validate_update_server_url(raw: &str) -> Result<String, String> {
    if raw.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err("Update server URL must not contain control characters.".to_string());
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    let parsed = url::Url::parse(trimmed)
        .map_err(|_| "Enter a valid https:// update server URL.".to_string())?;
    let host = parsed
        .host_str()
        .filter(|h| !h.is_empty())
        .ok_or_else(|| "Update server URL must include a host.".to_string())?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("Update server URL must not embed credentials.".to_string());
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(
            "Update server URL must not include query parameters or fragments.".to_string(),
        );
    }
    let is_loopback = host.eq_ignore_ascii_case("localhost")
        || host == "127.0.0.1"
        || host == "[::1]"
        || host == "::1";
    match parsed.scheme() {
        "https" => {}
        "http" if is_loopback => {}
        "http" => {
            return Err(
                "Update server URL must use https:// (http:// is allowed only for localhost)."
                    .to_string(),
            );
        }
        other => {
            return Err(format!(
                "Unsupported update server URL scheme '{other}'; use https://."
            ));
        }
    }
    Ok(parsed.as_str().trim_end_matches('/').to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_notification_state_enforces_strict_precedence() {
        // Exact precedence: global paused > quiet hours > platform muted > low quality muted > dispatched.
        for paused in [false, true] {
            for quiet in [false, true] {
                for muted in [false, true] {
                    for low_muted in [false, true] {
                        let expected = if paused {
                            NotificationState::SuppressedPaused
                        } else if quiet {
                            NotificationState::SuppressedQuietHours
                        } else if muted {
                            NotificationState::SuppressedPlatformMuted
                        } else if low_muted {
                            NotificationState::SuppressedLowQuality
                        } else {
                            NotificationState::Dispatched
                        };
                        assert_eq!(
                            resolve_notification_state(paused, quiet, muted, low_muted),
                            expected,
                            "paused={paused} quiet={quiet} muted={muted} low_muted={low_muted}"
                        );
                    }
                }
            }
        }
        assert_eq!(
            NotificationState::from_str(NotificationState::SuppressedLowQuality.as_str()).unwrap(),
            NotificationState::SuppressedLowQuality
        );
        assert_eq!(
            NotificationState::SuppressedLowQuality.as_str(),
            "suppressed_low_quality"
        );
        assert_eq!(
            NotificationState::from_str(NotificationState::SuppressedStale.as_str()).unwrap(),
            NotificationState::SuppressedStale
        );
        assert_eq!(
            NotificationState::SuppressedStale.as_str(),
            "suppressed_stale"
        );
        let json = serde_json::to_string(&NotificationState::SuppressedStale).unwrap();
        assert_eq!(json, "\"suppressed_stale\"");
        assert_eq!(
            serde_json::from_str::<NotificationState>(&json).unwrap(),
            NotificationState::SuppressedStale
        );
    }

    #[test]
    fn is_stale_khamsat_listing_enforces_24h_boundary_and_keeps_missing_posted_at() {
        let now = DateTime::parse_from_rfc3339("2026-12-12T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let make_job = |platform: Platform, posted_at: Option<DateTime<Utc>>| ScrapedJob {
            platform,
            external_id: "101".into(),
            title: "Test".into(),
            description: "Desc".into(),
            url: format!("https://{}/test/101", platform.host()),
            budget_min: None,
            budget_max: None,
            currency: None,
            budget_raw: None,
            category: None,
            skills: vec![],
            offers_count: None,
            offers_count_is_lower_bound: false,
            project_type: None,
            renew_every: None,
            renew_raw: None,
            duration_raw: None,
            duration_days: None,
            project_status: None,
            client_metrics_json: None,
            attachments_json: None,
            last_activity_at: Some(now),
            agreed_price: None,
            agreed_duration_days: None,
            views_count: None,
            work_started_at: None,
            completed_at: None,
            category_id: None,
            posted_at,
            posted_raw: None,
            scraped_at: now,
        };

        let exact_24h = now - chrono::Duration::seconds(KHAMSAT_MAX_NOTIFICATION_AGE_SECS);
        let over_24h = exact_24h - chrono::Duration::seconds(1);
        assert!(!is_stale_khamsat_listing(
            &make_job(Platform::Khamsat, None),
            now
        ));
        assert!(!is_stale_khamsat_listing(
            &make_job(Platform::Khamsat, Some(now)),
            now
        ));
        assert!(!is_stale_khamsat_listing(
            &make_job(Platform::Khamsat, Some(now + chrono::Duration::hours(1))),
            now
        ));
        assert!(!is_stale_khamsat_listing(
            &make_job(Platform::Khamsat, Some(exact_24h)),
            now
        ));
        assert!(is_stale_khamsat_listing(
            &make_job(Platform::Khamsat, Some(over_24h)),
            now
        ));
        for other in [Platform::Mostaql, Platform::Nafezly, Platform::Kafiil] {
            assert!(!is_stale_khamsat_listing(
                &make_job(other, Some(now - chrono::Duration::days(7))),
                now
            ));
        }
    }

    #[test]
    fn issue_95_setting_helpers_and_serde_defaults() {
        assert_eq!(clamp_ui_zoom(0.1), MIN_UI_ZOOM);
        assert_eq!(clamp_ui_zoom(9.0), MAX_UI_ZOOM);
        assert_eq!(clamp_ui_zoom(f32::NAN), DEFAULT_UI_ZOOM);
        assert!(validate_ui_zoom(1.5).is_ok());
        assert!(validate_ui_zoom(0.5).is_err());
        assert!(validate_ui_zoom(2.5).is_err());
        assert!(validate_ui_zoom(f32::INFINITY).is_err());

        for range in AnalyticsTimeRange::ALL {
            assert_eq!(AnalyticsTimeRange::from_str(range.as_str()).unwrap(), range);
            let json = serde_json::to_string(&range).unwrap();
            assert_eq!(
                serde_json::from_str::<AnalyticsTimeRange>(&json).unwrap(),
                range
            );
        }
        assert_eq!(AnalyticsTimeRange::default(), AnalyticsTimeRange::Days30);

        for tz in AnalyticsTimezone::ALL {
            assert_eq!(AnalyticsTimezone::from_str(tz.as_str()).unwrap(), tz);
            assert_eq!(AnalyticsTimezone::from_index(tz.index()), tz);
        }
        assert_eq!(AnalyticsTimezone::default(), AnalyticsTimezone::UtcPlus2);

        for sched in HistoryAutoPruneSchedule::ALL {
            assert_eq!(
                HistoryAutoPruneSchedule::from_str(sched.as_str()).unwrap(),
                sched
            );
            assert_eq!(HistoryAutoPruneSchedule::from_index(sched.index()), sched);
        }
        assert_eq!(HistoryAutoPruneSchedule::Off.interval_duration(), None);
        assert!(
            HistoryAutoPruneSchedule::Daily
                .interval_duration()
                .is_some()
        );
        assert!(
            HistoryAutoPruneSchedule::Weekly
                .interval_duration()
                .is_some()
        );

        assert!(validate_cleanup_cutoff_days(0).is_err());
        assert!(validate_cleanup_cutoff_days(1).is_ok());
        assert!(validate_cleanup_cutoff_days(3650).is_ok());
        assert!(validate_cleanup_cutoff_days(3651).is_err());

        assert!(validate_tracked_event_retention_days(0).is_err());
        assert!(validate_tracked_event_retention_days(90).is_ok());
        assert!(validate_tracked_event_retention_days(3651).is_err());

        for cadence in BackupCadence::ALL {
            assert_eq!(BackupCadence::from_str(cadence.as_str()).unwrap(), cadence);
            assert_eq!(BackupCadence::from_index(cadence.index()), cadence);
        }
        assert_eq!(BackupCadence::default(), BackupCadence::Daily);
        assert_eq!(
            BackupCadence::Daily.interval_duration(),
            chrono::Duration::hours(24)
        );
        assert_eq!(
            BackupCadence::Weekly.interval_duration(),
            chrono::Duration::days(7)
        );
        assert!(BackupCadence::from_str("hourly").is_err());
        assert!(validate_backup_retention_count(0).is_err());
        assert!(validate_backup_retention_count(1).is_ok());
        assert!(validate_backup_retention_count(7).is_ok());
        assert!(validate_backup_retention_count(100).is_ok());
        assert!(validate_backup_retention_count(101).is_err());
        assert_eq!(clamp_backup_retention_count(0), 1);
        assert_eq!(clamp_backup_retention_count(500), 100);

        // Legacy ServerConfig JSON without tracked_event_retention_days defaults to 90.
        let legacy: ServerConfig = serde_json::from_str(
            r#"{"window_start_eet":"09:00","window_end_eet":"21:00","global_paused":false,"enabled_platforms":["mostaql"]}"#,
        )
        .unwrap();
        assert_eq!(legacy.tracked_event_retention_days, 90);
    }

    #[test]
    fn merge_detail_non_destructive_preserves_cached_fields_and_merges_v18_v23_v24() {
        let now = Utc::now();
        let mut existing = ScrapedJob {
            platform: Platform::Mostaql,
            external_id: "77".into(),
            title: "Original title".into(),
            description: "Existing full description".into(),
            url: "https://mostaql.com/project/77".into(),
            budget_min: Some(100.0),
            budget_max: Some(250.0),
            currency: Some("USD".into()),
            budget_raw: Some("$100 - $250".into()),
            category: Some("Development".into()),
            skills: vec!["Rust".into()],
            offers_count: Some(4),
            offers_count_is_lower_bound: false,
            project_type: Some(ProjectType::Recurring),
            renew_every: Some(RenewalPeriod::Month),
            renew_raw: Some("شهريا".into()),
            duration_raw: Some("10 أيام".into()),
            duration_days: Some(10),
            project_status: Some(ProjectStatus::Open),
            client_metrics_json: Some("{\"schema_version\":1,\"client_name\":\"Ali\"}".into()),
            attachments_json: None,
            last_activity_at: None,
            agreed_price: None,
            agreed_duration_days: None,
            views_count: None,
            work_started_at: None,
            completed_at: None,
            category_id: None,
            posted_at: Some(truncate_utc_secs(now - chrono::Duration::hours(2))),
            posted_raw: Some("منذ ساعتين".into()),
            scraped_at: truncate_utc_secs(now),
        };
        let original = existing.clone();

        // Empty/None detail payload must never wipe existing cached values.
        merge_detail_non_destructive(
            &mut existing,
            JobDetailData {
                description: Some("   ".into()),
                budget_raw: Some(String::new()),
                skills: Vec::new(),
                ..JobDetailData::default()
            },
        );
        assert_eq!(existing, original);

        // Partial update populates only incoming non-empty fields and deduplicates skills.
        merge_detail_non_destructive(
            &mut existing,
            JobDetailData {
                description: Some("Updated full description".into()),
                skills: vec!["rust".into(), "SQLite".into()],
                offers_count: Some(9),
                project_status: Some(ProjectStatus::InProgress),
                duration_raw: Some("14 أيام".into()),
                duration_days: Some(14),
                project_type: Some(ProjectType::Fixed),
                renew_every: None,
                renew_raw: None,
                budget_raw: Some("$250 - $500".into()),
                client_metrics_json: Some("{\"schema_version\":1,\"client_name\":\"Sara\"}".into()),
                ..JobDetailData::default()
            },
        );
        assert_eq!(existing.description, "Updated full description");
        assert_eq!(existing.skills, vec!["Rust", "SQLite"]);
        assert_eq!(existing.offers_count, Some(9));
        assert_eq!(existing.budget_min, Some(100.0));
        assert_eq!(existing.budget_max, Some(250.0));
        assert_eq!(existing.budget_raw.as_deref(), Some("$250 - $500"));
        assert_eq!(existing.project_status, Some(ProjectStatus::InProgress));
        assert_eq!(existing.duration_raw.as_deref(), Some("14 أيام"));
        assert_eq!(existing.duration_days, Some(14));
        assert_eq!(existing.project_type, Some(ProjectType::Fixed));
        assert_eq!(existing.renew_every, Some(RenewalPeriod::Month));
        assert_eq!(existing.renew_raw.as_deref(), Some("شهريا"));
        assert_eq!(
            existing.client_metrics_json.as_deref(),
            Some("{\"schema_version\":1,\"client_name\":\"Sara\"}")
        );
    }

    #[test]
    fn check_detail_refresh_cooldown_enforces_job_and_platform_guards() {
        let now = DateTime::parse_from_rfc3339("2026-12-25T10:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let mut health = PlatformHealth::new(Platform::Mostaql);

        assert!(check_detail_refresh_cooldown(&health, None, now).is_ok());

        // 60s per-job cooldown.
        let err =
            check_detail_refresh_cooldown(&health, Some(now - chrono::Duration::seconds(15)), now)
                .unwrap_err();
        assert_eq!(err.reason, RefreshCooldownReason::JobCooldown);
        assert_eq!(err.retry_after_secs, 45);

        // Cooldown expired at exactly 60s.
        assert!(
            check_detail_refresh_cooldown(&health, Some(now - chrono::Duration::seconds(60)), now)
                .is_ok()
        );

        // Platform backoff longer than job cooldown wins.
        health.backoff_until = Some(now + chrono::Duration::seconds(120));
        let err =
            check_detail_refresh_cooldown(&health, Some(now - chrono::Duration::seconds(15)), now)
                .unwrap_err();
        assert_eq!(err.reason, RefreshCooldownReason::PlatformBackoff);
        assert_eq!(err.retry_after_secs, 120);

        // Shorter platform backoff lets longer job cooldown win.
        health.backoff_until = Some(now + chrono::Duration::seconds(10));
        let err =
            check_detail_refresh_cooldown(&health, Some(now - chrono::Duration::seconds(15)), now)
                .unwrap_err();
        assert_eq!(err.reason, RefreshCooldownReason::JobCooldown);
        assert_eq!(err.retry_after_secs, 45);
    }

    #[test]
    fn client_metrics_merge_and_lower_bound_offers_preserve_stronger_data() {
        let now = DateTime::parse_from_rfc3339("2026-12-25T10:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let mut stub = ListingStub::new(
            Platform::Kafiil,
            "99".into(),
            "Project".into(),
            "https://kafiil.com/project/99".into(),
        );
        stub.offers_count = Some(62);
        stub.offers_count_is_lower_bound = false;
        stub.client_metrics_json = ClientMetrics {
            client_id: Some("owner-1".into()),
            client_profile_url: Some("https://kafiil.com/u/owner-1".into()),
            client_name: Some("Listing Name".into()),
            hiring_rate: MetricValue::NotCalculated,
            ..Default::default()
        }
        .to_json_if_non_empty();

        let detail = JobDetailData {
            description: Some("Detail body".into()),
            offers_count: Some(50),
            offers_count_is_lower_bound: true,
            client_metrics_json: ClientMetrics {
                client_name: Some("Detail Name".into()),
                hiring_rate: MetricValue::Value(85.0),
                ..Default::default()
            }
            .to_json_if_non_empty(),
            agreed_price: Some(25.0),
            agreed_duration_days: Some(2),
            views_count: Some(3904),
            work_started_at: Some(now),
            completed_at: Some(now),
            category_id: Some(202),
            attachments_json: Some(
                r#"[{"name":"spec.pdf","url":"https://kafiil.com/uploads/spec.pdf"}]"#.into(),
            ),
            last_activity_at: Some(now),
            ..Default::default()
        };

        let merged = ScrapedJob::merge(stub, Some(detail), now);
        // Exact higher count (62) is preserved over DOM-cap lower bound (50+).
        assert_eq!(merged.offers_count, Some(62));
        assert!(!merged.offers_count_is_lower_bound);
        assert_eq!(merged.offers_count_label().as_deref(), Some("62"));

        let cm = ClientMetrics::from_json_str(merged.client_metrics_json.as_deref().unwrap())
            .expect("valid merged client metrics");
        assert_eq!(cm.client_id.as_deref(), Some("owner-1"));
        assert_eq!(
            cm.client_profile_url.as_deref(),
            Some("https://kafiil.com/u/owner-1")
        );
        assert_eq!(cm.client_name.as_deref(), Some("Detail Name"));
        assert_eq!(cm.hiring_rate, MetricValue::Value(85.0));

        assert_eq!(merged.agreed_price, Some(25.0));
        assert_eq!(merged.agreed_duration_days, Some(2));
        assert_eq!(merged.views_count, Some(3904));
        assert_eq!(merged.category_id, Some(202));
        assert_eq!(merged.last_activity_at, Some(now));

        // Lower-bound merge non-destructively updates when existing count was lower.
        let mut lb_job = merged.clone();
        lb_job.offers_count = Some(40);
        lb_job.offers_count_is_lower_bound = false;
        merge_detail_non_destructive(
            &mut lb_job,
            JobDetailData {
                offers_count: Some(50),
                offers_count_is_lower_bound: true,
                ..Default::default()
            },
        );
        assert_eq!(lb_job.offers_count, Some(50));
        assert!(lb_job.offers_count_is_lower_bound);
        assert_eq!(lb_job.offers_count_label().as_deref(), Some("50+"));
    }

    #[test]
    fn update_channel_and_server_url_validation() {
        for ch in UpdateChannel::ALL {
            assert_eq!(UpdateChannel::from_str(ch.as_str()).unwrap(), ch);
            assert_eq!(UpdateChannel::from_index(ch.index()), ch);
            let json = serde_json::to_string(&ch).unwrap();
            assert_eq!(serde_json::from_str::<UpdateChannel>(&json).unwrap(), ch);
        }
        assert_eq!(UpdateChannel::default(), UpdateChannel::Stable);
        assert!(UpdateChannel::from_str("nightly").is_err());

        assert_eq!(validate_update_server_url("").unwrap(), "");
        assert_eq!(validate_update_server_url("   ").unwrap(), "");
        assert_eq!(
            validate_update_server_url("https://updates.radar.dev/").unwrap(),
            "https://updates.radar.dev"
        );
        assert_eq!(
            validate_update_server_url("http://127.0.0.1:8787/").unwrap(),
            "http://127.0.0.1:8787"
        );
        assert_eq!(
            validate_update_server_url("http://localhost:9000").unwrap(),
            "http://localhost:9000"
        );
        // Remote plain HTTP, embedded credentials, query/fragment, and bad schemes are rejected.
        assert!(validate_update_server_url("http://updates.radar.dev").is_err());
        assert!(validate_update_server_url("https://user:pass@updates.radar.dev").is_err());
        assert!(validate_update_server_url("https://updates.radar.dev?foo=1").is_err());
        assert!(validate_update_server_url("https://updates.radar.dev#frag").is_err());
        assert!(validate_update_server_url("ftp://updates.radar.dev").is_err());
        assert!(validate_update_server_url("https://updates.radar.dev\n").is_err());
    }
}

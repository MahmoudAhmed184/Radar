use crate::text::{parse_budget_details, parse_duration_days, parse_relative_datetime};
use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

/// Schema version for `jobs.client_metrics_json` (ADR 0001 Shared Contract #3).
pub const CLIENT_METRICS_SCHEMA_VERSION: u32 = 1;

/// Formats a UTC timestamp to fixed-width `YYYY-MM-DDTHH:MM:SSZ` (ADR 0001 C6).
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

/// Normalized project lifecycle status across marketplaces (#18, ADR 0001 Shared Contract #3).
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

/// Three-state wrapper for client and project metadata metrics (ADR 0001 Shared Contract #3).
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

/// Versioned Stage 2 client/project metadata persisted in `jobs.client_metrics_json`
/// (ADR 0001 Shared Contract #3, shared by #18, #21, #23, and #29).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClientMetrics {
    pub schema_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_joined: Option<String>,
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
}

impl Default for ClientMetrics {
    fn default() -> Self {
        Self {
            schema_version: CLIENT_METRICS_SCHEMA_VERSION,
            client_name: None,
            client_type: None,
            client_joined: None,
            project_status_raw: None,
            hiring_rate: MetricValue::Missing,
            open_projects: MetricValue::Missing,
            in_progress_projects: MetricValue::Missing,
            ongoing_communications: MetricValue::Missing,
            avg_offer_amount: MetricValue::Missing,
        }
    }
}

impl ClientMetrics {
    pub fn is_empty(&self) -> bool {
        self.client_name.is_none()
            && self.client_type.is_none()
            && self.client_joined.is_none()
            && self.project_status_raw.is_none()
            && self.hiring_rate.is_missing()
            && self.open_projects.is_missing()
            && self.in_progress_projects.is_missing()
            && self.ongoing_communications.is_missing()
            && self.avg_offer_amount.is_missing()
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

    pub fn listing_url(self) -> &'static str {
        match self {
            Platform::Mostaql => "https://mostaql.com/projects",
            Platform::Khamsat => "https://khamsat.com/requests",
            Platform::Nafezly => "https://nafezly.com/projects",
            Platform::Kafiil => "https://kafiil.com/projects",
        }
    }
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
    pub posted_at: Option<DateTime<Utc>>,
    pub posted_raw: Option<String>,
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
    pub posted_at: Option<DateTime<Utc>>,
    pub posted_raw: Option<String>,
    pub scraped_at: DateTime<Utc>,
}

impl ScrapedJob {
    /// Stable composite key used across storage, sync, and notification click routing.
    pub fn composite_key(&self) -> String {
        format!("{}:{}", self.platform, self.external_id)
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
            offers_count: detail.offers_count.or(stub.offers_count),
            project_type: detail.project_type.or(stub.project_type),
            renew_every: detail.renew_every.or(stub.renew_every),
            renew_raw: detail.renew_raw.or(stub.renew_raw),
            duration_raw,
            duration_days,
            project_status: detail.project_status.or(stub.project_status),
            client_metrics_json: detail.client_metrics_json.or(stub.client_metrics_json),
            posted_at,
            posted_raw: detail.posted_raw.or(stub.posted_raw),
            scraped_at,
        }
    }
}

/// Resolves a real UTC `posted_at` timestamp on ingest from parsed absolute timestamps or
/// relative timestamp strings (Arabic/English) anchored to `scraped_at`.
/// Returns `None` when neither parses — never substitutes `scraped_at` (ADR 0001 C6).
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
/// Returns `None` when absent or unparseable instead of substituting `scraped_at` (ADR 0001 C6).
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MonitoringMode {
    #[default]
    Radar,
    SignalR,
    Local,
}

impl MonitoringMode {
    pub const ALL: [MonitoringMode; 3] = [
        MonitoringMode::Radar,
        MonitoringMode::SignalR,
        MonitoringMode::Local,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            MonitoringMode::Radar => "radar",
            MonitoringMode::SignalR => "signalr",
            MonitoringMode::Local => "local",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            MonitoringMode::Radar => "Radar server",
            MonitoringMode::SignalR => "SignalR server",
            MonitoringMode::Local => "Local",
        }
    }

    pub fn index(self) -> usize {
        match self {
            MonitoringMode::Radar => 0,
            MonitoringMode::SignalR => 1,
            MonitoringMode::Local => 2,
        }
    }

    pub fn from_index(idx: usize) -> Self {
        match idx {
            1 => MonitoringMode::SignalR,
            2 => MonitoringMode::Local,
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
            "signalr" => Ok(MonitoringMode::SignalR),
            "local" => Ok(MonitoringMode::Local),
            other => Err(format!("unknown monitoring mode: {other}")),
        }
    }
}

/// Persisted server-side job carrying its monotonic `seq_id` cursor.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServerJob {
    pub seq_id: i64,
    #[serde(flatten)]
    pub job: ScrapedJob,
}

/// Where a desktop job record originated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobSource {
    Server,
    SignalR,
    Local,
    LocalFallback,
}

impl JobSource {
    pub fn as_str(self) -> &'static str {
        match self {
            JobSource::Server => "server",
            JobSource::SignalR => "signalr",
            JobSource::Local => "local",
            JobSource::LocalFallback => "local_fallback",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            JobSource::Server => "Server sync",
            JobSource::SignalR => "SignalR server",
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
            "signalr" => Ok(JobSource::SignalR),
            "local" => Ok(JobSource::Local),
            "local_fallback" => Ok(JobSource::LocalFallback),
            other => Err(format!("unknown job source: {other}")),
        }
    }
}

/// Appearance mode preference persisted in desktop SQLite (`auto` follows KDE Plasma).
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
            "suppressed_catch_up" => Ok(NotificationState::SuppressedCatchUp),
            "failed" => Ok(NotificationState::Failed),
            other => Err(format!("unknown notification state: {other}")),
        }
    }
}

/// Resolves the [`NotificationState`] for an alert-eligible incoming job in strict
/// precedence order: global pause > quiet hours > per-platform mute > dispatched.
///
/// Disabled platforms (`#11`) are dropped prior to ingestion/notification evaluation.
pub fn resolve_notification_state(
    alerts_paused: bool,
    in_quiet_hours: bool,
    platform_alerts_muted: bool,
) -> NotificationState {
    if alerts_paused {
        NotificationState::SuppressedPaused
    } else if in_quiet_hours {
        NotificationState::SuppressedQuietHours
    } else if platform_alerts_muted {
        NotificationState::SuppressedPlatformMuted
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
}

/// Include keyword matching mode inside a Filter Profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KeywordMode {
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

/// Remote server scraping configuration persisted in server SQLite.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerConfig {
    pub window_start_eet: String,
    pub window_end_eet: String,
    pub global_paused: bool,
    pub enabled_platforms: Vec<Platform>,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            window_start_eet: "09:00".to_string(),
            window_end_eet: "21:00".to_string(),
            global_paused: false,
            enabled_platforms: Platform::ALL.to_vec(),
        }
    }
}

impl ServerConfig {
    pub fn is_platform_enabled(&self, platform: Platform) -> bool {
        self.enabled_platforms.contains(&platform)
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

/// Per-platform scraper telemetry and conditional-fetch state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformHealth {
    pub platform: Platform,
    pub status: HealthStatus,
    pub last_check_at: Option<DateTime<Utc>>,
    pub last_success_at: Option<DateTime<Utc>>,
    pub last_http_status: Option<u16>,
    pub consecutive_http_failures: u32,
    pub consecutive_zero_parses: u32,
    pub backoff_until: Option<DateTime<Utc>>,
    pub last_etag: Option<String>,
    pub last_modified: Option<String>,
    pub last_error: Option<String>,
    pub total_inserted: u64,
}

impl PlatformHealth {
    pub fn new(platform: Platform) -> Self {
        Self {
            platform,
            status: HealthStatus::Idle,
            last_check_at: None,
            last_success_at: None,
            last_http_status: None,
            consecutive_http_failures: 0,
            consecutive_zero_parses: 0,
            backoff_until: None,
            last_etag: None,
            last_modified: None,
            last_error: None,
            total_inserted: 0,
        }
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
        health: PlatformHealth,
        warning: Option<HealthWarning>,
    },
    Config {
        config: ServerConfig,
    },
}

/// Mode-scoped local scraper toggle and telemetry persisted in `local_scraper_state` (ADR 0001).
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notification_state_suppressed_platform_muted_round_trips() {
        let state = NotificationState::SuppressedPlatformMuted;
        assert_eq!(state.as_str(), "suppressed_platform_muted");
        assert_eq!(
            NotificationState::from_str("suppressed_platform_muted").unwrap(),
            state
        );
        let json = serde_json::to_string(&state).unwrap();
        assert_eq!(json, "\"suppressed_platform_muted\"");
        let parsed: NotificationState = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, state);
    }

    #[test]
    fn resolve_notification_state_enforces_strict_precedence() {
        // Exact precedence: global paused > quiet hours > platform muted > dispatched.
        let cases = [
            (false, false, false, NotificationState::Dispatched),
            (
                false,
                false,
                true,
                NotificationState::SuppressedPlatformMuted,
            ),
            (false, true, false, NotificationState::SuppressedQuietHours),
            (false, true, true, NotificationState::SuppressedQuietHours),
            (true, false, false, NotificationState::SuppressedPaused),
            (true, false, true, NotificationState::SuppressedPaused),
            (true, true, false, NotificationState::SuppressedPaused),
            (true, true, true, NotificationState::SuppressedPaused),
        ];
        for (paused, quiet, muted, expected) in cases {
            assert_eq!(
                resolve_notification_state(paused, quiet, muted),
                expected,
                "paused={paused} quiet={quiet} muted={muted}"
            );
        }
    }
}

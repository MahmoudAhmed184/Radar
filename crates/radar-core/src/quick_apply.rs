use crate::bridge_protocol::AutofillProposalPayload;
use crate::filter::{map_job_categories, normalize_category};
use crate::model::{JobCategory, Platform, ProjectType, ScrapedJob, format_utc_secs};
use chrono::{DateTime, Duration, Utc};
use rand::RngExt;
use serde::{Deserialize, Serialize};
use std::str::FromStr;
use thiserror::Error;
use url::{Host, Url};

/// Maximum Unicode scalar values allowed in a static Quick Apply template (`#19`, ADR 0001 C3).
pub const DEFAULT_TEMPLATE_MAX_CHARS: usize = 16_000;

/// Schema version for `QuickApplyRequest` handed to the companion extension transport (`#19`).
pub const QUICK_APPLY_SCHEMA_VERSION: u32 = 1;

/// Time-to-live in seconds for a queued Quick Apply prefill request (`5 minutes`).
pub const QUICK_APPLY_TTL_SECS: i64 = 300;

/// Maximum configurable price position percentage (`#32`).
pub const PRICE_POSITION_PCT_MAX: u8 = 100;

/// Maximum configurable extra delivery days buffer (`#32`).
pub const EXTRA_DAYS_MAX: u16 = 90;

/// Desktop-owned pricing and delivery buffer defaults for Quick Apply (`#32`, ADR 0001).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct QuickApplyPricingConfig {
    /// Percentage position (`0..=100`) between `budget_min` and `budget_max`.
    #[serde(default)]
    pub price_position_pct: u8,
    /// Extra delivery days (`0..=90`) added to `#24`'s parsed `duration_days` on non-recurring jobs.
    #[serde(default)]
    pub extra_days: u16,
}

impl QuickApplyPricingConfig {
    /// Returns a copy with `price_position_pct` clamped to `0..=100` and `extra_days` clamped to `0..=90`.
    pub fn clamped(self) -> Self {
        Self {
            price_position_pct: self.price_position_pct.min(PRICE_POSITION_PCT_MAX),
            extra_days: self.extra_days.min(EXTRA_DAYS_MAX),
        }
    }
}

/// Optional platform bid-form and duration bounds used to clamp computed prefill values (`#32`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct QuickApplyFormLimits {
    pub bid_min: Option<f64>,
    pub bid_max: Option<f64>,
    pub days_min: Option<u32>,
    pub days_max: Option<u32>,
}

/// Explicit reason why Quick Apply left the USD bid amount blank (`#32`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BidSkipReason {
    MissingBudget,
    NonUsd,
    NonPositive,
    InvertedBounds,
    InvalidFormBudgetRange,
}

impl BidSkipReason {
    pub fn as_str(self) -> &'static str {
        match self {
            BidSkipReason::MissingBudget => "missing_budget",
            BidSkipReason::NonUsd => "non_usd",
            BidSkipReason::NonPositive => "non_positive",
            BidSkipReason::InvertedBounds => "inverted_bounds",
            BidSkipReason::InvalidFormBudgetRange => "invalid_form_budget_range",
        }
    }

    pub fn display_label(self) -> &'static str {
        match self {
            BidSkipReason::MissingBudget => "missing budget",
            BidSkipReason::NonUsd => "non-USD budget",
            BidSkipReason::NonPositive => "non-positive budget",
            BidSkipReason::InvertedBounds => "inverted budget range",
            BidSkipReason::InvalidFormBudgetRange => "invalid form budget range",
        }
    }
}

impl std::fmt::Display for BidSkipReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Explicit reason why Quick Apply left delivery days blank (`#32`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DurationSkipReason {
    RecurringContract,
    MissingDuration,
    InvalidFormDurationRange,
}

impl DurationSkipReason {
    pub fn as_str(self) -> &'static str {
        match self {
            DurationSkipReason::RecurringContract => "recurring_contract",
            DurationSkipReason::MissingDuration => "missing_duration",
            DurationSkipReason::InvalidFormDurationRange => "invalid_form_duration_range",
        }
    }

    pub fn display_label(self) -> &'static str {
        match self {
            DurationSkipReason::RecurringContract => "recurring contract",
            DurationSkipReason::MissingDuration => "missing duration",
            DurationSkipReason::InvalidFormDurationRange => "invalid form duration range",
        }
    }
}

impl std::fmt::Display for DurationSkipReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Computed numeric prefill values and skip reasons for Quick Apply (`#32`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct QuickApplyNumbers {
    pub bid_usd: Option<i64>,
    pub delivery_days: Option<u32>,
    pub bid_skip_reason: Option<BidSkipReason>,
    pub duration_skip_reason: Option<DurationSkipReason>,
}

/// Computes the rounded whole-USD bid amount and buffered delivery days for a job (`#32`).
///
/// Uses integer arithmetic scaled to cents to avoid float drift and rounds half-up to whole USD:
/// `(min_cents * 100 + (max_cents - min_cents) * pct + 5_000) / 10_000`
/// (equivalent to `(min * 100 + (max - min) * pct + 50) / 100` for whole-dollar inputs).
pub fn compute_quick_apply_prefill_numbers(
    job: &ScrapedJob,
    cfg: QuickApplyPricingConfig,
    form_limits: QuickApplyFormLimits,
) -> QuickApplyNumbers {
    let cfg = cfg.clamped();
    let (bid_usd, bid_skip_reason) = compute_bid_usd(job, cfg.price_position_pct, form_limits);
    let (delivery_days, duration_skip_reason) =
        compute_delivery_days(job, cfg.extra_days, form_limits);
    QuickApplyNumbers {
        bid_usd,
        delivery_days,
        bid_skip_reason,
        duration_skip_reason,
    }
}

fn compute_bid_usd(
    job: &ScrapedJob,
    price_position_pct: u8,
    form_limits: QuickApplyFormLimits,
) -> (Option<i64>, Option<BidSkipReason>) {
    // Reject explicit non-USD currencies before inspecting bounds.
    let currency_norm = job
        .currency
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(cur) = currency_norm
        && !cur.eq_ignore_ascii_case("USD")
    {
        return (None, Some(BidSkipReason::NonUsd));
    }

    let Some(budget_min) = job.budget_min.filter(|v| v.is_finite()) else {
        return (None, Some(BidSkipReason::MissingBudget));
    };
    if currency_norm.is_none() {
        return (None, Some(BidSkipReason::NonUsd));
    }
    if budget_min <= 0.0 {
        return (None, Some(BidSkipReason::NonPositive));
    }

    let budget_max = job.budget_max.filter(|v| v.is_finite());
    if let Some(max_val) = budget_max
        && max_val < budget_min
    {
        return (None, Some(BidSkipReason::InvertedBounds));
    }

    let bid_min_limit = form_limits.bid_min.filter(|v| v.is_finite());
    let bid_max_limit = form_limits.bid_max.filter(|v| v.is_finite());
    if let (Some(bmin), Some(bmax)) = (bid_min_limit, bid_max_limit)
        && bmin > bmax
    {
        return (None, Some(BidSkipReason::InvalidFormBudgetRange));
    }

    // Scale USD bounds to integer cents so fractional inputs (e.g. 100.50) stay exact.
    // Guard against extreme magnitudes that would overflow i64 during cent scaling.
    const MAX_USD: f64 = 1.0e12;
    let effective_max = budget_max.unwrap_or(budget_min);
    if budget_min > MAX_USD || effective_max > MAX_USD {
        return (None, Some(BidSkipReason::MissingBudget));
    }

    let min_cents = (budget_min * 100.0).round() as i128;
    let max_cents = (effective_max * 100.0).round() as i128;
    let pct = i128::from(price_position_pct);
    // Exact half-up rounding to whole USD from USD * 10_000.
    let raw_scaled = min_cents * 100 + (max_cents - min_cents) * pct;
    let rounded_usd = (raw_scaled + 5_000) / 10_000;
    let Ok(mut bid) = i64::try_from(rounded_usd) else {
        return (None, Some(BidSkipReason::MissingBudget));
    };

    if let Some(bmin) = bid_min_limit {
        let min_int = bmin.ceil() as i64;
        if let Some(bmax) = bid_max_limit {
            let max_int = bmax.floor() as i64;
            if min_int > max_int {
                return (None, Some(BidSkipReason::InvalidFormBudgetRange));
            }
            bid = bid.clamp(min_int, max_int);
        } else if bid < min_int {
            bid = min_int;
        }
    } else if let Some(bmax) = bid_max_limit {
        let max_int = bmax.floor() as i64;
        if bid > max_int {
            bid = max_int;
        }
    }

    (Some(bid), None)
}

fn compute_delivery_days(
    job: &ScrapedJob,
    extra_days: u16,
    form_limits: QuickApplyFormLimits,
) -> (Option<u32>, Option<DurationSkipReason>) {
    if job.project_type == Some(ProjectType::Recurring) {
        return (None, Some(DurationSkipReason::RecurringContract));
    }
    if let (Some(dmin), Some(dmax)) = (form_limits.days_min, form_limits.days_max)
        && dmin > dmax
    {
        return (None, Some(DurationSkipReason::InvalidFormDurationRange));
    }
    match job.duration_days.filter(|d| *d > 0) {
        Some(days) => {
            let mut computed = days.saturating_add(u32::from(extra_days));
            if let Some(dmin) = form_limits.days_min {
                computed = computed.max(dmin);
            }
            if let Some(dmax) = form_limits.days_max {
                computed = computed.min(dmax);
            }
            (Some(computed), None)
        }
        None => (None, Some(DurationSkipReason::MissingDuration)),
    }
}

/// Centralized platform capability gate for Quick Apply (`#19`, ADR 0001 C5).
///
/// Every entry point (reading pane button, `A` shortcut, command palette, and notification
/// action builder) must route through [`quick_apply_capability`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuickApplyCapability {
    Enabled,
    Disabled { reason: &'static str },
}

impl QuickApplyCapability {
    pub fn is_enabled(self) -> bool {
        matches!(self, QuickApplyCapability::Enabled)
    }

    pub fn disabled_reason(self) -> Option<&'static str> {
        match self {
            QuickApplyCapability::Enabled => None,
            QuickApplyCapability::Disabled { reason } => Some(reason),
        }
    }
}

/// Returns whether Quick Apply prefill is enabled for `platform`.
/// All four marketplaces (`mostaql`, `khamsat`, `nafezly`, `kafiil`) are enabled.
pub fn quick_apply_capability(platform: Platform) -> QuickApplyCapability {
    match platform {
        Platform::Mostaql | Platform::Khamsat | Platform::Nafezly | Platform::Kafiil => {
            QuickApplyCapability::Enabled
        }
    }
}

/// Convenience boolean wrapper around [`quick_apply_capability`].
pub fn is_quick_apply_supported(platform: Platform) -> bool {
    quick_apply_capability(platform).is_enabled()
}

/// D-Bus / `rune-notify` action ID for the matched job notification Quick Apply button (`#16`).
pub const QUICK_APPLY_NOTIFICATION_ACTION_ID: &str = "quick_apply";

/// Human-readable button label for the matched job notification Quick Apply action (`#16`).
pub const QUICK_APPLY_NOTIFICATION_ACTION_LABEL: &str = "⚡ Quick Apply";

/// Returns whether a matched job notification should attach the Quick Apply action button (`#16`,
/// ADR 0001 C5). Reuses `#19`'s centralized platform capability gate and HTTPS URL allowlist.
pub fn should_attach_quick_apply_notification_action(job: &ScrapedJob) -> bool {
    is_quick_apply_supported(job.platform)
        && validate_quick_apply_url(job.platform, &job.url).is_ok()
}

/// Exact HTTPS `Host::Domain` allowlist for Quick Apply prefill dispatch (`#19`).
pub fn quick_apply_allowed_host(platform: Platform) -> Option<&'static str> {
    match platform {
        Platform::Mostaql => Some("mostaql.com"),
        Platform::Khamsat => Some("khamsat.com"),
        Platform::Nafezly => Some("nafezly.com"),
        Platform::Kafiil => Some("kafiil.com"),
    }
}

/// Static plain-text proposal template stored in `default_templates` (`#19`, ADR 0001 C3).
/// Kept strictly separate from `#21` AI `prompt_templates` (no `{placeholder}` interpolation).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DefaultTemplate {
    pub id: i64,
    pub name: String,
    pub category: Option<String>,
    pub normalized_category: Option<String>,
    pub body: String,
    pub is_default: bool,
    pub updated_at: DateTime<Utc>,
}

/// Explains why a `DefaultTemplate` was chosen for a job during Quick Apply resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TemplateMatchReason {
    CategoryMatch,
    GlobalDefault,
}

/// Resolved static template paired with how it matched the job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedDefaultTemplate {
    pub template: DefaultTemplate,
    pub reason: TemplateMatchReason,
}

/// Validates and trims a static `DefaultTemplate`'s name and plain-text body.
/// Rejects empty values and bodies exceeding [`DEFAULT_TEMPLATE_MAX_CHARS`] Unicode scalar values
/// without ever silently truncating.
pub fn validate_default_template(name: &str, body: &str) -> Result<(String, String), String> {
    let trimmed_name = name.trim();
    if trimmed_name.is_empty() {
        return Err("Template name cannot be empty.".to_string());
    }
    let trimmed_body = body.trim();
    if trimmed_body.is_empty() {
        return Err("Template text cannot be empty.".to_string());
    }
    let char_count = trimmed_body.chars().count();
    if char_count > DEFAULT_TEMPLATE_MAX_CHARS {
        return Err(format!(
            "Template text is {char_count} characters; maximum allowed is {DEFAULT_TEMPLATE_MAX_CHARS}."
        ));
    }
    Ok((trimmed_name.to_string(), trimmed_body.to_string()))
}

/// Normalizes an optional category string for `default_templates.normalized_category`.
///
/// Reuses `#22`'s comma-aware Arabic/English [`normalize_category`] and canonical
/// [`JobCategory`] mapping so spelling variants (e.g. hamza forms, `،` vs `,`, casing,
/// or platform category labels) collapse to one deterministic key. Empty values become `None`.
pub fn normalize_template_category(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() {
        return None;
    }
    let norm = normalize_category(trimmed);
    if norm.is_empty() {
        return None;
    }
    // 1. Canonical JobCategory key (`programming_development`) or display name.
    if let Ok(cat) = JobCategory::from_str(&norm) {
        return Some(cat.as_str().to_string());
    }
    for cat in JobCategory::ALL {
        if normalize_category(cat.display_name()) == norm {
            return Some(cat.as_str().to_string());
        }
    }
    // 2. Any marketplace's known raw Arabic category alias mapped via `#22`.
    for platform in Platform::ALL {
        let mapped = map_job_categories(platform, Some(trimmed));
        if mapped.len() == 1 {
            return Some(mapped[0].as_str().to_string());
        }
    }
    // 3. Fallback to comma-aware normalized text for custom categories.
    Some(norm)
}

/// Ordered candidate `normalized_category` lookup keys for a scraped job (`#19`, ADR 0001 C3).
/// Checks canonical `#22` `JobCategory` keys first, then the normalized raw category string.
pub fn job_category_lookup_keys(platform: Platform, raw_category: Option<&str>) -> Vec<String> {
    let Some(raw) = raw_category.map(str::trim).filter(|s| !s.is_empty()) else {
        return Vec::new();
    };
    let mut keys = Vec::new();
    for cat in map_job_categories(platform, Some(raw)) {
        let key = cat.as_str().to_string();
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    let norm = normalize_category(raw);
    if !norm.is_empty() && !keys.contains(&norm) {
        keys.push(norm);
    }
    keys
}

/// Errors produced while validating or constructing a [`QuickApplyRequest`].
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum QuickApplyError {
    #[error("{0}")]
    UnsupportedPlatform(&'static str),
    #[error("Job external ID cannot be empty.")]
    EmptyExternalJobId,
    #[error("Invalid project URL: {0}")]
    InvalidUrl(String),
    #[error("{0}")]
    InvalidProposalText(String),
}

/// Validates a project URL for Quick Apply prefill dispatch (`#19`).
///
/// Enforces:
/// - `https` scheme only
/// - no explicit port
/// - no embedded username or password
/// - exact `Host::Domain` match against the platform allowlist (no IP literals or subdomains)
/// - strips any URL fragment
pub fn validate_quick_apply_url(
    platform: Platform,
    raw_url: &str,
) -> Result<String, QuickApplyError> {
    let allowed_host = quick_apply_allowed_host(platform).ok_or_else(|| {
        QuickApplyError::UnsupportedPlatform(
            quick_apply_capability(platform)
                .disabled_reason()
                .unwrap_or("Platform does not support Quick Apply."),
        )
    })?;

    let trimmed = raw_url.trim();
    if trimmed.is_empty() {
        return Err(QuickApplyError::InvalidUrl("URL is empty.".to_string()));
    }
    let mut parsed = Url::parse(trimmed).map_err(|e| QuickApplyError::InvalidUrl(e.to_string()))?;
    if parsed.scheme() != "https" {
        return Err(QuickApplyError::InvalidUrl(
            "Only https:// URLs are allowed.".to_string(),
        ));
    }
    if parsed.port().is_some() {
        return Err(QuickApplyError::InvalidUrl(
            "Explicit ports are not allowed.".to_string(),
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(QuickApplyError::InvalidUrl(
            "URLs with embedded credentials are not allowed.".to_string(),
        ));
    }
    match parsed.host() {
        Some(Host::Domain(domain)) if domain.eq_ignore_ascii_case(allowed_host) => {}
        _ => {
            return Err(QuickApplyError::InvalidUrl(format!(
                "Host must be exactly {allowed_host}."
            )));
        }
    }
    parsed.set_fragment(None);
    Ok(parsed.to_string())
}

/// Generates a random RFC 4122 UUID v4 string (`xxxxxxxx-xxxx-4xxx-yxxx-xxxxxxxxxxxx`).
pub fn generate_uuid_v4() -> String {
    let mut bytes = [0u8; 16];
    rand::rng().fill(&mut bytes);
    bytes[6] = (bytes[6] & 0x0F) | 0x40;
    bytes[8] = (bytes[8] & 0x3F) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0],
        bytes[1],
        bytes[2],
        bytes[3],
        bytes[4],
        bytes[5],
        bytes[6],
        bytes[7],
        bytes[8],
        bytes[9],
        bytes[10],
        bytes[11],
        bytes[12],
        bytes[13],
        bytes[14],
        bytes[15],
    )
}

/// Versioned prefill payload contract handed to the companion extension transport (`#19`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuickApplyRequest {
    pub schema_version: u32,
    pub request_id: String,
    pub platform: String,
    pub external_job_id: String,
    pub job_url: String,
    pub proposal_text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub amount: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delivery_days: Option<u32>,
    pub created_at: String,
    pub expires_at: String,
}

impl QuickApplyRequest {
    /// Validates platform capability, URL allowlist, static proposal text, and computes
    /// pricing/duration fields using [`compute_quick_apply_prefill_numbers`], constructing a
    /// schema version `1` request with a fixed whole-second UTC `Z` 300s TTL.
    pub fn build(
        job: &ScrapedJob,
        proposal_text: &str,
        pricing: QuickApplyPricingConfig,
        form_limits: QuickApplyFormLimits,
        now: DateTime<Utc>,
        request_id: String,
    ) -> Result<Self, QuickApplyError> {
        if let QuickApplyCapability::Disabled { reason } = quick_apply_capability(job.platform) {
            return Err(QuickApplyError::UnsupportedPlatform(reason));
        }
        let external_job_id = job.external_id.trim();
        if external_job_id.is_empty() {
            return Err(QuickApplyError::EmptyExternalJobId);
        }
        let job_url = validate_quick_apply_url(job.platform, &job.url)?;
        let trimmed_body = proposal_text.trim();
        if trimmed_body.is_empty() {
            return Err(QuickApplyError::InvalidProposalText(
                "Template text cannot be empty.".to_string(),
            ));
        }
        let char_count = trimmed_body.chars().count();
        if char_count > DEFAULT_TEMPLATE_MAX_CHARS {
            return Err(QuickApplyError::InvalidProposalText(format!(
                "Template text is {char_count} characters; maximum allowed is {DEFAULT_TEMPLATE_MAX_CHARS}."
            )));
        }
        let numbers = compute_quick_apply_prefill_numbers(job, pricing, form_limits);
        let created = DateTime::from_timestamp(now.timestamp(), 0).unwrap_or(now);
        let expires = created + Duration::seconds(QUICK_APPLY_TTL_SECS);
        Ok(Self {
            schema_version: QUICK_APPLY_SCHEMA_VERSION,
            request_id,
            platform: job.platform.as_str().to_string(),
            external_job_id: external_job_id.to_string(),
            job_url,
            proposal_text: trimmed_body.to_string(),
            amount: numbers.bid_usd.map(|v| v as f64),
            delivery_days: numbers.delivery_days,
            created_at: format_utc_secs(created),
            expires_at: format_utc_secs(expires),
        })
    }

    /// Maps this validated request onto `#14`'s `autofill_proposal` bridge command payload.
    pub fn to_autofill_payload(
        &self,
        force_overwrite: bool,
    ) -> Result<AutofillProposalPayload, QuickApplyError> {
        let platform = Platform::from_str(&self.platform)
            .map_err(|_| QuickApplyError::UnsupportedPlatform("Unsupported platform."))?;
        Ok(AutofillProposalPayload {
            platform,
            project_url: self.job_url.clone(),
            body: self.proposal_text.clone(),
            bid_usd: self.amount,
            delivery_days: self.delivery_days,
            force_overwrite,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn sample_job(platform: Platform, url: &str, budget_min: Option<f64>) -> ScrapedJob {
        ScrapedJob {
            platform,
            external_id: "12345".into(),
            title: "Build Rust CLI".into(),
            description: "Need a fast CLI".into(),
            url: url.into(),
            budget_min,
            budget_max: budget_min.map(|b| b * 2.0),
            currency: Some("USD".into()),
            budget_raw: None,
            category: Some("برمجة، تطوير المواقع والتطبيقات".into()),
            skills: vec!["Rust".into()],
            offers_count: Some(2),
            project_type: None,
            renew_every: None,
            renew_raw: None,
            duration_raw: None,
            duration_days: None,
            project_status: None,
            client_metrics_json: None,
            posted_at: None,
            posted_raw: None,
            scraped_at: Utc.with_ymd_and_hms(2026, 12, 25, 10, 0, 0).unwrap(),
        }
    }

    #[test]
    fn capability_gate_enables_all_four_platforms() {
        for platform in Platform::ALL {
            assert!(is_quick_apply_supported(platform));
            assert_eq!(quick_apply_capability(platform).disabled_reason(), None);
        }
    }

    #[test]
    fn url_validation_enforces_https_exact_domain_and_strips_fragments() {
        assert_eq!(
            validate_quick_apply_url(Platform::Mostaql, "https://mostaql.com/project/99#bid-form")
                .unwrap(),
            "https://mostaql.com/project/99"
        );
        assert_eq!(
            validate_quick_apply_url(Platform::Khamsat, "https://khamsat.com/requests/55").unwrap(),
            "https://khamsat.com/requests/55"
        );
        assert_eq!(
            validate_quick_apply_url(Platform::Nafezly, "https://nafezly.com/project/77#top")
                .unwrap(),
            "https://nafezly.com/project/77"
        );
        assert_eq!(
            validate_quick_apply_url(Platform::Kafiil, "https://kafiil.com/project/26974#bid")
                .unwrap(),
            "https://kafiil.com/project/26974"
        );
        for bad in [
            "http://mostaql.com/project/99",
            "https://mostaql.com:8443/project/99",
            "https://127.0.0.1/project/99",
            "https://sub.mostaql.com/project/99",
            "https://evil.com/project/99",
            "https://user:pass@mostaql.com/project/99",
            "https://user@mostaql.com/project/99",
            "https://khamsat.com/project/99",
        ] {
            assert!(
                validate_quick_apply_url(Platform::Mostaql, bad).is_err(),
                "expected rejection for {bad}"
            );
        }
        assert!(validate_quick_apply_url(Platform::Kafiil, "http://kafiil.com/project/1").is_err());
        assert!(
            validate_quick_apply_url(Platform::Kafiil, "https://sub.kafiil.com/project/1").is_err()
        );
    }

    #[test]
    fn template_validation_uses_unicode_scalar_count_and_preserves_placeholders() {
        let max_body = "م".repeat(DEFAULT_TEMPLATE_MAX_CHARS);
        let (_, saved) = validate_default_template("  Arabic  ", &max_body).unwrap();
        assert_eq!(saved.chars().count(), DEFAULT_TEMPLATE_MAX_CHARS);

        let too_long = "م".repeat(DEFAULT_TEMPLATE_MAX_CHARS + 1);
        assert!(validate_default_template("Arabic", &too_long).is_err());
        assert!(validate_default_template("  ", "hello").is_err());
        assert!(validate_default_template("Valid", "   \n  ").is_err());

        let (_, literal) = validate_default_template("Static", "Hello {title} {budget}").unwrap();
        assert_eq!(literal, "Hello {title} {budget}");
    }

    #[test]
    fn category_normalization_collapses_arabic_and_english_variants() {
        assert_eq!(
            normalize_template_category(Some("برمجة، تطوير المواقع والتطبيقات")),
            Some("programming_development".to_string())
        );
        assert_eq!(
            normalize_template_category(Some("برمجه وتطوير")),
            Some("programming_development".to_string())
        );
        assert_eq!(
            normalize_template_category(Some("Programming, Web & Apps")),
            Some("programming_development".to_string())
        );
        assert_eq!(
            normalize_template_category(Some("  programming_development  ")),
            Some("programming_development".to_string())
        );
        assert_eq!(normalize_template_category(Some("   ")), None);
        assert_eq!(normalize_template_category(None), None);
        assert_eq!(
            normalize_template_category(Some("Custom، Category")),
            normalize_template_category(Some("custom, category"))
        );
    }

    #[test]
    fn quick_apply_request_contract_uses_computed_pricing_and_delivery() {
        let now = Utc.with_ymd_and_hms(2026, 12, 25, 12, 30, 45).unwrap();
        let req_id = generate_uuid_v4();
        assert_eq!(req_id.len(), 36);
        assert_eq!(&req_id[14..15], "4");

        let mut job = sample_job(
            Platform::Mostaql,
            "https://mostaql.com/project/1#frag",
            Some(150.0),
        );
        job.duration_days = Some(7);
        let cfg = QuickApplyPricingConfig {
            price_position_pct: 50,
            extra_days: 3,
        };
        let req = QuickApplyRequest::build(
            &job,
            "  Hello {title}  ",
            cfg,
            QuickApplyFormLimits::default(),
            now,
            req_id.clone(),
        )
        .unwrap();
        assert_eq!(req.schema_version, 1);
        assert_eq!(req.request_id, req_id);
        assert_eq!(req.platform, "mostaql");
        assert_eq!(req.job_url, "https://mostaql.com/project/1");
        assert_eq!(req.proposal_text, "Hello {title}");
        assert_eq!(req.amount, Some(225.0));
        assert_eq!(req.delivery_days, Some(10));
        assert_eq!(req.created_at, "2026-12-25T12:30:45Z");
        assert_eq!(req.expires_at, "2026-12-25T12:35:45Z");
        let payload = req.to_autofill_payload(false).unwrap();
        assert_eq!(payload.bid_usd, Some(225.0));
        assert_eq!(payload.delivery_days, Some(10));
    }

    #[test]
    fn pricing_formula_rounding_single_bound_clamping_and_skip_reasons() {
        let mut job = sample_job(
            Platform::Mostaql,
            "https://mostaql.com/project/1",
            Some(100.0),
        );
        job.budget_max = Some(250.0);
        let no_limits = QuickApplyFormLimits::default();

        // 0%, 50%, 100%
        assert_eq!(
            compute_quick_apply_prefill_numbers(
                &job,
                QuickApplyPricingConfig {
                    price_position_pct: 0,
                    extra_days: 0
                },
                no_limits
            )
            .bid_usd,
            Some(100)
        );
        assert_eq!(
            compute_quick_apply_prefill_numbers(
                &job,
                QuickApplyPricingConfig {
                    price_position_pct: 50,
                    extra_days: 0
                },
                no_limits
            )
            .bid_usd,
            Some(175)
        );
        assert_eq!(
            compute_quick_apply_prefill_numbers(
                &job,
                QuickApplyPricingConfig {
                    price_position_pct: 100,
                    extra_days: 0
                },
                no_limits
            )
            .bid_usd,
            Some(250)
        );

        // Half-up rounding: 100..101 at 50% => 100.5 => 101
        job.budget_max = Some(101.0);
        assert_eq!(
            compute_quick_apply_prefill_numbers(
                &job,
                QuickApplyPricingConfig {
                    price_position_pct: 50,
                    extra_days: 0
                },
                no_limits
            )
            .bid_usd,
            Some(101)
        );

        // Fractional fixed bound: 100.5 => 101, 100.49 => 100
        job.budget_min = Some(100.5);
        job.budget_max = None;
        assert_eq!(
            compute_quick_apply_prefill_numbers(
                &job,
                QuickApplyPricingConfig {
                    price_position_pct: 75,
                    extra_days: 0
                },
                no_limits
            )
            .bid_usd,
            Some(101)
        );
        job.budget_min = Some(100.49);
        assert_eq!(
            compute_quick_apply_prefill_numbers(
                &job,
                QuickApplyPricingConfig {
                    price_position_pct: 0,
                    extra_days: 0
                },
                no_limits
            )
            .bid_usd,
            Some(100)
        );

        // Single positive USD budget_min without budget_max stays fixed at any pct.
        job.budget_min = Some(300.0);
        job.budget_max = None;
        for pct in [0, 75, 100, 200] {
            assert_eq!(
                compute_quick_apply_prefill_numbers(
                    &job,
                    QuickApplyPricingConfig {
                        price_position_pct: pct,
                        extra_days: 0
                    },
                    no_limits
                )
                .bid_usd,
                Some(300)
            );
        }

        // Clamping to platform form limits and invalid form range.
        job.budget_min = Some(100.0);
        job.budget_max = Some(500.0);
        assert_eq!(
            compute_quick_apply_prefill_numbers(
                &job,
                QuickApplyPricingConfig {
                    price_position_pct: 0,
                    extra_days: 0
                },
                QuickApplyFormLimits {
                    bid_min: Some(150.0),
                    bid_max: Some(400.0),
                    ..Default::default()
                }
            )
            .bid_usd,
            Some(150)
        );
        assert_eq!(
            compute_quick_apply_prefill_numbers(
                &job,
                QuickApplyPricingConfig {
                    price_position_pct: 100,
                    extra_days: 0
                },
                QuickApplyFormLimits {
                    bid_min: Some(150.0),
                    bid_max: Some(400.0),
                    ..Default::default()
                }
            )
            .bid_usd,
            Some(400)
        );
        let bad_form = compute_quick_apply_prefill_numbers(
            &job,
            QuickApplyPricingConfig {
                price_position_pct: 50,
                extra_days: 0,
            },
            QuickApplyFormLimits {
                bid_min: Some(250.0),
                bid_max: Some(150.0),
                ..Default::default()
            },
        );
        assert_eq!(bad_form.bid_usd, None);
        assert_eq!(
            bad_form.bid_skip_reason.map(BidSkipReason::as_str),
            Some("invalid_form_budget_range")
        );

        // Missing, non-USD, zero/negative, non-finite, and inverted bounds.
        let mut missing = job.clone();
        missing.budget_min = None;
        assert_eq!(
            compute_quick_apply_prefill_numbers(
                &missing,
                QuickApplyPricingConfig::default(),
                no_limits
            )
            .bid_skip_reason,
            Some(BidSkipReason::MissingBudget)
        );

        let mut non_usd = job.clone();
        non_usd.currency = Some("EUR".into());
        assert_eq!(
            compute_quick_apply_prefill_numbers(
                &non_usd,
                QuickApplyPricingConfig::default(),
                no_limits
            )
            .bid_skip_reason,
            Some(BidSkipReason::NonUsd)
        );

        let mut no_cur = job.clone();
        no_cur.currency = None;
        assert_eq!(
            compute_quick_apply_prefill_numbers(
                &no_cur,
                QuickApplyPricingConfig::default(),
                no_limits
            )
            .bid_skip_reason,
            Some(BidSkipReason::NonUsd)
        );

        for invalid in [0.0, -25.0] {
            let mut non_pos = job.clone();
            non_pos.budget_min = Some(invalid);
            assert_eq!(
                compute_quick_apply_prefill_numbers(
                    &non_pos,
                    QuickApplyPricingConfig::default(),
                    no_limits
                )
                .bid_skip_reason,
                Some(BidSkipReason::NonPositive)
            );
        }

        let mut nan_min = job.clone();
        nan_min.budget_min = Some(f64::NAN);
        assert_eq!(
            compute_quick_apply_prefill_numbers(
                &nan_min,
                QuickApplyPricingConfig::default(),
                no_limits
            )
            .bid_skip_reason,
            Some(BidSkipReason::MissingBudget)
        );

        let mut inverted = job.clone();
        inverted.budget_min = Some(400.0);
        inverted.budget_max = Some(200.0);
        assert_eq!(
            compute_quick_apply_prefill_numbers(
                &inverted,
                QuickApplyPricingConfig::default(),
                no_limits
            )
            .bid_skip_reason,
            Some(BidSkipReason::InvertedBounds)
        );
    }

    #[test]
    fn delivery_duration_respects_project_type_and_clamps_extra_days() {
        let mut job = sample_job(
            Platform::Mostaql,
            "https://mostaql.com/project/1",
            Some(200.0),
        );
        job.duration_days = Some(7);
        job.project_type = Some(ProjectType::Fixed);
        let cfg = QuickApplyPricingConfig {
            price_position_pct: 50,
            extra_days: 150, // clamped to 90
        };
        let fixed = compute_quick_apply_prefill_numbers(&job, cfg, QuickApplyFormLimits::default());
        assert_eq!(fixed.delivery_days, Some(97));
        assert_eq!(fixed.duration_skip_reason, None);

        job.project_type = None;
        let unknown = compute_quick_apply_prefill_numbers(
            &job,
            QuickApplyPricingConfig {
                price_position_pct: 0,
                extra_days: 2,
            },
            QuickApplyFormLimits::default(),
        );
        assert_eq!(unknown.delivery_days, Some(9));

        job.project_type = Some(ProjectType::Recurring);
        let recurring = compute_quick_apply_prefill_numbers(
            &job,
            QuickApplyPricingConfig {
                price_position_pct: 50,
                extra_days: 5,
            },
            QuickApplyFormLimits::default(),
        );
        assert_eq!(recurring.bid_usd, Some(300));
        assert_eq!(recurring.delivery_days, None);
        assert_eq!(
            recurring.duration_skip_reason,
            Some(DurationSkipReason::RecurringContract)
        );

        job.project_type = Some(ProjectType::Fixed);
        job.duration_days = None;
        let missing = compute_quick_apply_prefill_numbers(
            &job,
            QuickApplyPricingConfig::default(),
            QuickApplyFormLimits::default(),
        );
        assert_eq!(missing.delivery_days, None);
        assert_eq!(
            missing.duration_skip_reason,
            Some(DurationSkipReason::MissingDuration)
        );

        // Live platform duration bounds (e.g. Nafezly/Kafiil 1..=90).
        job.duration_days = Some(85);
        let capped_high = compute_quick_apply_prefill_numbers(
            &job,
            QuickApplyPricingConfig {
                price_position_pct: 0,
                extra_days: 10,
            },
            QuickApplyFormLimits {
                days_min: Some(1),
                days_max: Some(90),
                ..Default::default()
            },
        );
        assert_eq!(capped_high.delivery_days, Some(90));
        assert_eq!(capped_high.duration_skip_reason, None);

        job.duration_days = Some(1);
        let capped_low = compute_quick_apply_prefill_numbers(
            &job,
            QuickApplyPricingConfig::default(),
            QuickApplyFormLimits {
                days_min: Some(3),
                days_max: Some(90),
                ..Default::default()
            },
        );
        assert_eq!(capped_low.delivery_days, Some(3));

        let bad_days = compute_quick_apply_prefill_numbers(
            &job,
            QuickApplyPricingConfig::default(),
            QuickApplyFormLimits {
                days_min: Some(10),
                days_max: Some(5),
                ..Default::default()
            },
        );
        assert_eq!(bad_days.delivery_days, None);
        assert_eq!(
            bad_days
                .duration_skip_reason
                .map(DurationSkipReason::as_str),
            Some("invalid_form_duration_range")
        );
    }

    #[test]
    fn notification_quick_apply_gate_allows_all_four_platforms_and_valid_urls_only() {
        let valid_urls = [
            (Platform::Mostaql, "https://mostaql.com/project/123-demo"),
            (
                Platform::Khamsat,
                "https://khamsat.com/community/requests/1",
            ),
            (Platform::Nafezly, "https://nafezly.com/project/60652"),
            (Platform::Kafiil, "https://kafiil.com/project/26974"),
        ];
        for (platform, url) in valid_urls {
            let job = sample_job(platform, url, Some(100.0));
            assert!(
                should_attach_quick_apply_notification_action(&job),
                "expected Quick Apply action enabled for {platform} ({url})"
            );
        }

        let invalid_urls = [
            (Platform::Mostaql, ""),
            (Platform::Mostaql, "http://mostaql.com/project/123"),
            (Platform::Khamsat, "https://evil.example/project/1"),
            (Platform::Nafezly, "https://sub.nafezly.com/project/1"),
            (Platform::Kafiil, "https://kafiil.com:8443/project/1"),
            (
                Platform::Kafiil,
                "https://user:pass@kafiil.com/project/26974",
            ),
            (Platform::Mostaql, "javascript:alert(1)"),
        ];
        for (platform, url) in invalid_urls {
            let job = sample_job(platform, url, Some(100.0));
            assert!(
                !should_attach_quick_apply_notification_action(&job),
                "expected Quick Apply action omitted for {platform} ({url})"
            );
        }
    }
}

use crate::bridge_protocol::AutofillProposalPayload;
use crate::filter::{map_job_categories, normalize_category};
use crate::model::{JobCategory, Platform, ScrapedJob, format_utc_secs};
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

/// Explicit disabled reason surfaced consistently across every Quick Apply entry point on Kafiil.
pub const KAFIIL_QUICK_APPLY_DISABLED_REASON: &str = "Quick Apply is not yet supported on Kafiil.";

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
/// Enabled: `mostaql`, `khamsat`, `nafezly`. Disabled: `kafiil` with explicit reason.
pub fn quick_apply_capability(platform: Platform) -> QuickApplyCapability {
    match platform {
        Platform::Mostaql | Platform::Khamsat | Platform::Nafezly => QuickApplyCapability::Enabled,
        Platform::Kafiil => QuickApplyCapability::Disabled {
            reason: KAFIIL_QUICK_APPLY_DISABLED_REASON,
        },
    }
}

/// Convenience boolean wrapper around [`quick_apply_capability`].
pub fn is_quick_apply_supported(platform: Platform) -> bool {
    quick_apply_capability(platform).is_enabled()
}

/// Exact HTTPS `Host::Domain` allowlist for Quick Apply prefill dispatch (`#19`).
pub fn quick_apply_allowed_host(platform: Platform) -> Option<&'static str> {
    match platform {
        Platform::Mostaql => Some("mostaql.com"),
        Platform::Khamsat => Some("khamsat.com"),
        Platform::Nafezly => Some("nafezly.com"),
        Platform::Kafiil => None,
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

/// Returns `Some(value)` only when `value` is finite and strictly greater than zero.
pub fn sanitize_quick_apply_amount(raw: Option<f64>) -> Option<f64> {
    raw.filter(|v| v.is_finite() && *v > 0.0)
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
    pub created_at: String,
    pub expires_at: String,
}

impl QuickApplyRequest {
    /// Validates platform capability, URL allowlist, static proposal text, and optional amount,
    /// constructing a schema version `1` request with a fixed whole-second UTC `Z` 300s TTL.
    pub fn build(
        job: &ScrapedJob,
        proposal_text: &str,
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
        let created = DateTime::from_timestamp(now.timestamp(), 0).unwrap_or(now);
        let expires = created + Duration::seconds(QUICK_APPLY_TTL_SECS);
        Ok(Self {
            schema_version: QUICK_APPLY_SCHEMA_VERSION,
            request_id,
            platform: job.platform.as_str().to_string(),
            external_job_id: external_job_id.to_string(),
            job_url,
            proposal_text: trimmed_body.to_string(),
            amount: sanitize_quick_apply_amount(job.budget_min),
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
            delivery_days: None,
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
    fn capability_gate_enables_three_and_disables_kafiil() {
        assert!(is_quick_apply_supported(Platform::Mostaql));
        assert!(is_quick_apply_supported(Platform::Khamsat));
        assert!(is_quick_apply_supported(Platform::Nafezly));
        assert!(!is_quick_apply_supported(Platform::Kafiil));
        let cap = quick_apply_capability(Platform::Kafiil);
        assert_eq!(
            cap.disabled_reason(),
            Some(KAFIIL_QUICK_APPLY_DISABLED_REASON)
        );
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
        assert!(
            validate_quick_apply_url(Platform::Kafiil, "https://kafiil.com/project/1").is_err()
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
    fn quick_apply_request_contract_and_amount_sanitization() {
        let now = Utc.with_ymd_and_hms(2026, 12, 25, 12, 30, 45).unwrap();
        let req_id = generate_uuid_v4();
        assert_eq!(req_id.len(), 36);
        assert_eq!(&req_id[14..15], "4");

        let job = sample_job(
            Platform::Mostaql,
            "https://mostaql.com/project/1#frag",
            Some(150.0),
        );
        let req = QuickApplyRequest::build(&job, "  Hello {title}  ", now, req_id.clone()).unwrap();
        assert_eq!(req.schema_version, 1);
        assert_eq!(req.request_id, req_id);
        assert_eq!(req.platform, "mostaql");
        assert_eq!(req.job_url, "https://mostaql.com/project/1");
        assert_eq!(req.proposal_text, "Hello {title}");
        assert_eq!(req.amount, Some(150.0));
        assert_eq!(req.created_at, "2026-12-25T12:30:45Z");
        assert_eq!(req.expires_at, "2026-12-25T12:35:45Z");

        for invalid_amt in [
            None,
            Some(0.0),
            Some(-10.0),
            Some(f64::NAN),
            Some(f64::INFINITY),
        ] {
            assert_eq!(sanitize_quick_apply_amount(invalid_amt), None);
        }
    }
}

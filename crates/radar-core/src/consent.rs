use crate::proposal::{AiSettings, DEFAULT_GEMINI_MODEL_ID, ExecutionMode};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use url::Url;

/// Canonical Google AI Studio base URL (without `/v1beta`).
pub const DEFAULT_GEMINI_BASE_URL: &str = "https://generativelanguage.googleapis.com";
/// Canonical standing-consent provider identifier for Direct Gemini API.
pub const STANDING_CONSENT_GEMINI_PROVIDER: &str = "gemini";

/// Normalizes an optional custom API base URL: trims whitespace, removes trailing slashes and
/// trailing `/v1beta`, and maps empty strings or the default Google AI Studio host to `None`.
pub fn normalize_custom_base_url(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    let without_version = trimmed
        .strip_suffix("/v1beta")
        .unwrap_or(trimmed)
        .trim_end_matches('/');
    if without_version.is_empty() || without_version.eq_ignore_ascii_case(DEFAULT_GEMINI_BASE_URL) {
        return None;
    }
    Some(without_version.to_string())
}

fn is_loopback_host(host: &str) -> bool {
    let normalized = host.trim_matches(['[', ']']);
    normalized.eq_ignore_ascii_case("localhost") || normalized == "127.0.0.1" || normalized == "::1"
}

/// Validates a user-configured Gemini-compatible custom base URL.
///
/// Empty input returns `Ok(None)` (meaning the default Google AI Studio endpoint).
/// Non-empty input must use `https://` (or `http://` strictly on loopback hosts for local
/// proxies/tests) with no embedded credentials, query string, or fragment.
pub fn validate_custom_base_url(raw: &str) -> Result<Option<String>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let parsed = Url::parse(trimmed).map_err(|err| format!("Invalid custom base URL: {err}"))?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("Custom base URL must not contain embedded credentials.".to_string());
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err("Custom base URL must not contain query parameters or fragments.".to_string());
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| "Custom base URL must include a host.".to_string())?;
    match parsed.scheme() {
        "https" => {}
        "http" if is_loopback_host(host) => {}
        "http" => {
            return Err(
                "Custom base URL must use https:// (http:// is allowed only for localhost / 127.0.0.1)."
                    .to_string(),
            );
        }
        other => {
            return Err(format!(
                "Unsupported custom base URL scheme '{other}' (use https://)."
            ));
        }
    }
    Ok(normalize_custom_base_url(Some(trimmed)))
}

/// Returns the canonical standing-consent provider identifier for the active `AiSettings`.
pub fn standing_consent_provider_id(settings: &AiSettings) -> String {
    match settings.default_execution_mode {
        ExecutionMode::DirectApi => STANDING_CONSENT_GEMINI_PROVIDER.to_string(),
        ExecutionMode::WebBridge | ExecutionMode::Prefill => {
            format!("web_bridge:{}", settings.default_bridge_target.as_str())
        }
    }
}

/// Returns a human-readable label for the active drafting provider shown in disclosures.
pub fn standing_consent_provider_label(settings: &AiSettings) -> String {
    match settings.default_execution_mode {
        ExecutionMode::DirectApi => format!("Gemini API ({STANDING_CONSENT_GEMINI_PROVIDER})"),
        ExecutionMode::WebBridge | ExecutionMode::Prefill => format!(
            "Browser bridge ({})",
            settings.default_bridge_target.display_name()
        ),
    }
}

/// Returns the canonical active model name bound by standing consent.
pub fn standing_consent_model(settings: &AiSettings) -> String {
    match settings.default_execution_mode {
        ExecutionMode::DirectApi => {
            let trimmed = settings.gemini_model_id.trim();
            if trimmed.is_empty() {
                DEFAULT_GEMINI_MODEL_ID.to_string()
            } else {
                trimmed.to_string()
            }
        }
        ExecutionMode::WebBridge | ExecutionMode::Prefill => "web_session".to_string(),
    }
}

/// Returns the normalized optional custom base URL bound by standing consent.
pub fn standing_consent_base_url(settings: &AiSettings) -> Option<String> {
    match settings.default_execution_mode {
        ExecutionMode::DirectApi => normalize_custom_base_url(settings.gemini_base_url.as_deref()),
        ExecutionMode::WebBridge | ExecutionMode::Prefill => None,
    }
}

/// Local-only singleton record persisted in `ai_standing_consent` (`#33`, ADR 0001 C2/C9).
///
/// Never synced to `radar-server`, excluded from `#28` `SettingsExport`, and always forced off
/// on any settings import.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AiStandingConsent {
    pub enabled: bool,
    pub provider: String,
    pub model: String,
    pub key_revision: u64,
    pub base_url: Option<String>,
    pub accepted_at: Option<DateTime<Utc>>,
}

impl AiStandingConsent {
    pub fn cleared() -> Self {
        Self::default()
    }
}

/// Pure guard checking whether persisted standing consent still matches the exact active
/// `(provider, model, key_revision, base_url)` tuple (`#33`).
pub fn is_standing_consent_valid(
    consent: &AiStandingConsent,
    active_provider: &str,
    active_model: &str,
    active_key_revision: u64,
    active_base_url: Option<&str>,
) -> bool {
    if !consent.enabled || consent.accepted_at.is_none() {
        return false;
    }
    let prov = active_provider.trim();
    let model = active_model.trim();
    if prov.is_empty() || model.is_empty() {
        return false;
    }
    consent.provider.trim() == prov
        && consent.model.trim() == model
        && consent.key_revision == active_key_revision
        && normalize_custom_base_url(consent.base_url.as_deref())
            == normalize_custom_base_url(active_base_url)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_consent() -> AiStandingConsent {
        AiStandingConsent {
            enabled: true,
            provider: "gemini".to_string(),
            model: "gemini-helium".to_string(),
            key_revision: 3,
            base_url: None,
            accepted_at: Some(Utc::now()),
        }
    }

    #[test]
    fn standing_consent_guard_requires_exact_binding() {
        let c = valid_consent();
        assert!(is_standing_consent_valid(
            &c,
            "gemini",
            "gemini-helium",
            3,
            None
        ));
        assert!(is_standing_consent_valid(
            &c,
            "gemini",
            "gemini-helium",
            3,
            Some("https://generativelanguage.googleapis.com/")
        ));
        assert!(is_standing_consent_valid(
            &c,
            "gemini",
            "gemini-helium",
            3,
            Some("https://generativelanguage.googleapis.com/v1beta/")
        ));
        assert!(!is_standing_consent_valid(
            &AiStandingConsent::default(),
            "gemini",
            "gemini-helium",
            0,
            None
        ));
        assert!(!is_standing_consent_valid(
            &c,
            "web_bridge:claude",
            "gemini-helium",
            3,
            None
        ));
        assert!(!is_standing_consent_valid(
            &c,
            "gemini",
            "gemini-2.5-pro",
            3,
            None
        ));
        assert!(!is_standing_consent_valid(
            &c,
            "gemini",
            "gemini-helium",
            4,
            None
        ));
        assert!(!is_standing_consent_valid(
            &c,
            "gemini",
            "gemini-helium",
            3,
            Some("https://proxy.example.com")
        ));
        let mut missing_ts = c;
        missing_ts.accepted_at = None;
        assert!(!is_standing_consent_valid(
            &missing_ts,
            "gemini",
            "gemini-helium",
            3,
            None
        ));
    }

    #[test]
    fn custom_base_url_validation_and_normalization() {
        assert_eq!(validate_custom_base_url("").unwrap(), None);
        assert_eq!(
            validate_custom_base_url("https://generativelanguage.googleapis.com/v1beta/").unwrap(),
            None
        );
        assert_eq!(
            validate_custom_base_url("https://proxy.example.com/gemini/v1beta/").unwrap(),
            Some("https://proxy.example.com/gemini".to_string())
        );
        assert_eq!(
            validate_custom_base_url("http://127.0.0.1:9090/").unwrap(),
            Some("http://127.0.0.1:9090".to_string())
        );
        assert!(validate_custom_base_url("http://remote.example.com").is_err());
        assert!(validate_custom_base_url("https://user:pass@proxy.example.com").is_err());
        assert!(validate_custom_base_url("https://proxy.example.com?key=1").is_err());
        assert!(validate_custom_base_url("ftp://proxy.example.com").is_err());
    }
}

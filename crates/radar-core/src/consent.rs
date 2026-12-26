use url::Url;

/// Canonical Google AI Studio base URL (without `/v1beta`).
pub const DEFAULT_GEMINI_BASE_URL: &str = "https://generativelanguage.googleapis.com";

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

#[cfg(test)]
mod tests {
    use super::*;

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

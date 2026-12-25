use crate::model::{
    CoverageGapKind, CoverageWarning, HealthStatus, MonitoringMode, Platform, PlatformHealth,
};
use chrono::{DateTime, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

const MAX_ERROR_SUMMARY_CHARS: usize = 240;

/// Coarse, non-sensitive classification for a platform's latest error (#27).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCategory {
    Timeout,
    HttpBlock,
    ParseEmpty,
    Network,
    Other,
}

/// Allowlisted coverage-gap fields safe to include in an exported health report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SanitizedCoverageWarning {
    pub kind: CoverageGapKind,
    pub detected_at: DateTime<Utc>,
    pub gap_secs: Option<u64>,
    pub acknowledged: bool,
}

impl From<&CoverageWarning> for SanitizedCoverageWarning {
    fn from(w: &CoverageWarning) -> Self {
        Self {
            kind: w.kind,
            detected_at: w.detected_at,
            gap_secs: w.gap_secs,
            acknowledged: w.acknowledged,
        }
    }
}

/// Allowlisted per-platform telemetry for local diagnostics export (#27).
/// Intentionally omits `last_etag`, `last_modified`, `last_listing_ids`, raw error bodies,
/// URLs, tokens, paths, and any job content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SanitizedPlatformHealth {
    pub platform: Platform,
    pub status: HealthStatus,
    pub last_check_at: Option<DateTime<Utc>>,
    pub last_success_at: Option<DateTime<Utc>>,
    pub last_new_job_at: Option<DateTime<Utc>>,
    pub last_http_status: Option<u16>,
    pub consecutive_http_failures: u32,
    pub consecutive_zero_parses: u32,
    pub backoff_until: Option<DateTime<Utc>>,
    pub total_inserted: u64,
    pub error_category: Option<ErrorCategory>,
    pub error_summary: Option<String>,
    pub coverage_warning: Option<SanitizedCoverageWarning>,
}

/// Allowlisted health report copied to clipboard from Settings -> Sources (#27).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SanitizedHealthReport {
    pub app_version: String,
    pub monitoring_mode: String,
    pub generated_at: DateTime<Utc>,
    pub platforms: Vec<SanitizedPlatformHealth>,
}

/// Maps HTTP status and raw error text to a coarse `ErrorCategory`.
pub fn classify_error_category(http_status: Option<u16>, raw_error: &str) -> ErrorCategory {
    let lower = raw_error.to_ascii_lowercase();
    if matches!(http_status, Some(403 | 429 | 202))
        || lower.contains("anti-bot")
        || lower.contains("rate-limit")
        || lower.contains("waf")
        || lower.contains("cloudflare")
        || lower.contains("challenge")
    {
        return ErrorCategory::HttpBlock;
    }
    if lower.contains("timed out") || lower.contains("timeout") {
        return ErrorCategory::Timeout;
    }
    if lower.contains("parsed 0 listings")
        || lower.contains("0 listings")
        || lower.contains("parse empty")
        || lower.contains("empty detail")
    {
        return ErrorCategory::ParseEmpty;
    }
    if lower.contains("dns")
        || lower.contains("connection refused")
        || lower.contains("connection reset")
        || lower.contains("unreachable")
        || lower.contains("network")
        || lower.contains("connect")
        || lower.contains("tls")
        || lower.contains("ssl")
        || lower.contains("eof")
        || lower.contains("socket")
    {
        return ErrorCategory::Network;
    }
    ErrorCategory::Other
}

/// Strips secrets, auth tokens, cookies, API keys, URLs/query strings, IPv4/IPv6 addresses
/// (including Tailscale ranges), hostnames, and filesystem paths from an error summary.
pub fn sanitize_error_summary(raw: &str) -> String {
    struct Patterns {
        header_secret: Regex,
        bearer: Regex,
        kv_secret: Regex,
        known_key_prefix: Regex,
        url_with_query: Regex,
        full_url: Regex,
        windows_path: Regex,
        unix_path: Regex,
        ipv6: Regex,
        ipv4: Regex,
        hostname: Regex,
        whitespace: Regex,
    }

    static RE: OnceLock<Patterns> = OnceLock::new();
    let p = RE.get_or_init(|| Patterns {
        header_secret: Regex::new(
            r"(?i)\b(?:authorization|cookie|set-cookie|x-api-key|x-auth-token|proxy-authorization)\s*:\s*[^\r\n]+",
        )
        .expect("valid header secret regex"),
        bearer: Regex::new(r"(?i)\b(?:bearer|basic)\s+[A-Za-z0-9._~+/=-]+")
            .expect("valid bearer regex"),
        kv_secret: Regex::new(
            r"(?i)\b(?:api[_-]?key|access[_-]?token|refresh[_-]?token|auth[_-]?token|id[_-]?token|token|secret|password|passwd|session[_-]?id|session|cf_clearance|aws-waf-token|cookie)\s*[=:]\s*[^\s;,&]+",
        )
        .expect("valid kv secret regex"),
        known_key_prefix: Regex::new(
            r"\b(?:AIza[0-9A-Za-z_\-]{12,}|sk-[0-9A-Za-z_\-]{12,}|gh[pousr]_[0-9A-Za-z_]{12,}|eyJ[0-9A-Za-z_\-]+\.[0-9A-Za-z_\-]+\.[0-9A-Za-z_\-]+)\b",
        )
        .expect("valid known key regex"),
        url_with_query: Regex::new(r#"(?i)https?://[^\s"'<>?#]+\?[^\s"'<>#]*"#)
            .expect("valid url query regex"),
        full_url: Regex::new(r#"(?i)https?://[^\s"'<>]+"#).expect("valid full url regex"),
        windows_path: Regex::new(r#"(?i)\b[a-z]:\\[^\s"'<>|]+"#).expect("valid windows path regex"),
        unix_path: Regex::new(
            r"(?:^|[\s(\[':=])(/(?:home|root|tmp|var|etc|opt|usr|mnt|media|run|Users|private)(?:/[^\s\x22\x27<>,;)\]]*)+)",
        )
        .expect("valid unix path regex"),
        ipv6: Regex::new(
            r"(?i)(?:\b(?:[0-9a-f]{1,4}:){2,7}[0-9a-f]{1,4}\b|\b(?:[0-9a-f]{1,4}:){1,6}::(?:[0-9a-f]{1,4}(?::[0-9a-f]{1,4})*)?\b|::1\b)",
        )
        .expect("valid ipv6 regex"),
        ipv4: Regex::new(r"\b(?:\d{1,3}\.){3}\d{1,3}(?::\d{1,5})?\b").expect("valid ipv4 regex"),
        hostname: Regex::new(
            r"(?i)\b(?:[a-z0-9](?:[a-z0-9\-]{0,61}[a-z0-9])?\.)+(?:ts\.net|local|internal|lan|home|com|net|org|io|dev|app|ai|eg|uk|de|cloud|online|site|info|biz|co|me)\b(?::\d{1,5})?",
        )
        .expect("valid hostname regex"),
        whitespace: Regex::new(r"\s+").expect("valid whitespace regex"),
    });

    let mut out = raw.to_string();
    out = p.header_secret.replace_all(&out, "[REDACTED]").into_owned();
    out = p.bearer.replace_all(&out, "[REDACTED]").into_owned();
    out = p.kv_secret.replace_all(&out, "[REDACTED]").into_owned();
    out = p
        .known_key_prefix
        .replace_all(&out, "[REDACTED]")
        .into_owned();
    out = p
        .url_with_query
        .replace_all(&out, "[URL_REDACTED]")
        .into_owned();
    out = p.full_url.replace_all(&out, "[URL_REDACTED]").into_owned();
    out = p
        .windows_path
        .replace_all(&out, "[PATH_REDACTED]")
        .into_owned();
    out = p
        .unix_path
        .replace_all(&out, |caps: &regex::Captures<'_>| {
            let full = caps.get(0).map(|m| m.as_str()).unwrap_or("");
            let path = caps.get(1).map(|m| m.as_str()).unwrap_or("");
            let prefix = &full[..full.len().saturating_sub(path.len())];
            format!("{prefix}[PATH_REDACTED]")
        })
        .into_owned();
    out = p.ipv6.replace_all(&out, "[IP_REDACTED]").into_owned();
    out = p.ipv4.replace_all(&out, "[IP_REDACTED]").into_owned();
    out = p.hostname.replace_all(&out, "[HOST_REDACTED]").into_owned();
    out = p.whitespace.replace_all(out.trim(), " ").into_owned();

    if out.chars().count() > MAX_ERROR_SUMMARY_CHARS {
        let truncated: String = out.chars().take(MAX_ERROR_SUMMARY_CHARS).collect();
        format!("{truncated}…")
    } else {
        out
    }
}

/// Builds a sanitized diagnostics report from an explicit field allowlist (#27).
pub fn build_sanitized_health_report(
    app_version: &str,
    monitoring_mode: MonitoringMode,
    generated_at: DateTime<Utc>,
    platforms: &[PlatformHealth],
) -> SanitizedHealthReport {
    let entries = platforms
        .iter()
        .map(|h| {
            let (error_category, error_summary) = match h
                .last_error
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(raw) => {
                    let cat = classify_error_category(h.last_http_status, raw);
                    let sanitized = sanitize_error_summary(raw);
                    let summary = (!sanitized.is_empty()).then_some(sanitized);
                    (Some(cat), summary)
                }
                None => (None, None),
            };
            SanitizedPlatformHealth {
                platform: h.platform,
                status: h.status,
                last_check_at: h.last_check_at,
                last_success_at: h.last_success_at,
                last_new_job_at: h.last_new_job_at,
                last_http_status: h.last_http_status,
                consecutive_http_failures: h.consecutive_http_failures,
                consecutive_zero_parses: h.consecutive_zero_parses,
                backoff_until: h.backoff_until,
                total_inserted: h.total_inserted,
                error_category,
                error_summary,
                coverage_warning: h
                    .coverage_warning
                    .as_ref()
                    .map(SanitizedCoverageWarning::from),
            }
        })
        .collect();

    SanitizedHealthReport {
        app_version: app_version.to_string(),
        monitoring_mode: monitoring_mode.display_name().to_string(),
        generated_at,
        platforms: entries,
    }
}

/// Serializes a `SanitizedHealthReport` as pretty-printed JSON suitable for clipboard export.
pub fn render_sanitized_health_report_json(
    app_version: &str,
    monitoring_mode: MonitoringMode,
    generated_at: DateTime<Utc>,
    platforms: &[PlatformHealth],
) -> Result<String, serde_json::Error> {
    let report =
        build_sanitized_health_report(app_version, monitoring_mode, generated_at, platforms);
    serde_json::to_string_pretty(&report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn sanitizer_strips_secrets_urls_ips_hostnames_and_paths() {
        let now = Utc.with_ymd_and_hms(2026, 12, 25, 10, 0, 0).unwrap();
        let raw_errors = [
            "Authorization: Bearer super-secret-jwt-12345 failed",
            "Cookie: session=abc123; cf_clearance=xyz987 rejected",
            "api_key=AIzaSySecretKey1234567890abcd rejected by endpoint",
            "GET https://mostaql.com/projects?token=hunter2&page=1 failed",
            "connect 100.88.12.34:8787 refused on fd7a:115c:a1e0::1234:5678",
            "host radar-vm.tail1234.ts.net unreachable",
            "cannot open /home/mahmoud-ahmed/.local/share/radar/radar.db",
            "failed reading C:\\Users\\mahmoud\\AppData\\Local\\radar.db",
            "secret token eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.signature leaked",
        ];

        for raw in raw_errors {
            let mut h = PlatformHealth::new(Platform::Mostaql);
            h.status = HealthStatus::Warning;
            h.last_error = Some(raw.to_string());
            h.last_etag = Some("\"secret-etag-value\"".to_string());
            h.last_modified = Some("Mon, 01 Jan 2026 00:00:00 GMT".to_string());
            h.last_listing_ids = vec!["123456".to_string()];

            let json =
                render_sanitized_health_report_json("0.4.0", MonitoringMode::Radar, now, &[h])
                    .unwrap();

            for forbidden in [
                "super-secret-jwt-12345",
                "cf_clearance=xyz987",
                "session=abc123",
                "AIzaSySecretKey1234567890abcd",
                "hunter2",
                "mostaql.com/projects?",
                "100.88.12.34",
                "fd7a:115c:a1e0::1234:5678",
                "radar-vm.tail1234.ts.net",
                "/home/mahmoud-ahmed",
                "C:\\\\Users\\\\mahmoud",
                "eyJhbGciOiJIUzI1NiJ9",
                "secret-etag-value",
                "last_etag",
                "last_modified",
                "last_listing_ids",
            ] {
                assert!(
                    !json.contains(forbidden),
                    "sanitized report leaked `{forbidden}` for raw error `{raw}`:\n{json}"
                );
            }
        }
    }

    #[test]
    fn report_includes_allowlisted_fields_and_coverage_warning() {
        let now = Utc.with_ymd_and_hms(2026, 12, 25, 10, 0, 0).unwrap();
        let mut h = PlatformHealth::new(Platform::Khamsat);
        h.status = HealthStatus::Healthy;
        h.last_check_at = Some(now);
        h.last_success_at = Some(now);
        h.last_new_job_at = Some(now - chrono::Duration::minutes(3));
        h.total_inserted = 12;
        h.last_error = Some("request timed out".into());
        h.coverage_warning = Some(CoverageWarning {
            kind: CoverageGapKind::OutageGap,
            platform: Platform::Khamsat,
            detected_at: now,
            previous_success_at: Some(now - chrono::Duration::minutes(12)),
            gap_secs: Some(720),
            message: "Possible gap of 12 min".into(),
            acknowledged: false,
        });

        let report = build_sanitized_health_report("0.4.0", MonitoringMode::Local, now, &[h]);
        assert_eq!(report.app_version, "0.4.0");
        assert_eq!(report.monitoring_mode, "Local");
        assert_eq!(report.platforms.len(), 1);
        let p = &report.platforms[0];
        assert_eq!(p.platform, Platform::Khamsat);
        assert_eq!(p.last_new_job_at, Some(now - chrono::Duration::minutes(3)));
        assert_eq!(p.error_category, Some(ErrorCategory::Timeout));
        let w = p.coverage_warning.as_ref().unwrap();
        assert_eq!(w.kind, CoverageGapKind::OutageGap);
        assert_eq!(w.gap_secs, Some(720));
        assert!(!w.acknowledged);
    }
}

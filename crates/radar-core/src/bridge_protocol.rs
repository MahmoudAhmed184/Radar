use crate::model::Platform;
use crate::proposal::BridgeTarget;
use serde::{Deserialize, Serialize};
use std::net::IpAddr;
use url::Url;

/// Canonical `#14` loopback WebSocket bridge defaults and close codes.
pub const BRIDGE_DEFAULT_PORT: u16 = 8788;
pub const BRIDGE_PROTOCOL_VERSION: u32 = 1;
pub const BRIDGE_CLOSE_DISPLACED: u16 = 4001;
pub const BRIDGE_CLOSE_AUTH_FAILED: u16 = 4002;
pub const BRIDGE_KEEPALIVE_SECS: u64 = 20;
pub const BRIDGE_AUTH_TIMEOUT_SECS: u64 = 2;
pub const AUTH_FETCH_MAX_BYTES: usize = 2 * 1024 * 1024;
pub const AUTH_FETCH_TIMEOUT_MS: u64 = 15_000;
pub const AUTOFILL_TTL_MS: u64 = 5 * 60 * 1000;

/// Canonical per-platform read-only HTTPS GET path prefixes for `#14` `auth_fetch`
/// (ADR 0001 C1). Note: `"/"` matches exact root path only, never as an open wildcard.
pub fn auth_fetch_host(platform: Platform) -> &'static str {
    match platform {
        Platform::Mostaql => "mostaql.com",
        Platform::Khamsat => "khamsat.com",
        Platform::Nafezly => "nafezly.com",
        Platform::Kafiil => "kafiil.com",
    }
}

pub fn auth_fetch_allowed_prefixes(platform: Platform) -> &'static [&'static str] {
    match platform {
        Platform::Mostaql => &["/", "/dashboard/bids", "/project/", "/projects", "/u/"],
        Platform::Khamsat => &["/user/", "/requests"],
        Platform::Nafezly => &["/", "/project/", "/projects", "/u/", "/my/", "/deals/"],
        Platform::Kafiil => &["/u/", "/user/", "/project/", "/projects"],
    }
}

/// Validates an `auth_fetch` URL and HTTP method against the strict `#14` allowlist.
pub fn is_allowed_auth_fetch(platform: Platform, raw_url: &str, method: &str) -> bool {
    if !method.trim().eq_ignore_ascii_case("GET") {
        return false;
    }
    let trimmed = raw_url.trim();
    if trimmed.is_empty() || trimmed.contains('#') {
        return false;
    }
    let Ok(parsed) = Url::parse(trimmed) else {
        return false;
    };
    if parsed.scheme() != "https"
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.port().is_some()
        || parsed.fragment().is_some()
    {
        return false;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };
    if !host.eq_ignore_ascii_case(auth_fetch_host(platform)) {
        return false;
    }

    let raw_after_scheme = trimmed.split_once("://").map(|(_, r)| r).unwrap_or("");
    let raw_path = raw_after_scheme
        .split_once('/')
        .map(|(_, p)| p)
        .unwrap_or("")
        .split('?')
        .next()
        .unwrap_or("");
    let raw_path_lower = raw_path.to_ascii_lowercase();
    if raw_path_lower.contains("..")
        || raw_path_lower.contains('\\')
        || raw_path_lower.contains("//")
        || raw_path_lower.contains("%2e")
        || raw_path_lower.contains("%2f")
        || raw_path_lower.contains("%5c")
    {
        return false;
    }

    let path = parsed.path();
    auth_fetch_allowed_prefixes(platform).iter().any(|prefix| {
        if *prefix == "/" {
            path == "/"
        } else if prefix.ends_with('/') {
            path.starts_with(prefix)
        } else {
            path == *prefix
                || path
                    .strip_prefix(prefix)
                    .is_some_and(|rest| rest.starts_with('/'))
        }
    })
}

/// Returns `true` only for valid browser-extension origins (`chrome-extension://<id>` or `moz-extension://<id>`).
pub fn is_allowed_extension_origin(origin: &str) -> bool {
    let trimmed = origin.trim();
    let rest = trimmed
        .strip_prefix("chrome-extension://")
        .or_else(|| trimmed.strip_prefix("moz-extension://"));
    let Some(host) = rest else {
        return false;
    };
    !host.is_empty()
        && !host.contains('/')
        && !host.contains('?')
        && !host.contains('#')
        && !host.chars().any(char::is_whitespace)
}

/// Validates that a bridge bind address is strictly loopback (`127.0.0.1` or `::1`).
pub fn is_loopback_bind(ip: IpAddr) -> bool {
    ip.is_loopback()
}

/// Constant-time byte slice equality check for bearer pairing tokens.
pub fn constant_time_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Canonical `#14` command names carried on the shared loopback bridge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BridgeCommandKind {
    AiGenerate,
    AuthFetch,
    AutofillProposal,
}

/// Status vocabulary for `ai_generate` responses (`#14` + `#12` acks).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AiGenerateStatus {
    Injected,
    Clicked,
    Completed,
    LoginRequired,
    CaptchaRequired,
    RateLimited,
    PermissionRequired,
    SelectorFailed,
    Timeout,
    ExtractionFailed,
    Cancelled,
    Interrupted,
}

/// Status vocabulary for `autofill_proposal` (`#14` shared contract parity).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutofillStatus {
    Applied,
    Partial,
    LoginRequired,
    AlreadyBid,
    FormNotFound,
    PermissionRequired,
    Unsupported,
    Expired,
}

/// Per-field outcome for `autofill_proposal` (`#14`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutofillFieldOutcome {
    Filled,
    SkippedNonEmpty,
    Missing,
    Unsupported,
}

/// Status vocabulary for `auth_fetch` (`#14` shared contract parity).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthFetchStatus {
    Ok,
    LoginRequired,
    RedirectBlocked,
    ChallengeRequired,
    PermissionRequired,
    RateLimited,
    TooLarge,
    Timeout,
    ForbiddenUrl,
    Error,
}

/// Payload for an `ai_generate` bridge command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiGeneratePayload {
    pub provider: BridgeTarget,
    pub chat_url: String,
    pub prompt: String,
    pub auto_click: bool,
    /// True when the desktop app just launched the browser straight to `chat_url`,
    /// instructing the companion extension to reuse and close that tab.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub launched_tab: bool,
}

/// Payload for an `auth_fetch` bridge command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthFetchPayload {
    pub platform: Platform,
    pub url: String,
    #[serde(default = "default_get_method")]
    pub method: String,
}

fn default_get_method() -> String {
    "GET".to_string()
}

/// Payload for an `autofill_proposal` bridge command (`#14` + ADR 0001 C5).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutofillProposalPayload {
    pub platform: Platform,
    pub project_url: String,
    pub body: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bid_usd: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delivery_days: Option<u32>,
    pub force_overwrite: bool,
}

/// Per-field outcome reported by `autofill_proposal_result`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutofillFieldResult {
    pub field: String,
    pub outcome: AutofillFieldOutcome,
}

/// Envelope exchanged over the authenticated loopback WebSocket bridge (`protocol_version: 1`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BridgeMessage {
    Auth {
        protocol_version: u32,
        token: String,
    },
    AuthOk {
        protocol_version: u32,
    },
    AuthError {
        protocol_version: u32,
        code: u16,
        message: String,
    },
    Ping {
        protocol_version: u32,
        ts_ms: i64,
    },
    Pong {
        protocol_version: u32,
        ts_ms: i64,
    },
    Command {
        id: String,
        protocol_version: u32,
        command: BridgeCommandKind,
        timeout_ms: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        ai_generate: Option<AiGeneratePayload>,
        #[serde(skip_serializing_if = "Option::is_none")]
        auth_fetch: Option<AuthFetchPayload>,
        #[serde(skip_serializing_if = "Option::is_none")]
        autofill_proposal: Option<AutofillProposalPayload>,
    },
    Cancel {
        id: String,
        protocol_version: u32,
    },
    CloseLaunchedTab {
        protocol_version: u32,
        url: String,
    },
    AiGenerateResult {
        id: String,
        protocol_version: u32,
        status: AiGenerateStatus,
        #[serde(skip_serializing_if = "Option::is_none")]
        output: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        tab_url: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    AuthFetchResult {
        id: String,
        protocol_version: u32,
        status: AuthFetchStatus,
        #[serde(skip_serializing_if = "Option::is_none")]
        http_status: Option<u16>,
        #[serde(skip_serializing_if = "Option::is_none")]
        content_type: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        final_url: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        body: Option<String>,
        login_detected: bool,
        challenge_detected: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        retry_after_ms: Option<u64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    AutofillProposalResult {
        id: String,
        protocol_version: u32,
        status: AutofillStatus,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        fields: Vec<AutofillFieldResult>,
        #[serde(skip_serializing_if = "Option::is_none")]
        tab_url: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
}

impl BridgeMessage {
    pub fn protocol_version(&self) -> u32 {
        match self {
            BridgeMessage::Auth {
                protocol_version, ..
            }
            | BridgeMessage::AuthOk { protocol_version }
            | BridgeMessage::AuthError {
                protocol_version, ..
            }
            | BridgeMessage::Ping {
                protocol_version, ..
            }
            | BridgeMessage::Pong {
                protocol_version, ..
            }
            | BridgeMessage::Command {
                protocol_version, ..
            }
            | BridgeMessage::Cancel {
                protocol_version, ..
            }
            | BridgeMessage::CloseLaunchedTab {
                protocol_version, ..
            }
            | BridgeMessage::AiGenerateResult {
                protocol_version, ..
            }
            | BridgeMessage::AuthFetchResult {
                protocol_version, ..
            }
            | BridgeMessage::AutofillProposalResult {
                protocol_version, ..
            } => *protocol_version,
        }
    }

    pub fn redacted_summary(&self) -> &'static str {
        match self {
            BridgeMessage::Auth { .. } => "auth [redacted]",
            BridgeMessage::AuthOk { .. } => "auth_ok",
            BridgeMessage::AuthError { .. } => "auth_error",
            BridgeMessage::Ping { .. } => "ping",
            BridgeMessage::Pong { .. } => "pong",
            BridgeMessage::Command { .. } => "command",
            BridgeMessage::Cancel { .. } => "cancel",
            BridgeMessage::CloseLaunchedTab { .. } => "close_launched_tab",
            BridgeMessage::AiGenerateResult { .. } => "ai_generate_result",
            BridgeMessage::AuthFetchResult { .. } => "auth_fetch_result",
            BridgeMessage::AutofillProposalResult { .. } => "autofill_proposal_result",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    #[test]
    fn validates_extension_origins_loopback_and_constant_time_tokens() {
        assert!(is_allowed_extension_origin(
            "chrome-extension://abcdefghijklmnop"
        ));
        assert!(is_allowed_extension_origin(
            "moz-extension://12345678-1234-1234-1234-1234567890ab"
        ));
        assert!(!is_allowed_extension_origin(""));
        assert!(!is_allowed_extension_origin("null"));
        assert!(!is_allowed_extension_origin("https://evil.example"));
        assert!(!is_allowed_extension_origin("http://127.0.0.1:8788"));
        assert!(!is_allowed_extension_origin("chrome-extension://"));
        assert!(!is_allowed_extension_origin("chrome-extension://abc/evil"));

        assert!(is_loopback_bind(IpAddr::V4(Ipv4Addr::LOCALHOST)));
        assert!(!is_loopback_bind(IpAddr::V4(Ipv4Addr::UNSPECIFIED)));
        assert!(!is_loopback_bind(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 5))));

        assert!(constant_time_eq("secret-token", "secret-token"));
        assert!(!constant_time_eq("secret-token", "secret-tokeN"));
        assert!(!constant_time_eq("secret-token", "short"));
    }

    #[test]
    fn redacted_summary_never_exposes_auth_token() {
        let auth = BridgeMessage::Auth {
            protocol_version: BRIDGE_PROTOCOL_VERSION,
            token: "super-secret-value".into(),
        };
        assert!(!auth.redacted_summary().contains("super-secret-value"));
    }

    #[test]
    fn auth_fetch_allowlist_enforces_https_get_host_and_exact_prefixes() {
        assert!(is_allowed_auth_fetch(
            Platform::Mostaql,
            "https://mostaql.com/",
            "GET"
        ));
        assert!(is_allowed_auth_fetch(
            Platform::Mostaql,
            "https://mostaql.com/dashboard/bids?page=2",
            "GET"
        ));
        assert!(is_allowed_auth_fetch(
            Platform::Mostaql,
            "https://mostaql.com/project/12345-test",
            "GET"
        ));
        assert!(is_allowed_auth_fetch(
            Platform::Mostaql,
            "https://mostaql.com/projects",
            "GET"
        ));
        assert!(is_allowed_auth_fetch(
            Platform::Mostaql,
            "https://mostaql.com/u/alice",
            "GET"
        ));
        assert!(is_allowed_auth_fetch(
            Platform::Khamsat,
            "https://khamsat.com/user/alice",
            "GET"
        ));
        assert!(is_allowed_auth_fetch(
            Platform::Khamsat,
            "https://khamsat.com/requests",
            "GET"
        ));
        assert!(is_allowed_auth_fetch(
            Platform::Nafezly,
            "https://nafezly.com/projects",
            "GET"
        ));
        assert!(is_allowed_auth_fetch(
            Platform::Nafezly,
            "https://nafezly.com/projects/web",
            "GET"
        ));
        assert!(is_allowed_auth_fetch(
            Platform::Nafezly,
            "https://nafezly.com/u/alice",
            "GET"
        ));
        assert!(is_allowed_auth_fetch(
            Platform::Nafezly,
            "https://nafezly.com/my/projects/all",
            "GET"
        ));
        assert!(is_allowed_auth_fetch(
            Platform::Nafezly,
            "https://nafezly.com/deals/list?self=2&type=all",
            "GET"
        ));
        assert!(is_allowed_auth_fetch(
            Platform::Kafiil,
            "https://kafiil.com/u/bob",
            "GET"
        ));
        assert!(is_allowed_auth_fetch(
            Platform::Kafiil,
            "https://kafiil.com/user/bob",
            "GET"
        ));
        assert!(is_allowed_auth_fetch(
            Platform::Kafiil,
            "https://kafiil.com/projects",
            "GET"
        ));

        // Reject root prefix acting as wildcard on non-allowlisted paths and sibling prefixes.
        assert!(!is_allowed_auth_fetch(
            Platform::Mostaql,
            "https://mostaql.com/settings",
            "GET"
        ));
        assert!(!is_allowed_auth_fetch(
            Platform::Mostaql,
            "https://mostaql.com/dashboard/bids-evil",
            "GET"
        ));
        assert!(!is_allowed_auth_fetch(
            Platform::Mostaql,
            "https://mostaql.com/projects-evil",
            "GET"
        ));
        assert!(!is_allowed_auth_fetch(
            Platform::Khamsat,
            "https://khamsat.com/requests-evil",
            "GET"
        ));
        assert!(!is_allowed_auth_fetch(
            Platform::Nafezly,
            "https://nafezly.com/projects-evil",
            "GET"
        ));
        assert!(!is_allowed_auth_fetch(
            Platform::Nafezly,
            "https://nafezly.com/my-evil",
            "GET"
        ));
        assert!(!is_allowed_auth_fetch(
            Platform::Nafezly,
            "https://nafezly.com/deals-evil",
            "GET"
        ));
        assert!(!is_allowed_auth_fetch(
            Platform::Kafiil,
            "https://kafiil.com/projects-evil",
            "GET"
        ));
        // Reject non-GET, non-HTTPS, credentials, fragments (including bare #), port, wrong host, traversal.
        assert!(!is_allowed_auth_fetch(
            Platform::Mostaql,
            "https://mostaql.com/dashboard/bids",
            "POST"
        ));
        assert!(!is_allowed_auth_fetch(
            Platform::Mostaql,
            "http://mostaql.com/dashboard/bids",
            "GET"
        ));
        assert!(!is_allowed_auth_fetch(
            Platform::Mostaql,
            "https://user:pass@mostaql.com/dashboard/bids",
            "GET"
        ));
        assert!(!is_allowed_auth_fetch(
            Platform::Mostaql,
            "https://mostaql.com/dashboard/bids#frag",
            "GET"
        ));
        assert!(!is_allowed_auth_fetch(
            Platform::Mostaql,
            "https://mostaql.com/dashboard/bids#",
            "GET"
        ));
        assert!(!is_allowed_auth_fetch(
            Platform::Mostaql,
            "https://mostaql.com:8443/dashboard/bids",
            "GET"
        ));
        assert!(!is_allowed_auth_fetch(
            Platform::Mostaql,
            "https://sub.mostaql.com/project/1",
            "GET"
        ));
        assert!(!is_allowed_auth_fetch(
            Platform::Mostaql,
            "https://mostaql.com/project/../account",
            "GET"
        ));
        assert!(!is_allowed_auth_fetch(
            Platform::Mostaql,
            "https://mostaql.com/project/%2e%2e/account",
            "GET"
        ));
    }
}

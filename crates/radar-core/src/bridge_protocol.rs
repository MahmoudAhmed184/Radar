use crate::proposal::BridgeTarget;
use serde::{Deserialize, Serialize};
use std::net::IpAddr;

/// Canonical `#14` loopback WebSocket bridge defaults and close codes.
pub const BRIDGE_DEFAULT_PORT: u16 = 8788;
pub const BRIDGE_PROTOCOL_VERSION: u32 = 1;
pub const BRIDGE_CLOSE_DISPLACED: u16 = 4001;
pub const BRIDGE_CLOSE_AUTH_FAILED: u16 = 4002;
pub const BRIDGE_KEEPALIVE_SECS: u64 = 20;
pub const BRIDGE_AUTH_TIMEOUT_SECS: u64 = 2;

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

/// Envelope exchanged over the authenticated loopback WebSocket bridge (`protocol_version: 1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
    },
    Cancel {
        id: String,
        protocol_version: u32,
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
            | BridgeMessage::AiGenerateResult {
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
            BridgeMessage::AiGenerateResult { .. } => "ai_generate_result",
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
}

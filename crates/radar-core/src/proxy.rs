use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fmt;
use std::net::{IpAddr, Ipv4Addr};
use std::path::Path;
use std::str::FromStr;
use std::sync::OnceLock;
use url::Url;

/// Mandatory bypass rules ensuring loopback and Tailscale traffic (WebSocket bridge and
/// `radar-server` API) NEVER route through an external proxy (#83).
pub const MANDATORY_NO_PROXY_ENTRIES: &[&str] = &[
    "127.0.0.1",
    "127.0.0.0/8",
    "::1",
    "localhost",
    "100.64.0.0/10",
    "fd7a:115c:a1e0::/48",
];

/// Comma-separated mandatory bypass list suitable for `NO_PROXY` and `wreq::NoProxy`.
pub const MANDATORY_NO_PROXY: &str =
    "127.0.0.1,127.0.0.0/8,::1,localhost,100.64.0.0/10,fd7a:115c:a1e0::/48";

/// Proxy environment variable names stripped in `direct` mode and normalized before `moli` spawn.
pub const PROXY_ENV_VAR_NAMES: &[&str] = &[
    "HTTP_PROXY",
    "http_proxy",
    "HTTPS_PROXY",
    "https_proxy",
    "ALL_PROXY",
    "all_proxy",
    "NO_PROXY",
    "no_proxy",
    "MOLI_PROXY",
    "moli_proxy",
];

/// Maximum local PAC file size read when extracting a static `PROXY` rule (64 KiB).
const MAX_PAC_FILE_BYTES: u64 = 64 * 1024;

/// Outbound proxy routing mode for `WreqTransport` and `BrowserFallback` (`moli`) (#83).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProxyMode {
    /// Direct egress: calls `.no_proxy()` on `WreqTransport` and removes proxy env vars from `moli`.
    #[default]
    Direct,
    /// Reads standard environment proxy vars (`HTTPS_PROXY`, `HTTP_PROXY`, `ALL_PROXY`, `NO_PROXY`)
    /// and desktop OS proxy settings (with safe static PAC rule extraction).
    System,
    /// Explicit HTTP, HTTPS, or SOCKS5 proxy configured in Radar.
    Custom,
}

impl ProxyMode {
    pub const ALL: [ProxyMode; 3] = [ProxyMode::Direct, ProxyMode::System, ProxyMode::Custom];

    pub const fn as_str(self) -> &'static str {
        match self {
            ProxyMode::Direct => "direct",
            ProxyMode::System => "system",
            ProxyMode::Custom => "custom",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            ProxyMode::Direct => "Direct",
            ProxyMode::System => "System",
            ProxyMode::Custom => "Custom",
        }
    }

    pub const fn index(self) -> usize {
        match self {
            ProxyMode::Direct => 0,
            ProxyMode::System => 1,
            ProxyMode::Custom => 2,
        }
    }

    pub const fn from_index(index: usize) -> Self {
        match index {
            1 => ProxyMode::System,
            2 => ProxyMode::Custom,
            _ => ProxyMode::Direct,
        }
    }
}

impl fmt::Display for ProxyMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ProxyMode {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "direct" => Ok(ProxyMode::Direct),
            "system" => Ok(ProxyMode::System),
            "custom" => Ok(ProxyMode::Custom),
            other => Err(format!("invalid proxy mode: {other:?}")),
        }
    }
}

/// Optional authentication credentials for a custom proxy.
///
/// Stored exclusively in `SecretStore` (never plaintext SQLite, logs, health reports, or
/// `SettingsExport`). Its `Debug` implementation always redacts both fields.
#[derive(Clone, PartialEq, Eq)]
pub struct ProxyCredentials {
    pub username: String,
    pub password: String,
}

impl ProxyCredentials {
    pub fn new(username: impl Into<String>, password: impl Into<String>) -> Self {
        Self {
            username: username.into(),
            password: password.into(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.username.is_empty() && self.password.is_empty()
    }
}

impl fmt::Debug for ProxyCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProxyCredentials")
            .field("username", &"[REDACTED]")
            .field("password", &"[REDACTED]")
            .finish()
    }
}

/// Live-configurable outbound proxy configuration for `WreqTransport` and `BrowserFallback`.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct ProxyConfig {
    pub mode: ProxyMode,
    /// Normalized credential-free custom proxy URL (only used when `mode == ProxyMode::Custom`).
    pub custom_url: Option<String>,
    /// In-memory credentials loaded from `SecretStore` (never persisted to SQLite).
    pub custom_credentials: Option<ProxyCredentials>,
    /// Optional additional comma-separated bypass rules merged with mandatory loopback/Tailscale rules.
    pub no_proxy: Option<String>,
}

impl ProxyConfig {
    pub fn direct() -> Self {
        Self::default()
    }

    pub fn system() -> Self {
        Self {
            mode: ProxyMode::System,
            ..Self::default()
        }
    }

    pub fn custom(url: impl Into<String>, credentials: Option<ProxyCredentials>) -> Self {
        Self {
            mode: ProxyMode::Custom,
            custom_url: Some(url.into()),
            custom_credentials: credentials,
            no_proxy: None,
        }
    }

    pub fn with_no_proxy(mut self, no_proxy: impl Into<String>) -> Self {
        self.no_proxy = Some(no_proxy.into());
        self
    }

    /// Resolves this configuration against the current environment and desktop OS proxy settings.
    pub fn resolve(&self) -> Result<ResolvedProxy, String> {
        resolve_proxy_config(self, None)
    }

    /// Deterministic resolution against an explicit system snapshot (for unit tests).
    pub fn resolve_with_snapshot(
        &self,
        snapshot: &SystemProxySnapshot,
    ) -> Result<ResolvedProxy, String> {
        resolve_proxy_config(self, Some(snapshot))
    }
}

impl fmt::Debug for ProxyConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let safe_url = self.custom_url.as_deref().map(redact_proxy_url_credentials);
        f.debug_struct("ProxyConfig")
            .field("mode", &self.mode)
            .field("custom_url", &safe_url)
            .field(
                "custom_credentials",
                &self.custom_credentials.as_ref().map(|_| "[REDACTED]"),
            )
            .field("no_proxy", &self.no_proxy)
            .finish()
    }
}

/// Origin of a [`ResolvedProxy`] for diagnostics and Settings UI descriptions.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ProxyResolutionSource {
    #[default]
    Direct,
    Environment,
    DesktopOs,
    StaticPac,
    PacUnsupported,
    Custom,
}

/// Effective proxy routing resolved for both `WreqTransport` and `BrowserFallback` (`moli`).
#[derive(Clone, PartialEq, Eq)]
pub struct ResolvedProxy {
    pub mode: ProxyMode,
    pub http_proxy: Option<String>,
    pub https_proxy: Option<String>,
    pub all_proxy: Option<String>,
    /// Comma-separated exclusion list; ALWAYS contains [`MANDATORY_NO_PROXY_ENTRIES`].
    pub no_proxy: String,
    /// Optional custom proxy credentials (from `SecretStore`).
    pub credentials: Option<ProxyCredentials>,
    pub source: ProxyResolutionSource,
}

impl Default for ResolvedProxy {
    fn default() -> Self {
        Self {
            mode: ProxyMode::Direct,
            http_proxy: None,
            https_proxy: None,
            all_proxy: None,
            no_proxy: MANDATORY_NO_PROXY.to_string(),
            credentials: None,
            source: ProxyResolutionSource::Direct,
        }
    }
}

impl fmt::Debug for ResolvedProxy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResolvedProxy")
            .field("mode", &self.mode)
            .field(
                "http_proxy",
                &self.http_proxy.as_deref().map(redact_proxy_url_credentials),
            )
            .field(
                "https_proxy",
                &self
                    .https_proxy
                    .as_deref()
                    .map(redact_proxy_url_credentials),
            )
            .field(
                "all_proxy",
                &self.all_proxy.as_deref().map(redact_proxy_url_credentials),
            )
            .field("no_proxy", &self.no_proxy)
            .field(
                "credentials",
                &self.credentials.as_ref().map(|_| "[REDACTED]"),
            )
            .field("source", &self.source)
            .finish()
    }
}

impl ResolvedProxy {
    /// Returns `true` when requests should connect directly with `.no_proxy()`.
    pub fn is_direct(&self) -> bool {
        self.mode == ProxyMode::Direct
            || (self.http_proxy.is_none() && self.https_proxy.is_none() && self.all_proxy.is_none())
    }

    /// Credential-free human-readable description safe for Settings UI and info logs.
    pub fn safe_summary(&self) -> String {
        match self.mode {
            ProxyMode::Direct => "Direct egress — bypasses environment and OS proxies".to_string(),
            ProxyMode::Custom => {
                let endpoint = self
                    .all_proxy
                    .as_deref()
                    .map(strip_proxy_credentials)
                    .unwrap_or_else(|| "not configured".to_string());
                if self.credentials.is_some() {
                    format!("Custom proxy {endpoint} (keyring auth)")
                } else {
                    format!("Custom proxy {endpoint}")
                }
            }
            ProxyMode::System => {
                if self.source == ProxyResolutionSource::PacUnsupported {
                    return "Dynamic PAC detected — static rules only; using direct egress"
                        .to_string();
                }
                let primary = self
                    .https_proxy
                    .as_deref()
                    .or(self.http_proxy.as_deref())
                    .or(self.all_proxy.as_deref())
                    .map(strip_proxy_credentials);
                match (primary, &self.source) {
                    (Some(ep), ProxyResolutionSource::StaticPac) => {
                        format!("System static PAC ({ep})")
                    }
                    (Some(ep), ProxyResolutionSource::DesktopOs) => {
                        format!("System desktop proxy ({ep})")
                    }
                    (Some(ep), _) => format!("System environment proxy ({ep})"),
                    (None, _) => {
                        "System mode active — no environment or OS proxy detected (direct)"
                            .to_string()
                    }
                }
            }
        }
    }

    /// Builds verified environment variable key/value pairs for spawning `moli`.
    ///
    /// Returns an empty list in `Direct` mode (or when `System` resolved to direct) so the caller
    /// only removes proxy env vars. Credentials are injected ONLY into these verified env values
    /// (never CLI argv) and every value is checked for control characters (`\r`, `\n`, `\0`).
    pub fn moli_env_vars(&self) -> Result<Vec<(&'static str, String)>, String> {
        if self.is_direct() {
            return Ok(Vec::new());
        }

        let attach_creds = |raw: &str| -> Result<String, String> {
            let val = match &self.credentials {
                Some(creds) if !creds.is_empty() => inject_proxy_credentials(raw, creds)?,
                _ => raw.to_string(),
            };
            validate_env_value(&val)?;
            Ok(val)
        };

        let mut vars: Vec<(&'static str, String)> = Vec::with_capacity(8);
        let http_val = self.http_proxy.as_deref().map(attach_creds).transpose()?;
        let https_val = self.https_proxy.as_deref().map(attach_creds).transpose()?;
        let all_val = self.all_proxy.as_deref().map(attach_creds).transpose()?;

        // Populate standard upper + lowercase env vars so headless browsers and Rust HTTP clients
        // honor the resolved proxy regardless of which casing or variable they inspect first.
        let effective_http = http_val.as_ref().or(all_val.as_ref());
        let effective_https = https_val.as_ref().or(all_val.as_ref());

        if let Some(v) = effective_http {
            vars.push(("HTTP_PROXY", v.clone()));
            vars.push(("http_proxy", v.clone()));
        }
        if let Some(v) = effective_https {
            vars.push(("HTTPS_PROXY", v.clone()));
            vars.push(("https_proxy", v.clone()));
        }
        if let Some(v) = all_val {
            vars.push(("ALL_PROXY", v.clone()));
            vars.push(("all_proxy", v));
        }

        validate_env_value(&self.no_proxy)?;
        vars.push(("NO_PROXY", self.no_proxy.clone()));
        vars.push(("no_proxy", self.no_proxy.clone()));
        Ok(vars)
    }

    /// Applies this resolved proxy configuration to a `wreq::ClientBuilder`.
    pub(crate) fn apply_to_client_builder(
        &self,
        mut builder: wreq::ClientBuilder,
    ) -> Result<wreq::ClientBuilder, String> {
        if self.is_direct() {
            return Ok(builder.no_proxy());
        }

        let no_proxy = wreq::NoProxy::from_string(&self.no_proxy);

        let attach_opts = |mut proxy: wreq::Proxy| -> wreq::Proxy {
            if let Some(creds) = &self.credentials
                && !creds.is_empty()
            {
                proxy = proxy.basic_auth(&creds.username, &creds.password);
            }
            proxy.no_proxy(no_proxy.clone())
        };

        // Specific HTTP/HTTPS matchers precede ALL_PROXY so per-scheme system settings win.
        if let Some(ref http_url) = self.http_proxy {
            let p = wreq::Proxy::http(http_url.as_str()).map_err(|e| {
                format!(
                    "invalid HTTP proxy: {}",
                    redact_proxy_url_credentials(&e.to_string())
                )
            })?;
            builder = builder.proxy(attach_opts(p));
        }
        if let Some(ref https_url) = self.https_proxy {
            let p = wreq::Proxy::https(https_url.as_str()).map_err(|e| {
                format!(
                    "invalid HTTPS proxy: {}",
                    redact_proxy_url_credentials(&e.to_string())
                )
            })?;
            builder = builder.proxy(attach_opts(p));
        }
        if let Some(ref all_url) = self.all_proxy {
            let p = wreq::Proxy::all(all_url.as_str()).map_err(|e| {
                format!(
                    "invalid proxy: {}",
                    redact_proxy_url_credentials(&e.to_string())
                )
            })?;
            builder = builder.proxy(attach_opts(p));
        }

        Ok(builder)
    }
}

/// Snapshot of environment and desktop OS proxy inputs (injectable for deterministic unit tests).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SystemProxySnapshot {
    pub http_proxy: Option<String>,
    pub https_proxy: Option<String>,
    pub all_proxy: Option<String>,
    pub no_proxy: Option<String>,
    pub desktop_http_proxy: Option<String>,
    pub desktop_https_proxy: Option<String>,
    pub desktop_all_proxy: Option<String>,
    pub desktop_no_proxy: Option<String>,
    pub pac_url: Option<String>,
    pub pac_script: Option<String>,
}

impl SystemProxySnapshot {
    /// Reads current process environment variables and desktop OS proxy configuration.
    pub fn from_system() -> Self {
        let mut snap = Self::from_env_only();
        // Only query desktop OS settings when no environment proxy override is set.
        if snap.http_proxy.is_none() && snap.https_proxy.is_none() && snap.all_proxy.is_none() {
            populate_desktop_os_proxy(&mut snap);
        }
        snap
    }

    /// Reads standard proxy environment variables (`HTTPS_PROXY`, `HTTP_PROXY`, `ALL_PROXY`, `NO_PROXY`).
    pub fn from_env_only() -> Self {
        let is_cgi = std::env::var_os("REQUEST_METHOD").is_some();
        let http_proxy = if is_cgi {
            None
        } else {
            first_non_empty_env(&["HTTP_PROXY", "http_proxy"])
        };
        let https_proxy = first_non_empty_env(&["HTTPS_PROXY", "https_proxy"]);
        let all_proxy = first_non_empty_env(&["ALL_PROXY", "all_proxy"]);
        let no_proxy = first_non_empty_env(&["NO_PROXY", "no_proxy"]);
        Self {
            http_proxy,
            https_proxy,
            all_proxy,
            no_proxy,
            ..Self::default()
        }
    }
}

fn first_non_empty_env(names: &[&str]) -> Option<String> {
    for name in names {
        if let Ok(val) = std::env::var(name) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

fn validate_env_value(val: &str) -> Result<(), String> {
    if val.contains('\0') || val.contains('\r') || val.contains('\n') {
        return Err("Proxy value cannot contain control characters.".to_string());
    }
    Ok(())
}

/// Validates and normalizes a user-configured custom proxy URL.
///
/// - Accepts `http://`, `https://`, `socks5://`, and `socks5h://`.
/// - Rejects embedded credentials (`user:pass@`) so credentials live exclusively in `SecretStore`.
/// - Rejects query strings, fragments, non-root paths, port 0, and control characters.
pub fn validate_proxy_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Proxy URL cannot be empty.".to_string());
    }
    if trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("Proxy URL cannot contain spaces or control characters.".to_string());
    }

    let parsed = Url::parse(trimmed).map_err(|_| {
        "Invalid proxy URL. Use http://, https://, socks5://, or socks5h://.".to_string()
    })?;

    let scheme = parsed.scheme().to_ascii_lowercase();
    if !matches!(scheme.as_str(), "http" | "https" | "socks5" | "socks5h") {
        return Err(format!(
            "Unsupported proxy scheme `{scheme}://`. Use http://, https://, socks5://, or socks5h://."
        ));
    }

    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(
            "Do not embed username or password in the proxy URL; use the Proxy authentication fields (stored in system keyring)."
                .to_string(),
        );
    }

    let host = parsed
        .host_str()
        .filter(|h| !h.is_empty())
        .ok_or_else(|| "Proxy URL must include a host.".to_string())?;

    if parsed.port() == Some(0) {
        return Err("Proxy port must be between 1 and 65535.".to_string());
    }

    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err("Proxy URL cannot include a query string or fragment.".to_string());
    }

    let path = parsed.path();
    if !path.is_empty() && path != "/" {
        return Err("Proxy URL cannot include a path.".to_string());
    }

    let normalized = match parsed.port() {
        Some(port) => format!("{scheme}://{host}:{port}"),
        None => format!("{scheme}://{host}"),
    };
    Ok(normalized)
}

/// Normalizes a system/environment proxy value (allowing default `http://` when scheme is omitted,
/// as Windows Registry / `HTTP_PROXY` sometimes store `host:port`, and permitting `socks4`/`socks4a`).
fn normalize_system_proxy_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return None;
    }
    let with_scheme = if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        format!("http://{trimmed}")
    };
    let parsed = Url::parse(&with_scheme).ok()?;
    let scheme = parsed.scheme().to_ascii_lowercase();
    if !matches!(
        scheme.as_str(),
        "http" | "https" | "socks4" | "socks4a" | "socks5" | "socks5h"
    ) {
        return None;
    }
    if parsed.host_str().is_none_or(str::is_empty) || parsed.port() == Some(0) {
        return None;
    }
    Some(parsed.as_str().trim_end_matches('/').to_string())
}

/// Strips any embedded `user:pass@` userinfo from a proxy URL for safe UI/log display.
pub fn strip_proxy_credentials(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Ok(mut parsed) = Url::parse(trimmed)
        && (!parsed.username().is_empty() || parsed.password().is_some())
    {
        let _ = parsed.set_username("");
        let _ = parsed.set_password(None);
        return parsed.as_str().trim_end_matches('/').to_string();
    }
    redact_proxy_url_credentials(trimmed)
}

fn percent_encode_userinfo(input: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(input.len());
    for byte in input.as_bytes() {
        let is_unreserved =
            byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~');
        if is_unreserved {
            out.push(*byte as char);
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

/// Injects `ProxyCredentials` into a validated proxy URL in-memory (RFC 3986 percent-encoding
/// special chars including `%`) strictly for constructing verified `moli` child-process env vars.
pub fn inject_proxy_credentials(
    base_url: &str,
    creds: &ProxyCredentials,
) -> Result<String, String> {
    validate_env_value(&creds.username)?;
    validate_env_value(&creds.password)?;
    let parsed = Url::parse(base_url).map_err(|_| "Invalid proxy URL.".to_string())?;
    let scheme = parsed.scheme();
    let host = parsed
        .host_str()
        .filter(|h| !h.is_empty())
        .ok_or_else(|| "Proxy URL must include a host.".to_string())?;
    let host_port = match parsed.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_string(),
    };
    let enc_user = percent_encode_userinfo(&creds.username);
    let authority = if creds.password.is_empty() {
        format!("{enc_user}@{host_port}")
    } else {
        let enc_pass = percent_encode_userinfo(&creds.password);
        format!("{enc_user}:{enc_pass}@{host_port}")
    };
    Ok(format!("{scheme}://{authority}"))
}

/// Redacts credentials embedded in `http://`, `https://`, `socks4://`, `socks4a://`,
/// `socks5://`, and `socks5h://` URLs inside arbitrary log or error text while keeping the host.
pub fn redact_proxy_url_credentials(text: &str) -> String {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r#"(?i)\b((?:https?|socks4a?|socks5h?)://)([^/\s"'<>@]+)@"#)
            .expect("valid proxy credential redaction regex")
    });
    re.replace_all(text, "${1}[REDACTED]@").into_owned()
}

/// Merges optional user/system `no_proxy` rules with [`MANDATORY_NO_PROXY_ENTRIES`], deduplicating
/// and removing invalid/control-character entries.
pub fn merge_no_proxy(extra: Option<&str>) -> String {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for entry in MANDATORY_NO_PROXY_ENTRIES {
        let lower = entry.to_ascii_lowercase();
        if seen.insert(lower) {
            out.push((*entry).to_string());
        }
    }
    if let Some(raw) = extra {
        for part in raw.split([',', ';']) {
            let trimmed = part.trim();
            if trimmed.is_empty() || trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
                continue;
            }
            let normalized = if trimmed.eq_ignore_ascii_case("<local>") {
                "localhost"
            } else {
                trimmed
            };
            let key = normalized.to_ascii_lowercase();
            if seen.insert(key) {
                out.push(normalized.to_string());
            }
        }
    }
    out.join(",")
}

/// Returns `true` if `ip` is a loopback address (`127.0.0.0/8`, `::1`, or IPv4-mapped loopback)
/// or belongs to the Tailscale CGNAT (`100.64.0.0/10`) or ULA (`fd7a:115c:a1e0::/48`) range.
pub fn is_mandatory_bypass_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_mandatory_bypass_v4(v4),
        IpAddr::V6(v6) => {
            if v6.is_loopback() {
                return true;
            }
            if let Some(mapped) = v6.to_ipv4_mapped()
                && is_mandatory_bypass_v4(mapped)
            {
                return true;
            }
            // Tailscale IPv6 ULA range: fd7a:115c:a1e0::/48
            let segs = v6.segments();
            segs[0] == 0xfd7a && segs[1] == 0x115c && segs[2] == 0xa1e0
        }
    }
}

fn is_mandatory_bypass_v4(v4: Ipv4Addr) -> bool {
    if v4.is_loopback() {
        return true;
    }
    // Tailscale CGNAT range: 100.64.0.0/10 (100.64.0.0 ..= 100.127.255.255)
    let octets = v4.octets();
    octets[0] == 100 && (octets[1] & 0b1100_0000) == 64
}

/// Evaluates whether a destination URL or bare host must bypass any proxy.
///
/// Always returns `true` for loopback (`127.0.0.1`, `127.0.0.0/8`, `::1`, `localhost`,
/// `*.localhost`) and Tailscale (`100.64.0.0/10`, `fd7a:115c:a1e0::/48`), plus any rule in
/// `extra_no_proxy`.
pub fn should_bypass_proxy(host_or_url: &str, extra_no_proxy: Option<&str>) -> bool {
    let host_owned = if host_or_url.contains("://") {
        match Url::parse(host_or_url) {
            Ok(url) => url.host_str().unwrap_or_default().to_string(),
            Err(_) => return false,
        }
    } else {
        host_or_url.trim().to_string()
    };
    let host = host_owned
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if host.is_empty() {
        return false;
    }

    if host == "localhost" || host.ends_with(".localhost") {
        return true;
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        if is_mandatory_bypass_ip(ip) {
            return true;
        }
        return extra_no_proxy_matches_ip(ip, extra_no_proxy);
    }

    let Some(extra) = extra_no_proxy else {
        return false;
    };
    for part in extra.split([',', ';']) {
        let rule = part.trim().to_ascii_lowercase();
        if rule.is_empty() {
            continue;
        }
        if rule == "*" {
            return true;
        }
        let domain = rule.trim_start_matches("*.").trim_start_matches('.');
        if domain.is_empty() {
            continue;
        }
        if host == domain || host.ends_with(&format!(".{domain}")) {
            return true;
        }
    }
    false
}

fn extra_no_proxy_matches_ip(ip: IpAddr, extra_no_proxy: Option<&str>) -> bool {
    let Some(extra) = extra_no_proxy else {
        return false;
    };
    for part in extra.split([',', ';']) {
        let rule = part.trim();
        if rule.is_empty() {
            continue;
        }
        if rule == "*" {
            return true;
        }
        if let Ok(rule_ip) = rule
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<IpAddr>()
            && rule_ip == ip
        {
            return true;
        }
        if let Some((net_str, prefix_str)) = rule.split_once('/')
            && let (Ok(net_ip), Ok(prefix)) = (net_str.parse::<IpAddr>(), prefix_str.parse::<u8>())
            && ip_in_cidr(ip, net_ip, prefix)
        {
            return true;
        }
    }
    false
}

fn ip_in_cidr(ip: IpAddr, net: IpAddr, prefix: u8) -> bool {
    match (ip, net) {
        (IpAddr::V4(a), IpAddr::V4(b)) if prefix <= 32 => {
            let mask = if prefix == 0 {
                0u32
            } else {
                !0u32 << (32 - prefix)
            };
            (u32::from(a) & mask) == (u32::from(b) & mask)
        }
        (IpAddr::V6(a), IpAddr::V6(b)) if prefix <= 128 => {
            let mask = if prefix == 0 {
                0u128
            } else {
                !0u128 << (128 - prefix)
            };
            (u128::from(a) & mask) == (u128::from(b) & mask)
        }
        _ => false,
    }
}

/// Outcome of safely inspecting a PAC script for a single unambiguous static proxy rule
/// without executing JavaScript.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StaticPacResult {
    /// Static proxy rule extracted (e.g. `http://proxy.corp:8080` or `socks5h://proxy.corp:1080`).
    Proxy(String),
    /// PAC unconditionally returns `DIRECT`.
    Direct,
    /// PAC uses dynamic JS expressions or multiple conflicting proxy branches.
    UnsupportedDynamic,
}

/// Extracts a safe static proxy directive from a PAC script WITHOUT embedding a JS engine.
///
/// Accepts PAC files whose `return` statements only contain static string literals and resolve to
/// at most one distinct non-`DIRECT` proxy target (for example, returning `DIRECT` for plain/local
/// hosts and `PROXY corp-proxy:8080; DIRECT` for external hosts). Dynamic expressions or
/// multi-proxy routing tables return [`StaticPacResult::UnsupportedDynamic`].
pub fn parse_static_pac_rule(pac_script: &str) -> StaticPacResult {
    let stripped = strip_js_comments(pac_script);

    // Match every `return` keyword and inspect what follows it: only a standalone quoted string
    // literal terminated by `;`, `}`, newline, or EOF is statically safe. Expressions like
    // `"PROXY " + host` or `return p;` fall into `UnsupportedDynamic`.
    static RETURN_KW_RE: OnceLock<Regex> = OnceLock::new();
    let return_kw_re =
        RETURN_KW_RE.get_or_init(|| Regex::new(r"\breturn\b").expect("valid PAC return regex"));

    static STATIC_RETURN_RE: OnceLock<Regex> = OnceLock::new();
    let static_return_re = STATIC_RETURN_RE.get_or_init(|| {
        Regex::new(r#"^\s+(?:"([^"\\]*)"|'([^'\\]*)')[ \t]*(?:;|}|$|\r|\n)"#)
            .expect("valid PAC static string return regex")
    });

    let mut found_return = false;
    let mut proxy_targets: BTreeSet<String> = BTreeSet::new();
    let mut saw_direct = false;

    for m in return_kw_re.find_iter(&stripped) {
        found_return = true;
        let rest = &stripped[m.end()..];
        let Some(lit_caps) = static_return_re.captures(rest) else {
            return StaticPacResult::UnsupportedDynamic;
        };
        let directive_str = lit_caps
            .get(1)
            .or_else(|| lit_caps.get(2))
            .map(|m| m.as_str())
            .unwrap_or("");

        match parse_pac_directive_list(directive_str) {
            Some(Some(proxy_url)) => {
                proxy_targets.insert(proxy_url);
            }
            Some(None) => {
                saw_direct = true;
            }
            None => return StaticPacResult::UnsupportedDynamic,
        }
    }

    if !found_return {
        return StaticPacResult::UnsupportedDynamic;
    }

    match proxy_targets.len() {
        0 if saw_direct => StaticPacResult::Direct,
        1 => StaticPacResult::Proxy(proxy_targets.into_iter().next().unwrap()),
        _ => StaticPacResult::UnsupportedDynamic,
    }
}

fn parse_pac_directive_list(directives: &str) -> Option<Option<String>> {
    let mut saw_direct = false;
    for raw_part in directives.split(';') {
        let part = raw_part.trim();
        if part.is_empty() {
            continue;
        }
        let mut tokens = part.split_whitespace();
        let kind = tokens.next()?.to_ascii_uppercase();
        match kind.as_str() {
            "DIRECT" => {
                if tokens.next().is_some() {
                    return None;
                }
                saw_direct = true;
            }
            "PROXY" | "HTTP" => {
                let host_port = tokens.next()?;
                if tokens.next().is_some() {
                    return None;
                }
                let url = format!("http://{host_port}");
                return Some(Some(validate_proxy_url(&url).ok()?));
            }
            "HTTPS" => {
                let host_port = tokens.next()?;
                if tokens.next().is_some() {
                    return None;
                }
                let url = format!("https://{host_port}");
                return Some(Some(validate_proxy_url(&url).ok()?));
            }
            "SOCKS" | "SOCKS5" => {
                let host_port = tokens.next()?;
                if tokens.next().is_some() {
                    return None;
                }
                let url = format!("socks5h://{host_port}");
                return Some(Some(validate_proxy_url(&url).ok()?));
            }
            "SOCKS4" => {
                let host_port = tokens.next()?;
                if tokens.next().is_some() {
                    return None;
                }
                let url = format!("socks4a://{host_port}");
                return Some(Some(normalize_system_proxy_url(&url)?));
            }
            _ => return None,
        }
    }
    saw_direct.then_some(None)
}

fn strip_js_comments(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let bytes = src.as_bytes();
    let mut i = 0;
    let mut in_single = false;
    let mut in_double = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_single {
            out.push(b as char);
            if b == b'\\' && i + 1 < bytes.len() {
                i += 1;
                out.push(bytes[i] as char);
            } else if b == b'\'' {
                in_single = false;
            }
            i += 1;
            continue;
        }
        if in_double {
            out.push(b as char);
            if b == b'\\' && i + 1 < bytes.len() {
                i += 1;
                out.push(bytes[i] as char);
            } else if b == b'"' {
                in_double = false;
            }
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            out.push(' ');
            continue;
        }
        if b == b'\'' {
            in_single = true;
        } else if b == b'"' {
            in_double = true;
        }
        out.push(b as char);
        i += 1;
    }
    out
}

/// Loads a local PAC file (`file://...` or filesystem path) with a strict 64 KiB cap.
/// Remote `http://`/`https://` PAC URLs are intentionally not fetched synchronously to avoid
/// blocking UI threads or evaluating untrusted remote scripts.
fn read_local_pac_file(pac_url: &str) -> Option<String> {
    let trimmed = pac_url.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path = if trimmed.starts_with("file://") {
        Url::parse(trimmed).ok()?.to_file_path().ok()?
    } else if !trimmed.contains("://") {
        Path::new(trimmed).to_path_buf()
    } else {
        return None;
    };
    let meta = std::fs::metadata(&path).ok()?;
    if !meta.is_file() || meta.len() > MAX_PAC_FILE_BYTES {
        return None;
    }
    std::fs::read_to_string(&path).ok()
}

fn resolve_proxy_config(
    config: &ProxyConfig,
    explicit_snapshot: Option<&SystemProxySnapshot>,
) -> Result<ResolvedProxy, String> {
    match config.mode {
        ProxyMode::Direct => Ok(ResolvedProxy {
            mode: ProxyMode::Direct,
            http_proxy: None,
            https_proxy: None,
            all_proxy: None,
            no_proxy: merge_no_proxy(config.no_proxy.as_deref()),
            credentials: None,
            source: ProxyResolutionSource::Direct,
        }),
        ProxyMode::Custom => {
            let raw_url = config
                .custom_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    "Custom proxy URL is required when Custom mode is enabled.".to_string()
                })?;
            let validated_url = validate_proxy_url(raw_url)?;
            let creds = config
                .custom_credentials
                .as_ref()
                .filter(|c| !c.is_empty())
                .cloned();
            if let Some(ref c) = creds {
                validate_env_value(&c.username)?;
                validate_env_value(&c.password)?;
            }
            Ok(ResolvedProxy {
                mode: ProxyMode::Custom,
                http_proxy: None,
                https_proxy: None,
                all_proxy: Some(validated_url),
                no_proxy: merge_no_proxy(config.no_proxy.as_deref()),
                credentials: creds,
                source: ProxyResolutionSource::Custom,
            })
        }
        ProxyMode::System => {
            let owned;
            let snap = match explicit_snapshot {
                Some(s) => s,
                None => {
                    owned = SystemProxySnapshot::from_system();
                    &owned
                }
            };

            let combined_no_proxy = {
                let mut parts = Vec::new();
                if let Some(ref s) = snap.no_proxy {
                    parts.push(s.as_str());
                }
                if let Some(ref s) = snap.desktop_no_proxy {
                    parts.push(s.as_str());
                }
                if let Some(ref s) = config.no_proxy {
                    parts.push(s.as_str());
                }
                let joined = parts.join(",");
                merge_no_proxy((!joined.is_empty()).then_some(joined.as_str()))
            };

            let env_http = snap
                .http_proxy
                .as_deref()
                .and_then(normalize_system_proxy_url);
            let env_https = snap
                .https_proxy
                .as_deref()
                .and_then(normalize_system_proxy_url);
            let env_all = snap
                .all_proxy
                .as_deref()
                .and_then(normalize_system_proxy_url);
            if env_http.is_some() || env_https.is_some() || env_all.is_some() {
                return Ok(ResolvedProxy {
                    mode: ProxyMode::System,
                    http_proxy: env_http,
                    https_proxy: env_https,
                    all_proxy: env_all,
                    no_proxy: combined_no_proxy,
                    credentials: None,
                    source: ProxyResolutionSource::Environment,
                });
            }

            let os_http = snap
                .desktop_http_proxy
                .as_deref()
                .and_then(normalize_system_proxy_url);
            let os_https = snap
                .desktop_https_proxy
                .as_deref()
                .and_then(normalize_system_proxy_url);
            let os_all = snap
                .desktop_all_proxy
                .as_deref()
                .and_then(normalize_system_proxy_url);
            if os_http.is_some() || os_https.is_some() || os_all.is_some() {
                return Ok(ResolvedProxy {
                    mode: ProxyMode::System,
                    http_proxy: os_http,
                    https_proxy: os_https,
                    all_proxy: os_all,
                    no_proxy: combined_no_proxy,
                    credentials: None,
                    source: ProxyResolutionSource::DesktopOs,
                });
            }

            let pac_text = snap
                .pac_script
                .clone()
                .or_else(|| snap.pac_url.as_deref().and_then(read_local_pac_file));
            if let Some(script) = pac_text {
                return match parse_static_pac_rule(&script) {
                    StaticPacResult::Proxy(proxy_url) => Ok(ResolvedProxy {
                        mode: ProxyMode::System,
                        http_proxy: None,
                        https_proxy: None,
                        all_proxy: Some(proxy_url),
                        no_proxy: combined_no_proxy,
                        credentials: None,
                        source: ProxyResolutionSource::StaticPac,
                    }),
                    StaticPacResult::Direct => Ok(ResolvedProxy {
                        mode: ProxyMode::System,
                        http_proxy: None,
                        https_proxy: None,
                        all_proxy: None,
                        no_proxy: combined_no_proxy,
                        credentials: None,
                        source: ProxyResolutionSource::StaticPac,
                    }),
                    StaticPacResult::UnsupportedDynamic => Ok(ResolvedProxy {
                        mode: ProxyMode::System,
                        http_proxy: None,
                        https_proxy: None,
                        all_proxy: None,
                        no_proxy: combined_no_proxy,
                        credentials: None,
                        source: ProxyResolutionSource::PacUnsupported,
                    }),
                };
            }
            if snap
                .pac_url
                .as_deref()
                .is_some_and(|u| !u.trim().is_empty())
            {
                return Ok(ResolvedProxy {
                    mode: ProxyMode::System,
                    http_proxy: None,
                    https_proxy: None,
                    all_proxy: None,
                    no_proxy: combined_no_proxy,
                    credentials: None,
                    source: ProxyResolutionSource::PacUnsupported,
                });
            }

            Ok(ResolvedProxy {
                mode: ProxyMode::System,
                http_proxy: None,
                https_proxy: None,
                all_proxy: None,
                no_proxy: combined_no_proxy,
                credentials: None,
                source: ProxyResolutionSource::Direct,
            })
        }
    }
}

// ===== OS desktop proxy parsers (pure helpers + OS readers) =====

/// Parses KDE `kioslaverc` `[Proxy Settings]` contents into a [`SystemProxySnapshot`].
pub fn parse_kde_kioslaverc(contents: &str) -> SystemProxySnapshot {
    let mut snap = SystemProxySnapshot::default();
    let mut in_proxy_section = false;
    let mut proxy_type: i32 = 0;

    for raw_line in contents.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_proxy_section = line.eq_ignore_ascii_case("[Proxy Settings]");
            continue;
        }
        if !in_proxy_section {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        match key {
            "ProxyType" => proxy_type = val.parse::<i32>().unwrap_or(0),
            "httpProxy" => snap.desktop_http_proxy = parse_kde_proxy_value(val, "http"),
            "httpsProxy" => snap.desktop_https_proxy = parse_kde_proxy_value(val, "http"),
            "socksProxy" => snap.desktop_all_proxy = parse_kde_proxy_value(val, "socks5h"),
            "NoProxyFor" if !val.is_empty() => {
                snap.desktop_no_proxy = Some(val.to_string());
            }
            "Proxy Config Script" if !val.is_empty() => {
                snap.pac_url = Some(val.to_string());
            }
            _ => {}
        }
    }

    match proxy_type {
        1 => {
            snap.pac_url = None;
        }
        2 => {
            snap.desktop_http_proxy = None;
            snap.desktop_https_proxy = None;
            snap.desktop_all_proxy = None;
        }
        _ => {
            return SystemProxySnapshot::default();
        }
    }
    snap
}

fn parse_kde_proxy_value(val: &str, default_scheme: &str) -> Option<String> {
    let trimmed = val.trim();
    if trimmed.is_empty() {
        return None;
    }
    // KDE stores either `http://host 8080`, `host 8080`, or `http://host:8080`.
    let parts: Vec<&str> = trimmed.split_whitespace().collect();
    let candidate = match parts.as_slice() {
        [host, port] if port.chars().all(|c| c.is_ascii_digit()) => {
            if host.contains("://") {
                format!("{host}:{port}")
            } else {
                format!("{default_scheme}://{host}:{port}")
            }
        }
        [single] => {
            if single.contains("://") {
                (*single).to_string()
            } else {
                format!("{default_scheme}://{single}")
            }
        }
        _ => return None,
    };
    normalize_system_proxy_url(&candidate)
}

/// Parses macOS `scutil --proxy` output into a [`SystemProxySnapshot`].
pub fn parse_macos_scutil_proxy(output: &str) -> SystemProxySnapshot {
    let mut http_enable = false;
    let mut http_host = None::<String>;
    let mut http_port = None::<u16>;
    let mut https_enable = false;
    let mut https_host = None::<String>;
    let mut https_port = None::<u16>;
    let mut socks_enable = false;
    let mut socks_host = None::<String>;
    let mut socks_port = None::<u16>;
    let mut pac_enable = false;
    let mut pac_url = None::<String>;
    let mut exceptions = Vec::new();
    let mut in_exceptions = false;

    for raw_line in output.lines() {
        let line = raw_line.trim();
        if in_exceptions {
            if line == "}" {
                in_exceptions = false;
                continue;
            }
            if let Some((_, val)) = line.split_once(':') {
                let entry = val.trim();
                if !entry.is_empty() {
                    exceptions.push(entry.to_string());
                }
            }
            continue;
        }
        if line.starts_with("ExceptionsList") && line.contains('{') {
            in_exceptions = true;
            continue;
        }
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        match key {
            "HTTPEnable" => http_enable = val == "1",
            "HTTPProxy" if !val.is_empty() => http_host = Some(val.to_string()),
            "HTTPPort" => http_port = val.parse().ok(),
            "HTTPSEnable" => https_enable = val == "1",
            "HTTPSProxy" if !val.is_empty() => https_host = Some(val.to_string()),
            "HTTPSPort" => https_port = val.parse().ok(),
            "SOCKSEnable" => socks_enable = val == "1",
            "SOCKSProxy" if !val.is_empty() => socks_host = Some(val.to_string()),
            "SOCKSPort" => socks_port = val.parse().ok(),
            "ProxyAutoConfigEnable" => pac_enable = val == "1",
            "ProxyAutoConfigURLString" if !val.is_empty() => pac_url = Some(val.to_string()),
            _ => {}
        }
    }

    let format_host_port =
        |scheme: &str, host: Option<String>, port: Option<u16>| -> Option<String> {
            let h = host?;
            let candidate = match port.filter(|p| *p > 0) {
                Some(p) => format!("{scheme}://{h}:{p}"),
                None => format!("{scheme}://{h}"),
            };
            normalize_system_proxy_url(&candidate)
        };

    SystemProxySnapshot {
        desktop_http_proxy: if http_enable {
            format_host_port("http", http_host, http_port)
        } else {
            None
        },
        desktop_https_proxy: if https_enable {
            format_host_port("http", https_host, https_port)
        } else {
            None
        },
        desktop_all_proxy: if socks_enable {
            format_host_port("socks5h", socks_host, socks_port)
        } else {
            None
        },
        desktop_no_proxy: (!exceptions.is_empty()).then(|| exceptions.join(",")),
        pac_url: if pac_enable { pac_url } else { None },
        ..SystemProxySnapshot::default()
    }
}

/// Parses Windows `Internet Settings` (`ProxyEnable`, `ProxyServer`, `ProxyOverride`, `AutoConfigURL`).
pub fn parse_windows_internet_settings(
    proxy_enable: bool,
    proxy_server: Option<&str>,
    proxy_override: Option<&str>,
    auto_config_url: Option<&str>,
) -> SystemProxySnapshot {
    let mut snap = SystemProxySnapshot::default();
    if let Some(over) = proxy_override
        && !over.trim().is_empty()
    {
        snap.desktop_no_proxy = Some(normalize_windows_proxy_override(over));
    }

    if proxy_enable && let Some(server) = proxy_server.map(str::trim).filter(|s| !s.is_empty()) {
        if server.contains('=') {
            for entry in server.split(';') {
                let Some((proto, addr)) = entry.trim().split_once('=') else {
                    continue;
                };
                let addr = addr.trim();
                if addr.is_empty() {
                    continue;
                }
                match proto.trim().to_ascii_lowercase().as_str() {
                    "http" => {
                        snap.desktop_http_proxy =
                            normalize_system_proxy_url(&format!("http://{addr}"));
                    }
                    "https" => {
                        snap.desktop_https_proxy =
                            normalize_system_proxy_url(&format!("http://{addr}"));
                    }
                    "socks" => {
                        snap.desktop_all_proxy =
                            normalize_system_proxy_url(&format!("socks5h://{addr}"));
                    }
                    _ => {}
                }
            }
        } else if let Some(norm) = normalize_system_proxy_url(server) {
            snap.desktop_all_proxy = Some(norm);
        }
    } else if let Some(pac) = auto_config_url.map(str::trim).filter(|s| !s.is_empty()) {
        snap.pac_url = Some(pac.to_string());
    }
    snap
}

fn normalize_windows_proxy_override(raw: &str) -> String {
    raw.split(';')
        .filter_map(|entry| {
            let trimmed = entry.trim();
            if trimmed.is_empty() {
                return None;
            }
            if trimmed.eq_ignore_ascii_case("<local>") {
                return Some("localhost".to_string());
            }
            if let Some(cidr) = ipv4_wildcard_to_cidr(trimmed) {
                return Some(cidr);
            }
            Some(trimmed.trim_start_matches("*.").to_string())
        })
        .collect::<Vec<_>>()
        .join(",")
}

fn ipv4_wildcard_to_cidr(value: &str) -> Option<String> {
    let parts: Vec<&str> = value.split('.').collect();
    let wildcard = parts.iter().position(|part| *part == "*")?;
    if wildcard == 0 || wildcard > 3 || parts[wildcard..].iter().any(|part| *part != "*") {
        return None;
    }
    let mut octets = [0u8; 4];
    for (idx, part) in parts[..wildcard].iter().enumerate() {
        octets[idx] = part.parse().ok()?;
    }
    Some(format!(
        "{}.{}.{}.{}/{}",
        octets[0],
        octets[1],
        octets[2],
        octets[3],
        wildcard * 8
    ))
}

#[cfg(target_os = "linux")]
fn populate_desktop_os_proxy(snap: &mut SystemProxySnapshot) {
    if let Some(gnome) = read_gnome_proxy() {
        merge_desktop_snapshot(snap, gnome);
        return;
    }
    if let Some(kde) = read_kde_proxy() {
        merge_desktop_snapshot(snap, kde);
    }
}

#[cfg(target_os = "linux")]
fn read_gnome_proxy() -> Option<SystemProxySnapshot> {
    let mode = run_gsettings(&["get", "org.gnome.system.proxy", "mode"])?;
    let mode = unquote_gsettings(&mode);
    match mode {
        "manual" => {
            let mut snap = SystemProxySnapshot::default();
            let http_host = run_gsettings(&["get", "org.gnome.system.proxy.http", "host"])
                .map(|s| unquote_gsettings(&s).to_string())
                .filter(|s| !s.is_empty());
            let http_port = run_gsettings(&["get", "org.gnome.system.proxy.http", "port"])
                .and_then(|s| s.trim().parse::<u16>().ok())
                .filter(|p| *p > 0);
            if let Some(h) = http_host {
                let candidate = match http_port {
                    Some(p) => format!("http://{h}:{p}"),
                    None => format!("http://{h}"),
                };
                snap.desktop_http_proxy = normalize_system_proxy_url(&candidate);
            }

            let https_host = run_gsettings(&["get", "org.gnome.system.proxy.https", "host"])
                .map(|s| unquote_gsettings(&s).to_string())
                .filter(|s| !s.is_empty());
            let https_port = run_gsettings(&["get", "org.gnome.system.proxy.https", "port"])
                .and_then(|s| s.trim().parse::<u16>().ok())
                .filter(|p| *p > 0);
            if let Some(h) = https_host {
                let candidate = match https_port {
                    Some(p) => format!("http://{h}:{p}"),
                    None => format!("http://{h}"),
                };
                snap.desktop_https_proxy = normalize_system_proxy_url(&candidate);
            }

            let socks_host = run_gsettings(&["get", "org.gnome.system.proxy.socks", "host"])
                .map(|s| unquote_gsettings(&s).to_string())
                .filter(|s| !s.is_empty());
            let socks_port = run_gsettings(&["get", "org.gnome.system.proxy.socks", "port"])
                .and_then(|s| s.trim().parse::<u16>().ok())
                .filter(|p| *p > 0);
            if let Some(h) = socks_host {
                let candidate = match socks_port {
                    Some(p) => format!("socks5h://{h}:{p}"),
                    None => format!("socks5h://{h}"),
                };
                snap.desktop_all_proxy = normalize_system_proxy_url(&candidate);
            }

            if let Some(raw_ignore) =
                run_gsettings(&["get", "org.gnome.system.proxy", "ignore-hosts"])
            {
                let entries: Vec<String> = raw_ignore
                    .trim()
                    .trim_start_matches('[')
                    .trim_end_matches(']')
                    .split(',')
                    .map(|item| unquote_gsettings(item).to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
                if !entries.is_empty() {
                    snap.desktop_no_proxy = Some(entries.join(","));
                }
            }
            Some(snap)
        }
        "auto" => {
            let pac_url = run_gsettings(&["get", "org.gnome.system.proxy", "autoconfig-url"])
                .map(|s| unquote_gsettings(&s).to_string())
                .filter(|s| !s.is_empty());
            Some(SystemProxySnapshot {
                pac_url,
                ..SystemProxySnapshot::default()
            })
        }
        _ => None,
    }
}

#[cfg(target_os = "linux")]
fn run_gsettings(args: &[&str]) -> Option<String> {
    let output = std::process::Command::new("gsettings")
        .args(args)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8(output.stdout).ok()
}

#[cfg(target_os = "linux")]
fn unquote_gsettings(raw: &str) -> &str {
    raw.trim().trim_matches('\'').trim_matches('"').trim()
}

#[cfg(target_os = "linux")]
fn read_kde_proxy() -> Option<SystemProxySnapshot> {
    let config_dir = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(|h| std::path::PathBuf::from(h).join(".config"))
        })?;
    let path = config_dir.join("kioslaverc");
    let contents = std::fs::read_to_string(path).ok()?;
    let snap = parse_kde_kioslaverc(&contents);
    if snap.desktop_http_proxy.is_some()
        || snap.desktop_https_proxy.is_some()
        || snap.desktop_all_proxy.is_some()
        || snap.pac_url.is_some()
    {
        Some(snap)
    } else {
        None
    }
}

#[cfg(target_os = "macos")]
fn populate_desktop_os_proxy(snap: &mut SystemProxySnapshot) {
    let Ok(output) = std::process::Command::new("scutil").arg("--proxy").output() else {
        return;
    };
    if !output.status.success() {
        return;
    }
    if let Ok(text) = String::from_utf8(output.stdout) {
        let parsed = parse_macos_scutil_proxy(&text);
        merge_desktop_snapshot(snap, parsed);
    }
}

#[cfg(target_os = "windows")]
fn populate_desktop_os_proxy(snap: &mut SystemProxySnapshot) {
    use winreg::RegKey;
    use winreg::enums::HKEY_CURRENT_USER;

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let Ok(key) =
        hkcu.open_subkey("Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings")
    else {
        return;
    };
    let proxy_enable = key.get_value::<u32, _>("ProxyEnable").unwrap_or(0) != 0;
    let proxy_server = key.get_value::<String, _>("ProxyServer").ok();
    let proxy_override = key.get_value::<String, _>("ProxyOverride").ok();
    let auto_config_url = key.get_value::<String, _>("AutoConfigURL").ok();
    let parsed = parse_windows_internet_settings(
        proxy_enable,
        proxy_server.as_deref(),
        proxy_override.as_deref(),
        auto_config_url.as_deref(),
    );
    merge_desktop_snapshot(snap, parsed);
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn populate_desktop_os_proxy(_snap: &mut SystemProxySnapshot) {}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn merge_desktop_snapshot(dst: &mut SystemProxySnapshot, src: SystemProxySnapshot) {
    dst.desktop_http_proxy = src.desktop_http_proxy;
    dst.desktop_https_proxy = src.desktop_https_proxy;
    dst.desktop_all_proxy = src.desktop_all_proxy;
    dst.desktop_no_proxy = src.desktop_no_proxy;
    dst.pac_url = src.pac_url;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_proxy_url_accepts_http_https_socks5_and_normalizes() {
        assert_eq!(
            validate_proxy_url("  HTTP://127.0.0.1:7890/ ").unwrap(),
            "http://127.0.0.1:7890"
        );
        assert_eq!(
            validate_proxy_url("https://proxy.example.com:8443").unwrap(),
            "https://proxy.example.com:8443"
        );
        assert_eq!(
            validate_proxy_url("socks5://127.0.0.1:1080").unwrap(),
            "socks5://127.0.0.1:1080"
        );
        assert_eq!(
            validate_proxy_url("socks5h://[::1]:1080/").unwrap(),
            "socks5h://[::1]:1080"
        );
    }

    #[test]
    fn validate_proxy_url_rejects_embedded_credentials_and_bad_schemes() {
        assert!(validate_proxy_url("http://alice:secret@proxy.example.com:8080").is_err());
        assert!(validate_proxy_url("socks5://alice:secret@127.0.0.1:1080").is_err());
        assert!(validate_proxy_url("ftp://proxy.example.com:21").is_err());
        assert!(validate_proxy_url("http://proxy.example.com:0").is_err());
        assert!(validate_proxy_url("http://proxy.example.com:8080/path").is_err());
        assert!(validate_proxy_url("http://proxy.example.com:8080?x=1").is_err());
        assert!(validate_proxy_url("http://proxy.example.com\r\nX-Injected: 1").is_err());
        assert!(validate_proxy_url("").is_err());
    }

    #[test]
    fn mandatory_bypass_always_covers_loopback_and_tailscale() {
        for target in [
            "http://127.0.0.1:8787/health",
            "http://127.0.0.42:9999/ws",
            "http://[::1]:8787/health",
            "http://localhost:9123/bridge",
            "http://sub.localhost:9123/",
            "http://100.64.0.1:8787/jobs",
            "http://100.100.55.12:8787/events",
            "http://100.127.255.254:8787/",
            "http://[fd7a:115c:a1e0::1234:5678]:8787/health",
        ] {
            assert!(
                should_bypass_proxy(target, None),
                "expected mandatory bypass for {target}"
            );
        }

        for external in [
            "https://mostaql.com/projects",
            "https://khamsat.com/requests",
            "http://100.63.255.255:80/",
            "http://100.128.0.1:80/",
            "http://[fd7a:115c:a1e1::1]:80/",
            "http://192.168.1.50:8080/",
        ] {
            assert!(
                !should_bypass_proxy(external, None),
                "expected proxy routing (no mandatory bypass) for {external}"
            );
        }

        assert!(should_bypass_proxy(
            "https://api.internal.corp/v1",
            Some(".internal.corp, 192.168.1.0/24")
        ));
        assert!(should_bypass_proxy(
            "http://192.168.1.50:8080/",
            Some(".internal.corp, 192.168.1.0/24")
        ));
    }

    #[test]
    fn static_pac_extracts_single_proxy_rule_and_rejects_dynamic_js() {
        let simple = r#"
            // Corporate PAC
            function FindProxyForURL(url, host) {
                return "PROXY corp-proxy.local:8080; DIRECT";
            }
        "#;
        assert_eq!(
            parse_static_pac_rule(simple),
            StaticPacResult::Proxy("http://corp-proxy.local:8080".to_string())
        );

        let local_bypass_static = r#"
            function FindProxyForURL(url, host) {
                /* bypass local hosts */
                if (isPlainHostName(host) || shExpMatch(host, "127.*")) {
                    return "DIRECT";
                }
                return "SOCKS5 10.0.0.5:1080; DIRECT";
            }
        "#;
        assert_eq!(
            parse_static_pac_rule(local_bypass_static),
            StaticPacResult::Proxy("socks5h://10.0.0.5:1080".to_string())
        );

        let direct_only = r#"function FindProxyForURL(url, host) { return "DIRECT"; }"#;
        assert_eq!(parse_static_pac_rule(direct_only), StaticPacResult::Direct);

        let dynamic_multi = r#"
            function FindProxyForURL(url, host) {
                if (dnsDomainIs(host, ".example.com")) return "PROXY a.corp:8080";
                return "PROXY b.corp:8080";
            }
        "#;
        assert_eq!(
            parse_static_pac_rule(dynamic_multi),
            StaticPacResult::UnsupportedDynamic
        );

        let dynamic_expr = r#"
            function FindProxyForURL(url, host) {
                var p = "PROXY " + host + ":8080";
                return p;
            }
        "#;
        assert_eq!(
            parse_static_pac_rule(dynamic_expr),
            StaticPacResult::UnsupportedDynamic
        );
    }

    #[test]
    fn os_proxy_parsers_handle_kde_macos_and_windows_formats() {
        let kde = "\
[Proxy Settings]
ProxyType=1
httpProxy=http://10.0.0.1 8080
httpsProxy=10.0.0.2 8443
socksProxy=10.0.0.3 1080
NoProxyFor=internal.local,.corp.example
";
        let kde_snap = parse_kde_kioslaverc(kde);
        assert_eq!(
            kde_snap.desktop_http_proxy.as_deref(),
            Some("http://10.0.0.1:8080")
        );
        assert_eq!(
            kde_snap.desktop_https_proxy.as_deref(),
            Some("http://10.0.0.2:8443")
        );
        assert_eq!(
            kde_snap.desktop_all_proxy.as_deref(),
            Some("socks5h://10.0.0.3:1080")
        );
        assert_eq!(
            kde_snap.desktop_no_proxy.as_deref(),
            Some("internal.local,.corp.example")
        );

        let scutil = "\
<dictionary> {
  ExceptionsList : <array> {
    0 : *.local
    1 : 169.254/16
  }
  HTTPEnable : 1
  HTTPPort : 8080
  HTTPProxy : proxy.mac.local
  HTTPSEnable : 1
  HTTPSPort : 8443
  HTTPSProxy : secure.mac.local
  SOCKSEnable : 0
}
";
        let mac_snap = parse_macos_scutil_proxy(scutil);
        assert_eq!(
            mac_snap.desktop_http_proxy.as_deref(),
            Some("http://proxy.mac.local:8080")
        );
        assert_eq!(
            mac_snap.desktop_https_proxy.as_deref(),
            Some("http://secure.mac.local:8443")
        );
        assert!(mac_snap.desktop_all_proxy.is_none());

        let win_snap = parse_windows_internet_settings(
            true,
            Some("http=10.1.1.1:8080;https=10.1.1.2:8443;socks=10.1.1.3:1080"),
            Some("*.corp.local;10.*;<local>"),
            None,
        );
        assert_eq!(
            win_snap.desktop_http_proxy.as_deref(),
            Some("http://10.1.1.1:8080")
        );
        assert_eq!(
            win_snap.desktop_https_proxy.as_deref(),
            Some("http://10.1.1.2:8443")
        );
        assert_eq!(
            win_snap.desktop_all_proxy.as_deref(),
            Some("socks5h://10.1.1.3:1080")
        );
        assert_eq!(
            win_snap.desktop_no_proxy.as_deref(),
            Some("corp.local,10.0.0.0/8,localhost")
        );
    }

    #[test]
    fn credentials_are_percent_encoded_in_moli_env_and_redacted_in_debug_and_logs() {
        let creds = ProxyCredentials::new("alice@corp", "p@ss:w/rd%1");
        let cfg = ProxyConfig::custom("socks5h://proxy.example.com:1080", Some(creds));
        let debug_cfg = format!("{cfg:?}");
        assert!(!debug_cfg.contains("alice"));
        assert!(!debug_cfg.contains("p@ss"));

        let resolved = cfg.resolve().unwrap();
        let debug_res = format!("{resolved:?}");
        assert!(!debug_res.contains("alice"));
        assert!(!debug_res.contains("p@ss"));
        assert!(!resolved.safe_summary().contains("alice"));
        assert!(!resolved.safe_summary().contains("p@ss"));

        let env_vars = resolved.moli_env_vars().unwrap();
        let all_proxy = env_vars
            .iter()
            .find(|(k, _)| *k == "ALL_PROXY")
            .map(|(_, v)| v.as_str())
            .unwrap();
        assert_eq!(
            all_proxy,
            "socks5h://alice%40corp:p%40ss%3Aw%2Frd%251@proxy.example.com:1080"
        );
        let no_proxy = env_vars
            .iter()
            .find(|(k, _)| *k == "NO_PROXY")
            .map(|(_, v)| v.as_str())
            .unwrap();
        assert!(no_proxy.contains("127.0.0.1"));
        assert!(no_proxy.contains("::1"));
        assert!(no_proxy.contains("localhost"));
        assert!(no_proxy.contains("100.64.0.0/10"));
        assert!(no_proxy.contains("fd7a:115c:a1e0::/48"));

        let redacted = redact_proxy_url_credentials(
            "failed connecting via socks5h://alice:hunter2@proxy.example.com:1080 and http://bob:pw@p.local:8080",
        );
        assert!(!redacted.contains("alice"));
        assert!(!redacted.contains("hunter2"));
        assert!(!redacted.contains("bob"));
        assert!(!redacted.contains("pw@"));
        assert!(redacted.contains("socks5h://[REDACTED]@proxy.example.com:1080"));
        assert!(redacted.contains("http://[REDACTED]@p.local:8080"));
    }
}

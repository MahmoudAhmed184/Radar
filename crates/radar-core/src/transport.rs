use crate::browser_fallback::{BrowserFallback, BrowserFallbackError};
use crate::platforms::is_anti_bot_block;
use crate::proxy::{ProxyConfig, ResolvedProxy, SystemProxySnapshot, redact_proxy_url_credentials};
use crate::seams::{BoxFuture, HttpRequest, HttpResponse, HttpTransport, TransportError};
use futures_util::StreamExt;
use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};
use std::time::Duration;
use tracing::{debug, info, warn};
use wreq::cookie::Jar;
use wreq::header::{
    ACCEPT_ENCODING, ACCEPT_LANGUAGE, HeaderMap, HeaderName, HeaderValue, IF_MODIFIED_SINCE,
    IF_NONE_MATCH,
};
use wreq::redirect::Policy;
use wreq::{Client, IntoEmulation};
use wreq_util::{Emulation, Platform, Profile};

// Keep Wreq's request identity aligned with the Moli headless browser fallback so harvested
// AWS WAF/session cookies remain valid when copied into the shared HTTP client.
pub(crate) const CHROME149_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/149.0.0.0 Safari/537.36";
pub(crate) const ACCEPT_LANGUAGE_HEADER: &str = "ar,en-US;q=0.9,en;q=0.8";
pub(crate) const ACCEPT_ENCODING_HEADER: &str = "deflate, gzip, br";
// Moli emits `Accept-Language: ar,en-US;q=0.9,en;q=0.8` for this bare tag list.
pub(crate) const MOLI_ACCEPT_LANG: &str = "ar,en-US,en";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TransportKind {
    Browser(Profile),
    PlainLocal,
}

/// Production outbound HTTP transport backed by `wreq` + `wreq-util`
/// with BoringSSL TLS/JA3/JA4 and HTTP/2 browser impersonation.
///
/// The inner `wreq::Client` lives behind `Arc<RwLock<Client>>` while `cookie_jar` stays shared
/// across rebuilds so proxy configuration changes take effect live without dropping session
/// cookies or restarting the application (#83).
#[derive(Clone)]
pub struct WreqTransport {
    kind: TransportKind,
    client: Arc<RwLock<Client>>,
    cookie_jar: Arc<Jar>,
    proxy_config: Arc<RwLock<ProxyConfig>>,
    browser_fallback: Option<BrowserFallback>,
}

fn build_browser_client(
    profile: Profile,
    cookie_jar: Arc<Jar>,
    resolved_proxy: &ResolvedProxy,
) -> Result<Client, TransportError> {
    let mut emulation = Emulation::builder()
        .profile(profile)
        .platform(Platform::Windows)
        .build()
        .into_emulation();
    let _ = emulation.headers.remove("priority");
    emulation.headers.insert(
        ACCEPT_ENCODING,
        HeaderValue::from_static(ACCEPT_ENCODING_HEADER),
    );
    emulation.headers.insert(
        ACCEPT_LANGUAGE,
        HeaderValue::from_static(ACCEPT_LANGUAGE_HEADER),
    );

    let builder = Client::builder()
        .emulation(emulation)
        .cookie_provider(cookie_jar)
        .gzip(true)
        .brotli(true)
        .deflate(true)
        .redirect(Policy::limited(10))
        .timeout(Duration::from_secs(20));

    let builder = resolved_proxy
        .apply_to_client_builder(builder)
        .map_err(TransportError::Network)?;

    builder
        .build()
        .map_err(|err| TransportError::Network(redact_proxy_url_credentials(&err.to_string())))
}

impl WreqTransport {
    /// Builds a browser-emulating HTTP transport in `direct` mode (`.no_proxy()`) with automatic
    /// compression, redirects, and shared cookie jar.
    pub fn new(profile: Profile) -> Result<Self, TransportError> {
        Self::new_with_proxy(profile, ProxyConfig::direct())
    }

    /// Builds a browser-emulating HTTP transport with explicit [`ProxyConfig`].
    pub fn new_with_proxy(profile: Profile, proxy: ProxyConfig) -> Result<Self, TransportError> {
        let resolved = proxy.resolve().map_err(TransportError::Network)?;
        Self::new_with_resolved_proxy(profile, proxy, &resolved)
    }

    /// Builds a browser-emulating HTTP transport resolved against an explicit system snapshot
    /// (deterministic for unit tests).
    pub fn new_with_proxy_snapshot(
        profile: Profile,
        proxy: ProxyConfig,
        snapshot: &SystemProxySnapshot,
    ) -> Result<Self, TransportError> {
        let resolved = proxy
            .resolve_with_snapshot(snapshot)
            .map_err(TransportError::Network)?;
        Self::new_with_resolved_proxy(profile, proxy, &resolved)
    }

    fn new_with_resolved_proxy(
        profile: Profile,
        proxy: ProxyConfig,
        resolved: &ResolvedProxy,
    ) -> Result<Self, TransportError> {
        let cookie_jar = Arc::new(Jar::default());
        let client = build_browser_client(profile, Arc::clone(&cookie_jar), resolved)?;
        Ok(Self {
            kind: TransportKind::Browser(profile),
            client: Arc::new(RwLock::new(client)),
            cookie_jar,
            proxy_config: Arc::new(RwLock::new(proxy)),
            browser_fallback: None,
        })
    }

    pub fn chrome_default() -> Result<Self, TransportError> {
        Self::new(Profile::Chrome149)
    }

    pub fn chrome_default_with_proxy(proxy: ProxyConfig) -> Result<Self, TransportError> {
        Self::new_with_proxy(Profile::Chrome149, proxy)
    }

    /// Builds a plain local HTTP transport with `.no_proxy()` so loopback and Tailscale
    /// requests never route through system HTTP proxies.
    pub fn plain_local() -> Result<Self, TransportError> {
        let cookie_jar = Arc::new(Jar::default());
        let client = Client::builder()
            .no_proxy()
            .cookie_provider(Arc::clone(&cookie_jar))
            .redirect(Policy::limited(10))
            .timeout(Duration::from_secs(20))
            .build()
            .map_err(|err| {
                TransportError::Network(redact_proxy_url_credentials(&err.to_string()))
            })?;
        Ok(Self {
            kind: TransportKind::PlainLocal,
            client: Arc::new(RwLock::new(client)),
            cookie_jar,
            proxy_config: Arc::new(RwLock::new(ProxyConfig::direct())),
            browser_fallback: None,
        })
    }

    /// Returns a cloned handle to the underlying `wreq::Client` connection pool.
    pub fn client(&self) -> Client {
        self.client
            .read()
            .expect("wreq transport client rwlock")
            .clone()
    }

    /// Returns a snapshot of the active [`ProxyConfig`].
    pub fn proxy_config(&self) -> ProxyConfig {
        self.proxy_config
            .read()
            .expect("wreq transport proxy config rwlock")
            .clone()
    }

    /// Rebuilds the underlying `wreq::Client` with the new [`ProxyConfig`] while preserving the
    /// shared `cookie_jar`, and updates any attached [`BrowserFallback`].
    ///
    /// Takes effect immediately across all clones of this transport without restarting.
    /// `plain_local()` transports always remain direct (`.no_proxy()`).
    pub fn update_proxy_config(
        &self,
        config: ProxyConfig,
    ) -> Result<ResolvedProxy, TransportError> {
        let resolved = config.resolve().map_err(TransportError::Network)?;
        self.apply_rebuilt_proxy(config, resolved)
    }

    /// Deterministic variant of [`Self::update_proxy_config`] using an explicit system snapshot.
    pub fn update_proxy_config_with_snapshot(
        &self,
        config: ProxyConfig,
        snapshot: &SystemProxySnapshot,
    ) -> Result<ResolvedProxy, TransportError> {
        let resolved = config
            .resolve_with_snapshot(snapshot)
            .map_err(TransportError::Network)?;
        self.apply_rebuilt_proxy(config, resolved)
    }

    fn apply_rebuilt_proxy(
        &self,
        config: ProxyConfig,
        resolved: ResolvedProxy,
    ) -> Result<ResolvedProxy, TransportError> {
        let profile = match self.kind {
            TransportKind::Browser(p) => p,
            TransportKind::PlainLocal => return Ok(ResolvedProxy::default()),
        };

        let new_client = build_browser_client(profile, Arc::clone(&self.cookie_jar), &resolved)?;
        *self.client.write().expect("wreq transport client rwlock") = new_client;
        *self
            .proxy_config
            .write()
            .expect("wreq transport proxy config rwlock") = config.clone();
        if let Some(fb) = &self.browser_fallback {
            fb.update_proxy_config(config);
        }
        info!(
            mode = %resolved.mode,
            summary = %resolved.safe_summary(),
            "rebuilt HTTP transport client with updated proxy configuration"
        );
        Ok(resolved)
    }

    /// Enables the on-demand headless browser fallback used only after plain HTTP hits a challenge.
    pub fn with_browser_fallback(mut self, fallback: Option<BrowserFallback>) -> Self {
        if let Some(ref fb) = fallback {
            fb.update_proxy_config(self.proxy_config());
        }
        self.browser_fallback = fallback;
        self
    }
}

async fn send_and_collect(
    builder: wreq::RequestBuilder,
    timeout: Duration,
) -> Result<HttpResponse, TransportError> {
    let resp = builder.timeout(timeout).send().await.map_err(|err| {
        if err.is_timeout() {
            TransportError::Timeout(timeout)
        } else {
            TransportError::Network(redact_proxy_url_credentials(&err.to_string()))
        }
    })?;

    let status = resp.status().as_u16();
    let final_url = resp.uri().to_string();
    let mut out_headers = BTreeMap::new();
    for (name, value) in resp.headers() {
        if let Ok(text) = value.to_str() {
            out_headers.insert(name.as_str().to_ascii_lowercase(), text.to_string());
        }
    }

    if let Some(len) = resp.content_length()
        && len as usize > crate::MAX_BODY_BYTES
    {
        return Err(TransportError::BodyTooLarge(len as usize));
    }

    let initial_cap = resp
        .content_length()
        .map(|l| (l as usize).min(crate::MAX_BODY_BYTES))
        .unwrap_or(0);
    let mut buf = Vec::with_capacity(initial_cap);
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|err| {
            TransportError::Network(redact_proxy_url_credentials(&err.to_string()))
        })?;
        let next_len = buf.len().saturating_add(chunk.len());
        if next_len > crate::MAX_BODY_BYTES {
            return Err(TransportError::BodyTooLarge(next_len));
        }
        buf.extend_from_slice(&chunk);
    }

    let body = match String::from_utf8(buf) {
        Ok(s) => s,
        Err(err) => String::from_utf8_lossy(err.as_bytes()).into_owned(),
    };

    Ok(HttpResponse {
        status,
        url: final_url,
        headers: out_headers,
        body,
    })
}

fn build_headers(req: &HttpRequest, include_conditional: bool) -> HeaderMap {
    let mut headers = HeaderMap::new();
    if include_conditional {
        if let Some(etag) = &req.if_none_match
            && let Ok(val) = HeaderValue::from_str(etag)
        {
            headers.insert(IF_NONE_MATCH, val);
        }
        if let Some(lm) = &req.if_modified_since
            && let Ok(val) = HeaderValue::from_str(lm)
        {
            headers.insert(IF_MODIFIED_SINCE, val);
        }
    }
    for (k, v) in &req.extra_headers {
        if let (Ok(name), Ok(val)) = (
            HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(v),
        ) {
            headers.insert(name, val);
        }
    }
    headers
}

impl HttpTransport for WreqTransport {
    fn get(&self, req: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
        let client = self.client();
        let cookie_jar = Arc::clone(&self.cookie_jar);
        let fallback = self.browser_fallback.clone();
        Box::pin(async move {
            let headers = build_headers(&req, true);
            let timeout = if req.timeout.is_zero() {
                Duration::from_secs(20)
            } else {
                req.timeout
            };
            let req_platform = req.resolve_platform();
            let request_url = req.url;

            let response =
                send_and_collect(client.get(&request_url).headers(headers), timeout).await?;

            if let Some(fallback) = &fallback
                && fallback.is_enabled()
                && is_anti_bot_block(&response, req_platform)
            {
                info!(
                    url = %request_url,
                    status = response.status,
                    "plain HTTP hit anti-bot challenge; invoking headless browser fallback"
                );
                match fallback
                    .fetch_with_priority_and_platform(&request_url, req.moli_priority, req_platform)
                    .await
                {
                    Ok(page) => {
                        let imported = import_netscape_cookies_into(&cookie_jar, &page.cookie_jar);
                        info!(
                            url = %request_url,
                            final_url = %page.response.url,
                            bytes = page.response.body.len(),
                            imported_cookies = imported,
                            "headless browser fallback succeeded"
                        );
                        return Ok(page.response);
                    }
                    Err(BrowserFallbackError::Disabled) => {
                        debug!(
                            url = %request_url,
                            "headless browser fallback was disabled while request was in flight"
                        );
                    }
                    Err(err) => {
                        warn!(
                            url = %request_url,
                            error = %err,
                            "headless browser fallback failed; returning original HTTP response"
                        );
                    }
                }
            }

            Ok(response)
        })
    }

    fn post(&self, req: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
        let client = self.client();
        Box::pin(async move {
            let headers = build_headers(&req, false);
            let timeout = if req.timeout.is_zero() {
                Duration::from_secs(45)
            } else {
                req.timeout
            };
            let body = req.body.unwrap_or_default();
            send_and_collect(client.post(&req.url).headers(headers).body(body), timeout).await
        })
    }
}

fn import_netscape_cookies_into(jar: &Jar, contents: &str) -> usize {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0);
    let mut imported = 0;

    for raw_line in contents.lines() {
        let line = raw_line.trim_end_matches('\r');
        if line.trim().is_empty() {
            continue;
        }
        let (line, http_only) = if let Some(rest) = line.strip_prefix("#HttpOnly_") {
            (rest, true)
        } else if line.starts_with('#') {
            continue;
        } else {
            (line, false)
        };

        let fields: Vec<&str> = line.splitn(7, '\t').collect();
        if fields.len() != 7 {
            continue;
        }
        let domain = fields[0].trim();
        let domain = domain.strip_prefix('.').unwrap_or(domain);
        let include_subdomains = fields[1].trim().eq_ignore_ascii_case("TRUE");
        let path = fields[2].trim();
        let secure = fields[3].trim().eq_ignore_ascii_case("TRUE");
        let expiry = fields[4].trim().parse::<i64>().unwrap_or(-1);
        let name = fields[5].trim();
        let value = fields[6];

        if domain.is_empty() || name.is_empty() || !path.starts_with('/') {
            continue;
        }
        if expiry < 0 || (expiry > 0 && expiry <= now) {
            continue;
        }

        let mut cookie = format!("{name}={value}; Path={path}");
        if include_subdomains {
            cookie.push_str("; Domain=");
            cookie.push_str(domain);
        }
        if secure {
            cookie.push_str("; Secure");
        }
        if http_only {
            cookie.push_str("; HttpOnly");
        }
        if expiry > 0 {
            cookie.push_str("; Max-Age=");
            cookie.push_str(&(expiry - now).to_string());
        }

        let scheme = if secure { "https" } else { "http" };
        let uri = format!("{scheme}://{domain}/");
        jar.add(cookie, uri);
        imported += 1;
    }

    imported
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cookie_value(jar: &Jar, name: &str, url: &str) -> Option<String> {
        jar.matches(url)
            .find(|cookie| cookie.name() == name)
            .map(|cookie| cookie.value().to_string())
    }

    #[test]
    fn import_netscape_cookies_preserves_domain_secure_httponly_and_expiry() {
        let transport = WreqTransport::chrome_default().expect("transport");
        let expires = 4_102_444_800_i64; // 2100-01-01 UTC
        let contents = format!(
            "# Netscape HTTP Cookie File\n\
             # comment line\n\
             .mostaql.com\tTRUE\t/\tTRUE\t{expires}\taws-waf-token\ttoken-value\n\
             #HttpOnly_.mostaql.com\tTRUE\t/\tTRUE\t{expires}\tmostaqlweb\tsession%3D\n\
             #HttpOnly_khamsat.com\tFALSE\t/\tTRUE\t{expires}\track.session\ttrack-value\n\
             127.0.0.1\tFALSE\t/\tFALSE\t{expires}\tlocal_cookie\tlocal-value\n\
             .mostaql.com\tTRUE\t/\tTRUE\t1\texpired_cookie\tgone\n"
        );

        let imported = import_netscape_cookies_into(&transport.cookie_jar, &contents);
        assert_eq!(imported, 4);

        assert_eq!(
            cookie_value(
                &transport.cookie_jar,
                "aws-waf-token",
                "https://mostaql.com/projects"
            )
            .as_deref(),
            Some("token-value")
        );
        assert_eq!(
            cookie_value(
                &transport.cookie_jar,
                "mostaqlweb",
                "https://mostaql.com/projects"
            )
            .as_deref(),
            Some("session%3D")
        );
        // Secure cookies are not sent over plain HTTP.
        assert!(
            cookie_value(
                &transport.cookie_jar,
                "aws-waf-token",
                "http://mostaql.com/projects"
            )
            .is_none()
        );
        // Host-only cookie matches its host but not subdomains.
        assert_eq!(
            cookie_value(
                &transport.cookie_jar,
                "rack.session",
                "https://khamsat.com/requests"
            )
            .as_deref(),
            Some("track-value")
        );
        assert!(
            cookie_value(
                &transport.cookie_jar,
                "rack.session",
                "https://sub.khamsat.com/requests"
            )
            .is_none()
        );
        // Non-secure cookie works over localhost HTTP.
        assert_eq!(
            cookie_value(
                &transport.cookie_jar,
                "local_cookie",
                "http://127.0.0.1:8080/projects"
            )
            .as_deref(),
            Some("local-value")
        );
        assert!(
            cookie_value(
                &transport.cookie_jar,
                "expired_cookie",
                "https://mostaql.com/projects"
            )
            .is_none()
        );
    }
}

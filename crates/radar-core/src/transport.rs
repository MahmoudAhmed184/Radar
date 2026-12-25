use crate::browser_fallback::BrowserFallback;
use crate::platforms::is_anti_bot_block;
use crate::seams::{BoxFuture, HttpRequest, HttpResponse, HttpTransport, TransportError};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;
use tracing::{info, warn};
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

/// Production outbound HTTP transport backed by `wreq` + `wreq-util`
/// with BoringSSL TLS/JA3/JA4 and HTTP/2 browser impersonation.
#[derive(Clone)]
pub struct WreqTransport {
    client: Client,
    cookie_jar: Arc<Jar>,
    browser_fallback: Option<BrowserFallback>,
}

impl WreqTransport {
    /// Builds a browser-emulating HTTP transport with automatic compression, redirects, and shared cookie jar.
    pub fn new(profile: Profile) -> Result<Self, TransportError> {
        let cookie_jar = Arc::new(Jar::default());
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

        let client = Client::builder()
            .emulation(emulation)
            .cookie_provider(Arc::clone(&cookie_jar))
            .gzip(true)
            .brotli(true)
            .deflate(true)
            .redirect(Policy::limited(10))
            .timeout(Duration::from_secs(20))
            .build()
            .map_err(|err| TransportError::Network(err.to_string()))?;
        Ok(Self {
            client,
            cookie_jar,
            browser_fallback: None,
        })
    }

    pub fn chrome_default() -> Result<Self, TransportError> {
        Self::new(Profile::Chrome149)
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
            .map_err(|err| TransportError::Network(err.to_string()))?;
        Ok(Self {
            client,
            cookie_jar,
            browser_fallback: None,
        })
    }

    /// Returns a cloned handle to the underlying `wreq::Client` connection pool.
    pub fn client(&self) -> Client {
        self.client.clone()
    }

    /// Enables the on-demand headless browser fallback used only after plain HTTP hits a challenge.
    pub fn with_browser_fallback(mut self, fallback: Option<BrowserFallback>) -> Self {
        self.browser_fallback = fallback;
        self
    }

    /// Imports cookies from a Netscape/Moli cookie jar into the shared `wreq` cookie jar.
    ///
    /// Returns the number of accepted cookie lines. Expired cookies and unsupported lines are skipped.
    pub fn import_netscape_cookies(&self, contents: &str) -> usize {
        import_netscape_cookies_into(&self.cookie_jar, contents)
    }
}

impl HttpTransport for WreqTransport {
    fn get(&self, req: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
        let client = self.client.clone();
        let cookie_jar = Arc::clone(&self.cookie_jar);
        let fallback = self.browser_fallback.clone();
        Box::pin(async move {
            let mut headers = HeaderMap::new();

            if let Some(etag) = req.if_none_match
                && let Ok(val) = HeaderValue::from_str(&etag)
            {
                headers.insert(IF_NONE_MATCH, val);
            }
            if let Some(lm) = req.if_modified_since
                && let Ok(val) = HeaderValue::from_str(&lm)
            {
                headers.insert(IF_MODIFIED_SINCE, val);
            }
            for (k, v) in req.extra_headers {
                if let (Ok(name), Ok(val)) = (
                    HeaderName::from_bytes(k.as_bytes()),
                    HeaderValue::from_str(&v),
                ) {
                    headers.insert(name, val);
                }
            }

            let timeout = if req.timeout.is_zero() {
                Duration::from_secs(20)
            } else {
                req.timeout
            };
            let request_url = req.url;

            let resp = client
                .get(&request_url)
                .headers(headers)
                .timeout(timeout)
                .send()
                .await
                .map_err(|err| {
                    if err.is_timeout() {
                        TransportError::Timeout(timeout)
                    } else {
                        TransportError::Network(err.to_string())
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

            let bytes = resp
                .bytes()
                .await
                .map_err(|err| TransportError::Network(err.to_string()))?;
            if bytes.len() > crate::MAX_BODY_BYTES {
                return Err(TransportError::BodyTooLarge(bytes.len()));
            }
            let body = String::from_utf8_lossy(&bytes).into_owned();

            let response = HttpResponse {
                status,
                url: final_url,
                headers: out_headers,
                body,
            };

            if let Some(fallback) = &fallback
                && is_anti_bot_block(&response)
            {
                info!(
                    url = %request_url,
                    status = response.status,
                    "plain HTTP hit anti-bot challenge; invoking headless browser fallback"
                );
                match fallback
                    .fetch_with_priority(&request_url, req.moli_priority)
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
        let client = self.client.clone();
        Box::pin(async move {
            let mut headers = HeaderMap::new();
            for (k, v) in req.extra_headers {
                if let (Ok(name), Ok(val)) = (
                    HeaderName::from_bytes(k.as_bytes()),
                    HeaderValue::from_str(&v),
                ) {
                    headers.insert(name, val);
                }
            }

            let timeout = if req.timeout.is_zero() {
                Duration::from_secs(45)
            } else {
                req.timeout
            };
            let request_url = req.url;
            let body = req.body.unwrap_or_default();

            let resp = client
                .post(&request_url)
                .headers(headers)
                .body(body)
                .timeout(timeout)
                .send()
                .await
                .map_err(|err| {
                    if err.is_timeout() {
                        TransportError::Timeout(timeout)
                    } else {
                        TransportError::Network(err.to_string())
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

            let bytes = resp
                .bytes()
                .await
                .map_err(|err| TransportError::Network(err.to_string()))?;
            if bytes.len() > crate::MAX_BODY_BYTES {
                return Err(TransportError::BodyTooLarge(bytes.len()));
            }
            let body = String::from_utf8_lossy(&bytes).into_owned();

            Ok(HttpResponse {
                status,
                url: final_url,
                headers: out_headers,
                body,
            })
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

        let imported = transport.import_netscape_cookies(&contents);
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

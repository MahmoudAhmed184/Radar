use crate::seams::{BoxFuture, HttpRequest, HttpResponse, HttpTransport, TransportError};
use std::collections::BTreeMap;
use std::time::Duration;
use wreq::Client;
use wreq::header::{
    ACCEPT_LANGUAGE, HeaderMap, HeaderName, HeaderValue, IF_MODIFIED_SINCE, IF_NONE_MATCH,
};
use wreq::redirect::Policy;
use wreq_util::{Emulation, Profile};

const MAX_BODY_BYTES: usize = 2 * 1024 * 1024;

/// Production outbound HTTP transport backed by `wreq` + `wreq-util`
/// with BoringSSL TLS/JA3/JA4 and HTTP/2 browser impersonation.
#[derive(Clone)]
pub struct WreqTransport {
    client: Client,
}

impl WreqTransport {
    /// Builds a browser-emulating HTTP transport with automatic compression, redirects, and shared cookie jar.
    pub fn new(profile: Profile) -> Result<Self, TransportError> {
        let emulation = Emulation::builder().profile(profile).build();
        let mut default_headers = HeaderMap::new();
        default_headers.insert(
            ACCEPT_LANGUAGE,
            HeaderValue::from_static("ar,en-US;q=0.9,en;q=0.8"),
        );

        let client = Client::builder()
            .emulation(emulation)
            .default_headers(default_headers)
            .cookie_store(true)
            .gzip(true)
            .brotli(true)
            .deflate(true)
            .zstd(true)
            .redirect(Policy::limited(10))
            .timeout(Duration::from_secs(20))
            .build()
            .map_err(|err| TransportError::Network(err.to_string()))?;
        Ok(Self { client })
    }

    pub fn chrome_default() -> Result<Self, TransportError> {
        Self::new(Profile::Chrome149)
    }

    /// Plain non-emulated client suitable for talking to our own Tailscale-bound Axum server.
    pub fn plain_local() -> Result<Self, TransportError> {
        let client = Client::builder()
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|err| TransportError::Network(err.to_string()))?;
        Ok(Self { client })
    }
}

impl HttpTransport for WreqTransport {
    fn get(&self, req: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
        let client = self.client.clone();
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

            let resp = client
                .get(&req.url)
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
            if bytes.len() > MAX_BODY_BYTES {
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

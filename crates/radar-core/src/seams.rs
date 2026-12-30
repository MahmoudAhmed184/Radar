use crate::browser_fallback::MoliPriority;
use crate::model::{
    CoverageWarning, HealthWarning, MonitoringMode, NotificationPreferences, Platform, ScrapedJob,
};
use crate::scoring::ScoreTier;
use crate::tracking::TrackedEvent;
use chrono::{DateTime, Utc};
use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;
use thiserror::Error;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Errors raised across the outbound HTTP transport seam.
#[derive(Debug, Error, Clone)]
pub enum TransportError {
    #[error("request timed out after {0:?}")]
    Timeout(Duration),
    #[error("network failure: {0}")]
    Network(String),
    #[error("response body exceeded limit ({0} bytes)")]
    BodyTooLarge(usize),
}

/// Outbound HTTP request carrying optional conditional caching headers, method, and body.
#[derive(Debug, Clone, Default)]
pub struct HttpRequest {
    pub url: String,
    pub platform: Option<Platform>,
    pub if_none_match: Option<String>,
    pub if_modified_since: Option<String>,
    pub extra_headers: BTreeMap<String, String>,
    pub body: Option<String>,
    pub timeout: Duration,
    /// Priority tier if this request falls back to headless `moli` (#18).
    pub moli_priority: MoliPriority,
}

impl HttpRequest {
    pub fn get(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            platform: None,
            if_none_match: None,
            if_modified_since: None,
            extra_headers: BTreeMap::new(),
            body: None,
            timeout: Duration::from_secs(20),
            moli_priority: MoliPriority::Discovery,
        }
    }

    pub fn post(url: impl Into<String>, body: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            platform: None,
            if_none_match: None,
            if_modified_since: None,
            extra_headers: BTreeMap::new(),
            body: Some(body.into()),
            timeout: Duration::from_secs(45),
            moli_priority: MoliPriority::Discovery,
        }
    }

    pub fn with_platform(mut self, platform: Platform) -> Self {
        self.platform = Some(platform);
        self
    }

    /// Returns the explicit `platform` when set, otherwise derives it from `self.url`'s host.
    pub fn resolve_platform(&self) -> Option<Platform> {
        self.platform.or_else(|| Platform::from_url(&self.url))
    }

    pub fn with_moli_priority(mut self, priority: MoliPriority) -> Self {
        self.moli_priority = priority;
        self
    }

    pub fn with_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.extra_headers.insert(name.into(), value.into());
        self
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn with_etag(mut self, etag: Option<String>) -> Self {
        self.if_none_match = etag;
        self
    }

    pub fn with_last_modified(mut self, last_modified: Option<String>) -> Self {
        self.if_modified_since = last_modified;
        self
    }
}

/// Raw HTTP response returned by the outbound HTTP transport seam.
/// Header keys are lowercased ASCII.
#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub url: String,
    pub headers: BTreeMap<String, String>,
    pub body: String,
}

impl HttpResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        if !name.bytes().any(|b| b.is_ascii_uppercase()) {
            return self.headers.get(name).map(String::as_str);
        }
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }

    pub fn etag(&self) -> Option<String> {
        self.header("etag").map(ToOwned::to_owned)
    }

    pub fn last_modified(&self) -> Option<String> {
        self.header("last-modified").map(ToOwned::to_owned)
    }

    pub fn retry_after_secs(&self, now: DateTime<Utc>) -> Option<u64> {
        let raw = self.header("retry-after")?.trim();
        if let Ok(secs) = raw.parse::<u64>() {
            return Some(secs);
        }
        if let Ok(dt) = DateTime::parse_from_rfc2822(raw) {
            let delta = dt
                .with_timezone(&Utc)
                .signed_duration_since(now)
                .num_seconds();
            return Some(delta.max(0) as u64);
        }
        None
    }
}

/// Seam 1: Outbound HTTP transport wrapping TLS/HTTP2 browser-impersonating `wreq`.
pub trait HttpTransport: Send + Sync {
    fn get(&self, req: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>>;

    /// Performs an HTTP POST with optional custom headers, body, and per-request timeout.
    fn post(&self, _req: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
        Box::pin(async {
            Err(TransportError::Network(
                "POST is not implemented on this transport".to_string(),
            ))
        })
    }
}

/// Seam 2: Injected clock driving scrape windows, jitter/backoff timing, and quiet hours.
pub trait Clock: Send + Sync {
    fn now_utc(&self) -> DateTime<Utc>;
}

/// Real wall-clock implementation for production binaries.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_utc(&self) -> DateTime<Utc> {
        Utc::now()
    }
}

/// Seam 3: OS notification (`org.freedesktop.Notifications`) & tray badge (`StatusNotifierItem`) sink.
pub trait NotificationTraySink: Send + Sync {
    fn notify_job(&self, job: &ScrapedJob, matched_profile_names: &[String]) -> Result<(), String>;
    /// Dispatches a matched-job notification annotated with its instant static [`ScoreTier`] (#64).
    /// Defaults to delegating to [`Self::notify_job`] so existing test sinks remain compatible.
    fn notify_job_with_quality(
        &self,
        job: &ScrapedJob,
        matched_profile_names: &[String],
        _tier: ScoreTier,
    ) -> Result<(), String> {
        self.notify_job(job, matched_profile_names)
    }
    fn notify_job_summary(&self, platform: Platform, count: usize) -> Result<(), String>;
    /// Coalesced cross-platform job summary notification (e.g., after waking from system sleep)
    /// listing `(platform, count)` pairs for platforms that discovered alert-eligible jobs (#77).
    fn notify_wake_job_summary(&self, counts: &[(Platform, usize)]) -> Result<(), String> {
        for (platform, count) in counts {
            if *count > 0 {
                self.notify_job_summary(*platform, *count)?;
            }
        }
        Ok(())
    }
    fn notify_health_warning(&self, warning: &HealthWarning) -> Result<(), String>;
    /// Sends an OS popup for a newly detected scraper coverage-gap warning when enabled (#94).
    fn notify_coverage_gap(&self, _warning: &CoverageWarning) -> Result<(), String> {
        Ok(())
    }
    /// Applies updated notification presentation preferences (sound, tray badge, click action) (#94).
    fn apply_notification_preferences(&self, _prefs: NotificationPreferences) {}
    fn notify_admin_message(
        &self,
        title: &str,
        body: &str,
        url: Option<&str>,
    ) -> Result<(), String>;
    fn notify_tracked_event(&self, _event: &TrackedEvent, _title: &str) -> Result<(), String> {
        Ok(())
    }
    fn notify_tracked_summary(&self, _events: &[TrackedEvent]) -> Result<(), String> {
        Ok(())
    }
    fn notify_prefill_failure(
        &self,
        _job_key: &str,
        _title: &str,
        _body: &str,
        _job_url: Option<&str>,
    ) -> Result<(), String> {
        Ok(())
    }
    /// Variant allowing callers to specify the target UI view (for example `"composer"` on
    /// AI Prefill failure notifications) when the user clicks the OS notification.
    fn notify_prefill_failure_with_view(
        &self,
        job_key: &str,
        title: &str,
        body: &str,
        job_url: Option<&str>,
        _view: &str,
    ) -> Result<(), String> {
        self.notify_prefill_failure(job_key, title, body, job_url)
    }
    /// Dispatches a summary notification for a background arrival auto-apply decision (`#167`).
    fn notify_auto_apply_outcome(
        &self,
        _job_key: &str,
        _title: &str,
        _body: &str,
        _job_url: Option<&str>,
        _view: &str,
        _is_submitted: bool,
    ) -> Result<(), String> {
        Ok(())
    }
    fn notify_test(&self) -> Result<(), String>;
    fn set_unread_badge(&self, count: u32);
    /// Synchronizes OS system tray menu items whenever monitoring mode, scraper pause state,
    /// or desktop alert mute state changes. No-op default for headless and test sinks (#77).
    fn sync_tray_menu(&self, _mode: MonitoringMode, _scraper_paused: bool, _alerts_paused: bool) {}
}

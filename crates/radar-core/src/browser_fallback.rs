use crate::platforms::is_anti_bot_block;
use crate::seams::HttpResponse;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};
use thiserror::Error;
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::Mutex;
use tracing::debug;

use crate::transport::{CHROME149_USER_AGENT, MOLI_ACCEPT_LANG};

const DEFAULT_READINESS_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_PROCESS_TIMEOUT: Duration = Duration::from_secs(40);
const STDERR_SNIPPET_BYTES: usize = 500;

/// Tested on AWS WAF's HTTP 202 challenge: wait until navigation completes and resolved project
/// links are present (the page renders rows progressively, so a bare row/link check can return
/// partial HTML with zero parsable listings).
const MOSTAQL_LISTING_WAIT_SCRIPT: &str = r#"document.readyState === "complete" && document.querySelectorAll("tr.project-row a[href*='/project/'], div.project-row a[href*='/project/'], li.project-row a[href*='/project/']").length > 0"#;
/// Tested on AWS WAF's HTTP 202 challenge: wait until navigation completes and the request list
/// rows are present in the reloaded marketplace markup.
const KHAMSAT_LISTING_WAIT_SCRIPT: &str = r#"document.readyState === "complete" && document.querySelectorAll("ol#requests li[id^='request-'], ol#topics li[id^='topic-']").length > 0"#;
const MOSTAQL_DETAIL_WAIT_SCRIPT: &str = r##"document.readyState === "complete" && document.querySelectorAll("#projectDetailsTab, .project-post__body, .carda__content, .text-wrapper-div, .project__brief").length > 0"##;
const KHAMSAT_DETAIL_WAIT_SCRIPT: &str = r#"document.readyState === "complete" && document.querySelectorAll("section.topic-main .post-text, .topic-main, article.replace_urls").length > 0"#;
const GENERIC_WAIT_SCRIPT: &str = r#"document.readyState === "complete" && !window.gokuProps && document.title.trim().length > 0"#;

/// Errors raised while running the on-demand headless browser fallback.
#[derive(Debug, Error)]
pub enum BrowserFallbackError {
    #[error("invalid fallback URL: {0}")]
    InvalidUrl(String),
    #[error("failed to spawn browser fallback: {0}")]
    Spawn(String),
    #[error("browser fallback timed out after {0:?}")]
    Timeout(Duration),
    #[error("browser fallback exited with {0}")]
    Exit(String),
    #[error("browser fallback returned invalid JSON: {0}")]
    InvalidOutput(String),
    #[error("browser fallback returned HTTP {0}, not 200")]
    UnexpectedStatus(u16),
    #[error("browser fallback still returned an anti-bot challenge")]
    Challenge,
    #[error("browser fallback returned empty HTML")]
    EmptyBody,
    #[error("browser fallback body exceeded limit ({0} bytes)")]
    BodyTooLarge(usize),
    #[error("failed to prepare browser fallback temp files: {0}")]
    TempFiles(String),
    #[error("failed to read browser fallback cookie jar: {0}")]
    CookieJar(String),
}

/// Validated real marketplace page returned by the headless browser plus its Netscape cookie jar.
#[derive(Debug, Clone)]
pub struct BrowserPage {
    pub response: HttpResponse,
    pub cookie_jar: String,
}

/// Availability status of the optional `moli` headless browser fallback.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrowserFallbackStatus {
    Available(PathBuf),
    DisabledByEnv,
    BinaryMissing(PathBuf),
}

impl BrowserFallbackStatus {
    pub fn is_available(&self) -> bool {
        matches!(self, BrowserFallbackStatus::Available(_))
    }

    pub fn summary(&self) -> String {
        match self {
            BrowserFallbackStatus::Available(path) => {
                format!("Available ({})", path.display())
            }
            BrowserFallbackStatus::DisabledByEnv => {
                "Disabled via RADAR_BROWSER_FALLBACK".to_string()
            }
            BrowserFallbackStatus::BinaryMissing(path) => {
                format!("Unavailable ({} not found)", path.display())
            }
        }
    }
}

/// On-demand headless browser fallback backed by the lightweight `moli` binary.
///
/// Launches are serialized by a single shared lock so a 1 GiB server never runs more than one
/// browser process at a time. The process is killed on timeout/drop and only real HTTP 200
/// marketplace HTML is accepted (HTTP 202 challenge responses are never treated as success).
#[derive(Clone)]
pub struct BrowserFallback {
    moli_path: PathBuf,
    readiness_timeout: Duration,
    process_timeout: Duration,
    launch_lock: Arc<Mutex<()>>,
}

impl BrowserFallback {
    /// Builds a fallback that invokes `moli` at `moli_path`.
    pub fn new(moli_path: impl Into<PathBuf>) -> Self {
        Self {
            moli_path: moli_path.into(),
            readiness_timeout: DEFAULT_READINESS_TIMEOUT,
            process_timeout: DEFAULT_PROCESS_TIMEOUT,
            launch_lock: Arc::new(Mutex::new(())),
        }
    }

    /// Builds the fallback from server environment:
    /// - `RADAR_BROWSER_FALLBACK=0|false|off|disabled` disables the fallback.
    /// - `RADAR_MOLI_PATH` overrides the Moli executable path (defaults to `moli` on `PATH`).
    pub fn from_env() -> Option<Self> {
        if let Ok(value) = std::env::var("RADAR_BROWSER_FALLBACK")
            && matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "0" | "false" | "off" | "disabled" | "no"
            )
        {
            return None;
        }
        let path = std::env::var_os("RADAR_MOLI_PATH")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("moli"));
        Some(Self::new(path))
    }

    /// Overrides Moli's readiness timeout (`--timeout-ms`) and outer process timeout.
    pub fn with_timeouts(mut self, readiness_timeout: Duration, process_timeout: Duration) -> Self {
        self.readiness_timeout = readiness_timeout;
        self.process_timeout = process_timeout;
        self
    }

    /// Path to the configured Moli executable.
    pub fn moli_path(&self) -> &std::path::Path {
        &self.moli_path
    }

    /// Resolves whether `moli` is present on disk or `PATH` without spawning a subprocess.
    pub fn resolve_binary(&self) -> Option<PathBuf> {
        if self.moli_path.components().count() > 1 {
            return self.moli_path.is_file().then(|| self.moli_path.clone());
        }
        let path_env = std::env::var_os("PATH")?;
        for dir in std::env::split_paths(&path_env) {
            let candidate = dir.join(&self.moli_path);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        None
    }

    /// Inspects environment configuration and `PATH` to report headless fallback availability.
    pub fn env_status() -> BrowserFallbackStatus {
        match Self::from_env() {
            None => BrowserFallbackStatus::DisabledByEnv,
            Some(fb) => match fb.resolve_binary() {
                Some(path) => BrowserFallbackStatus::Available(path),
                None => BrowserFallbackStatus::BinaryMissing(fb.moli_path),
            },
        }
    }

    /// Returns `true` when the single-flight `moli` browser fallback lock is currently held.
    pub fn is_busy(&self) -> bool {
        self.launch_lock.try_lock().is_err()
    }

    /// Fetches `url` with Moli, serialized behind the shared single-flight launch lock.
    pub async fn fetch(&self, url: &str) -> Result<BrowserPage, BrowserFallbackError> {
        validate_fallback_url(url)?;
        let _guard = self.launch_lock.lock().await;
        self.fetch_locked(url).await
    }

    async fn fetch_locked(&self, url: &str) -> Result<BrowserPage, BrowserFallbackError> {
        let temp_dir = tempfile::Builder::new()
            .prefix("radar-moli-")
            .tempdir()
            .map_err(|err| BrowserFallbackError::TempFiles(err.to_string()))?;
        let cookie_path = temp_dir.path().join("cookies.txt");
        let wait_script = wait_script_for_url(url);
        let readiness_ms = self.readiness_timeout.as_millis().max(1).to_string();

        let mut command = Command::new(&self.moli_path);
        command
            .arg("fetch")
            .arg("--dump")
            .arg("json")
            .arg("--cookie-jar")
            .arg(&cookie_path)
            .arg("--disable-css")
            .arg("--disable-subframes")
            .arg("--user-agent")
            .arg(CHROME149_USER_AGENT)
            .arg("--accept-lang")
            .arg(MOLI_ACCEPT_LANG)
            .arg("--wait-script")
            .arg(wait_script)
            .arg("--timeout-ms")
            .arg(&readiness_ms)
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let started = Instant::now();
        let mut child = command
            .spawn()
            .map_err(|err| BrowserFallbackError::Spawn(err.to_string()))?;

        let mut stdout = child
            .stdout
            .take()
            .ok_or_else(|| BrowserFallbackError::Spawn("missing stdout pipe".into()))?;
        let mut stderr = child
            .stderr
            .take()
            .ok_or_else(|| BrowserFallbackError::Spawn("missing stderr pipe".into()))?;

        let collect = async {
            let mut stdout_buf = Vec::new();
            let mut stderr_buf = Vec::new();
            let (stdout_res, stderr_res) = tokio::join!(
                stdout.read_to_end(&mut stdout_buf),
                stderr.read_to_end(&mut stderr_buf),
            );
            stdout_res.map_err(|err| BrowserFallbackError::Spawn(err.to_string()))?;
            stderr_res.map_err(|err| BrowserFallbackError::Spawn(err.to_string()))?;
            let status = child
                .wait()
                .await
                .map_err(|err| BrowserFallbackError::Spawn(err.to_string()))?;
            Ok::<_, BrowserFallbackError>((status, stdout_buf, stderr_buf))
        };

        let (status, stdout_buf, stderr_buf) =
            match tokio::time::timeout(self.process_timeout, collect).await {
                Ok(Ok(collected)) => collected,
                Ok(Err(err)) => return Err(err),
                Err(_) => {
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                    return Err(BrowserFallbackError::Timeout(self.process_timeout));
                }
            };

        if !status.success() {
            let stderr_text = stderr_snippet(&stderr_buf);
            return Err(BrowserFallbackError::Exit(format!(
                "{status}: {stderr_text}"
            )));
        }

        let cookie_jar = match tokio::fs::read_to_string(&cookie_path).await {
            Ok(contents) => contents,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(err) => return Err(BrowserFallbackError::CookieJar(err.to_string())),
        };

        let output: MoliOutput = serde_json::from_slice(&stdout_buf).map_err(|err| {
            let stderr_text = stderr_snippet(&stderr_buf);
            if stderr_text.is_empty() {
                BrowserFallbackError::InvalidOutput(err.to_string())
            } else {
                BrowserFallbackError::InvalidOutput(format!("{err}; stderr: {stderr_text}"))
            }
        })?;

        let status = output
            .status
            .ok_or_else(|| BrowserFallbackError::InvalidOutput("missing status field".into()))?;
        let final_url = output
            .final_url
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| url.to_string());

        let mut headers = BTreeMap::new();
        for header in output.headers {
            if !header.name.is_empty() {
                headers.insert(header.name.to_ascii_lowercase(), header.value);
            }
        }

        if output.html.len() > crate::MAX_BODY_BYTES {
            return Err(BrowserFallbackError::BodyTooLarge(output.html.len()));
        }
        if status != 200 {
            return Err(BrowserFallbackError::UnexpectedStatus(status));
        }
        if output.html.trim().is_empty() {
            return Err(BrowserFallbackError::EmptyBody);
        }

        let response = HttpResponse {
            status,
            url: final_url,
            headers,
            body: output.html,
        };
        if is_anti_bot_block(&response) {
            return Err(BrowserFallbackError::Challenge);
        }

        debug!(
            url,
            final_url = %response.url,
            status = response.status,
            bytes = response.body.len(),
            elapsed_ms = started.elapsed().as_millis(),
            "browser fallback returned real marketplace HTML"
        );

        Ok(BrowserPage {
            response,
            cookie_jar,
        })
    }
}

#[derive(Debug, Deserialize)]
struct MoliOutput {
    #[serde(default)]
    final_url: Option<String>,
    #[serde(default)]
    status: Option<u16>,
    #[serde(default)]
    headers: Vec<MoliHeader>,
    #[serde(default)]
    html: String,
}

#[derive(Debug, Deserialize)]
struct MoliHeader {
    #[serde(default)]
    name: String,
    #[serde(default)]
    value: String,
}

fn validate_fallback_url(url: &str) -> Result<(), BrowserFallbackError> {
    let parsed = url::Url::parse(url)
        .map_err(|err| BrowserFallbackError::InvalidUrl(format!("{url}: {err}")))?;
    match parsed.scheme() {
        "http" | "https" => Ok(()),
        scheme => Err(BrowserFallbackError::InvalidUrl(format!(
            "unsupported scheme {scheme:?} in {url}"
        ))),
    }
}

fn wait_script_for_url(url: &str) -> &'static str {
    let Ok(parsed) = url::Url::parse(url) else {
        return GENERIC_WAIT_SCRIPT;
    };
    let host = parsed.host_str().unwrap_or_default().to_ascii_lowercase();
    let path = parsed.path();
    if host == "mostaql.com" || host.ends_with(".mostaql.com") {
        if path == "/projects" || path == "/projects/" {
            MOSTAQL_LISTING_WAIT_SCRIPT
        } else {
            MOSTAQL_DETAIL_WAIT_SCRIPT
        }
    } else if host == "khamsat.com" || host.ends_with(".khamsat.com") {
        if path == "/requests" || path == "/community/requests" {
            KHAMSAT_LISTING_WAIT_SCRIPT
        } else {
            KHAMSAT_DETAIL_WAIT_SCRIPT
        }
    } else {
        GENERIC_WAIT_SCRIPT
    }
}

fn stderr_snippet(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    text.trim().chars().take(STDERR_SNIPPET_BYTES).collect()
}

/// Returns a deferral reason when a manual Stage 2 refresh should record
/// `DetailFetchStatus::Deferred` instead of launching an outbound fetch (#29, ADR 0001 #29).
pub fn check_detail_refresh_deferral(in_quiet_hours: bool, under_load: bool) -> Option<String> {
    if under_load {
        Some("Deferred while another detail fetch is running".to_string())
    } else if in_quiet_hours {
        Some("Deferred during quiet hours".to_string())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_tested_wait_scripts_for_mostaql_and_khamsat_listings() {
        assert_eq!(
            wait_script_for_url("https://mostaql.com/projects"),
            r#"document.readyState === "complete" && document.querySelectorAll("tr.project-row a[href*='/project/'], div.project-row a[href*='/project/'], li.project-row a[href*='/project/']").length > 0"#
        );
        assert_eq!(
            wait_script_for_url("https://khamsat.com/requests"),
            r#"document.readyState === "complete" && document.querySelectorAll("ol#requests li[id^='request-'], ol#topics li[id^='topic-']").length > 0"#
        );
        assert_eq!(
            wait_script_for_url("https://khamsat.com/community/requests"),
            KHAMSAT_LISTING_WAIT_SCRIPT
        );
        assert_eq!(
            wait_script_for_url("https://mostaql.com/project/123"),
            MOSTAQL_DETAIL_WAIT_SCRIPT
        );
        assert_eq!(
            wait_script_for_url("https://khamsat.com/requests/123"),
            KHAMSAT_DETAIL_WAIT_SCRIPT
        );
        assert_eq!(
            wait_script_for_url("https://nafezly.com/projects"),
            GENERIC_WAIT_SCRIPT
        );
    }

    #[test]
    fn validates_http_and_https_urls_only() {
        assert!(validate_fallback_url("https://mostaql.com/projects").is_ok());
        assert!(validate_fallback_url("http://127.0.0.1:8080/projects").is_ok());
        assert!(validate_fallback_url("file:///etc/passwd").is_err());
        assert!(validate_fallback_url("not a url").is_err());
    }
}

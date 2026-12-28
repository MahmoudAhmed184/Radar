use crate::platforms::is_anti_bot_block;
use crate::seams::HttpResponse;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};
use thiserror::Error;
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::oneshot;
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

/// Priority tiers for the single-flight headless `moli` browser gate (#18, #29).
/// Listing discovery always preempts manual `Check now` / `Refresh details`, which preempt
/// scheduled background tracked polls.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MoliPriority {
    BackgroundTrack = 0,
    CheckNow = 1,
    #[default]
    Discovery = 2,
}

struct PriorityWaiter {
    priority: MoliPriority,
    seq: u64,
    tx: oneshot::Sender<()>,
}

struct PriorityGateInner {
    held: bool,
    next_seq: u64,
    waiters: Vec<PriorityWaiter>,
}

impl PriorityGateInner {
    fn wake_next(&mut self) {
        // Pick highest priority; break ties FIFO (smallest `seq`).
        while !self.waiters.is_empty() {
            let best_idx = self
                .waiters
                .iter()
                .enumerate()
                .max_by(|(_, a), (_, b)| {
                    a.priority.cmp(&b.priority).then_with(|| b.seq.cmp(&a.seq))
                })
                .map(|(idx, _)| idx)
                .unwrap();
            let waiter = self.waiters.remove(best_idx);
            if waiter.tx.send(()).is_ok() {
                self.held = true;
                return;
            }
            // Waiter dropped before waking; skip to next live waiter.
        }
        self.held = false;
    }
}

/// Cancellation-safe, single-flight priority gate for headless `moli` launches and detail fetches.
/// Unit-testable deterministically without spawning a browser process.
#[derive(Clone)]
pub struct PriorityGate {
    inner: Arc<StdMutex<PriorityGateInner>>,
}

impl Default for PriorityGate {
    fn default() -> Self {
        Self::new()
    }
}

impl PriorityGate {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(StdMutex::new(PriorityGateInner {
                held: false,
                next_seq: 0,
                waiters: Vec::new(),
            })),
        }
    }

    /// Returns `true` when the single-flight gate is currently held.
    pub fn is_busy(&self) -> bool {
        self.inner.lock().expect("priority gate mutex").held
    }

    /// Non-blocking acquire attempt for immediate deferral checks.
    pub fn try_acquire(&self) -> Option<PriorityPermit> {
        let mut inner = self.inner.lock().expect("priority gate mutex");
        if inner.held {
            return None;
        }
        inner.held = true;
        Some(PriorityPermit { gate: self.clone() })
    }

    /// Acquires the gate in strict priority order (`Discovery` > `CheckNow` > `BackgroundTrack`),
    /// FIFO within the same priority tier.
    pub async fn acquire(&self, priority: MoliPriority) -> PriorityPermit {
        let rx = {
            let mut inner = self.inner.lock().expect("priority gate mutex");
            if !inner.held && inner.waiters.is_empty() {
                inner.held = true;
                return PriorityPermit { gate: self.clone() };
            }
            let seq = inner.next_seq;
            inner.next_seq = inner.next_seq.wrapping_add(1);
            let (tx, rx) = oneshot::channel();
            inner.waiters.push(PriorityWaiter { priority, seq, tx });
            rx
        };

        let mut drop_guard = WaiterDropGuard {
            gate: self.clone(),
            rx,
            armed: true,
        };
        let res = (&mut drop_guard.rx).await;
        debug_assert!(
            res.is_ok(),
            "PriorityGate waiter sender dropped unexpectedly"
        );
        drop_guard.armed = false;
        PriorityPermit { gate: self.clone() }
    }

    fn release(&self) {
        let mut inner = self.inner.lock().expect("priority gate mutex");
        inner.wake_next();
    }
}

struct WaiterDropGuard {
    gate: PriorityGate,
    rx: oneshot::Receiver<()>,
    armed: bool,
}

impl Drop for WaiterDropGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let mut inner = self.gate.inner.lock().expect("priority gate mutex");
        self.rx.close();
        inner.waiters.retain(|w| !w.tx.is_closed());
        if self.rx.try_recv().is_ok() {
            inner.wake_next();
        }
    }
}

/// RAII permit released when dropped, waking the highest-priority waiter next.
pub struct PriorityPermit {
    gate: PriorityGate,
}

impl Drop for PriorityPermit {
    fn drop(&mut self) {
        self.gate.release();
    }
}

/// On-demand headless browser fallback backed by the lightweight `moli` binary.
///
/// Launches are serialized by a single shared priority-aware gate so a 1 GiB server never runs
/// more than one browser process at a time and listing discovery always preempts background polls.
/// The process is killed on timeout/drop and only real HTTP 200 marketplace HTML is accepted
/// (HTTP 202 challenge responses are never treated as success).
#[derive(Clone)]
pub struct BrowserFallback {
    moli_path: PathBuf,
    readiness_timeout: Duration,
    process_timeout: Duration,
    launch_gate: PriorityGate,
}

impl BrowserFallback {
    /// Builds a fallback that invokes `moli` at `moli_path`.
    pub fn new(moli_path: impl Into<PathBuf>) -> Self {
        Self {
            moli_path: moli_path.into(),
            readiness_timeout: DEFAULT_READINESS_TIMEOUT,
            process_timeout: DEFAULT_PROCESS_TIMEOUT,
            launch_gate: PriorityGate::new(),
        }
    }

    /// Reuses an externally shared [`PriorityGate`] so discovery, Check now, and tracking polls
    /// coordinate under one browser lock.
    pub fn with_priority_gate(mut self, gate: PriorityGate) -> Self {
        self.launch_gate = gate;
        self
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
    ///
    /// Checks executable permissions on Unix and `moli.exe` / `PATHEXT` extensions on Windows.
    pub fn resolve_binary(&self) -> Option<PathBuf> {
        let path_env = std::env::var_os("PATH");
        let pathext_env = std::env::var_os("PATHEXT");
        resolve_binary_with_env(
            &self.moli_path,
            path_env.as_deref(),
            pathext_env.as_deref(),
            cfg!(windows),
        )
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

    /// Returns `true` when the single-flight `moli` browser fallback gate is currently held.
    pub fn is_busy(&self) -> bool {
        self.launch_gate.is_busy()
    }

    /// Fetches `url` with Moli at `Discovery` priority (preempting Check now and background polls).
    pub async fn fetch(&self, url: &str) -> Result<BrowserPage, BrowserFallbackError> {
        self.fetch_with_priority(url, MoliPriority::Discovery).await
    }

    /// Fetches `url` with Moli, serialized behind the shared priority-aware gate.
    pub async fn fetch_with_priority(
        &self,
        url: &str,
        priority: MoliPriority,
    ) -> Result<BrowserPage, BrowserFallbackError> {
        validate_fallback_url(url)?;
        let _guard = self.launch_gate.acquire(priority).await;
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

        let program = self
            .resolve_binary()
            .unwrap_or_else(|| self.moli_path.clone());
        let mut command = Command::new(&program);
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

        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| BrowserFallbackError::Spawn("missing stdout pipe".into()))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| BrowserFallbackError::Spawn("missing stderr pipe".into()))?;

        let collect = async {
            // Cap stdout at 2x MAX_BODY_BYTES + 64 KiB (accounts for JSON escaping overhead)
            // and stderr at 64 KiB so a misbehaving child process cannot OOM a 1 GiB host.
            const MAX_STDOUT_BYTES: u64 = (crate::MAX_BODY_BYTES as u64) * 2 + 65_536;
            const MAX_STDERR_BYTES: u64 = 65_536;
            let mut stdout_buf = Vec::new();
            let mut stderr_buf = Vec::new();
            let mut stdout_limited = stdout.take(MAX_STDOUT_BYTES + 1);
            let mut stderr_limited = stderr.take(MAX_STDERR_BYTES);
            let (stdout_res, stderr_res) = tokio::join!(
                stdout_limited.read_to_end(&mut stdout_buf),
                stderr_limited.read_to_end(&mut stderr_buf),
            );
            stdout_res.map_err(|err| BrowserFallbackError::Spawn(err.to_string()))?;
            stderr_res.map_err(|err| BrowserFallbackError::Spawn(err.to_string()))?;
            if stdout_buf.len() as u64 > MAX_STDOUT_BYTES {
                let _ = child.kill().await;
                let _ = child.wait().await;
                return Err(BrowserFallbackError::BodyTooLarge(stdout_buf.len()));
            }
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

        let cookie_jar = match std::fs::read_to_string(&cookie_path) {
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

fn is_usable_binary(path: &Path, is_windows: bool) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    if is_windows {
        return true;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn parse_windows_pathext(pathext: Option<&OsStr>) -> Vec<String> {
    fn push_unique(exts: &mut Vec<String>, raw: &str) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return;
        }
        let normalized = if trimmed.starts_with('.') {
            trimmed.to_string()
        } else {
            format!(".{trimmed}")
        };
        if !exts
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(&normalized))
        {
            exts.push(normalized);
        }
    }

    let mut exts: Vec<String> = Vec::new();
    if let Some(raw) = pathext.and_then(OsStr::to_str) {
        for part in raw.split(';') {
            push_unique(&mut exts, part);
        }
    }
    if exts.is_empty() {
        for default_ext in [".COM", ".EXE", ".BAT", ".CMD"] {
            push_unique(&mut exts, default_ext);
        }
    }
    // Always ensure `.exe` is checked even if a custom PATHEXT omits it.
    push_unique(&mut exts, ".exe");
    exts
}

fn append_extension(base: &Path, ext: &str) -> PathBuf {
    let mut os = OsString::from(base.as_os_str());
    os.push(ext);
    PathBuf::from(os)
}

fn windows_binary_candidates(base: &Path, pathext: Option<&OsStr>) -> Vec<PathBuf> {
    let exts = parse_windows_pathext(pathext);
    let existing_ext = base
        .extension()
        .and_then(OsStr::to_str)
        .map(|e| format!(".{e}"));
    let mut candidates = Vec::new();
    let mut push_unique = |p: PathBuf| {
        if !candidates.contains(&p) {
            candidates.push(p);
        }
    };

    if let Some(ref ext) = existing_ext
        && exts.iter().any(|allowed| allowed.eq_ignore_ascii_case(ext))
    {
        push_unique(base.to_path_buf());
        return candidates;
    }

    // Prefer `.exe` first when looking up a bare command like `moli`, followed by PATHEXT order.
    push_unique(append_extension(base, ".exe"));
    for ext in &exts {
        push_unique(append_extension(base, &ext.to_ascii_lowercase()));
        push_unique(append_extension(base, ext));
    }
    if existing_ext.is_some() {
        push_unique(base.to_path_buf());
    }
    candidates
}

fn resolve_binary_with_env(
    moli_path: &Path,
    path_env: Option<&OsStr>,
    pathext_env: Option<&OsStr>,
    is_windows: bool,
) -> Option<PathBuf> {
    if moli_path.components().count() > 1 {
        if is_windows {
            return windows_binary_candidates(moli_path, pathext_env)
                .into_iter()
                .find(|candidate| is_usable_binary(candidate, true));
        }
        return is_usable_binary(moli_path, false).then(|| moli_path.to_path_buf());
    }
    let path_env = path_env?;
    for dir in std::env::split_paths(path_env) {
        let base = dir.join(moli_path);
        if is_windows {
            if let Some(found) = windows_binary_candidates(&base, pathext_env)
                .into_iter()
                .find(|candidate| is_usable_binary(candidate, true))
            {
                return Some(found);
            }
        } else if is_usable_binary(&base, false) {
            return Some(base);
        }
    }
    None
}

/// Returns a deferral reason when a manual Stage 2 refresh should record
/// `DetailFetchStatus::Deferred` instead of launching an outbound fetch (#29).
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
    fn validates_http_and_https_urls_only() {
        assert!(validate_fallback_url("https://mostaql.com/projects").is_ok());
        assert!(validate_fallback_url("http://127.0.0.1:8080/projects").is_ok());
        assert!(validate_fallback_url("file:///etc/passwd").is_err());
        assert!(validate_fallback_url("not a url").is_err());
    }

    #[tokio::test]
    async fn priority_gate_preempts_background_with_check_now_and_discovery() {
        let gate = PriorityGate::new();
        let initial = gate.acquire(MoliPriority::Discovery).await;

        let order = Arc::new(StdMutex::new(Vec::new()));
        let spawn_waiter = |label: &'static str, prio: MoliPriority| {
            let g = gate.clone();
            let o = Arc::clone(&order);
            tokio::spawn(async move {
                let _permit = g.acquire(prio).await;
                o.lock().unwrap().push(label);
            })
        };

        let bg1 = spawn_waiter("bg-1", MoliPriority::BackgroundTrack);
        tokio::task::yield_now().await;
        let check1 = spawn_waiter("check-1", MoliPriority::CheckNow);
        tokio::task::yield_now().await;
        let disc1 = spawn_waiter("disc-1", MoliPriority::Discovery);
        tokio::task::yield_now().await;
        let bg2 = spawn_waiter("bg-2", MoliPriority::BackgroundTrack);
        tokio::task::yield_now().await;
        let disc2 = spawn_waiter("disc-2", MoliPriority::Discovery);
        tokio::task::yield_now().await;

        drop(initial);
        let _ = tokio::join!(bg1, check1, disc1, bg2, disc2);

        let recorded = order.lock().unwrap().clone();
        assert_eq!(
            recorded,
            vec!["disc-1", "disc-2", "check-1", "bg-1", "bg-2"]
        );
    }

    #[tokio::test]
    async fn priority_gate_post_wake_pre_poll_cancellation_hands_permit_to_next_waiter() {
        use std::future::Future;
        use std::task::{Context, Poll, Waker};

        let gate = PriorityGate::new();
        let permit_a = gate.acquire(MoliPriority::Discovery).await;

        let mut fut_b = Box::pin(gate.acquire(MoliPriority::CheckNow));
        let mut fut_c = std::pin::pin!(gate.acquire(MoliPriority::BackgroundTrack));
        let mut cx = Context::from_waker(Waker::noop());

        assert!(matches!(fut_b.as_mut().poll(&mut cx), Poll::Pending));
        assert!(matches!(fut_c.as_mut().poll(&mut cx), Poll::Pending));
        assert_eq!(gate.inner.lock().unwrap().waiters.len(), 2);

        // Task A releases -> wake_next pops B and sends () over B's oneshot.
        drop(permit_a);
        assert!(gate.is_busy());
        assert_eq!(gate.inner.lock().unwrap().waiters.len(), 1);

        // Task B is cancelled before polling rx.await.
        drop(fut_b);

        // Task C must receive the permit immediately without blocking.
        let permit_c = match fut_c.as_mut().poll(&mut cx) {
            Poll::Ready(permit) => permit,
            Poll::Pending => panic!("PriorityGate deadlocked after post-wake pre-poll drop"),
        };
        assert!(gate.is_busy());
        assert_eq!(gate.inner.lock().unwrap().waiters.len(), 0);

        drop(permit_c);
        assert!(!gate.is_busy());
        assert!(gate.try_acquire().is_some());
    }

    #[tokio::test]
    async fn priority_gate_post_wake_pre_poll_cancellation_resets_held_when_no_waiters_remain() {
        use std::future::Future;
        use std::task::{Context, Poll, Waker};

        let gate = PriorityGate::new();
        let permit_a = gate.acquire(MoliPriority::Discovery).await;

        let mut fut_b = Box::pin(gate.acquire(MoliPriority::Discovery));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(matches!(fut_b.as_mut().poll(&mut cx), Poll::Pending));

        // Task A releases -> wakes B and sets held = true.
        drop(permit_a);
        assert!(gate.is_busy());

        // Task B is dropped before polling rx.await with no remaining waiters.
        drop(fut_b);

        assert!(!gate.is_busy());
        assert!(gate.try_acquire().is_some());
    }

    #[tokio::test]
    async fn priority_gate_pre_wake_cancellation_removes_waiter_immediately() {
        use std::future::Future;
        use std::task::{Context, Poll, Waker};

        let gate = PriorityGate::new();
        let permit_a = gate.acquire(MoliPriority::Discovery).await;

        let mut fut_b = Box::pin(gate.acquire(MoliPriority::Discovery));
        let mut fut_c = std::pin::pin!(gate.acquire(MoliPriority::BackgroundTrack));
        let mut cx = Context::from_waker(Waker::noop());

        assert!(matches!(fut_b.as_mut().poll(&mut cx), Poll::Pending));
        assert!(matches!(fut_c.as_mut().poll(&mut cx), Poll::Pending));
        assert_eq!(gate.inner.lock().unwrap().waiters.len(), 2);

        // Task B cancels before Task A releases -> must be pruned from waiters immediately.
        drop(fut_b);
        assert_eq!(gate.inner.lock().unwrap().waiters.len(), 1);
        assert!(gate.is_busy());
        assert!(matches!(fut_c.as_mut().poll(&mut cx), Poll::Pending));

        // Task A releases -> Task C acquires immediately.
        drop(permit_a);
        let permit_c = match fut_c.as_mut().poll(&mut cx) {
            Poll::Ready(permit) => permit,
            Poll::Pending => panic!("Task C was not woken after Task A released"),
        };
        assert!(gate.is_busy());
        assert_eq!(gate.inner.lock().unwrap().waiters.len(), 0);

        drop(permit_c);
        assert!(!gate.is_busy());
    }

    #[tokio::test]
    async fn priority_gate_chained_post_wake_cancellations_hand_off_to_next_live_waiter() {
        use std::future::Future;
        use std::task::{Context, Poll, Waker};

        let gate = PriorityGate::new();
        let permit_a = gate.acquire(MoliPriority::Discovery).await;

        let mut fut_b = Box::pin(gate.acquire(MoliPriority::Discovery));
        let mut fut_c = Box::pin(gate.acquire(MoliPriority::CheckNow));
        let mut fut_d = std::pin::pin!(gate.acquire(MoliPriority::BackgroundTrack));
        let mut cx = Context::from_waker(Waker::noop());

        assert!(matches!(fut_b.as_mut().poll(&mut cx), Poll::Pending));
        assert!(matches!(fut_c.as_mut().poll(&mut cx), Poll::Pending));
        assert!(matches!(fut_d.as_mut().poll(&mut cx), Poll::Pending));

        // Release A -> wakes B; drop B -> wakes C; drop C -> wakes D.
        drop(permit_a);
        drop(fut_b);
        drop(fut_c);

        let permit_d = match fut_d.as_mut().poll(&mut cx) {
            Poll::Ready(permit) => permit,
            Poll::Pending => panic!("Task D did not receive permit after chained cancellations"),
        };
        drop(permit_d);
        assert!(!gate.is_busy());
        assert_eq!(gate.inner.lock().unwrap().waiters.len(), 0);
    }

    #[tokio::test]
    async fn priority_gate_post_wake_cancellation_preserves_priority_and_fifo_order() {
        use std::future::Future;
        use std::task::{Context, Poll, Waker};

        let gate = PriorityGate::new();
        let permit_a = gate.acquire(MoliPriority::Discovery).await;

        let mut fut_check = std::pin::pin!(gate.acquire(MoliPriority::CheckNow));
        let mut fut_disc_1 = Box::pin(gate.acquire(MoliPriority::Discovery));
        let mut fut_disc_2 = std::pin::pin!(gate.acquire(MoliPriority::Discovery));
        let mut cx = Context::from_waker(Waker::noop());

        assert!(matches!(fut_check.as_mut().poll(&mut cx), Poll::Pending));
        assert!(matches!(fut_disc_1.as_mut().poll(&mut cx), Poll::Pending));
        assert!(matches!(fut_disc_2.as_mut().poll(&mut cx), Poll::Pending));

        // Release A -> wakes Discovery #1 (highest priority, FIFO).
        drop(permit_a);
        // Cancel Discovery #1 before polling -> must hand off to Discovery #2, NOT CheckNow.
        drop(fut_disc_1);

        assert!(matches!(fut_check.as_mut().poll(&mut cx), Poll::Pending));
        let permit_disc_2 = match fut_disc_2.as_mut().poll(&mut cx) {
            Poll::Ready(permit) => permit,
            Poll::Pending => panic!("Discovery #2 should preempt CheckNow after Discovery #1 drop"),
        };
        drop(permit_disc_2);

        let permit_check = match fut_check.as_mut().poll(&mut cx) {
            Poll::Ready(permit) => permit,
            Poll::Pending => panic!("CheckNow should acquire after Discovery #2 releases"),
        };
        drop(permit_check);
        assert!(!gate.is_busy());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn priority_gate_concurrent_cancellation_stress_preserves_exclusivity_and_liveness() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let gate = PriorityGate::new();
        let active = Arc::new(AtomicUsize::new(0));
        let completed = Arc::new(AtomicUsize::new(0));

        let mut handles = Vec::new();
        for i in 0..200 {
            let g = gate.clone();
            let active = Arc::clone(&active);
            let completed = Arc::clone(&completed);
            let prio = match i % 3 {
                0 => MoliPriority::Discovery,
                1 => MoliPriority::CheckNow,
                _ => MoliPriority::BackgroundTrack,
            };
            if i % 2 == 0 {
                // Cancellable waiter racing against an immediate or tiny timeout.
                handles.push(tokio::spawn(async move {
                    let delay = Duration::from_micros((i % 7) as u64 * 20);
                    if let Ok(_permit) = tokio::time::timeout(delay, g.acquire(prio)).await {
                        let prev = active.fetch_add(1, Ordering::SeqCst);
                        assert_eq!(prev, 0, "PriorityGate violated mutual exclusion");
                        tokio::task::yield_now().await;
                        active.fetch_sub(1, Ordering::SeqCst);
                    }
                }));
            } else {
                // Live waiter that must always acquire the permit without deadlocking.
                handles.push(tokio::spawn(async move {
                    let _permit = tokio::time::timeout(Duration::from_secs(5), g.acquire(prio))
                        .await
                        .expect("live PriorityGate waiter timed out (deadlock)");
                    let prev = active.fetch_add(1, Ordering::SeqCst);
                    assert_eq!(prev, 0, "PriorityGate violated mutual exclusion");
                    tokio::task::yield_now().await;
                    active.fetch_sub(1, Ordering::SeqCst);
                    completed.fetch_add(1, Ordering::SeqCst);
                }));
            }
        }

        for h in handles {
            h.await.expect("stress task panicked");
        }
        assert_eq!(completed.load(Ordering::SeqCst), 100);
        assert_eq!(active.load(Ordering::SeqCst), 0);
        assert!(!gate.is_busy());
        assert_eq!(gate.inner.lock().unwrap().waiters.len(), 0);
    }

    #[test]
    fn resolve_binary_handles_windows_exe_and_pathext() {
        let dir = tempfile::tempdir().unwrap();
        let dir_first = dir.path().join("first");
        let dir_second = dir.path().join("second");
        std::fs::create_dir_all(&dir_first).unwrap();
        std::fs::create_dir_all(&dir_second).unwrap();

        // Bare non-extension `moli` in first dir is skipped on Windows when `moli.exe` exists in second.
        std::fs::write(dir_first.join("moli"), b"not-exe").unwrap();
        let moli_exe = dir_second.join("moli.exe");
        std::fs::write(&moli_exe, b"MZ").unwrap();

        let path_env = std::env::join_paths([&dir_first, &dir_second]).unwrap();
        let found = resolve_binary_with_env(
            Path::new("moli"),
            Some(path_env.as_os_str()),
            Some(OsStr::new(".COM;.EXE;.BAT;.CMD")),
            true,
        );
        assert_eq!(found, Some(moli_exe.clone()));

        // Explicit path without `.exe` resolves to `<path>.exe` on Windows.
        let explicit = dir_second.join("moli");
        let found_explicit = resolve_binary_with_env(&explicit, None, None, true);
        assert_eq!(found_explicit, Some(moli_exe));

        // Custom PATHEXT resolves `.cmd` when `.exe` is absent.
        let cmd_dir = dir.path().join("cmd_only");
        std::fs::create_dir_all(&cmd_dir).unwrap();
        let moli_cmd = cmd_dir.join("moli.cmd");
        std::fs::write(&moli_cmd, b"@echo off\r\n").unwrap();
        let cmd_path_env = std::env::join_paths([&cmd_dir]).unwrap();
        let found_cmd = resolve_binary_with_env(
            Path::new("moli"),
            Some(cmd_path_env.as_os_str()),
            Some(OsStr::new(".CMD;.BAT")),
            true,
        );
        assert_eq!(found_cmd, Some(moli_cmd));
    }

    #[cfg(unix)]
    #[test]
    fn resolve_binary_requires_executable_permission_on_unix() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let dir_non_exec = dir.path().join("non_exec");
        let dir_exec = dir.path().join("exec");
        std::fs::create_dir_all(&dir_non_exec).unwrap();
        std::fs::create_dir_all(&dir_exec).unwrap();

        let non_exec = dir_non_exec.join("moli");
        std::fs::write(&non_exec, b"#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&non_exec, std::fs::Permissions::from_mode(0o644)).unwrap();

        let exec = dir_exec.join("moli");
        std::fs::write(&exec, b"#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&exec, std::fs::Permissions::from_mode(0o755)).unwrap();

        assert_eq!(resolve_binary_with_env(&non_exec, None, None, false), None);
        assert_eq!(
            resolve_binary_with_env(&exec, None, None, false),
            Some(exec.clone())
        );

        let path_env = std::env::join_paths([&dir_non_exec, &dir_exec]).unwrap();
        assert_eq!(
            resolve_binary_with_env(Path::new("moli"), Some(path_env.as_os_str()), None, false),
            Some(exec)
        );
    }
}

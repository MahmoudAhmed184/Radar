use radar_core::{
    AiGenerateStatus, AutofillStatus, BridgeTarget, PrefillFormLimits, PrefillRequest,
    SubmitBlockReason,
};
use rune::{ClipboardOffer, FileDialogOptions, FileDialogs};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::process::{Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::task::{Context, Poll, Wake, Waker};
use sysinfo::{ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System};

/// Seam 4a: Shared system clipboard port (used by `#12`, `#14`).
pub trait ClipboardPort: Send + Sync {
    fn copy_text(&self, text: &str) -> Result<(), String>;
    fn read_text(&self) -> Result<String, String>;
}

/// Cross-platform system clipboard backed by Rune's native clipboard bridge
/// (Wayland data-control / X11 on Linux, `NSPasteboard` on macOS, Win32 clipboard on Windows).
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClipboard;

impl ClipboardPort for SystemClipboard {
    fn copy_text(&self, text: &str) -> Result<(), String> {
        if rune::is_headless() {
            return Ok(());
        }
        let offer = ClipboardOffer::new().text(text);
        rune::clipboard::clipboard_write_formats(offer)
            .map_err(|err| format!("Failed to write system clipboard: {err:?}"))
    }

    fn read_text(&self) -> Result<String, String> {
        if rune::is_headless() {
            return Ok(String::new());
        }
        let bytes = rune::clipboard::clipboard_read_format("text/plain;charset=utf-8")
            .or_else(|| rune::clipboard::clipboard_read_format("text/plain"))
            .ok_or_else(|| "Unable to read clipboard".to_string())?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }
}

/// Deterministic in-memory clipboard for headless UI and bridge fallback tests.
#[derive(Debug, Default, Clone)]
pub struct MemoryClipboard {
    content: Arc<Mutex<String>>,
}

impl MemoryClipboard {
    pub fn new(initial: impl Into<String>) -> Self {
        Self {
            content: Arc::new(Mutex::new(initial.into())),
        }
    }

    pub fn snapshot(&self) -> String {
        self.content.lock().expect("memory clipboard mutex").clone()
    }
}

impl ClipboardPort for MemoryClipboard {
    fn copy_text(&self, text: &str) -> Result<(), String> {
        *self.content.lock().expect("memory clipboard mutex") = text.to_string();
        Ok(())
    }

    fn read_text(&self) -> Result<String, String> {
        Ok(self.snapshot())
    }
}

/// Seam 4b: Shared safe URL launcher (only `http://` and `https://`).
pub trait UrlLauncher: Send + Sync {
    fn open_url(&self, url: &str) -> Result<(), String>;

    /// Launches a validated URL, forwarding an optional Wayland `XDG_ACTIVATION_TOKEN` on Linux.
    fn open_url_with_token(&self, url: &str, activation_token: Option<&str>) -> Result<(), String> {
        let _ = activation_token;
        self.open_url(url)
    }
}

pub fn validate_external_url(raw: &str) -> Result<String, String> {
    let parsed = url::Url::parse(raw.trim()).map_err(|e| format!("Invalid URL: {e}"))?;
    match parsed.scheme() {
        "http" | "https" => Ok(parsed.to_string()),
        other => Err(format!("Blocked unsupported URL scheme: {other}")),
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct SystemUrlLauncher;

#[cfg(target_os = "linux")]
const LINUX_BROWSER_CANDIDATES: &[&str] = &[
    "helium-browser",
    "google-chrome",
    "chromium",
    "chromium-browser",
    "brave-browser",
    "firefox",
    "microsoft-edge",
];

/// OS-appropriate browser presets shown in **Settings → General** (#95).
/// Empty string `""` means auto-detect via the OS probe list.
pub const fn browser_presets() -> &'static [(&'static str, &'static str)] {
    #[cfg(target_os = "linux")]
    {
        &[
            ("", "Auto-detect"),
            ("helium-browser", "Helium"),
            ("google-chrome", "Google Chrome"),
            ("chromium", "Chromium"),
            ("brave-browser", "Brave"),
            ("firefox", "Firefox"),
            ("microsoft-edge", "Microsoft Edge"),
        ]
    }
    #[cfg(target_os = "macos")]
    {
        &[
            ("", "Auto-detect"),
            ("Helium.app", "Helium"),
            ("Google Chrome.app", "Google Chrome"),
            ("Chromium.app", "Chromium"),
            ("Brave Browser.app", "Brave Browser"),
            ("Firefox.app", "Firefox"),
            ("Microsoft Edge.app", "Microsoft Edge"),
        ]
    }
    #[cfg(target_os = "windows")]
    {
        &[
            ("", "Auto-detect"),
            ("helium.exe", "Helium"),
            ("chrome.exe", "Google Chrome"),
            ("chromium.exe", "Chromium"),
            ("brave.exe", "Brave"),
            ("firefox.exe", "Firefox"),
            ("msedge.exe", "Microsoft Edge"),
        ]
    }
}

/// Normalizes a user-configured preferred browser string (`""` / `"auto"` -> `None`).
pub fn normalize_preferred_browser(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
        None
    } else {
        Some(trimmed)
    }
}

/// Builds the command used to launch an explicit preferred browser executable or macOS `.app` bundle.
pub fn build_preferred_browser_command(preferred: &str, validated_url: Option<&str>) -> Command {
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let trimmed = preferred.trim_end_matches('/');
        if trimmed.ends_with(".app") {
            let mut c = Command::new("/usr/bin/open");
            c.arg("-a").arg(trimmed);
            c
        } else {
            Command::new(preferred)
        }
    };
    #[cfg(not(target_os = "macos"))]
    let mut cmd = Command::new(preferred);

    if let Some(url) = validated_url {
        cmd.arg(url);
    }
    cmd
}

#[cfg_attr(not(any(test, target_os = "macos")), allow(dead_code))]
const MACOS_BROWSER_APPS: &[&str] = &[
    "Helium.app",
    "Google Chrome.app",
    "Chromium.app",
    "Brave Browser.app",
    "Firefox.app",
    "Microsoft Edge.app",
];

#[cfg_attr(not(any(test, target_os = "windows")), allow(dead_code))]
const WINDOWS_BROWSER_EXES: &[&str] = &[
    "helium.exe",
    "chrome.exe",
    "chromium.exe",
    "brave.exe",
    "firefox.exe",
    "msedge.exe",
];

/// Returns whether a running OS process name corresponds to a companion-capable desktop browser,
/// excluding background updaters, crash handlers, WebViews, and WebDriver binaries.
pub(crate) fn is_companion_browser_process_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
    if stem.is_empty()
        || stem.contains("crashpad")
        || stem.contains("updater")
        || stem.contains("update")
        || stem.contains("webview")
        || stem.contains("driver")
        || stem.contains("elevation")
        || stem.contains("installer")
        || stem.contains("handler")
    {
        return false;
    }
    stem.contains("helium")
        || stem.contains("chrome")
        || stem.contains("chromium")
        || stem.contains("brave")
        || stem.contains("firefox")
        || stem == "msedge"
        || stem.contains("microsoft-edge")
        || stem.contains("microsoft edge")
}

/// Checks live OS processes via `sysinfo` to see if a non-zombie companion-capable browser is running.
pub fn is_browser_running() -> bool {
    let Ok(mut system) = System::new() else {
        return false;
    };
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing().without_tasks(),
    );
    system.processes().values().any(|proc| {
        if matches!(proc.status(), ProcessStatus::Zombie | ProcessStatus::Dead) {
            return false;
        }
        proc.name()
            .to_str()
            .is_some_and(is_companion_browser_process_name)
    })
}

#[cfg_attr(not(any(test, target_os = "macos")), allow(dead_code))]
fn macos_browser_app_candidates(home: Option<&Path>) -> Vec<PathBuf> {
    let mut out = Vec::with_capacity(MACOS_BROWSER_APPS.len() * 2);
    for app in MACOS_BROWSER_APPS {
        out.push(PathBuf::from("/Applications").join(app));
    }
    if let Some(home_dir) = home {
        let user_apps = home_dir.join("Applications");
        for app in MACOS_BROWSER_APPS {
            out.push(user_apps.join(app));
        }
    }
    out
}

#[cfg_attr(not(any(test, target_os = "windows")), allow(dead_code))]
fn windows_browser_path_candidates(
    local_app_data: Option<&Path>,
    program_files: Option<&Path>,
    program_files_x86: Option<&Path>,
) -> Vec<PathBuf> {
    let rel_paths: &[(&[&str], bool)] = &[
        (&["Helium", "Application", "helium.exe"], true),
        (&["Google", "Chrome", "Application", "chrome.exe"], true),
        (&["Chromium", "Application", "chrome.exe"], true),
        (
            &["BraveSoftware", "Brave-Browser", "Application", "brave.exe"],
            true,
        ),
        (&["Mozilla Firefox", "firefox.exe"], true),
        (&["Microsoft", "Edge", "Application", "msedge.exe"], false),
    ];
    let mut out = Vec::new();
    let roots: [Option<&Path>; 3] = [program_files, program_files_x86, local_app_data];
    for &(segments, check_local_first) in rel_paths {
        let ordered_roots: [Option<&Path>; 3] = if check_local_first {
            [local_app_data, program_files, program_files_x86]
        } else {
            roots
        };
        for root in ordered_roots.into_iter().flatten() {
            let mut path = root.to_path_buf();
            for seg in segments {
                path.push(seg);
            }
            if !out.contains(&path) {
                out.push(path);
            }
        }
    }
    out
}

#[cfg(target_os = "windows")]
fn windows_registry_browser_candidates() -> Vec<PathBuf> {
    use winreg::RegKey;
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ};

    let mut out = Vec::new();
    for exe in WINDOWS_BROWSER_EXES {
        let subkey = format!(r"Software\Microsoft\Windows\CurrentVersion\App Paths\{exe}");
        for hive in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
            if let Ok(key) = RegKey::predef(hive).open_subkey_with_flags(&subkey, KEY_READ)
                && let Ok(raw) = key.get_value::<String, _>("")
            {
                let trimmed = raw.trim().trim_matches('"');
                if !trimmed.is_empty() {
                    let path = PathBuf::from(trimmed);
                    if !out.contains(&path) {
                        out.push(path);
                    }
                }
            }
        }
    }
    out
}

fn spawn_detached_browser(mut cmd: Command) -> bool {
    if let Ok(mut child) = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        // Reap the child on a lightweight thread so closed browsers never linger as zombies.
        let _ = std::thread::Builder::new()
            .name("browser-reaper".into())
            .spawn(move || {
                let _ = child.wait();
            });
        return true;
    }
    false
}

/// Launches the user's companion-capable browser using the default OS probe order.
pub fn launch_browser_window(initial_url: Option<&str>) -> Result<(), String> {
    launch_browser_window_with_preference(initial_url, None)
}

/// Launches the user's preferred browser (when set and non-empty), overriding the hardcoded
/// OS probe order (`helium-browser`, Chrome, Chromium, Brave, Firefox, Edge) (#95).
/// When cold-starting a closed browser, pass `Some(target.fresh_chat_url())` so it opens
/// straight to the AI tab with no leftover blank New Tab and loads in parallel with the
/// WebSocket handshake.
pub fn launch_browser_window_with_preference(
    initial_url: Option<&str>,
    preferred_browser: Option<&str>,
) -> Result<(), String> {
    if rune::is_headless() {
        return Ok(());
    }
    let validated_url = initial_url.map(validate_external_url).transpose()?;

    if let Some(pref) = preferred_browser.and_then(normalize_preferred_browser) {
        let cmd = build_preferred_browser_command(pref, validated_url.as_deref());
        if spawn_detached_browser(cmd) {
            return Ok(());
        }
        return Err(format!("Failed to launch preferred browser '{pref}'"));
    }

    #[cfg(target_os = "linux")]
    {
        for bin in LINUX_BROWSER_CANDIDATES {
            let mut cmd = Command::new(bin);
            if let Some(ref url) = validated_url {
                cmd.arg(url);
            }
            if spawn_detached_browser(cmd) {
                return Ok(());
            }
        }
    }

    #[cfg(target_os = "macos")]
    {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        for app_path in macos_browser_app_candidates(home.as_deref()) {
            if !app_path.exists() {
                continue;
            }
            let mut cmd = Command::new("/usr/bin/open");
            cmd.arg("-a").arg(&app_path);
            if let Some(ref url) = validated_url {
                cmd.arg(url);
            }
            if spawn_detached_browser(cmd) {
                return Ok(());
            }
        }
    }

    #[cfg(target_os = "windows")]
    {
        let mut candidates = windows_registry_browser_candidates();
        let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
        let pf = std::env::var_os("ProgramFiles").map(PathBuf::from);
        let pf86 = std::env::var_os("ProgramFiles(x86)").map(PathBuf::from);
        for p in windows_browser_path_candidates(local.as_deref(), pf.as_deref(), pf86.as_deref()) {
            if !candidates.contains(&p) {
                candidates.push(p);
            }
        }
        for path in candidates {
            if !path.is_file() {
                continue;
            }
            let mut cmd = Command::new(&path);
            if let Some(ref url) = validated_url {
                cmd.arg(url);
            }
            if spawn_detached_browser(cmd) {
                return Ok(());
            }
        }
        for exe in WINDOWS_BROWSER_EXES {
            let mut cmd = Command::new(exe);
            if let Some(ref url) = validated_url {
                cmd.arg(url);
            }
            if spawn_detached_browser(cmd) {
                return Ok(());
            }
        }
    }

    Err("No supported browser found to launch Radar Companion".to_string())
}

fn spawn_system_open_url(url: &str, activation_token: Option<&str>) -> Result<(), String> {
    let valid = validate_external_url(url)?;
    if rune::is_headless() {
        return Ok(());
    }

    #[cfg(target_os = "linux")]
    {
        let mut cmd = Command::new("xdg-open");
        cmd.arg(&valid)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let token = activation_token
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| {
                std::env::var("XDG_ACTIVATION_TOKEN")
                    .ok()
                    .filter(|t| !t.is_empty())
            });
        if let Some(tok) = token {
            cmd.env("XDG_ACTIVATION_TOKEN", tok);
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Failed to open browser: {e}"))?;
        let _ = std::thread::Builder::new()
            .name("url-reaper".into())
            .spawn(move || {
                let _ = child.wait();
            });
        Ok(())
    }

    #[cfg(not(target_os = "linux"))]
    {
        let _ = activation_token;
        open::that_detached(&valid).map_err(|e| format!("Failed to open browser: {e}"))
    }
}

impl UrlLauncher for SystemUrlLauncher {
    fn open_url(&self, url: &str) -> Result<(), String> {
        spawn_system_open_url(url, None)
    }

    fn open_url_with_token(&self, url: &str, activation_token: Option<&str>) -> Result<(), String> {
        spawn_system_open_url(url, activation_token)
    }
}

type RecordedUrlCall = (String, Option<String>);

/// Recording URL launcher for unit/e2e tests.
#[derive(Debug, Default, Clone)]
pub struct RecordingUrlLauncher {
    calls: Arc<Mutex<Vec<RecordedUrlCall>>>,
}

impl RecordingUrlLauncher {
    pub fn opened(&self) -> Vec<String> {
        self.calls
            .lock()
            .expect("url launcher mutex")
            .iter()
            .map(|(url, _)| url.clone())
            .collect()
    }

    pub fn opened_with_tokens(&self) -> Vec<RecordedUrlCall> {
        self.calls.lock().expect("url launcher mutex").clone()
    }
}

impl UrlLauncher for RecordingUrlLauncher {
    fn open_url(&self, url: &str) -> Result<(), String> {
        self.open_url_with_token(url, None)
    }

    fn open_url_with_token(&self, url: &str, activation_token: Option<&str>) -> Result<(), String> {
        let valid = validate_external_url(url)?;
        let token = activation_token
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(ToOwned::to_owned);
        self.calls
            .lock()
            .expect("url launcher mutex")
            .push((valid, token));
        Ok(())
    }
}

/// Outcome returned when dispatching an `ai_generate` command through the bridge seam.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BridgeDispatchResult {
    Injected {
        request_id: String,
        tab_url: Option<String>,
    },
    Clicked {
        request_id: String,
        tab_url: Option<String>,
    },
    Completed {
        request_id: String,
        output: String,
        tab_url: Option<String>,
    },
    Offline,
    Expired,
    SelectorFailed {
        reason: String,
        tab_url: Option<String>,
    },
    PermissionRequired {
        provider: BridgeTarget,
    },
    Failed {
        status: AiGenerateStatus,
        reason: String,
        tab_url: Option<String>,
    },
}

/// Outcome returned when dispatching a `#19` Prefill `autofill_proposal` request.
#[derive(Debug, Clone, PartialEq)]
pub enum AutofillDispatchOutcome {
    /// Extension confirmed the proposal form was prefilled (`prefilled`).
    Prefilled {
        request_id: String,
        tab_url: Option<String>,
        form_limits: Option<PrefillFormLimits>,
    },
    /// Extension filled only a subset of fields (`prefilled` with user notice).
    Partial {
        request_id: String,
        summary: String,
        tab_url: Option<String>,
        form_limits: Option<PrefillFormLimits>,
    },
    /// Extension verified all DOM guardrails and clicked the verified Submit button (`#166`).
    Submitted {
        request_id: String,
        tab_url: Option<String>,
        form_limits: Option<PrefillFormLimits>,
    },
    /// Extension left the form prefilled (when safe) and refused to click Submit (`#166`).
    SubmitBlocked {
        request_id: String,
        reason: SubmitBlockReason,
        message: String,
        tab_url: Option<String>,
        form_limits: Option<PrefillFormLimits>,
    },
    /// Extension (or read-only `auth_fetch` pre-check) detected an existing submitted bid (`#88`).
    AlreadyBid {
        request_id: String,
        reason: String,
        tab_url: Option<String>,
    },
    /// Companion extension is not installed or not connected (`failed` with Copy & Open fallback).
    Disconnected { request_id: String, reason: String },
    /// Request exceeded the 5-minute TTL before completion (`expired`).
    Expired { request_id: String, reason: String },
    /// Extension explicitly rejected or could not prefill the form (`failed`).
    Rejected {
        request_id: String,
        status: AutofillStatus,
        reason: String,
        tab_url: Option<String>,
        form_limits: Option<PrefillFormLimits>,
    },
}

impl AutofillDispatchOutcome {
    /// Returns live DOM form limits reported by the companion extension, if present (`#88`).
    pub fn form_limits(&self) -> Option<PrefillFormLimits> {
        match self {
            AutofillDispatchOutcome::Prefilled { form_limits, .. }
            | AutofillDispatchOutcome::Partial { form_limits, .. }
            | AutofillDispatchOutcome::Submitted { form_limits, .. }
            | AutofillDispatchOutcome::SubmitBlocked { form_limits, .. }
            | AutofillDispatchOutcome::Rejected { form_limits, .. } => *form_limits,
            AutofillDispatchOutcome::AlreadyBid { .. }
            | AutofillDispatchOutcome::Disconnected { .. }
            | AutofillDispatchOutcome::Expired { .. } => None,
        }
    }
}

/// Seam 4d: Companion extension prefill/auto-submit transport boundary (`#19`, `#166`).
/// Implementations must never click Submit unless `submit` is explicitly `true`.
pub trait PrefillTransportPort: Send + Sync {
    fn is_connected(&self) -> bool;
    fn dispatch_autofill(&self, req: &PrefillRequest, submit: bool) -> AutofillDispatchOutcome;
    /// Same as [`Self::dispatch_autofill`], but never cold-launches a browser window when offline (`#167`).
    fn dispatch_autofill_no_launch(
        &self,
        req: &PrefillRequest,
        submit: bool,
    ) -> AutofillDispatchOutcome {
        self.dispatch_autofill(req, submit)
    }
}

/// Shared classifier mapping an [`AutofillDispatchOutcome`] into the audit row tuple
/// `(action_taken, gate_failure_reasons, error_code)` (`#166`, `#167`).
pub fn classify_autofill_audit_outcome(
    outcome: &AutofillDispatchOutcome,
    submit_sent: bool,
    fallback_reasons: &[String],
    fallback_error_code: Option<&str>,
    prefill_only_action: &'static str,
) -> (&'static str, Vec<String>, Option<String>) {
    match outcome {
        AutofillDispatchOutcome::Submitted { .. } => {
            (radar_core::AUTO_SUBMIT_ACTION_SUBMITTED, Vec::new(), None)
        }
        AutofillDispatchOutcome::SubmitBlocked {
            reason, message, ..
        } => (
            radar_core::AUTO_SUBMIT_ACTION_BLOCKED_PREFILLED,
            vec![message.clone()],
            Some(reason.as_str().to_string()),
        ),
        AutofillDispatchOutcome::Prefilled { .. } | AutofillDispatchOutcome::Partial { .. }
            if !submit_sent =>
        {
            (
                prefill_only_action,
                fallback_reasons.to_vec(),
                fallback_error_code.map(ToOwned::to_owned),
            )
        }
        AutofillDispatchOutcome::Disconnected { .. } | AutofillDispatchOutcome::Expired { .. }
            if submit_sent =>
        {
            (
                radar_core::AUTO_SUBMIT_ACTION_AMBIGUOUS,
                vec!["Auto-submit outcome unknown after disconnect or timeout.".to_string()],
                Some("submit_ambiguous".to_string()),
            )
        }
        AutofillDispatchOutcome::AlreadyBid { reason, .. } => (
            radar_core::AUTO_SUBMIT_ACTION_BLOCKED_ABORTED,
            vec![reason.clone()],
            Some("already_bid".to_string()),
        ),
        AutofillDispatchOutcome::Rejected { status, reason, .. } => (
            if submit_sent {
                radar_core::AUTO_SUBMIT_ACTION_FAILED
            } else {
                radar_core::AUTO_SUBMIT_ACTION_BLOCKED_ABORTED
            },
            vec![reason.clone()],
            Some(format!("{status:?}").to_ascii_lowercase()),
        ),
        _ => (
            prefill_only_action,
            fallback_reasons.to_vec(),
            fallback_error_code.map(ToOwned::to_owned),
        ),
    }
}

/// Seam 4c: Web bridge dispatch port wrapping `#14`'s loopback WebSocket bridge.
pub trait BridgeDispatchPort: Send + Sync {
    fn is_connected(&self) -> bool;
    fn dispatch_ai_generate(
        &self,
        request_id: &str,
        target: BridgeTarget,
        prompt: &str,
        auto_click: bool,
    ) -> BridgeDispatchResult;
    /// Same as [`Self::dispatch_ai_generate`], but never cold-launches a browser tab when offline (`#167`).
    fn dispatch_ai_generate_no_launch(
        &self,
        request_id: &str,
        target: BridgeTarget,
        prompt: &str,
        auto_click: bool,
    ) -> BridgeDispatchResult {
        self.dispatch_ai_generate(request_id, target, prompt, auto_click)
    }
}

/// User-facing summary produced after running `dispatch_bridge_with_fallback`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeFallbackOutcome {
    pub result: BridgeDispatchResult,
    pub copied_to_clipboard: bool,
    pub opened_browser_tab: bool,
    pub message: String,
}

/// Coordinates `#12` web bridge dispatch with the two explicit fallback rules:
/// - Offline or TTL expired: copy prompt to clipboard and open fresh-chat URL in default browser.
/// - Connected but DOM selector failed (or permission missing / extraction failed): copy prompt
///   to clipboard **without** opening a duplicate tab!
pub fn dispatch_bridge_with_fallback(
    bridge: &dyn BridgeDispatchPort,
    clipboard: &dyn ClipboardPort,
    launcher: &dyn UrlLauncher,
    request_id: &str,
    target: BridgeTarget,
    prompt: &str,
    auto_click: bool,
) -> BridgeFallbackOutcome {
    let result = bridge.dispatch_ai_generate(request_id, target, prompt, auto_click);
    apply_bridge_fallback(result, clipboard, launcher, target, prompt)
}

/// Applies the explicit fallback rules to an already-resolved `BridgeDispatchResult`:
/// - Offline or TTL expired: copy prompt to clipboard and open fresh-chat URL.
/// - Connected but selector/permission/extraction failed: copy prompt to clipboard without
///   opening a duplicate tab.
pub fn apply_bridge_fallback(
    result: BridgeDispatchResult,
    clipboard: &dyn ClipboardPort,
    launcher: &dyn UrlLauncher,
    target: BridgeTarget,
    prompt: &str,
) -> BridgeFallbackOutcome {
    let url = target.fresh_chat_url();
    match &result {
        BridgeDispatchResult::Injected { .. } => BridgeFallbackOutcome {
            message: format!(
                "Prompt inserted in {} (stopped before sending)",
                target.display_name()
            ),
            copied_to_clipboard: false,
            opened_browser_tab: false,
            result,
        },
        BridgeDispatchResult::Clicked { .. } => BridgeFallbackOutcome {
            message: format!("Generating proposal in {}", target.display_name()),
            copied_to_clipboard: false,
            opened_browser_tab: false,
            result,
        },
        BridgeDispatchResult::Completed { .. } => BridgeFallbackOutcome {
            message: format!("Draft received from {}", target.display_name()),
            copied_to_clipboard: false,
            opened_browser_tab: false,
            result,
        },
        BridgeDispatchResult::Offline | BridgeDispatchResult::Expired => {
            let copied = clipboard.copy_text(prompt).is_ok();
            let opened = launcher.open_url(url).is_ok();
            let reason = if matches!(result, BridgeDispatchResult::Offline) {
                "Extension offline"
            } else {
                "Bridge job expired"
            };
            BridgeFallbackOutcome {
                message: format!(
                    "{reason}. Prompt copied to clipboard and opened {}",
                    target.display_name()
                ),
                copied_to_clipboard: copied,
                opened_browser_tab: opened,
                result,
            }
        }
        BridgeDispatchResult::SelectorFailed { reason, .. } => {
            let copied = clipboard.copy_text(prompt).is_ok();
            // Do NOT open a duplicate tab when extension is already connected.
            BridgeFallbackOutcome {
                message: format!(
                    "{} selector failed ({reason}). Prompt copied to clipboard",
                    target.display_name()
                ),
                copied_to_clipboard: copied,
                opened_browser_tab: false,
                result,
            }
        }
        BridgeDispatchResult::PermissionRequired { provider } => {
            let copied = clipboard.copy_text(prompt).is_ok();
            BridgeFallbackOutcome {
                message: format!(
                    "Grant {} host access in the Radar extension popup. Prompt copied to clipboard",
                    provider.display_name()
                ),
                copied_to_clipboard: copied,
                opened_browser_tab: false,
                result,
            }
        }
        BridgeDispatchResult::Failed { reason, .. } => {
            let copied = clipboard.copy_text(prompt).is_ok();
            BridgeFallbackOutcome {
                message: format!(
                    "{} bridge failed ({reason}). Prompt copied to clipboard",
                    target.display_name()
                ),
                copied_to_clipboard: copied,
                opened_browser_tab: false,
                result,
            }
        }
    }
}

/// Seam 4d: Native open/save file dialog port used by Settings -> Maintenance (#28).
///
/// Backed by Rune's `native-file-dialog` (`NSOpenPanel`/`NSSavePanel` on macOS,
/// Win32 `IFileDialog` on Windows, XDG Desktop Portal `FileChooser` on Linux); deterministic in tests.
pub trait FileDialogPort: Send + Sync {
    fn pick_open_file(
        &self,
        title: &str,
        filter_label: &str,
        ext: &str,
    ) -> Result<Option<PathBuf>, String>;
    fn pick_save_file(
        &self,
        title: &str,
        default_name: &str,
        filter_label: &str,
        ext: &str,
    ) -> Result<Option<PathBuf>, String>;
    fn pick_folder(&self, title: &str) -> Result<Option<PathBuf>, String>;
}

#[derive(Debug, Default, Clone, Copy)]
pub struct SystemFileDialog;

struct CondvarWaker {
    ready: Mutex<bool>,
    cv: Condvar,
}

impl CondvarWaker {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            ready: Mutex::new(false),
            cv: Condvar::new(),
        })
    }

    fn wait(&self) {
        let mut ready = self.ready.lock().expect("dialog waker mutex");
        while !*ready {
            ready = self.cv.wait(ready).expect("dialog waker condvar");
        }
        *ready = false;
    }
}

impl Wake for CondvarWaker {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        *self.ready.lock().expect("dialog waker mutex") = true;
        self.cv.notify_one();
    }
}

/// Polls a non-Tokio OS-backed future (such as `rune::FileDialogs::native()`) to completion on a
/// background worker thread without requiring or nesting a Tokio runtime.
fn block_on_future<F: Future>(fut: F) -> F::Output {
    let signal = CondvarWaker::new();
    let waker = Waker::from(Arc::clone(&signal));
    let mut cx = Context::from_waker(&waker);
    let mut fut = pin!(fut);
    loop {
        match fut.as_mut().poll(&mut cx) {
            Poll::Ready(out) => return out,
            Poll::Pending => signal.wait(),
        }
    }
}

fn build_dialog_options(
    title: &str,
    default_name: Option<&str>,
    filter_label: &str,
    ext: &str,
) -> FileDialogOptions {
    let mut opts = FileDialogOptions::new();
    opts.title = title.to_string();
    if let Some(name) = default_name
        && !name.trim().is_empty()
    {
        opts.file_name = Some(name.to_string());
    }
    let clean_ext = ext.trim().trim_start_matches("*.").trim_start_matches('.');
    if !clean_ext.is_empty() {
        opts = opts.filter(filter_label, &[clean_ext]);
    }
    opts
}

impl FileDialogPort for SystemFileDialog {
    fn pick_open_file(
        &self,
        title: &str,
        filter_label: &str,
        ext: &str,
    ) -> Result<Option<PathBuf>, String> {
        if rune::is_headless() {
            return Ok(None);
        }
        let opts = build_dialog_options(title, None, filter_label, ext);
        block_on_future(FileDialogs::native().open(opts)).map_err(|e| e.to_string())
    }

    fn pick_save_file(
        &self,
        title: &str,
        default_name: &str,
        filter_label: &str,
        ext: &str,
    ) -> Result<Option<PathBuf>, String> {
        if rune::is_headless() {
            return Ok(None);
        }
        let opts = build_dialog_options(title, Some(default_name), filter_label, ext);
        block_on_future(FileDialogs::native().save(opts)).map_err(|e| e.to_string())
    }

    fn pick_folder(&self, title: &str) -> Result<Option<PathBuf>, String> {
        if rune::is_headless() {
            return Ok(None);
        }
        let opts = build_dialog_options(title, None, "", "");
        block_on_future(FileDialogs::native().open_folder(opts)).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn companion_browser_process_matching_handles_all_oses_and_skips_helpers() {
        for expected_match in [
            "helium-browser",
            "helium.exe",
            "Google Chrome",
            "google-chrome",
            "chrome.exe",
            "chromium-browser",
            "Brave Browser",
            "brave.exe",
            "firefox",
            "firefox.exe",
            "msedge.exe",
            "Microsoft Edge",
            "microsoft-edge",
        ] {
            assert!(
                is_companion_browser_process_name(expected_match),
                "expected `{expected_match}` to match as a companion browser"
            );
        }

        for expected_skip in [
            "",
            "msedgewebview2.exe",
            "MicrosoftEdgeUpdate.exe",
            "chrome_crashpad_handler",
            "chromedriver.exe",
            "BraveUpdate.exe",
            "elevation_service.exe",
            "radar-desktop",
            "systemd",
        ] {
            assert!(
                !is_companion_browser_process_name(expected_skip),
                "expected `{expected_skip}` to be excluded from browser detection"
            );
        }
    }

    #[test]
    fn browser_discovery_candidates_cover_macos_and_windows_paths() {
        let mac = macos_browser_app_candidates(Some(Path::new("/Users/tester")));
        assert!(mac.contains(&Path::new("/Applications").join("Google Chrome.app")));
        assert!(
            mac.contains(
                &Path::new("/Users/tester")
                    .join("Applications")
                    .join("Firefox.app")
            )
        );

        let win = windows_browser_path_candidates(
            Some(Path::new(r"C:\Users\dev\AppData\Local")),
            Some(Path::new(r"C:\Program Files")),
            Some(Path::new(r"C:\Program Files (x86)")),
        );
        assert!(
            win.iter()
                .any(|p| p.to_string_lossy().ends_with("chrome.exe")),
            "expected chrome.exe in Windows candidates: {win:?}"
        );
        assert!(
            win.iter()
                .any(|p| p.to_string_lossy().ends_with("firefox.exe")),
            "expected firefox.exe in Windows candidates: {win:?}"
        );
        assert!(WINDOWS_BROWSER_EXES.contains(&"chrome.exe"));
        assert!(WINDOWS_BROWSER_EXES.contains(&"helium.exe"));
        assert!(WINDOWS_BROWSER_EXES.contains(&"firefox.exe"));
    }

    #[test]
    fn dialog_options_normalize_extensions_and_block_on_future_wakes() {
        let opts = build_dialog_options("Export settings", Some("settings.json"), "JSON", "*.json");
        assert_eq!(opts.title, "Export settings");
        assert_eq!(opts.file_name.as_deref(), Some("settings.json"));
        assert_eq!(
            opts.filters,
            vec![("JSON".to_string(), vec!["json".to_string()])]
        );

        // Verify block_on_future resolves both immediate and asynchronously woken futures.
        assert_eq!(block_on_future(async { 42 }), 42);
        let async_val = block_on_future(AsyncDelay(Arc::new(Mutex::new(None))));
        assert_eq!(async_val, "woken");
    }

    #[test]
    fn preferred_browser_normalization_and_command_override_probe_order() {
        assert_eq!(normalize_preferred_browser(""), None);
        assert_eq!(normalize_preferred_browser("   "), None);
        assert_eq!(normalize_preferred_browser("auto"), None);
        assert_eq!(normalize_preferred_browser("AUTO"), None);
        assert_eq!(
            normalize_preferred_browser("  /usr/bin/firefox  "),
            Some("/usr/bin/firefox")
        );

        let cmd = build_preferred_browser_command(
            "/opt/custom/my-browser",
            Some("https://claude.ai/new"),
        );
        assert_eq!(cmd.get_program(), "/opt/custom/my-browser");
        let args: Vec<_> = cmd.get_args().collect();
        assert_eq!(args, vec!["https://claude.ai/new"]);

        // Ensure browser_presets always starts with Auto-detect ("").
        assert_eq!(browser_presets().first().map(|p| p.0), Some(""));

        // Non-existent preferred browser fails explicitly instead of falling back to helium-browser.
        let err = launch_browser_window_with_preference(
            Some("https://claude.ai/new"),
            Some("/nonexistent-radar-test-browser-binary"),
        );
        assert!(
            err.is_err(),
            "expected explicit error when preferred browser binary does not exist"
        );
    }

    struct AsyncDelay(Arc<Mutex<Option<Waker>>>);

    impl Future for AsyncDelay {
        type Output = &'static str;

        fn poll(self: std::pin::Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
            let mut slot = self.0.lock().unwrap();
            if slot.is_some() {
                return Poll::Ready("woken");
            }
            *slot = Some(cx.waker().clone());
            let shared = Arc::clone(&self.0);
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(5));
                if let Some(w) = shared.lock().unwrap().clone() {
                    w.wake();
                }
            });
            Poll::Pending
        }
    }
}

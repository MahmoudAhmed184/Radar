use radar_core::{AiGenerateStatus, AutofillStatus, BridgeTarget, PrefillRequest};
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

/// Seam 4a: Shared system clipboard port (used by `#12`, `#14`, `#21`).
pub trait ClipboardPort: Send + Sync {
    fn copy_text(&self, text: &str) -> Result<(), String>;
    fn read_text(&self) -> Result<String, String>;
}

/// Structured handoff payload passed to [`PromptActionSink`] when running an AI prompt (#21).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptActionRequest<'a> {
    pub job_id: i64,
    pub template_id: i64,
    /// Resolved effective system prompt ID (`template.system_prompt_id` or active default's ID).
    pub system_prompt_id: Option<i64>,
    pub rendered: &'a radar_core::RenderedPrompt,
}

/// Seam 4e: Boundary invoked when executing a rendered AI prompt template (#21).
/// Keeps clipboard formatting and future AI execution interchangeable and testable.
pub trait PromptActionSink: Send + Sync {
    fn execute(&self, req: &PromptActionRequest<'_>) -> Result<(), String>;
}

/// Production/test [`PromptActionSink`] that formats `{ system, user }` for single-box pasting
/// and delegates writes to the shared [`ClipboardPort`].
pub struct ClipboardPromptActionSink<'a> {
    clipboard: &'a dyn ClipboardPort,
}

impl<'a> ClipboardPromptActionSink<'a> {
    pub fn new(clipboard: &'a dyn ClipboardPort) -> Self {
        Self { clipboard }
    }
}

impl PromptActionSink for ClipboardPromptActionSink<'_> {
    fn execute(&self, req: &PromptActionRequest<'_>) -> Result<(), String> {
        let formatted = req.rendered.format_for_clipboard();
        self.clipboard.copy_text(&formatted)
    }
}

/// Linux clipboard implementation using `wl-copy`/`wl-paste` on Wayland with `xclip` fallback.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClipboard;

impl ClipboardPort for SystemClipboard {
    fn copy_text(&self, text: &str) -> Result<(), String> {
        if rune::is_headless() {
            return Ok(());
        }
        if let Ok(mut child) = Command::new("wl-copy")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            if let Some(mut stdin) = child.stdin.take() {
                stdin
                    .write_all(text.as_bytes())
                    .map_err(|e| e.to_string())?;
            }
            let status = child.wait().map_err(|e| e.to_string())?;
            if status.success() {
                return Ok(());
            }
        }
        if let Ok(mut child) = Command::new("xclip")
            .args(["-selection", "clipboard"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            if let Some(mut stdin) = child.stdin.take() {
                stdin
                    .write_all(text.as_bytes())
                    .map_err(|e| e.to_string())?;
            }
            let status = child.wait().map_err(|e| e.to_string())?;
            if status.success() {
                return Ok(());
            }
        }
        Err("No clipboard utility available (install wl-clipboard or xclip)".to_string())
    }

    fn read_text(&self) -> Result<String, String> {
        if rune::is_headless() {
            return Ok(String::new());
        }
        if let Ok(output) = Command::new("wl-paste").args(["--no-newline"]).output()
            && output.status.success()
        {
            return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
        }
        if let Ok(output) = Command::new("xclip")
            .args(["-selection", "clipboard", "-o"])
            .output()
            && output.status.success()
        {
            return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
        }
        Err("Unable to read clipboard".to_string())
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

    /// Launches a validated URL forwarding an optional Wayland `XDG_ACTIVATION_TOKEN`.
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

const BROWSER_CANDIDATES: &[&str] = &[
    "helium-browser",
    "google-chrome",
    "chromium",
    "chromium-browser",
    "brave-browser",
    "firefox",
];

/// Checks `/proc` without spawning a shell to see if a live (non-zombie)
/// companion-capable browser process is running.
pub fn is_browser_running() -> bool {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return false;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(s) = name.to_str() else { continue };
        if !s.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let path = entry.path();
        if let Ok(comm) = std::fs::read_to_string(path.join("comm")) {
            let proc_name = comm.trim().to_ascii_lowercase();
            let is_browser = proc_name.contains("helium")
                || proc_name.contains("chrome")
                || proc_name.contains("chromium")
                || proc_name.contains("brave")
                || proc_name.contains("firefox");
            if !is_browser {
                continue;
            }
            // Skip zombie ('Z') or dead ('X') processes left after a browser closes.
            if let Ok(stat) = std::fs::read_to_string(path.join("stat"))
                && let Some(after_comm) = stat.rsplit_once(')')
            {
                let state = after_comm.1.trim_start().as_bytes().first().copied();
                if matches!(state, Some(b'Z' | b'X')) {
                    continue;
                }
            }
            return true;
        }
    }
    false
}

/// Launches the user's companion-capable browser. When cold-starting a closed browser,
/// pass `Some(target.fresh_chat_url())` so it opens straight to the AI tab with no
/// leftover blank New Tab and loads in parallel with the WebSocket handshake.
pub fn launch_browser_window(initial_url: Option<&str>) -> Result<(), String> {
    if rune::is_headless() {
        return Ok(());
    }
    let validated_url = initial_url.map(validate_external_url).transpose()?;
    for bin in BROWSER_CANDIDATES {
        let mut cmd = Command::new(bin);
        if let Some(ref url) = validated_url {
            cmd.arg(url);
        }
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
            return Ok(());
        }
    }
    Err("No supported browser found to launch Radar Companion".to_string())
}

fn spawn_xdg_open(url: &str, activation_token: Option<&str>) -> Result<(), String> {
    let valid = validate_external_url(url)?;
    if rune::is_headless() {
        return Ok(());
    }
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

impl UrlLauncher for SystemUrlLauncher {
    fn open_url(&self, url: &str) -> Result<(), String> {
        spawn_xdg_open(url, None)
    }

    fn open_url_with_token(&self, url: &str, activation_token: Option<&str>) -> Result<(), String> {
        spawn_xdg_open(url, activation_token)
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutofillDispatchOutcome {
    /// Extension confirmed the proposal form was prefilled (`prefilled`).
    Prefilled {
        request_id: String,
        tab_url: Option<String>,
    },
    /// Extension filled only a subset of fields (`prefilled` with user notice).
    Partial {
        request_id: String,
        summary: String,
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
    },
}

/// Seam 4d: Companion extension prefill transport boundary for `#19` Prefill.
pub trait PrefillTransportPort: Send + Sync {
    fn is_connected(&self) -> bool;
    fn dispatch_autofill(&self, req: &PrefillRequest) -> AutofillDispatchOutcome;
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

/// Seam 4d: Native open/save file dialog port used by Settings -> Storage (#28).
///
/// Uses `kdialog` (KDE Plasma) with `zenity` fallback on Linux; deterministic in tests.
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
}

#[derive(Debug, Default, Clone, Copy)]
pub struct SystemFileDialog;

impl SystemFileDialog {
    fn run_kdialog(args: &[String]) -> Result<Option<PathBuf>, Option<String>> {
        let output = match Command::new("kdialog").args(args).output() {
            Ok(o) => o,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Err(None),
            Err(err) => return Err(Some(format!("kdialog failed: {err}"))),
        };
        if output.status.success() {
            let text = String::from_utf8_lossy(&output.stdout);
            let trimmed = text.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                Ok(Some(PathBuf::from(trimmed)))
            }
        } else if output.status.code() == Some(1) {
            // User cancelled the dialog.
            Ok(None)
        } else {
            let stderr = String::from_utf8_lossy(&output.stderr);
            Err(Some(format!("kdialog error: {}", stderr.trim())))
        }
    }

    fn run_zenity(args: &[String]) -> Result<Option<PathBuf>, String> {
        let output = Command::new("zenity")
            .args(args)
            .output()
            .map_err(|e| format!("No file picker available (install kdialog or zenity): {e}"))?;
        if output.status.success() {
            let text = String::from_utf8_lossy(&output.stdout);
            let trimmed = text.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                Ok(Some(PathBuf::from(trimmed)))
            }
        } else if output.status.code() == Some(1) {
            Ok(None)
        } else {
            let stderr = String::from_utf8_lossy(&output.stderr);
            Err(format!("zenity error: {}", stderr.trim()))
        }
    }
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
        let kargs = vec![
            "--title".to_string(),
            title.to_string(),
            "--getopenfilename".to_string(),
            ".".to_string(),
            format!("*.{ext} |{filter_label} (*.{ext})"),
        ];
        match Self::run_kdialog(&kargs) {
            Ok(res) => Ok(res),
            Err(Some(err)) => Err(err),
            Err(None) => {
                let zargs = vec![
                    "--file-selection".to_string(),
                    "--title".to_string(),
                    title.to_string(),
                    "--file-filter".to_string(),
                    format!("{filter_label} | *.{ext}"),
                ];
                Self::run_zenity(&zargs)
            }
        }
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
        let kargs = vec![
            "--title".to_string(),
            title.to_string(),
            "--getsavefilename".to_string(),
            default_name.to_string(),
            format!("*.{ext} |{filter_label} (*.{ext})"),
        ];
        match Self::run_kdialog(&kargs) {
            Ok(res) => Ok(res),
            Err(Some(err)) => Err(err),
            Err(None) => {
                let zargs = vec![
                    "--file-selection".to_string(),
                    "--save".to_string(),
                    "--confirm-overwrite".to_string(),
                    "--title".to_string(),
                    title.to_string(),
                    "--filename".to_string(),
                    default_name.to_string(),
                    "--file-filter".to_string(),
                    format!("{filter_label} | *.{ext}"),
                ];
                Self::run_zenity(&zargs)
            }
        }
    }
}

/// Deterministic in-memory file dialog stub for headless UI tests (#28).
#[derive(Debug, Default, Clone)]
pub struct MemoryFileDialog {
    open_choice: Arc<Mutex<Option<PathBuf>>>,
    save_choice: Arc<Mutex<Option<PathBuf>>>,
}

impl MemoryFileDialog {
    pub fn with_open_and_save(open: Option<PathBuf>, save: Option<PathBuf>) -> Self {
        Self {
            open_choice: Arc::new(Mutex::new(open)),
            save_choice: Arc::new(Mutex::new(save)),
        }
    }
}

impl FileDialogPort for MemoryFileDialog {
    fn pick_open_file(
        &self,
        _title: &str,
        _filter_label: &str,
        _ext: &str,
    ) -> Result<Option<PathBuf>, String> {
        Ok(self.open_choice.lock().expect("file dialog mutex").clone())
    }

    fn pick_save_file(
        &self,
        _title: &str,
        _default_name: &str,
        _filter_label: &str,
        _ext: &str,
    ) -> Result<Option<PathBuf>, String> {
        Ok(self.save_choice.lock().expect("file dialog mutex").clone())
    }
}

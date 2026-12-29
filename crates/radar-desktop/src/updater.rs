//! Cross-platform in-app self-updater powered by `rune-update` (#107).
//!
//! Responsibilities:
//! - Early `--apply-update` / `--version` / `--stage-warm` supervisor handoff before opening
//!   `DesktopStore` or acquiring `single_instance`.
//! - Embedded Ed25519 verification keys with key-rotation/revocation support via
//!   [`rune_update::SigningKeySet`] and strict monotonic sequence anti-rollback verification.
//! - Primary [`rune_update::feed::StaticJsonFeed`] pointed at the configured Radar update
//!   service with automatic fallback to [`rune_update::feed::GitHubReleasesFeed::latest_download`]
//!   (`MahmoudAhmed184/Radar`, `releases/latest/download/latest.json`, zero REST rate limits)
//!   when no update server URL is configured or the primary service is unreachable (never on
//!   cryptographic or format verification failures).
//! - Deferred supervisor handoff wrapper so `main.rs` can flush notes in
//!   `App::on_quit_request_with_reason`, exit `app.run()`, shut down Tokio, checkpoint and close
//!   `DesktopStore`, and only then spawn `--apply-update`.

use crate::actions::{SystemUrlLauncher, UrlLauncher};
use radar_core::UpdateChannel;
use rune_update::apply::ApplyHostConfig;
use rune_update::config::UpdaterConfig;
use rune_update::crypto::{SigningKeySet, VerificationKey};
use rune_update::engine::UpdateEngine;
use rune_update::feed::{
    ChannelSwitch, CheckCtx, Feed, FeedOutcome, GitHubReleasesFeed, StaticJsonFeed, VersionPolicy,
};
use rune_update::hooks::{ExternalOpen, HandoffKind, ProfileLease, UpdateHooks};
use rune_update::machine::{Target, View};
use rune_update::model::{
    BuildChannel, InstallKind, TargetArch, TargetOs, TargetPlatform, UpdateError, UpdateErrorKind,
};
use rune_update::platform::{LastApplyFailure, Platform, Report, StageStep};
use rune_update::policy::{Decision, StartInputs, decide, opt_in_active};
use rune_update::service::{
    Answer, MakePlatform, QuitDecision, QuitRequester, Ticket, UpdaterService,
};
use rune_update::store::{FileUpdateStore, UpdateStore};
use rune_update::transport::{Transport, UreqTransport};
use rune_update::trust::{MacTeamPolicy, SignatureMode, TrustPolicy, WindowsPublisherPolicy};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Human-readable application name passed to `rune-update`.
pub const UPDATE_APP_NAME: &str = "Radar";
/// Filesystem-safe application slug and manifest `app`/`artifact` identifier.
pub const UPDATE_APP_SLUG: &str = "radar-desktop";
/// Reverse-DNS bundle identifier matching `APP_ID` in `main.rs`.
pub const UPDATE_BUNDLE_ID: &str = "dev.radar.desktop";
/// Current running `radar-desktop` SemVer string.
pub const CURRENT_APP_VERSION: &str = env!("CARGO_PKG_VERSION");
/// GitHub repository owner for zero-rate-limit fallback feed (`releases/latest/download/latest.json`).
pub const GITHUB_OWNER: &str = "MahmoudAhmed184";
/// GitHub repository name for zero-rate-limit fallback feed.
pub const GITHUB_REPO: &str = "Radar";

/// Optional compile-time default Radar update service base URL (e.g. `https://updates.radar.dev`).
/// When unset or empty and no custom URL is persisted, the client falls back automatically to
/// `GitHubReleasesFeed::latest_download("MahmoudAhmed184", "Radar")`.
pub const DEFAULT_UPDATE_SERVER_URL: Option<&str> = option_env!("RADAR_UPDATE_SERVER_URL");

/// Primary embedded Ed25519 release signing key identifier.
pub const EMBEDDED_PRIMARY_KEY_ID: &str = "radar-release-2026";

/// Primary embedded 32-byte RFC 8032 Ed25519 verifying public key for Radar release manifests.
///
/// Release builds can rotate or extend trusted keys without code changes by setting
/// `RADAR_UPDATE_PUBLIC_KEYS` (comma-separated `<key_id>=<64-hex-or-base64>` entries) and
/// optionally `RADAR_UPDATE_REVOKED_KEY_IDS` at compile time.
pub const EMBEDDED_PRIMARY_PUBLIC_KEY: [u8; 32] = [
    35, 115, 193, 195, 24, 53, 115, 191, 229, 234, 156, 219, 171, 61, 214, 159, 254, 113, 76, 213,
    104, 143, 25, 198, 25, 216, 209, 199, 63, 246, 224, 141,
];

/// Converts Radar's persisted [`UpdateChannel`] to `rune-update`'s [`BuildChannel`].
pub const fn to_build_channel(channel: UpdateChannel) -> BuildChannel {
    match channel {
        UpdateChannel::Stable => BuildChannel::Stable,
        UpdateChannel::Beta => BuildChannel::Beta,
    }
}

/// Returns the default `BuildChannel` compiled into this binary.
pub fn compiled_build_channel() -> BuildChannel {
    if CURRENT_APP_VERSION.contains('-') {
        BuildChannel::Beta
    } else {
        BuildChannel::Stable
    }
}

/// Decodes a 32-byte Ed25519 public key from either 64-character hex or standard base64.
pub fn decode_ed25519_public_key(raw: &str) -> Result<[u8; 32], String> {
    let trimmed = raw.trim();
    if trimmed.len() == 64 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        let mut out = [0u8; 32];
        for (i, slot) in out.iter_mut().enumerate() {
            let hi = hex_nibble(trimmed.as_bytes()[i * 2])?;
            let lo = hex_nibble(trimmed.as_bytes()[i * 2 + 1])?;
            *slot = (hi << 4) | lo;
        }
        return Ok(out);
    }
    let decoded = decode_base64_standard(trimmed)?;
    let arr: [u8; 32] = decoded
        .try_into()
        .map_err(|v: Vec<u8>| format!("Ed25519 public key must be 32 bytes, got {}", v.len()))?;
    Ok(arr)
}

fn hex_nibble(b: u8) -> Result<u8, String> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err("invalid hex digit in Ed25519 public key".to_string()),
    }
}

fn decode_base64_standard(input: &str) -> Result<Vec<u8>, String> {
    let bytes = input.as_bytes();
    if bytes.is_empty() || !bytes.len().is_multiple_of(4) {
        return Err("invalid base64 length for Ed25519 public key".to_string());
    }
    let mut out = Vec::with_capacity((bytes.len() / 4) * 3);
    for chunk in bytes.as_chunks::<4>().0 {
        let mut vals = [0u8; 4];
        let mut pad = 0usize;
        for (i, &ch) in chunk.iter().enumerate() {
            if ch == b'=' {
                if i < 2 || (i == 2 && chunk[3] != b'=') {
                    return Err("invalid base64 padding".to_string());
                }
                pad += 1;
                vals[i] = 0;
            } else {
                if pad > 0 {
                    return Err("invalid base64 data after padding".to_string());
                }
                vals[i] = match ch {
                    b'A'..=b'Z' => ch - b'A',
                    b'a'..=b'z' => ch - b'a' + 26,
                    b'0'..=b'9' => ch - b'0' + 52,
                    b'+' => 62,
                    b'/' => 63,
                    _ => return Err("invalid base64 character".to_string()),
                };
            }
        }
        out.push((vals[0] << 2) | (vals[1] >> 4));
        if pad < 2 {
            out.push((vals[1] << 4) | (vals[2] >> 2));
        }
        if pad == 0 {
            out.push((vals[2] << 6) | vals[3]);
        }
    }
    Ok(out)
}

/// Parses a comma-separated key specification (`id=key,id2=key2` or bare `key`) and optional
/// comma-separated revoked key IDs into a [`SigningKeySet`].
pub fn parse_signing_key_set(
    keys_spec: Option<&str>,
    revoked_spec: Option<&str>,
) -> Result<SigningKeySet, String> {
    let mut set = SigningKeySet::new();
    match keys_spec.map(str::trim).filter(|s| !s.is_empty()) {
        Some(spec) => {
            for (idx, part) in spec.split(',').enumerate() {
                let entry = part.trim();
                if entry.is_empty() {
                    continue;
                }
                let (id, raw_key) = match entry.split_once('=') {
                    Some((id, val)) if !id.trim().is_empty() => (id.trim().to_string(), val.trim()),
                    _ => (format!("radar-key-{idx}"), entry),
                };
                let bytes = decode_ed25519_public_key(raw_key)?;
                set = set.with_key(VerificationKey::with_id(id, bytes));
            }
        }
        None => {
            set = set.with_key(VerificationKey::with_id(
                EMBEDDED_PRIMARY_KEY_ID,
                EMBEDDED_PRIMARY_PUBLIC_KEY,
            ));
        }
    }
    if let Some(revoked) = revoked_spec {
        for id in revoked.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            set = set.revoke_id(id);
        }
    }
    Ok(set)
}

/// Returns Radar's compiled-in Ed25519 [`SigningKeySet`] with rotation and revocation support.
pub fn radar_signing_key_set() -> SigningKeySet {
    parse_signing_key_set(
        option_env!("RADAR_UPDATE_PUBLIC_KEYS"),
        option_env!("RADAR_UPDATE_REVOKED_KEY_IDS"),
    )
    .unwrap_or_else(|err| {
        tracing::error!(error = %err, "invalid RADAR_UPDATE_PUBLIC_KEYS; falling back to embedded key");
        SigningKeySet::new().with_key(VerificationKey::with_id(
            EMBEDDED_PRIMARY_KEY_ID,
            EMBEDDED_PRIMARY_PUBLIC_KEY,
        ))
    })
}

/// Builds a strict [`TrustPolicy`] requiring Ed25519 manifest signatures and monotonic sequence
/// enforcement from the active non-revoked keys in `key_set`.
pub fn radar_trust_policy(key_set: &SigningKeySet) -> TrustPolicy {
    let active_keys: Vec<[u8; 32]> = key_set
        .resolve(None)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|k| k.bytes().try_into().ok())
        .collect();

    let mac_team = option_env!("RADAR_MACOS_TEAM_ID")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|team| MacTeamPolicy::TeamId(team.to_owned()))
        .unwrap_or(MacTeamPolicy::Disabled);

    let windows_publisher = option_env!("RADAR_WINDOWS_PUBLISHER_CN")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|cn| {
            WindowsPublisherPolicy::AnyOf(
                cn.split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect(),
            )
        })
        .unwrap_or(WindowsPublisherPolicy::Disabled);

    TrustPolicy {
        ed25519_public_keys: active_keys,
        signature_mode: SignatureMode::Required,
        enforce_monotonic_sequence: true,
        mac_team,
        windows_publisher,
    }
}

/// Returns preferred manifest target keys for macOS builds, preferring `.tar.zst` (streaming
/// unpack + `rnpatch-v1` delta patches) with `.app.zip` (`darwin-*` / `macos-*`) fallback.
pub fn macos_preferred_targets(arch: TargetArch) -> Vec<String> {
    match arch {
        TargetArch::Aarch64 => vec![
            "macos-arm64-zst".to_owned(),
            "darwin-aarch64-zst".to_owned(),
            "darwin-aarch64".to_owned(),
            "macos-arm64".to_owned(),
        ],
        TargetArch::X86_64 => vec![
            "macos-x64-zst".to_owned(),
            "darwin-x86_64-zst".to_owned(),
            "darwin-x86_64".to_owned(),
            "macos-x64".to_owned(),
        ],
    }
}

/// Builds Radar's [`UpdaterConfig`] for the given channel, auto-check flag, updates dir, and keys.
pub fn radar_updater_config(
    channel: UpdateChannel,
    auto_check: bool,
    updates_dir: Option<PathBuf>,
    key_set: &SigningKeySet,
) -> UpdaterConfig {
    let mut cfg = UpdaterConfig::new(UPDATE_APP_NAME, CURRENT_APP_VERSION)
        .with_channels(compiled_build_channel(), channel.as_str())
        .with_trust(radar_trust_policy(key_set));
    cfg.app_slug = UPDATE_APP_SLUG.to_owned();
    cfg.bundle_id = UPDATE_BUNDLE_ID.to_owned();
    cfg.auto_check = auto_check;
    cfg.auto_install_on_ready = false;
    cfg.install_on_quit = false;
    cfg.initial_delay = Duration::from_secs(15);
    cfg.check_interval = Duration::from_secs(60 * 60);
    cfg.gui_exe_names = vec![UPDATE_APP_SLUG.to_owned(), "radar-desktop.exe".to_owned()];
    cfg.excluded_sibling_binaries = vec!["radar-server".to_owned(), "moli".to_owned()];
    if let Some(dir) = updates_dir {
        cfg = cfg.with_updates_dir(dir);
    }
    cfg
}

#[cfg(target_os = "linux")]
pub fn radar_linux_update_config(
    updater_cfg: &UpdaterConfig,
) -> rune_update::linux::LinuxUpdateConfig {
    rune_update::linux::LinuxUpdateConfig::from_updater(updater_cfg)
        .with_package_name(UPDATE_APP_SLUG)
        .with_wm_class(UPDATE_BUNDLE_ID)
        .with_version_banner_prefix(UPDATE_APP_SLUG)
        .with_user_data_sentinel("desktop.db")
        .with_allow_local_channel(cfg!(debug_assertions))
}

#[cfg(target_os = "windows")]
pub fn radar_windows_product_spec(
    version: &str,
    channel: UpdateChannel,
) -> rune_update::win_install::ProductSpec {
    let mut spec = rune_update::win_install::ProductSpec::new(
        UPDATE_APP_NAME,
        UPDATE_BUNDLE_ID,
        "radar-desktop.exe",
        version,
    );
    spec.app = UPDATE_APP_SLUG.to_owned();
    spec.artifact = UPDATE_APP_SLUG.to_owned();
    spec.feed_channel = channel.as_str().to_owned();
    spec.build_channel = compiled_build_channel().as_str().to_owned();
    spec
}

/// Handles early updater CLI invocations (`--version`, `--stage-warm`, `--apply-update`,
/// Linux `--install-linux`/`--uninstall-linux`, Windows `win-install` setup flags) BEFORE
/// opening `DesktopStore` or acquiring `single_instance`.
///
/// Exits the process directly when a supervisor or version-banner command was handled; returns
/// immediately on normal app launches.
pub fn run_early_cli_and_apply_handoff(data_dir: impl FnOnce() -> Option<PathBuf> + 'static) {
    let first_arg = std::env::args().nth(1);
    if matches!(first_arg.as_deref(), Some("--version")) {
        let ch = compiled_build_channel().as_str();
        println!("{UPDATE_APP_SLUG} {CURRENT_APP_VERSION} ({ch})");
        std::process::exit(0);
    }
    if matches!(first_arg.as_deref(), Some("--stage-warm")) {
        std::process::exit(0);
    }

    let cfg = ApplyHostConfig::new(data_dir);
    #[cfg(target_os = "linux")]
    let cfg = cfg.with_linux(|| {
        let key_set = radar_signing_key_set();
        let updater_cfg = radar_updater_config(UpdateChannel::Stable, true, None, &key_set);
        radar_linux_update_config(&updater_cfg)
    });
    #[cfg(target_os = "macos")]
    let cfg = cfg.with_macos(rune_update::macos::SupervisorOptions::default);
    #[cfg(target_os = "windows")]
    let cfg = cfg.with_windows(|| rune_update::windows::supervisor::SupervisorConfig {
        product: Some(radar_windows_product_spec(
            CURRENT_APP_VERSION,
            UpdateChannel::Stable,
        )),
        ..rune_update::windows::supervisor::SupervisorConfig::default()
    });

    rune_update::apply::run_if_asked_with(cfg);

    // Signal main-entry ('M') and wait for supervisor Go ('G') when relaunched by an update
    // supervisor so the exiting old process releases `single_instance` and `DesktopStore` first.
    rune::handoff::enter_if_not_yet();
}

/// Evaluates `rune-update`'s pure process policy deciding whether the self-updater may start.
///
/// Automatically suppresses background updating in headless runs and isolated `RUNE_DIRS_ROOT`
/// scratch/harness sessions unless explicitly opted in.
pub fn evaluate_start_policy(headless: bool) -> Decision {
    let rooted = std::env::var_os("RUNE_DIRS_ROOT").is_some_and(|v| !v.is_empty());
    let harness_writes = std::env::args().any(|a| a == "--harness-writes");
    let update_feed_env = std::env::var("RADAR_UPDATE_SERVER_URL").ok();
    let allow_harness = std::env::var("RUNE_ALLOW_HARNESS_UPDATES").ok();
    let opt_in = opt_in_active(
        cfg!(debug_assertions),
        false,
        update_feed_env.as_deref(),
        None,
        allow_harness.as_deref(),
    );
    decide(StartInputs {
        headless,
        rooted,
        harness_writes,
        opt_in,
    })
}

/// Shared release-notes cache populated when a feed returns a release candidate and consulted
/// strictly after `rune-update` verifies the candidate for a matching version.
pub type ReleaseNotesSlot = Arc<Mutex<Option<(String, String)>>>;

/// Resolves the effective primary update server base URL (persisted user override > compile-time
/// default > `None` which uses GitHub Releases directly).
pub fn resolve_primary_server_url(custom_override: &str) -> Option<String> {
    let custom = custom_override.trim().trim_end_matches('/');
    if !custom.is_empty() {
        return Some(custom.to_owned());
    }
    DEFAULT_UPDATE_SERVER_URL
        .map(str::trim)
        .map(|s| s.trim_end_matches('/'))
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// Formats the manifest URL for a primary Radar update service endpoint given a base URL (or
/// direct `.json` URL), release channel, and target platform.
pub fn build_primary_manifest_url(
    base_or_manifest: &str,
    channel: &str,
    platform: TargetPlatform,
) -> String {
    let trimmed = base_or_manifest.trim().trim_end_matches('/');
    if trimmed.ends_with(".json") {
        return trimmed.to_owned();
    }
    let os_seg = match platform.os {
        TargetOs::Linux => "linux",
        TargetOs::Macos => "macos",
        TargetOs::Windows => "windows",
    };
    let arch_seg = match platform.arch {
        TargetArch::X86_64 => "x86_64",
        TargetArch::Aarch64 => "aarch64",
    };
    format!("{trimmed}/v1/{channel}/{os_seg}/{arch_seg}/latest.json")
}

/// Composite `rune-update` [`Feed`] querying Radar's update service (`StaticJsonFeed`) first and
/// automatically falling back to `GitHubReleasesFeed::latest_download("MahmoudAhmed184", "Radar")`
/// when no primary server URL is configured or the primary server is unreachable.
///
/// Cryptographic verification, rollback, equivocation, and format errors from the primary feed
/// always fail closed and never fall back.
#[derive(Clone)]
pub struct RadarUpdateFeed {
    primary_base_url: Option<String>,
    channel: String,
    version_policy: VersionPolicy,
    github_owner: String,
    github_repo: String,
    github_web_base: Option<String>,
    notes_slot: ReleaseNotesSlot,
}

impl std::fmt::Debug for RadarUpdateFeed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RadarUpdateFeed")
            .field("primary_base_url", &self.primary_base_url)
            .field("channel", &self.channel)
            .field("version_policy", &self.version_policy)
            .field("github_owner", &self.github_owner)
            .field("github_repo", &self.github_repo)
            .finish()
    }
}

impl RadarUpdateFeed {
    pub fn new(
        primary_base_url: Option<String>,
        channel: impl Into<String>,
        notes_slot: ReleaseNotesSlot,
    ) -> Self {
        Self {
            primary_base_url: primary_base_url
                .map(|s| s.trim().trim_end_matches('/').to_owned())
                .filter(|s| !s.is_empty()),
            channel: channel.into(),
            version_policy: VersionPolicy::SemverNewer,
            github_owner: GITHUB_OWNER.to_owned(),
            github_repo: GITHUB_REPO.to_owned(),
            github_web_base: None,
            notes_slot,
        }
    }

    pub fn with_version_policy(mut self, policy: VersionPolicy) -> Self {
        self.version_policy = policy;
        self
    }

    /// Overrides the GitHub Releases base URL (used in loopback integration tests).
    pub fn with_github_web_base(mut self, web_base: impl Into<String>) -> Self {
        self.github_web_base = Some(web_base.into());
        self
    }

    fn build_primary_feed(&self, platform: TargetPlatform) -> Option<StaticJsonFeed> {
        let base = self.primary_base_url.as_deref()?;
        let url = build_primary_manifest_url(base, &self.channel, platform);
        Some(
            StaticJsonFeed::new(url)
                .with_id("radar-update-service")
                .with_version_policy(self.version_policy)
                .with_expected_identity(UPDATE_APP_SLUG, UPDATE_APP_SLUG, &self.channel),
        )
    }

    fn build_github_fallback_feed(&self) -> GitHubReleasesFeed {
        let mut gh = GitHubReleasesFeed::latest_download(&self.github_owner, &self.github_repo)
            .with_version_policy(self.version_policy);
        if let Some(ref base) = self.github_web_base {
            gh = gh.with_web_base(base);
        }
        gh
    }

    fn record_notes(&self, outcome: &FeedOutcome) {
        if let FeedOutcome::Available(cand) = outcome
            && let Some(ref notes) = cand.offer.notes
            && !notes.trim().is_empty()
            && let Ok(mut slot) = self.notes_slot.lock()
        {
            *slot = Some((cand.offer.version.clone(), notes.trim().to_owned()));
        }
    }
}

impl Feed for RadarUpdateFeed {
    fn id(&self) -> &str {
        if self.primary_base_url.is_some() {
            "radar-update-service+github-fallback"
        } else {
            "github-releases"
        }
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Result<FeedOutcome, UpdateError> {
        if let Some(primary) = self.build_primary_feed(ctx.platform) {
            match primary.check(ctx) {
                Ok(outcome) => {
                    self.record_notes(&outcome);
                    return Ok(outcome);
                }
                Err(err) if matches!(err.kind(), UpdateErrorKind::Io(_)) => {
                    tracing::warn!(
                        error = %err,
                        channel = %self.channel,
                        "primary Radar update service unreachable; falling back to GitHub Releases"
                    );
                }
                Err(err) => {
                    // Fail closed on verification, rollback, equivocation, or format errors.
                    return Err(err);
                }
            }
        }

        let fallback = self.build_github_fallback_feed();
        let outcome = fallback.check(ctx)?;
        self.record_notes(&outcome);
        Ok(outcome)
    }

    fn external_artifact_url(&self, ctx: &CheckCtx<'_>, target_slug: &str) -> Option<String> {
        if let Some(primary) = self.build_primary_feed(ctx.platform)
            && let Some(url) = primary.external_artifact_url(ctx, target_slug)
        {
            return Some(url);
        }
        self.build_github_fallback_feed()
            .external_artifact_url(ctx, target_slug)
    }

    fn with_channel(&self, channel: &str, version_policy: VersionPolicy) -> Option<Arc<dyn Feed>> {
        let mut next = self.clone();
        next.channel = channel.to_owned();
        next.version_policy = version_policy;
        Some(Arc::new(next))
    }
}

/// Host hooks wiring `rune-update` logging, single-instance profile lease, and browser opening.
#[derive(Debug, Default)]
pub struct RadarUpdateHooks;

impl UpdateHooks for RadarUpdateHooks {
    fn holds_profile(&self) -> ProfileLease {
        ProfileLease::Held
    }

    fn on_before_handoff(&self, kind: HandoffKind) {
        tracing::info!(?kind, "preparing updater supervisor handoff");
    }

    fn open_external_url(&self, url: &str) -> Result<ExternalOpen, String> {
        let launcher = SystemUrlLauncher;
        launcher.open_url(url)?;
        Ok(ExternalOpen::Handled)
    }

    fn on_log(&self, is_error: bool, msg: &str) {
        if is_error {
            tracing::warn!(target: "radar_desktop::updater", "{msg}");
        } else {
            tracing::info!(target: "radar_desktop::updater", "{msg}");
        }
    }
}

/// Armed `--apply-update` supervisor handoff deferred until `app.run()` returns, Tokio shuts down,
/// and `DesktopStore` has been checkpointed and closed (#107).
pub struct PendingUpdateHandoff {
    platform: Arc<dyn Platform>,
    relaunch: bool,
    click_epoch_us: Option<u64>,
}

impl PendingUpdateHandoff {
    /// Spawns the out-of-process `--apply-update` supervisor using the underlying OS platform.
    pub fn execute(self) -> Result<(), String> {
        if self.relaunch {
            self.platform
                .install_with_click_epoch_us(self.click_epoch_us)
        } else {
            self.platform.install_on_quit();
            Ok(())
        }
    }

    pub fn is_relaunch(&self) -> bool {
        self.relaunch
    }
}

/// [`Platform`] decorator delegating all check/stage/verify work to `inner`, while deferring
/// `install()` / `install_on_quit()` into `pending_handoff` so `main.rs` can deterministically
/// shut down Tokio and close/checkpoint `DesktopStore` BEFORE spawning `--apply-update`.
pub struct DeferredHandoffPlatform {
    inner: Arc<dyn Platform>,
    pending_handoff: Arc<Mutex<Option<PendingUpdateHandoff>>>,
}

impl DeferredHandoffPlatform {
    pub fn new(
        inner: Arc<dyn Platform>,
        pending_handoff: Arc<Mutex<Option<PendingUpdateHandoff>>>,
    ) -> Self {
        Self {
            inner,
            pending_handoff,
        }
    }
}

impl Platform for DeferredHandoffPlatform {
    fn version(&self) -> &str {
        self.inner.version()
    }

    fn check(&self) -> Result<Option<Target>, String> {
        self.inner.check()
    }

    fn stage(&self, report: Report<'_>) -> Result<(), String> {
        self.inner.stage(report)
    }

    fn install(&self) -> Result<(), String> {
        self.install_with_click_epoch_us(None)
    }

    fn install_with_click_epoch_us(&self, click_epoch_us: Option<u64>) -> Result<(), String> {
        if !self.inner.has_staged() {
            return Err("No staged update ready to install.".to_owned());
        }
        let mut slot = self
            .pending_handoff
            .lock()
            .map_err(|_| "pending handoff lock poisoned".to_owned())?;
        *slot = Some(PendingUpdateHandoff {
            platform: Arc::clone(&self.inner),
            relaunch: true,
            click_epoch_us,
        });
        Ok(())
    }

    fn relaunches(&self) -> bool {
        self.inner.relaunches()
    }

    fn supports_install_on_quit(&self) -> bool {
        self.inner.supports_install_on_quit()
    }

    fn installs_on_quit(&self) -> bool {
        self.inner.installs_on_quit()
    }

    fn install_on_quit(&self) {
        if let Ok(mut slot) = self.pending_handoff.lock() {
            *slot = Some(PendingUpdateHandoff {
                platform: Arc::clone(&self.inner),
                relaunch: false,
                click_epoch_us: None,
            });
        }
    }

    fn auto_install(&self) -> bool {
        self.inner.auto_install()
    }

    fn external(&self) -> bool {
        self.inner.external()
    }

    fn external_install(&self, url: &str) -> Result<(), String> {
        self.inner.external_install(url)
    }

    fn external_install_system(&self, url: &str) -> Result<(), String> {
        self.inner.external_install_system(url)
    }

    fn fallback_download_url(&self) -> Option<String> {
        self.inner.fallback_download_url()
    }

    fn has_staged(&self) -> bool {
        self.inner.has_staged()
    }

    fn take_last_error(&self) -> Option<String> {
        self.inner.take_last_error()
    }

    fn peek_last_apply_failure(&self) -> Option<LastApplyFailure> {
        self.inner.peek_last_apply_failure()
    }

    fn clear_last_apply_failure(&self) {
        self.inner.clear_last_apply_failure()
    }

    fn take_last_apply_failure(&self) -> Option<LastApplyFailure> {
        self.inner.take_last_apply_failure()
    }

    fn pending_version_digest(&self) -> Option<(String, Option<String>)> {
        self.inner.pending_version_digest()
    }

    fn staged_digest(&self) -> Option<String> {
        self.inner.staged_digest()
    }

    fn is_install_intact(&self) -> bool {
        self.inner.is_install_intact()
    }

    fn stage_allows_external_fallback(&self) -> bool {
        self.inner.stage_allows_external_fallback()
    }

    fn cancel_in_flight(&self) {
        self.inner.cancel_in_flight()
    }

    fn resolve_feed_channel(
        &self,
        channel: &str,
        switch: ChannelSwitch,
        feed: Option<&Arc<dyn Feed>>,
    ) -> Option<Result<Arc<dyn Feed>, String>> {
        self.inner.resolve_feed_channel(channel, switch, feed)
    }

    fn set_feed_channel(
        &self,
        channel: &str,
        switch: ChannelSwitch,
        feed: Option<Arc<dyn Feed>>,
    ) -> Result<(), String> {
        self.inner.set_feed_channel(channel, switch, feed)
    }
}

/// Fallback check-and-verify [`Platform`] used on non-packaged standalone binaries (e.g.
/// `~/.local/bin/radar-desktop` without an unpacked root or unbundled `cargo run` binaries).
///
/// Still enforces full Ed25519 manifest signature and monotonic sequence verification via
/// [`UpdateEngine::check_feed`], surfacing verified updates as `Target::External` downloads.
struct CheckOnlyExternalPlatform {
    engine: Arc<UpdateEngine>,
    hooks: Arc<dyn UpdateHooks>,
    target_platform: TargetPlatform,
    preferred_targets: Vec<String>,
    external_slug: String,
    last_url: Mutex<Option<String>>,
}

impl CheckOnlyExternalPlatform {
    fn for_current_host(engine: Arc<UpdateEngine>, hooks: Arc<dyn UpdateHooks>) -> Self {
        let arch = TargetArch::current().unwrap_or(TargetArch::X86_64);
        #[cfg(target_os = "linux")]
        let (target_platform, preferred_targets, external_slug) = {
            let (arch_short, arch_long) = match arch {
                TargetArch::X86_64 => ("x64", "x86_64"),
                TargetArch::Aarch64 => ("arm64", "aarch64"),
            };
            (
                TargetPlatform {
                    os: TargetOs::Linux,
                    arch,
                    install: InstallKind::Linux(rune_update::model::LinuxPkgKind::Unpacked),
                },
                vec![
                    format!("linux-{arch_short}-zst"),
                    format!("linux-{arch_long}-zst"),
                    format!("linux-{arch_short}-appimage"),
                    format!("linux-{arch_long}-appimage"),
                ],
                format!("linux-{arch_short}-zst"),
            )
        };
        #[cfg(target_os = "macos")]
        let (target_platform, preferred_targets, external_slug) = {
            let arch_short = match arch {
                TargetArch::X86_64 => "x64",
                TargetArch::Aarch64 => "arm64",
            };
            let target_platform = TargetPlatform {
                os: TargetOs::Macos,
                arch,
                install: InstallKind::MacosApp,
            };
            (
                target_platform,
                macos_preferred_targets(arch),
                format!("macos-{arch_short}-dmg"),
            )
        };
        #[cfg(target_os = "windows")]
        let (target_platform, preferred_targets, external_slug) = {
            let arch_short = match arch {
                TargetArch::X86_64 => "x64",
                TargetArch::Aarch64 => "arm64",
            };
            let target_platform = TargetPlatform {
                os: TargetOs::Windows,
                arch,
                install: InstallKind::WindowsBundle,
            };
            (
                target_platform,
                vec![
                    format!("windows-{arch_short}"),
                    format!("windows-{arch_short}-zst"),
                    target_platform.target_key().to_owned(),
                ],
                format!("windows-{arch_short}-setup"),
            )
        };
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        let (target_platform, preferred_targets, external_slug) = (
            TargetPlatform {
                os: TargetOs::Linux,
                arch,
                install: InstallKind::Linux(rune_update::model::LinuxPkgKind::Unknown),
            },
            vec!["linux-x64-zst".to_owned()],
            "linux-x64-zst".to_owned(),
        );

        Self {
            engine,
            hooks,
            target_platform,
            preferred_targets,
            external_slug,
            last_url: Mutex::new(None),
        }
    }
}

impl Platform for CheckOnlyExternalPlatform {
    fn version(&self) -> &str {
        &self.engine.config().current_version
    }

    fn check(&self) -> Result<Option<Target>, String> {
        let pref_refs: Vec<&str> = self.preferred_targets.iter().map(String::as_str).collect();
        let outcome = self
            .engine
            .check_feed(self.target_platform, &pref_refs)
            .map_err(|e| e.to_string())?;
        match outcome {
            FeedOutcome::Available(cand) => {
                let url = self
                    .engine
                    .external_download_url_for(Some(&cand), &self.external_slug, false)
                    .unwrap_or_else(|| {
                        format!("https://github.com/{GITHUB_OWNER}/{GITHUB_REPO}/releases/latest")
                    });
                if let Ok(mut slot) = self.last_url.lock() {
                    *slot = Some(url.clone());
                }
                Ok(Some(Target::External {
                    version: cand.offer.version,
                    url,
                }))
            }
            FeedOutcome::UpToDate
            | FeedOutcome::NotModified
            | FeedOutcome::RolloutDeferred { .. }
            | FeedOutcome::NoTarget => Ok(None),
        }
    }

    fn stage(&self, _report: Report<'_>) -> Result<(), String> {
        Err(
            "In-place binary swap requires an unpacked, AppImage, .app, or installed Radar build."
                .to_owned(),
        )
    }

    fn install(&self) -> Result<(), String> {
        Err("In-place binary swap is not available for standalone binaries.".to_owned())
    }

    fn external(&self) -> bool {
        true
    }

    fn external_install(&self, url: &str) -> Result<(), String> {
        rune_update::platform::open_external_with_hooks(url, self.hooks.as_ref(), |_| {
            Err("No system browser launcher available".to_owned())
        })
    }

    fn external_install_system(&self, url: &str) -> Result<(), String> {
        let launcher = SystemUrlLauncher;
        launcher.open_url(url)
    }

    fn fallback_download_url(&self) -> Option<String> {
        self.last_url.lock().ok().and_then(|s| s.clone())
    }

    fn has_staged(&self) -> bool {
        false
    }

    fn cancel_in_flight(&self) {
        self.engine.cancel_in_flight();
    }

    fn resolve_feed_channel(
        &self,
        channel: &str,
        switch: ChannelSwitch,
        feed: Option<&Arc<dyn Feed>>,
    ) -> Option<Result<Arc<dyn Feed>, String>> {
        Some(
            self.engine
                .resolve_feed_channel(channel, switch, feed)
                .map_err(|e| e.to_string()),
        )
    }

    fn set_feed_channel(
        &self,
        channel: &str,
        switch: ChannelSwitch,
        feed: Option<Arc<dyn Feed>>,
    ) -> Result<(), String> {
        self.engine
            .set_feed_channel(channel, switch, feed)
            .map_err(|e| e.to_string())
    }
}

/// Builds the OS-native [`Platform`] backend wrapped in [`DeferredHandoffPlatform`], returning
/// `None` only when the process is externally managed (Snap, Flatpak, Nix, MSIX).
#[allow(clippy::too_many_arguments)]
pub fn build_native_platform(
    exe: &Path,
    updater_cfg: UpdaterConfig,
    key_set: SigningKeySet,
    feed: Arc<dyn Feed>,
    transport: Arc<dyn Transport>,
    store: Arc<dyn UpdateStore>,
    hooks: Arc<dyn UpdateHooks>,
    pending_handoff: Arc<Mutex<Option<PendingUpdateHandoff>>>,
) -> Option<Arc<dyn Platform>> {
    #[cfg(target_os = "linux")]
    if rune_update::linux::detect::is_externally_managed(exe) {
        return None;
    }
    #[cfg(target_os = "windows")]
    if rune_update::windows::is_externally_managed() {
        return None;
    }

    let engine = Arc::new(
        UpdateEngine::new(updater_cfg.clone(), feed, transport, store).with_signing_keys(key_set),
    );

    #[cfg(target_os = "linux")]
    let native: Option<Arc<dyn Platform>> = {
        let linux_cfg = radar_linux_update_config(&updater_cfg);
        rune_update::linux::Linux::with_engine(
            exe,
            linux_cfg,
            Arc::clone(&engine),
            Arc::clone(&hooks),
        )
        .map(|p| Arc::new(p) as Arc<dyn Platform>)
    };

    #[cfg(target_os = "macos")]
    let native: Option<Arc<dyn Platform>> = {
        let arch = TargetArch::current().unwrap_or(TargetArch::Aarch64);
        let mac_cfg = rune_update::macos::MacUpdateConfig {
            preferred_targets: macos_preferred_targets(arch),
            ..rune_update::macos::MacUpdateConfig::default()
        };
        rune_update::macos::MacPlatform::with_engine(
            exe,
            updater_cfg,
            mac_cfg,
            Arc::clone(&engine),
            Arc::clone(&hooks),
        )
        .map(|p| Arc::new(p) as Arc<dyn Platform>)
    };

    #[cfg(target_os = "windows")]
    let native: Option<Arc<dyn Platform>> = {
        let channel = updater_cfg
            .feed_channel
            .parse::<UpdateChannel>()
            .unwrap_or(UpdateChannel::Stable);
        let opts = rune_update::windows::WindowsOptions {
            product: Some(radar_windows_product_spec(
                &updater_cfg.current_version,
                channel,
            )),
            ..rune_update::windows::WindowsOptions::default()
        };
        rune_update::windows::WindowsPlatform::with_engine(
            exe,
            Arc::clone(&engine),
            Some(Arc::clone(&hooks)),
            opts,
        )
        .map(|p| p as Arc<dyn Platform>)
    };

    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    let native: Option<Arc<dyn Platform>> = None;

    let inner: Arc<dyn Platform> = native
        .unwrap_or_else(|| Arc::new(CheckOnlyExternalPlatform::for_current_host(engine, hooks)));
    Some(Arc::new(DeferredHandoffPlatform::new(
        inner,
        pending_handoff,
    )))
}

/// UI-facing snapshot of the in-app self-updater state rendered in Settings.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum UpdateUiStatus {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Downloading {
        version: String,
        downloaded: u64,
        total: u64,
        step: &'static str,
    },
    Ready {
        version: String,
    },
    DownloadRequired {
        version: String,
        url: Option<String>,
    },
    AwaitingQuit {
        version: String,
    },
    Installing {
        version: String,
    },
    Disabled {
        reason: String,
    },
    Error {
        message: String,
    },
}

impl UpdateUiStatus {
    pub fn is_busy(&self) -> bool {
        matches!(
            self,
            Self::Checking
                | Self::Downloading { .. }
                | Self::AwaitingQuit { .. }
                | Self::Installing { .. }
        )
    }

    pub fn target_version(&self) -> Option<&str> {
        match self {
            Self::Downloading { version, .. }
            | Self::Ready { version }
            | Self::DownloadRequired { version, .. }
            | Self::AwaitingQuit { version }
            | Self::Installing { version } => Some(version.as_str()),
            _ => None,
        }
    }

    pub fn summary_line(&self, current_version: &str) -> String {
        match self {
            Self::Idle => format!("Running v{current_version}"),
            Self::Checking => "Checking for updates…".to_owned(),
            Self::UpToDate => format!("Up to date (v{current_version})"),
            Self::Downloading {
                version,
                downloaded,
                total,
                step,
            } => {
                let verb = match *step {
                    "patching" => "Applying binary delta",
                    "unpacking" => "Unpacking update",
                    "verifying" => "Verifying signature & SHA-256",
                    _ => "Downloading",
                };
                if *total > 0 {
                    let pct = ((*downloaded as f64 / *total as f64) * 100.0).clamp(0.0, 100.0);
                    format!(
                        "{verb} v{version} · {} / {} ({:.0}%)",
                        format_update_bytes(*downloaded),
                        format_update_bytes(*total),
                        pct
                    )
                } else {
                    format!("{verb} v{version}…")
                }
            }
            Self::Ready { version } => {
                format!("v{version} verified and ready to install on restart")
            }
            Self::DownloadRequired { version, .. } => {
                format!("v{version} is available for manual download")
            }
            Self::AwaitingQuit { version } => {
                format!("Waiting to save changes before updating to v{version}…")
            }
            Self::Installing { version } => format!("Preparing swap to v{version}…"),
            Self::Disabled { reason } => reason.clone(),
            Self::Error { message } => format!("Update check failed: {message}"),
        }
    }
}

/// Formats a byte count concisely for updater download progress displays.
pub fn format_update_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= MIB {
        format!("{:.1} MB", b / MIB)
    } else if b >= KIB {
        format!("{:.0} KB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

/// Result of polling [`DesktopUpdater`] from the Rune UI loop.
#[derive(Debug, Default)]
pub struct UpdaterPollOutcome {
    pub changed: bool,
    pub handoff_quit: bool,
    pub relaunch: bool,
    pub cancel_quit: bool,
    pub toast_error: Option<String>,
}

/// Off-UI self-updater controller owned by `AppState` (absent in headless or suppressed runs).
pub struct DesktopUpdater {
    service: UpdaterService,
    pending_handoff: Arc<Mutex<Option<PendingUpdateHandoff>>>,
    notes_slot: ReleaseNotesSlot,
    pending_checks: Vec<Ticket>,
    pending_installs: Vec<Ticket>,
    channel: UpdateChannel,
    custom_server_url: String,
    status: UpdateUiStatus,
    release_notes: Option<(String, String)>,
}

impl DesktopUpdater {
    /// Starts the live off-UI `rune-update` service unless suppressed by [`evaluate_start_policy`].
    #[allow(clippy::too_many_arguments)]
    pub fn start_live(
        headless: bool,
        channel: UpdateChannel,
        auto_check: bool,
        custom_server_url: String,
        updates_dir: PathBuf,
        pending_handoff: Arc<Mutex<Option<PendingUpdateHandoff>>>,
        quit_requester: QuitRequester,
        waker: Arc<dyn Fn() + Send + Sync>,
    ) -> Option<Self> {
        let decision = evaluate_start_policy(headless);
        if !decision.allowed() {
            tracing::info!(
                ?decision,
                "in-app self-updater suppressed by process policy"
            );
            return None;
        }
        let exe = std::env::current_exe().ok()?;
        let key_set = radar_signing_key_set();
        let cfg = radar_updater_config(channel, auto_check, Some(updates_dir.clone()), &key_set);
        let notes_slot: ReleaseNotesSlot = Arc::new(Mutex::new(None));
        let primary_url = resolve_primary_server_url(&custom_server_url);
        let feed: Arc<dyn Feed> = Arc::new(RadarUpdateFeed::new(
            primary_url,
            channel.as_str(),
            Arc::clone(&notes_slot),
        ));
        let store: Arc<dyn UpdateStore> =
            Arc::new(FileUpdateStore::new(updates_dir.join("updater-state.json")));
        let transport: Arc<dyn Transport> = Arc::new(UreqTransport::new());
        let hooks: Arc<dyn UpdateHooks> = Arc::new(RadarUpdateHooks);
        let handoff_for_make = Arc::clone(&pending_handoff);
        let cfg_for_make = cfg.clone();
        let store_for_make = Arc::clone(&store);
        let hooks_for_make = Arc::clone(&hooks);
        let make: MakePlatform = Box::new(move || {
            build_native_platform(
                &exe,
                cfg_for_make,
                key_set,
                feed,
                transport,
                store_for_make,
                hooks_for_make,
                handoff_for_make,
            )
        });
        Some(Self::start_with_components(
            &cfg,
            channel,
            custom_server_url,
            make,
            Some(store),
            Some(hooks),
            Some(quit_requester),
            Some(waker),
            pending_handoff,
            notes_slot,
        ))
    }

    /// Testable constructor wiring explicit `MakePlatform`, store, hooks, quit requester, and waker.
    #[allow(clippy::too_many_arguments)]
    pub fn start_with_components(
        cfg: &UpdaterConfig,
        channel: UpdateChannel,
        custom_server_url: String,
        make: MakePlatform,
        store: Option<Arc<dyn UpdateStore>>,
        hooks: Option<Arc<dyn UpdateHooks>>,
        quit_requester: Option<QuitRequester>,
        waker: Option<Arc<dyn Fn() + Send + Sync>>,
        pending_handoff: Arc<Mutex<Option<PendingUpdateHandoff>>>,
        notes_slot: ReleaseNotesSlot,
    ) -> Self {
        let service = UpdaterService::start(cfg, make, store, hooks, quit_requester, waker);
        Self {
            service,
            pending_handoff,
            notes_slot,
            pending_checks: Vec::new(),
            pending_installs: Vec::new(),
            channel,
            custom_server_url,
            status: UpdateUiStatus::Idle,
            release_notes: None,
        }
    }

    pub fn status(&self) -> &UpdateUiStatus {
        &self.status
    }

    pub fn release_notes(&self) -> Option<(&str, &str)> {
        self.release_notes
            .as_ref()
            .map(|(v, n)| (v.as_str(), n.as_str()))
    }

    pub fn check_now(&mut self) -> Ticket {
        self.status = UpdateUiStatus::Checking;
        let ticket = self.service.check();
        self.pending_checks.push(ticket);
        ticket
    }

    pub fn install_now(&mut self) -> Ticket {
        let ticket = self.service.install();
        self.pending_installs.push(ticket);
        ticket
    }

    pub fn set_auto_check(&mut self, enabled: bool) {
        self.service.set_auto_check_enabled(enabled);
    }

    pub fn set_app_focused(&mut self, focused: bool) {
        self.service.set_app_focused(focused);
    }

    pub fn switch_channel(&mut self, next: UpdateChannel) -> Ticket {
        let allow_downgrade = self.channel == UpdateChannel::Beta && next == UpdateChannel::Stable;
        self.channel = next;
        let primary_url = resolve_primary_server_url(&self.custom_server_url);
        let policy = if allow_downgrade {
            VersionPolicy::Different
        } else {
            VersionPolicy::SemverNewer
        };
        let replacement: Arc<dyn Feed> = Arc::new(
            RadarUpdateFeed::new(primary_url, next.as_str(), Arc::clone(&self.notes_slot))
                .with_version_policy(policy),
        );
        self.status = UpdateUiStatus::Checking;
        let ticket = self.service.set_feed_channel_with(
            next.as_str(),
            ChannelSwitch { allow_downgrade },
            Some(replacement),
        );
        self.pending_checks.push(ticket);
        ticket
    }

    pub fn set_custom_server_url(&mut self, next_url: String) -> Ticket {
        self.custom_server_url = next_url;
        let primary_url = resolve_primary_server_url(&self.custom_server_url);
        let replacement: Arc<dyn Feed> = Arc::new(RadarUpdateFeed::new(
            primary_url,
            self.channel.as_str(),
            Arc::clone(&self.notes_slot),
        ));
        let ticket = self.service.set_feed_channel_with(
            self.channel.as_str(),
            ChannelSwitch {
                allow_downgrade: false,
            },
            Some(replacement),
        );
        self.pending_checks.push(ticket);
        ticket
    }

    pub fn approve_pending_quit(&mut self) {
        if let Some(attempt) = self.service.pending_quit_consent() {
            self.service.approve_quit(attempt);
        }
    }

    pub fn cancel_pending_quit(&mut self) {
        if let Some(attempt) = self.service.pending_quit_consent() {
            self.service.cancel_quit(attempt);
        }
    }

    /// Drains worker messages and updates [`Self::status`] and verified [`Self::release_notes`].
    pub fn poll(&mut self) -> UpdaterPollOutcome {
        let prev_status = self.status.clone();
        let prev_notes = self.release_notes.clone();
        let mut outcome = UpdaterPollOutcome::default();

        let _ = self.service.poll();

        if let Some(err) = self.service.take_apply_error() {
            outcome.toast_error = Some(format!("Previous update failed to apply: {err}"));
        }

        let mut remaining_checks = Vec::new();
        for t in self.pending_checks.drain(..) {
            if let Some(ans) = self.service.take_answer(t) {
                if let Answer::Checked(View::Error(msg)) = ans {
                    outcome.toast_error = Some(format!("Update check failed: {msg}"));
                }
            } else {
                remaining_checks.push(t);
            }
        }
        self.pending_checks = remaining_checks;

        let mut remaining_installs = Vec::new();
        for t in self.pending_installs.drain(..) {
            if let Some(ans) = self.service.take_answer(t) {
                if let Answer::Installed(Err(msg)) = ans {
                    outcome.toast_error = Some(format!("Update install failed: {msg}"));
                }
            } else {
                remaining_installs.push(t);
            }
        }
        self.pending_installs = remaining_installs;

        if self.service.take_handoff_quit() {
            outcome.handoff_quit = true;
            outcome.relaunch = self.service.relaunches();
        }

        let snap = self.service.snapshot().clone();
        let has_handoff = self
            .pending_handoff
            .lock()
            .ok()
            .is_some_and(|slot| slot.is_some());

        self.status = match snap.state {
            View::Starting | View::Idle => UpdateUiStatus::Idle,
            View::Disabled => UpdateUiStatus::Disabled {
                reason: "Updates are managed externally for this installation".to_owned(),
            },
            View::UpToDate => {
                self.release_notes = None;
                UpdateUiStatus::UpToDate
            }
            View::Checking => UpdateUiStatus::Checking,
            View::Downloading(version) => {
                let (downloaded, total, step) = snap
                    .progress
                    .map(|p| (p.downloaded, p.total, p.step.as_str()))
                    .unwrap_or((0, 0, StageStep::Downloading { delta: false }.as_str()));
                self.sync_verified_notes_for(&version);
                UpdateUiStatus::Downloading {
                    version,
                    downloaded,
                    total,
                    step,
                }
            }
            View::Ready(version) => {
                self.sync_verified_notes_for(&version);
                UpdateUiStatus::Ready { version }
            }
            View::DownloadRequired(version) => {
                self.sync_verified_notes_for(&version);
                UpdateUiStatus::DownloadRequired { version, url: None }
            }
            View::Installing(version) => {
                self.sync_verified_notes_for(&version);
                if has_handoff || outcome.handoff_quit {
                    UpdateUiStatus::Installing { version }
                } else {
                    UpdateUiStatus::AwaitingQuit { version }
                }
            }
            View::Installed(version) => UpdateUiStatus::Ready { version },
            View::Error(message) => {
                outcome.cancel_quit = true;
                UpdateUiStatus::Error { message }
            }
        };

        outcome.changed = self.status != prev_status
            || self.release_notes != prev_notes
            || outcome.handoff_quit
            || outcome.toast_error.is_some();
        outcome
    }

    fn sync_verified_notes_for(&mut self, version: &str) {
        if let Ok(slot) = self.notes_slot.lock()
            && let Some((ref ver, ref notes)) = *slot
            && ver == version
        {
            self.release_notes = Some((ver.clone(), notes.clone()));
        }
    }

    pub fn quitting(&mut self) -> bool {
        let started = self.service.quitting();
        self.service.finish_quit();
        started
    }

    pub fn take_pending_handoff(&self) -> Option<PendingUpdateHandoff> {
        self.pending_handoff
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
    }
}

/// Converts a [`QuitDecision`] helper for callers wiring `AppHandle::request_quit_then`.
pub const fn quit_decision_from_approved(approved: bool) -> QuitDecision {
    if approved {
        QuitDecision::Approved
    } else {
        QuitDecision::Cancelled
    }
}

use crate::apply_rules::{ApplyAction, ApplyRule, AutoSubmitMode};
use crate::browser_fallback::{
    DEFAULT_MOLI_PROCESS_TIMEOUT_SECS, DEFAULT_MOLI_READINESS_TIMEOUT_SECS,
};
use crate::model::{
    AnalyticsTimeRange, AnalyticsTimezone, BackupCadence, DEFAULT_BACKUP_RETENTION_COUNT,
    DEFAULT_CLEANUP_CUTOFF_DAYS, DEFAULT_NOTIFICATION_BATCH_THRESHOLD,
    DEFAULT_TRACKED_EVENT_RETENTION_DAYS, DEFAULT_UI_ZOOM, FilterProfile, HistoryAutoPruneSchedule,
    ListingSourceMode, MonitoringMode, NotificationClickAction, Platform, QuietHoursConfig,
    ThemeMode, UpdateChannel,
};
use crate::persona::FreelancerPersona;
use crate::proposal::{
    DEFAULT_PROPOSAL_AUTO_SYNC_ENABLED, DEFAULT_PROPOSAL_AUTO_SYNC_INTERVAL_MINS,
    DEFAULT_PROPOSAL_POST_PREFILL_DELAY_SECS, DraftingModelConfig, EstimateModelConfig,
    ScoringModelConfig,
};
use crate::proxy::ProxyMode;
use crate::scoring::{
    DEFAULT_HIGH_SCORE_THRESHOLD, DEFAULT_MID_SCORE_THRESHOLD, DEFAULT_WEIGHT_BUDGET,
    DEFAULT_WEIGHT_CLIENT_TRUST, DEFAULT_WEIGHT_FIT,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

fn default_moli_enabled() -> bool {
    true
}

fn default_moli_readiness_timeout_secs() -> u64 {
    DEFAULT_MOLI_READINESS_TIMEOUT_SECS
}

fn default_moli_process_timeout_secs() -> u64 {
    DEFAULT_MOLI_PROCESS_TIMEOUT_SECS
}

fn default_high_score_threshold() -> u8 {
    DEFAULT_HIGH_SCORE_THRESHOLD
}

fn default_mid_score_threshold() -> u8 {
    DEFAULT_MID_SCORE_THRESHOLD
}

fn default_weight_client_trust() -> u8 {
    DEFAULT_WEIGHT_CLIENT_TRUST
}

fn default_weight_fit() -> u8 {
    DEFAULT_WEIGHT_FIT
}

fn default_weight_budget() -> u8 {
    DEFAULT_WEIGHT_BUDGET
}

fn default_true() -> bool {
    true
}

fn default_notification_batch_threshold() -> u32 {
    DEFAULT_NOTIFICATION_BATCH_THRESHOLD
}

fn default_proposal_auto_sync_enabled() -> bool {
    DEFAULT_PROPOSAL_AUTO_SYNC_ENABLED
}

fn default_proposal_auto_sync_interval_mins() -> u32 {
    DEFAULT_PROPOSAL_AUTO_SYNC_INTERVAL_MINS
}

fn default_proposal_post_prefill_delay_secs() -> u32 {
    DEFAULT_PROPOSAL_POST_PREFILL_DELAY_SECS
}

fn default_ui_zoom() -> f32 {
    DEFAULT_UI_ZOOM
}

fn default_cleanup_cutoff_days() -> u32 {
    DEFAULT_CLEANUP_CUTOFF_DAYS
}

fn default_tracked_event_retention_days() -> u32 {
    DEFAULT_TRACKED_EVENT_RETENTION_DAYS
}

fn default_backup_retention_count() -> u32 {
    DEFAULT_BACKUP_RETENTION_COUNT
}

/// Current schema version for desktop settings JSON export/import (#28).
pub const SETTINGS_EXPORT_SCHEMA_VERSION: u32 = 1;

/// Maximum permitted settings import JSON payload size (1 MiB, #28).
pub const MAX_SETTINGS_IMPORT_BYTES: usize = 1024 * 1024;

/// Preset cutoff windows (in days, evaluated against `scraped_at`) for safe history cleanup (#28).
pub const HISTORY_CLEANUP_PRESETS: [u32; 4] = [30, 60, 90, 180];

/// Per-platform desktop preferences included in `SettingsExport` (#11, #26, #28, #82).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformPreferenceExport {
    pub platform: Platform,
    pub enabled: bool,
    #[serde(default)]
    pub alerts_muted: bool,
    #[serde(default)]
    pub listing_source_mode: ListingSourceMode,
    #[serde(default)]
    pub auto_submit_enabled: bool,
    #[serde(default)]
    pub auto_apply_on_arrival_enabled: bool,
}

/// Versioned desktop settings JSON payload (#28).
///
/// Strictly omits all credentials (including proxy authentication), `SecretStore` entries,
/// API keys, cookies, browser pairing state, `server_base_url`, custom `update_server_url`,
/// machine-specific `moli_path`, `preferred_browser`, and `backup_dir`, window geometry,
/// and `proposal_sync_state`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SettingsExport {
    pub schema_version: u32,
    pub exported_at: DateTime<Utc>,
    pub theme_mode: ThemeMode,
    pub alerts_paused: bool,
    pub quiet_hours_config: QuietHoursConfig,
    pub monitoring_mode: MonitoringMode,
    pub platform_preferences: Vec<PlatformPreferenceExport>,
    pub filter_profiles: Vec<FilterProfile>,
    #[serde(default)]
    pub price_position_pct: u8,
    #[serde(default)]
    pub extra_days: u16,
    #[serde(default)]
    pub personas: Vec<FreelancerPersona>,
    #[serde(default)]
    pub default_persona_id: Option<String>,
    #[serde(default = "default_moli_enabled")]
    pub moli_enabled: bool,
    #[serde(default = "default_moli_readiness_timeout_secs")]
    pub moli_readiness_timeout_secs: u64,
    #[serde(default = "default_moli_process_timeout_secs")]
    pub moli_process_timeout_secs: u64,
    #[serde(default)]
    pub proxy_mode: ProxyMode,
    #[serde(default)]
    pub proxy_custom_url: Option<String>,
    #[serde(default = "default_high_score_threshold")]
    pub high_score_threshold: u8,
    #[serde(default = "default_mid_score_threshold")]
    pub mid_score_threshold: u8,
    #[serde(default = "default_weight_client_trust")]
    pub weight_client_trust: u8,
    #[serde(default = "default_weight_fit")]
    pub weight_fit: u8,
    #[serde(default = "default_weight_budget")]
    pub weight_budget: u8,
    #[serde(default = "default_true")]
    pub tracked_alerts_enabled: bool,
    #[serde(default = "default_true")]
    pub health_warnings_enabled: bool,
    #[serde(default)]
    pub coverage_gap_os_alerts: bool,
    #[serde(default = "default_true")]
    pub notification_sound_enabled: bool,
    #[serde(default = "default_true")]
    pub tray_unread_badge_enabled: bool,
    #[serde(default = "default_notification_batch_threshold")]
    pub notification_batch_threshold: u32,
    #[serde(default)]
    pub notification_click_action: NotificationClickAction,
    #[serde(default)]
    pub mute_low_quality_alerts: bool,
    #[serde(default = "default_proposal_auto_sync_enabled")]
    pub proposal_auto_sync_enabled: bool,
    #[serde(default = "default_proposal_auto_sync_interval_mins")]
    pub proposal_auto_sync_interval_mins: u32,
    #[serde(default = "default_proposal_post_prefill_delay_secs")]
    pub proposal_post_prefill_delay_secs: u32,
    #[serde(default = "default_ui_zoom")]
    pub ui_zoom: f32,
    #[serde(default)]
    pub start_minimized: bool,
    #[serde(default = "default_true")]
    pub inbox_auto_mark_read: bool,
    #[serde(default = "default_true")]
    pub inbox_show_deferred_banner: bool,
    #[serde(default)]
    pub analytics_timezone: AnalyticsTimezone,
    #[serde(default)]
    pub analytics_time_range: AnalyticsTimeRange,
    #[serde(default)]
    pub default_include_style_examples: bool,
    #[serde(default = "default_true")]
    pub close_cold_launched_tab: bool,
    #[serde(default = "default_cleanup_cutoff_days")]
    pub cleanup_cutoff_days: u32,
    #[serde(default)]
    pub history_auto_prune_schedule: HistoryAutoPruneSchedule,
    #[serde(default = "default_tracked_event_retention_days")]
    pub tracked_event_retention_days: u32,
    #[serde(default = "default_true")]
    pub auto_backup_enabled: bool,
    #[serde(default)]
    pub backup_cadence: BackupCadence,
    #[serde(default = "default_backup_retention_count")]
    pub backup_retention_count: u32,
    #[serde(default)]
    pub drafting_model_config: DraftingModelConfig,
    #[serde(default)]
    pub estimate_model_config: EstimateModelConfig,
    #[serde(default)]
    pub scoring_model_config: ScoringModelConfig,
    #[serde(default)]
    pub update_channel: UpdateChannel,
    #[serde(default = "default_true")]
    pub update_auto_check: bool,
    #[serde(default)]
    pub tuning: crate::tuning::TuningSettings,
    #[serde(default)]
    pub default_apply_action: ApplyAction,
    #[serde(default)]
    pub app_apply_action: ApplyAction,
    #[serde(default)]
    pub notification_apply_action: ApplyAction,
    #[serde(default)]
    pub app_apply_auto_submit: bool,
    #[serde(default)]
    pub notification_apply_auto_submit: bool,
    #[serde(default)]
    pub app_apply_override_rules: bool,
    #[serde(default)]
    pub notification_apply_override_rules: bool,
    #[serde(default)]
    pub apply_rules: Vec<ApplyRule>,
    #[serde(default)]
    pub auto_submit_mode: AutoSubmitMode,
    #[serde(default)]
    pub auto_submit_min_score: Option<u8>,
    #[serde(default)]
    pub auto_apply_on_arrival_enabled: bool,
    #[serde(default = "default_true")]
    pub auto_apply_respect_quiet_hours: bool,
}

/// Strategy for applying incoming `filter_profiles` during settings import (#28).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsImportMode {
    #[default]
    Merge,
    Replace,
}

/// Dry-run preview summary computed before committing a settings import (#28).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsImportPreview {
    pub schema_version: u32,
    pub exported_at: DateTime<Utc>,
    pub incoming_profile_count: usize,
    pub merge_replaced_count: usize,
    pub merge_added_count: usize,
    pub replace_added_count: usize,
    pub replace_removed_count: usize,
    pub incoming_persona_count: usize,
    pub persona_merge_replaced_count: usize,
    pub persona_merge_added_count: usize,
    pub persona_replace_added_count: usize,
    pub persona_replace_removed_count: usize,
    pub persona_merge_exceeds_limit: bool,
}

impl SettingsImportPreview {
    /// Returns `(added, replaced, removed)` counts for the selected mode.
    pub fn counts_for_mode(&self, mode: SettingsImportMode) -> (usize, usize, usize) {
        match mode {
            SettingsImportMode::Merge => (self.merge_added_count, self.merge_replaced_count, 0),
            SettingsImportMode::Replace => {
                (self.replace_added_count, 0, self.replace_removed_count)
            }
        }
    }
}

/// Result returned after committing a settings import transaction (#28).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsImportResult {
    pub mode: SettingsImportMode,
    pub preview: SettingsImportPreview,
    pub reevaluated_jobs: usize,
    pub proposal_sync_reset: bool,
}

/// Result returned after creating a WAL-safe `VACUUM INTO` backup snapshot (#28).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupResult {
    pub path: PathBuf,
    pub size_bytes: u64,
}

/// Metadata for an automatic backup snapshot discovered on disk (#84).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupSnapshotInfo {
    pub path: PathBuf,
    pub size_bytes: u64,
    pub modified_at: DateTime<Utc>,
}

/// Verified metadata returned after validating a candidate desktop backup file (#84).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupValidationInfo {
    pub path: PathBuf,
    pub size_bytes: u64,
    pub user_version: i64,
    pub table_count: usize,
}

/// Result returned after hot-swapping `DesktopStore` from a validated backup (#84).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreResult {
    pub source_path: PathBuf,
    pub safety_backup_path: Option<PathBuf>,
    pub migrated_from_version: i64,
    pub current_version: i64,
}

/// SQLite `PRAGMA auto_vacuum` mode reported by `DesktopStore` (#28).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AutoVacuumMode {
    #[default]
    None,
    Full,
    Incremental,
}

impl AutoVacuumMode {
    pub fn from_pragma_value(v: i64) -> Self {
        match v {
            1 => Self::Full,
            2 => Self::Incremental,
            _ => Self::None,
        }
    }

    pub fn display_label(self) -> &'static str {
        match self {
            Self::None => "Standard mode",
            Self::Full => "Full auto-vacuum",
            Self::Incremental => "Incremental vacuum",
        }
    }

    pub fn cleanup_space_note(self) -> &'static str {
        match self {
            Self::Incremental => {
                "Freed pages are reclaimed incrementally without blocking full rewrites."
            }
            Self::Full => "Freed pages are reclaimed automatically when rows are removed.",
            Self::None => {
                "This older database reuses freed space internally; the file size may not shrink immediately."
            }
        }
    }
}

/// Dry-run summary for desktop job history cleanup (#28).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupPreview {
    pub cutoff_days: u32,
    pub cutoff_at: DateTime<Utc>,
    pub total_jobs: usize,
    pub eligible_to_delete: usize,
    pub protected_old_count: usize,
    pub protected_bookmarked: usize,
    pub protected_applied: usize,
    pub protected_noted: usize,
    pub protected_tracked: usize,
    pub protected_proposal_linked: usize,
    pub protected_active_draft: usize,
    pub auto_vacuum: AutoVacuumMode,
}

/// Outcome returned after executing desktop job history cleanup (#28).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupResult {
    pub cutoff_days: u32,
    pub cutoff_at: DateTime<Utc>,
    pub deleted_count: usize,
    pub protected_count: usize,
    pub auto_vacuum: AutoVacuumMode,
}

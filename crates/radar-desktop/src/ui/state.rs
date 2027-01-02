use crate::actions::{
    BridgeDispatchPort, BridgeDispatchResult, ClipboardPort, FileDialogPort, MemoryClipboard,
    PrefillTransportPort, RecordingUrlLauncher, SystemFileDialog, UrlLauncher,
};
use crate::autostart::{AutostartPort, AutostartStatus, MemoryAutostart};
use crate::bridge::{BridgeRuntimeConfig, BridgeServer, BridgeServerStatus};
use crate::engine::{
    DesktopEngine, DesktopRefreshOutcome, DetailRefreshRoute, ServerConnectionState, UiDirty,
    resolve_detail_refresh_route,
};
use crate::form_limits::PrefillFormLimitsCache;
use crate::proposal_sync::{AuthFetchPort, ProposalSyncRunResult};
use crate::secrets::SecretStore;
use crate::sync_client::validate_server_url;
use crate::ui::prefill::{
    OfferEstimateAsyncResult, PrefillAlreadyAppliedDialog, PrefillAsyncResult,
    PrefillOverwriteDialog, PrefillPreviewState,
};
use crate::ui::recovery::StartupRecoveryState;
use crate::ui::scoring_actions::ScoringAsyncResult;
use crate::ui::settings_apply_rules::ApplyRuleEditorState;
use crate::ui::settings_templates::{DefaultTemplateEditorState, PersonaEditorState};
use crate::ui::unsaved::{
    DirtyEditor, PendingAction, ProfileSnapshot, PromptTemplateSnapshot, SystemPromptSnapshot,
    UnsavedChangesDialog, UnsavedEditorKind,
};
use chrono::{DateTime, Duration, Utc};
use radar_core::{
    AiSettings, ApplyAction, ApplyAuditEntry, ApplyDecisionRecord, ApplyPolicy,
    ApplyResolutionDefaults, ApplyRule, ApplyRuleMatchContext, AutoVacuumMode, BackupCadence,
    BackupResult, BackupValidationInfo, BridgeTarget, BrowserFallback, BrowserFallbackConfig,
    BrowserFallbackEnvOverrides, BrowserFallbackStatus, CleanupPreview, CoverageWarning,
    DEFAULT_AUTO_BACKUP_ENABLED, DEFAULT_BACKUP_RETENTION_COUNT, DEFAULT_CLARIFYING_TEMPLATE_BODY,
    DEFAULT_CLARIFYING_TEMPLATE_NAME, DEFAULT_CLEANUP_CUTOFF_DAYS,
    DEFAULT_GEMINI_DECISION_MODEL_ID, DEFAULT_GEMINI_MODEL_ID, DEFAULT_MOLI_PATH,
    DEFAULT_MOLI_PROCESS_TIMEOUT_SECS, DEFAULT_MOLI_READINESS_TIMEOUT_SECS,
    DEFAULT_NOTIFICATION_BATCH_THRESHOLD, DEFAULT_PROPOSAL_AUTO_SYNC_INTERVAL_MINS,
    DEFAULT_PROPOSAL_POST_PREFILL_DELAY_SECS, DEFAULT_SHORT_TEMPLATE_BODY,
    DEFAULT_SHORT_TEMPLATE_NAME, DEFAULT_SYSTEM_PROMPT_NAME, DEFAULT_SYSTEM_PROMPT_TEXT,
    DEFAULT_TEMPLATE_BODY, DEFAULT_TEMPLATE_NAME, DEFAULT_TRACKED_EVENT_RETENTION_DAYS,
    DEFAULT_UI_ZOOM, DEFAULT_UPDATE_AUTO_CHECK, DefaultTemplate, DesktopJob, DetailFetchStatus,
    DraftStatus, DryRunReport, ExecutionMode, FilterProfile, FreelancerProfile,
    GEMINI_DEFAULT_MAX_OUTPUT_TOKENS, HealthStatus, HistoryAutoPruneSchedule, HttpTransport,
    JobCategory, JobOfferEstimate, JobSource, KeywordMode, ListingSourceMode, LocalScraperEntry,
    MOLI_INSTALL_CMD_UNIX, MOLI_INSTALL_CMD_WINDOWS, MonitoringMode, NotificationClickAction,
    NotificationPreferences, NotificationState, Platform, PlatformHealth, PrefillPricingConfig,
    ProjectType, ProjectTypeFilter, PromptTemplate, ProposalDraft, ProposalOrigin, ProposalOutcome,
    ProposalRecord, ProposalStatus, ProposalSyncAuthStatus, ProposalSyncState, ProxyConfig,
    ProxyCredentials, ProxyMode, QuietHoursConfig, ResolvedApplySettings, RestoreResult, ScoreTier,
    ScrapedJob, ServerConfig, ServerHealthSnapshot, ServerTuning, SettingsExport,
    SettingsImportMode, SettingsImportPreview, SystemPrompt, ThemeMode, TrackedCheckResponse,
    TrackedEvent, TrackedJob, TrackedSnapshot, TrackingState, TuningSettings, UpdateChannel,
    check_tracking_manual_cooldown_with_secs, clamp_moli_timeouts, clamp_ui_zoom, dry_run_profile,
    evaluate_compiled_profiles, is_within_cairo_window, normalize_moli_path,
    render_sanitized_health_report_json, resolve_apply_settings, select_reusable_draft_for_job,
    strip_proxy_credentials, validate_backup_retention_count, validate_cleanup_cutoff_days,
    validate_hhmm_pair, validate_moli_timeouts, validate_notification_batch_threshold,
    validate_proxy_url, validate_tracked_event_retention_days, validate_ui_zoom,
    validate_update_server_url,
};
use radar_storage::{
    AnalyticsExtraInputs, AnalyticsQuery, AnalyticsReport, AnalyticsScope, AnalyticsTimeRange,
    AnalyticsTimezone, AutomationAuditSummary, BreakdownDimension, ClientHistorySummary,
    DesktopStore, InboxCounts, InboxTabCounts, JobListFilter, JobListQuery, JobPage, JobPageCursor,
    JobRowProjection, JobTrackedFilter, PlatformPreference, PostingTimeMode, ProfilePipelineRow,
    SyncState, TrendMode, build_analytics_report_in_memory, build_search_text_norm,
    compute_client_history_in_memory, default_backup_dir_for_db, normalize_note,
    parse_search_query, parse_settings_import_json, restore_backup_into_path,
    validate_desktop_backup,
};
pub use radar_storage::{JobQualityFilter as QualityTierFilter, JobSortOrder as InboxSortOrder};
use rune::{TextEdit, Tx, WakeKey};
use rune_kit::shell::PaneState;
use rune_kit::{SelectState, SortDir, TableState, ToastEffect, ToastEvent, ToastStack};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

/// Default bounded page size for SQLite keyset-paginated job views (#148).
pub const DEFAULT_JOBS_PAGE_SIZE: usize = 100;
/// Auto-dismiss duration for transient action toasts.
pub const TOAST_TIMEOUT_SECS: f64 = 3.2;
/// Scroll-top tolerance in logical pixels for treating the Inbox list as idle at the top (#34).
pub const LIST_AT_TOP_THRESHOLD_PX: f32 = 4.0;
/// Debounce interval for `#30` private job note auto-save (#35).
pub const NOTE_AUTOSAVE_DEBOUNCE_SECS: f64 = 0.6;
const TOAST_WAKE_KEY: WakeKey = WakeKey::new(0x5241_4441_5200_0001);
const NOTE_WAKE_KEY: WakeKey = WakeKey::new(0x5241_4441_5200_0002);
const PROPOSAL_NOTE_WAKE_KEY: WakeKey = WakeKey::new(0x5241_4441_5200_0003);
const WINDOW_STATE_WAKE_KEY: WakeKey = WakeKey::new(0x5241_4441_5200_0004);

/// Completed background result for a manual/automatic proposal sync run (`#13`).
pub enum ProposalSyncAsyncEvent {
    Finished {
        platform: Platform,
        result: Result<ProposalSyncRunResult, String>,
    },
}

/// Inline private-note auto-save state (#30 / #35).
/// Deferred Inbox arrivals stay paused during `Unsaved`, `Saving`, and `SaveFailed` even after blur.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NoteSaveState {
    #[default]
    Clean,
    Unsaved,
    Saving,
    Saved,
    SaveFailed,
}

/// Returns `true` when live incoming jobs must be buffered behind the Inbox "N new jobs" banner
/// instead of immediately reflowing the visible list (#34).
pub fn should_defer_new_arrivals(s: &AppState) -> bool {
    if !s.inbox_show_deferred_banner {
        return false;
    }
    !s.list_at_top
        || s.has_open_modal()
        || s.inline_editor_focused
        || s.search_query.focused
        || matches!(
            s.note_save_state,
            NoteSaveState::Unsaved | NoteSaveState::Saving | NoteSaveState::SaveFailed
        )
}

/// Async completion payloads for UI-initiated project tracking actions (#18).
pub enum TrackedAsyncOutcome {
    Toggled {
        key: String,
        result: Result<(Box<TrackedJob>, bool), String>,
    },
    Checked {
        key: String,
        result: Result<Box<TrackedCheckResponse>, String>,
    },
}

/// Primary sidebar navigation items.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SidebarView {
    Inbox,
    Bookmarked,
    Notes,
    Applications,
    Tracked,
    Analytics,
}

/// Identifies a note backing item on the Notes page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NoteEntryRef {
    Job(i64),
    Proposal(i64),
}

/// Projected row for the Notes page list & detail panes.
#[derive(Debug, Clone)]
pub struct NoteEntrySummary {
    pub id: NoteEntryRef,
    pub platform: Platform,
    pub external_id: String,
    pub title: String,
    pub note_text: String,
    pub is_sent: bool,
    pub sort_ts: DateTime<Utc>,
    pub meta_line: String,
    pub open_url: Option<String>,
}

/// Section tab active inside the redesigned Analytics view (Concept A).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AnalyticsTab {
    #[default]
    Overview,
    Market,
    Profiles,
    Applications,
}

/// Independent state backing the read-only Analytics view (#17, #9).
pub struct AnalyticsState {
    pub tab: AnalyticsTab,
    pub filter_menu_open: bool,
    pub profiles_dropdown_open: bool,
    pub profiles_search: TextEdit,
    pub time_range: AnalyticsTimeRange,
    pub scope: AnalyticsScope,
    /// Enabled filter profile IDs to match (empty = all enabled profiles).
    pub profile_ids: Vec<i64>,
    /// Independent from `AppState::platform_filters` so Inbox Sources never couples with Analytics.
    pub platforms: Vec<Platform>,
    pub trend_mode: TrendMode,
    pub posting_time_mode: PostingTimeMode,
    pub breakdown_dimension: BreakdownDimension,
    pub report: Option<AnalyticsReport>,
    pub loading: bool,
    pub error: Option<String>,
    /// Monotonic generation ID used to discard stale background query results.
    pub generation_id: u64,
    pub async_result: AnalyticsAsyncResultSlot,
    pub profile_table_state: TableState,
    pub sorted_profiles: Vec<ProfilePipelineRow>,
    pub trend_hover: Option<usize>,
    pub budget_hover: Option<usize>,
    pub posting_hover: Option<usize>,
    pub category_hover: Option<usize>,
    pub skill_hover: Option<usize>,
    pub speed_hover: Option<usize>,
    pub avg_offer_hover: Option<usize>,
}

impl AnalyticsState {
    pub fn new() -> Self {
        let mut profile_table_state = TableState::new();
        profile_table_state.set_sort("matched", SortDir::Descending);
        Self {
            tab: AnalyticsTab::default(),
            filter_menu_open: false,
            profiles_dropdown_open: false,
            profiles_search: TextEdit::new(""),
            time_range: AnalyticsTimeRange::default(),
            scope: AnalyticsScope::default(),
            profile_ids: Vec::new(),
            platforms: Vec::new(),
            trend_mode: TrendMode::default(),
            posting_time_mode: PostingTimeMode::default(),
            breakdown_dimension: BreakdownDimension::default(),
            report: None,
            loading: false,
            error: None,
            generation_id: 0,
            async_result: Arc::new(Mutex::new(None)),
            profile_table_state,
            sorted_profiles: Vec::new(),
            trend_hover: None,
            budget_hover: None,
            posting_hover: None,
            category_hover: None,
            skill_hover: None,
            speed_hover: None,
            avg_offer_hover: None,
        }
    }

    pub fn sync_table_rows(&mut self) {
        let Some(report) = &self.report else {
            self.sorted_profiles.clear();
            self.profile_table_state.clear_selection();
            return;
        };
        let mut rows = report.profiles.clone();
        let (sort_col, sort_dir) = self
            .profile_table_state
            .sort()
            .unwrap_or(("matched", SortDir::Descending));
        sort_profile_pipeline_rows(&mut rows, sort_col, sort_dir);
        self.sorted_profiles = rows;
        self.profile_table_state.clear_selection();
        for &pid in &report.query.profile_ids {
            self.profile_table_state.select(pid.to_string());
        }
    }
}

impl Default for AnalyticsState {
    fn default() -> Self {
        Self::new()
    }
}

pub fn sort_profile_pipeline_rows(rows: &mut [ProfilePipelineRow], col: &str, dir: SortDir) {
    rows.sort_by(|a, b| {
        // Always keep disabled profiles pinned at the bottom of the table (#17).
        b.enabled.cmp(&a.enabled).then_with(|| {
            let ord = match col {
                "profile" => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
                "matched" => a.matched.cmp(&b.matched),
                "match_pct" => a
                    .match_rate_pct
                    .unwrap_or(-1.0)
                    .total_cmp(&b.match_rate_pct.unwrap_or(-1.0)),
                "read" => a.read.cmp(&b.read),
                "bookmarked" => a.bookmarked.cmp(&b.bookmarked),
                "proposals" => a.proposals.cmp(&b.proposals),
                _ => a.matched.cmp(&b.matched),
            };
            let sorted = dir.apply(ord);
            if sorted.is_eq() {
                a.name.cmp(&b.name)
            } else {
                sorted
            }
        })
    });
}

/// Filter pills displayed directly under search on the Inbox view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InboxTab {
    Inbox,
    Unread,
}

/// Filter pills displayed directly under search on the Tracked view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TrackedTab {
    #[default]
    Active,
    Stopped,
}

/// Two tabs inside the unified Applications sidebar view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ApplicationsTab {
    #[default]
    Sent,
    Drafts,
}

/// Editable state backing the Propose modal.
/// Every saved item auto-saves as a Draft on close when non-empty.
pub struct ProposalComposerState {
    pub job_id: i64,
    pub platform: Platform,
    pub external_job_id: String,
    pub job_title: String,
    pub draft_id: Option<i64>,
    pub mode: ExecutionMode,
    pub bridge_target: BridgeTarget,
    pub system_prompt_id: Option<i64>,
    pub template_id: Option<i64>,
    pub persona_id: Option<String>,
    pub include_style_examples: bool,
    pub selected_example_ids: Vec<i64>,
    pub body: TextEdit,
    pub bid_input: TextEdit,
    pub days_input: TextEdit,
    pub formula_bid_hint: Option<String>,
    pub formula_days_hint: Option<String>,
    pub user_edited: bool,
    pub generating: bool,
    pub in_flight_seq: Option<u64>,
    pub preview_prompt: String,
    pub rule_summary: String,
}

/// Captured metadata for an active `Propose` generation (#35).
/// Closing `Propose` mid-generation never shows a blocking Save/Discard/Stay dialog;
/// the pending request finishes silently in the background and saves to `Drafts`.
#[derive(Debug, Clone)]
pub struct InFlightDraftMeta {
    pub seq: u64,
    pub job_id: i64,
    pub platform: Platform,
    pub external_job_id: String,
    pub draft_id: Option<i64>,
    pub mode: ExecutionMode,
    pub provider: Option<String>,
    pub model_name: Option<String>,
    pub system_prompt_id: Option<i64>,
    pub prompt_template_id: Option<i64>,
    pub prompt_snapshot: Option<String>,
    pub style_example_ids: Vec<i64>,
    pub persona_id: Option<String>,
    pub persona_name: Option<String>,
    pub suggested_bid: Option<f64>,
    pub suggested_days: Option<u32>,
    pub user_edited: bool,
}

/// Focused editor modal state for creating or editing a `SystemPrompt`.
pub struct SystemPromptEditorState {
    pub id: Option<i64>,
    pub name: TextEdit,
    pub body: TextEdit,
    pub is_default: bool,
    pub error: Option<String>,
    pub dirty: DirtyEditor<SystemPromptSnapshot>,
}

impl SystemPromptEditorState {
    pub fn normalized_snapshot(&self) -> SystemPromptSnapshot {
        SystemPromptSnapshot {
            name: self.name.text.trim().to_string(),
            body: self.body.text.trim().to_string(),
            is_default: self.is_default,
        }
    }

    pub fn is_dirty(&self) -> bool {
        self.normalized_snapshot() != *self.dirty.saved()
    }
}

/// Focused editor modal state for creating or editing a `PromptTemplate`.
pub struct PromptTemplateEditorState {
    pub id: Option<i64>,
    pub name: TextEdit,
    pub category: TextEdit,
    pub system_prompt_id: Option<i64>,
    pub body: TextEdit,
    pub error: Option<String>,
    pub dirty: DirtyEditor<PromptTemplateSnapshot>,
}

impl PromptTemplateEditorState {
    pub fn normalized_snapshot(&self) -> PromptTemplateSnapshot {
        PromptTemplateSnapshot {
            name: self.name.text.trim().to_string(),
            category: self.category.text.trim().to_string(),
            system_prompt_id: self.system_prompt_id,
            body: self.body.text.trim().to_string(),
        }
    }

    pub fn is_dirty(&self) -> bool {
        self.normalized_snapshot() != *self.dirty.saved()
    }
}

/// Single place to rename the `Score check` Settings tab (alternatives: `Grading`,
/// `Evaluation`, `Second pass`, `Job rating`).
pub const SCORE_CHECK_TAB_LABEL: &str = "Score check";

/// Which log list is shown inside Settings -> Activity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ActivityLogTab {
    #[default]
    ScoringDecisions,
    AutomationLog,
}

/// Left-rail sections inside the modal Settings dialog (25 feature-focused tabs, zero `&` in labels).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsTab {
    // Top (ungrouped)
    General,
    Appearance,
    Inbox,
    Tracked,
    Analytics,
    Notifications,
    // Marketplaces
    Platforms,
    // Models
    Providers,
    Bridge,
    Drafting,
    Estimates,
    ScoreCheck,
    // Workflow
    Profile,
    Scoring,
    Guardrails,
    ApplyRules,
    AutoSubmit,
    AutoApply,
    Prefill,
    Applications,
    // Connections
    Server,
    Network,
    // Footer (ungrouped)
    Activity,
    Maintenance,
    About,
}

impl SettingsTab {
    pub const ALL: [SettingsTab; 25] = [
        SettingsTab::General,
        SettingsTab::Appearance,
        SettingsTab::Inbox,
        SettingsTab::Tracked,
        SettingsTab::Analytics,
        SettingsTab::Notifications,
        SettingsTab::Platforms,
        SettingsTab::Providers,
        SettingsTab::Bridge,
        SettingsTab::Drafting,
        SettingsTab::Estimates,
        SettingsTab::ScoreCheck,
        SettingsTab::Profile,
        SettingsTab::Scoring,
        SettingsTab::Guardrails,
        SettingsTab::ApplyRules,
        SettingsTab::AutoSubmit,
        SettingsTab::AutoApply,
        SettingsTab::Prefill,
        SettingsTab::Applications,
        SettingsTab::Server,
        SettingsTab::Network,
        SettingsTab::Activity,
        SettingsTab::Maintenance,
        SettingsTab::About,
    ];

    pub fn label(self) -> &'static str {
        match self {
            SettingsTab::General => "General",
            SettingsTab::Appearance => "Appearance",
            SettingsTab::Inbox => "Inbox",
            SettingsTab::Tracked => "Tracked",
            SettingsTab::Analytics => "Analytics",
            SettingsTab::Notifications => "Notifications",
            SettingsTab::Platforms => "Platforms",
            SettingsTab::Providers => "Providers",
            SettingsTab::Bridge => "Bridge",
            SettingsTab::Drafting => "Drafting",
            SettingsTab::Estimates => "Estimates",
            SettingsTab::ScoreCheck => SCORE_CHECK_TAB_LABEL,
            SettingsTab::Profile => "Profile",
            SettingsTab::Scoring => "Scoring",
            SettingsTab::Guardrails => "Guardrails",
            SettingsTab::ApplyRules => "Apply Rules",
            SettingsTab::AutoSubmit => "Auto-submit",
            SettingsTab::AutoApply => "Auto-apply",
            SettingsTab::Prefill => "Prefill",
            SettingsTab::Applications => "Applications",
            SettingsTab::Server => "Server",
            SettingsTab::Network => "Network",
            SettingsTab::Activity => "Activity",
            SettingsTab::Maintenance => "Maintenance",
            SettingsTab::About => "About",
        }
    }

    pub fn title(self) -> &'static str {
        self.label()
    }

    pub fn matches_search(self, query: &str) -> bool {
        let q = query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return true;
        }
        let haystack = match self {
            SettingsTab::General => {
                "general launch login autostart startup minimized tray preferred browser custom executable path note autosave delay save"
            }
            SettingsTab::Appearance => {
                "appearance theme auto light dark system preference zoom ui zoom scale presets custom toast duration"
            }
            SettingsTab::Inbox => {
                "inbox mark read auto-read open selection hold new jobs banner search result limit"
            }
            SettingsTab::Tracked => {
                "tracked jobs limits warning threshold hard cap check schedule open closed poll interval manual check cooldown auto-stop idle max days"
            }
            SettingsTab::Analytics => {
                "analytics timezone utc+2 utc cairo africa/cairo dst saved time range reset 7d 30d 90d"
            }
            SettingsTab::Notifications => {
                "notifications desktop alerts quiet hours silent window cairo test delivery tracked job alerts scraper health warning missing listings coverage gap popup os sound tray badge unread dot group popups batch threshold summary clicking job popup browser url low band apply button auto-submit override rules composer propose with ai"
            }
            SettingsTab::Platforms => {
                "platforms marketplaces mostaql khamsat nafezly kafiil enabled disabled health status copy health report listing source rss html fallback local ip desktop alerts auto-submit auto-apply bid quota available bids active projects manual override khamsat categories allowlist proposal sync page limit"
            }
            SettingsTab::Providers => {
                "providers gemini api key password storage keyring custom base url test connection data notice privacy confirmation reset http timeout request timeout"
            }
            SettingsTab::Bridge => {
                "bridge browser extension websocket port 8788 pairing copy rotate token reset origin companion extension chrome web store firefox add-ons release zip send prompt automatically close temporary tab prompt length limit prompt character cap"
            }
            SettingsTab::Drafting => {
                "drafting prompts proposal runner browser bridge gemini api chat site claude chatgpt model id thinking level temperature max output tokens include past proposals style examples example text limit prompt templates system prompts writing personas language tone experience portfolio restore defaults short draft warning linter minimum length"
            }
            SettingsTab::Estimates => {
                "estimates offer estimation runner gemini decisions api gemini-decision-2 fallback model id thinking level temperature max output tokens browser bridge chat site claude chatgpt price position extra delivery days example bid preview"
            }
            SettingsTab::ScoreCheck => {
                "score check extra model grading evaluation second pass job rating runner gemini decisions api gemini-decision-2 fallback browser bridge chat site claude chatgpt thinking level temperature max output tokens data notice"
            }
            SettingsTab::Profile => {
                "profile job preferences available work minimum maximum budget delivery days target skills preferred languages excluded keywords auto-detect connected accounts khamsat categories"
            }
            SettingsTab::Scoring => {
                "scoring rules decision cutoffs apply button auto-submit override rules prefill composer propose with ai minimum draft minimum high mid low score bands weights client trust fit budget client screening hiring rate account age new clients missing stats budget workload limits open in-progress chats conversations offers"
            }
            SettingsTab::Guardrails => {
                "guardrails pause job scoring draft regeneration prefill handoff auto-apply arrival global pause account limits enforce minimum bids keep max active projects daily action limit cairo cooldown mark quota outdated hours"
            }
            SettingsTab::ApplyRules => {
                "apply rules default action prefill composer propose with ai match conditions overrides priority order reorder wizard template persona system prompt prompt template style examples price position extra days preview"
            }
            SettingsTab::AutoSubmit => {
                "auto-submit submit on apply click global mode off rules only default on minimum score risk"
            }
            SettingsTab::AutoApply => "auto-apply run on new job arrival quiet hours risk",
            SettingsTab::Prefill => "prefill templates plain-text default template category",
            SettingsTab::Applications => {
                "applications proposal sync auto-sync check interval wait after prefill post-prefill delay"
            }
            SettingsTab::Server => {
                "server monitoring mode remote local tailscale address endpoint cairo schedule start end pause resume check interval silent poll warning missing jobs coverage gap"
            }
            SettingsTab::Network => {
                "network backup browser moli fallback binary path startup run timeout outbound proxy http https pac socks5 socks direct system custom bypass"
            }
            SettingsTab::Activity => "activity logs scoring decisions automation log history audit",
            SettingsTab::Maintenance => {
                "maintenance storage local database os password storage keyring credential keychain automatic backups schedule daily weekly backups keep retention backup folder choose restore quarantine run backup now export settings import settings cleanup cutoff auto cleanup tracked event history"
            }
            SettingsTab::About => {
                "about app version updates check for updates release channel stable beta auto-check automatic update checks release notes restart download custom update server url privacy local-first license proprietary all rights reserved"
            }
        };
        haystack.contains(&q)
    }
}

/// Effective live job alert delivery state shown in Settings and the sidebar footer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlertDeliveryStatus {
    Active,
    Paused,
    QuietHours,
    PausedAndQuietHours,
}

/// Action waiting on the one-time Gemini Free Tier privacy confirmation dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingGeminiPrivacyAction {
    SaveKey(String),
    OfferEstimate(i64),
    AiPrefill(i64),
    ScoreJob(i64),
    ComposerGenerate,
}

/// Payload rendered by `rune_kit::Toast`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToastItem {
    pub message: String,
    pub undo_job_id: Option<i64>,
    pub undo_proposal_id: Option<i64>,
    pub persistent: bool,
    pub copy_and_open: Option<(String, String)>,
    pub open_templates_tab: bool,
    pub coverage_warning_platform: Option<Platform>,
    pub open_composer_for_job: Option<(i64, Option<i64>)>,
}

/// Editable draft form state backing the Filter Profile modal dialog.
pub struct ProfileDraft {
    pub id: i64,
    pub name: TextEdit,
    pub enabled: bool,
    pub platforms: Vec<Platform>,
    pub categories: Vec<JobCategory>,
    pub allow_missing_category: bool,
    pub project_type_filter: ProjectTypeFilter,
    pub include_keywords: TextEdit,
    pub include_mode: KeywordMode,
    pub exclude_keywords: TextEdit,
    pub tags: TextEdit,
    pub min_budget: TextEdit,
    pub max_budget: TextEdit,
    pub allow_missing_budget: bool,
    pub max_offers: TextEdit,
}

impl ProfileDraft {
    pub fn from_profile(p: &FilterProfile) -> Self {
        Self {
            id: p.id,
            name: TextEdit::new(&p.name),
            enabled: p.enabled,
            platforms: p.platforms.clone(),
            categories: p.categories.clone(),
            allow_missing_category: p.allow_missing_category,
            project_type_filter: p.project_type_filter,
            include_keywords: TextEdit::new(p.include_keywords.join(", ")),
            include_mode: p.include_mode,
            exclude_keywords: TextEdit::new(p.exclude_keywords.join(", ")),
            tags: TextEdit::new(p.tags.join(", ")),
            min_budget: TextEdit::new(p.min_budget.map(|v| format!("{v:.0}")).unwrap_or_default()),
            max_budget: TextEdit::new(p.max_budget.map(|v| format!("{v:.0}")).unwrap_or_default()),
            allow_missing_budget: p.allow_missing_budget,
            max_offers: TextEdit::new(p.max_offers.map(|v| v.to_string()).unwrap_or_default()),
        }
    }

    pub fn to_profile(&self) -> FilterProfile {
        let split_csv = |s: &str| -> Vec<String> {
            s.split(',')
                .map(|part| part.trim().to_string())
                .filter(|part| !part.is_empty())
                .collect()
        };
        let min_budget = self.min_budget.text.trim().parse::<f64>().ok();
        let max_budget = self.max_budget.text.trim().parse::<f64>().ok();
        let max_offers = self.max_offers.text.trim().parse::<u32>().ok();

        FilterProfile {
            id: self.id,
            name: if self.name.text.trim().is_empty() {
                "Untitled Profile".to_string()
            } else {
                self.name.text.trim().to_string()
            },
            enabled: self.enabled,
            platforms: self.platforms.clone(),
            categories: self.categories.clone(),
            allow_missing_category: self.allow_missing_category,
            project_type_filter: self.project_type_filter,
            include_keywords: split_csv(&self.include_keywords.text),
            include_mode: self.include_mode,
            exclude_keywords: split_csv(&self.exclude_keywords.text),
            tags: split_csv(&self.tags.text),
            min_budget,
            max_budget,
            allow_missing_budget: self.allow_missing_budget,
            max_offers,
        }
    }

    pub fn normalized_snapshot(&self) -> ProfileSnapshot {
        let split_csv = |s: &str| -> Vec<String> {
            s.split(',')
                .map(|part| part.trim().to_string())
                .filter(|part| !part.is_empty())
                .collect()
        };
        let mut platforms = self.platforms.clone();
        platforms.sort_by_key(|p| p.as_str());
        platforms.dedup();
        let mut categories = self.categories.clone();
        categories.sort_by_key(|c| c.as_str());
        categories.dedup();
        ProfileSnapshot {
            name: self.name.text.trim().to_string(),
            enabled: self.enabled,
            platforms,
            categories,
            allow_missing_category: self.allow_missing_category,
            project_type_filter: self.project_type_filter,
            include_keywords: split_csv(&self.include_keywords.text),
            include_mode: self.include_mode,
            exclude_keywords: split_csv(&self.exclude_keywords.text),
            tags: split_csv(&self.tags.text),
            min_budget: self.min_budget.text.trim().to_string(),
            max_budget: self.max_budget.text.trim().to_string(),
            allow_missing_budget: self.allow_missing_budget,
            max_offers: self.max_offers.text.trim().to_string(),
        }
    }

    pub fn apply_snapshot(&mut self, snap: &ProfileSnapshot) {
        self.name = TextEdit::new(&snap.name);
        self.enabled = snap.enabled;
        self.platforms = snap.platforms.clone();
        self.categories = snap.categories.clone();
        self.allow_missing_category = snap.allow_missing_category;
        self.project_type_filter = snap.project_type_filter;
        self.include_keywords = TextEdit::new(snap.include_keywords.join(", "));
        self.include_mode = snap.include_mode;
        self.exclude_keywords = TextEdit::new(snap.exclude_keywords.join(", "));
        self.tags = TextEdit::new(snap.tags.join(", "));
        self.min_budget = TextEdit::new(&snap.min_budget);
        self.max_budget = TextEdit::new(&snap.max_budget);
        self.allow_missing_budget = snap.allow_missing_budget;
        self.max_offers = TextEdit::new(&snap.max_offers);
    }
}

pub(crate) type AiAsyncResultSlot = Arc<Mutex<Option<(i64, Result<String, String>)>>>;
pub(crate) type AnalyticsAsyncResultSlot =
    Arc<Mutex<Option<(u64, Result<AnalyticsReport, String>)>>>;
pub(crate) type GeminiTestAsyncResultSlot = Arc<Mutex<Option<Result<(), String>>>>;
pub(crate) type BridgeAsyncResultSlot =
    Arc<Mutex<Option<(Option<i64>, BridgeTarget, String, BridgeDispatchResult)>>>;

pub struct AppState {
    pub sidebar_view: SidebarView,
    pub inbox_tab: InboxTab,
    pub sidebar: PaneState,
    last_persisted_sidebar_collapsed: AtomicBool,
    pub filters_expanded: bool,
    pub filter_menu_id: Option<i64>,
    pub active_profile_filter: Option<i64>,
    pub confirm_delete_filter: Option<(i64, String)>,
    pub platform_filters: Vec<Platform>,
    pub project_type_filter: ProjectTypeFilter,
    pub inbox_quality_filter: QualityTierFilter,
    pub inbox_sort_order: InboxSortOrder,
    pub inbox_has_note_only: bool,
    pub inbox_tracked_only: bool,
    pub bookmarked_has_note_only: bool,
    pub bookmarked_not_proposed_only: bool,
    pub tracked_with_changes_only: bool,
    pub tracked_unread_only: bool,
    pub search_query: TextEdit,
    pub search_results: Option<Vec<DesktopJob>>,
    pub search_error: Option<String>,
    pub applications_search_query: TextEdit,
    pub applications_search_results_sent: Option<Vec<ProposalRecord>>,
    pub applications_search_results_drafts: Option<Vec<ProposalDraft>>,
    pub applications_search_error: Option<String>,
    pub jobs: Vec<DesktopJob>,
    /// Bounded keyset page size for SQLite-backed job lists (#148).
    pub jobs_page_size: usize,
    /// Keyset cursor pointing after the last loaded item in `self.jobs` (#148).
    pub jobs_next_cursor: Option<JobPageCursor>,
    /// Whether SQLite has additional rows past `self.jobs` for the current view/tab (#148).
    pub jobs_has_more: bool,
    /// Unfiltered base sidebar and Inbox counts from SQLite covering-index aggregate (#148).
    pub inbox_counts: InboxCounts,
    /// Active Inbox tab pill counts (filtered when temporary view filters or search are active,
    /// otherwise equal to `(inbox_counts.inbox, inbox_counts.unread)`).
    pub inbox_tab_counts_cached: InboxTabCounts,
    /// On-demand full `DesktopJob` hydrated by PK for `self.selected_job_id` so list rows omit
    /// large description and metadata JSON blobs (#148).
    selected_job_detail: Option<DesktopJob>,
    /// Local repeat-client history and repost matches for `selected_job_id` (#7).
    pub selected_client_history: Option<ClientHistorySummary>,
    selected_client_history_job_id: Option<i64>,
    /// Job ID opened directly via notification click or Notes -> Open job when older than page 1.
    jumped_job_id: Option<i64>,
    /// All non-hidden jobs with private notes, loaded via `idx_jobs_visible_notes_sort` for the
    /// Notes page and deduplicated sidebar badge (#148).
    notes_jobs: Vec<DesktopJob>,
    /// Full job records linked to drafts and sent proposals for Applications -> Drafts/Sent (#148).
    pub(crate) draft_linked_jobs: BTreeMap<i64, DesktopJob>,
    pending_inbox_scroll_top: bool,
    pub all_jobs_archive: Vec<ScrapedJob>,
    pub selected_job_id: Option<i64>,
    /// Keeps a job clicked on the Unread tab visible in the list and detail pane
    /// after auto-read marks it read, until another job/tab/view is selected.
    pub unread_pinned_job_id: Option<i64>,
    pub unread_inbox_count: u32,
    pub alerts_paused: bool,
    pub notification_prefs: NotificationPreferences,
    pub notification_batch_threshold_input: TextEdit,
    pub notification_batch_threshold_error: Option<String>,
    synced_notification_batch_threshold: String,

    // Deferred live Inbox arrivals state (#34)
    pub pending_new_job_ids: BTreeSet<i64>,
    deferred_jobs: BTreeMap<i64, DesktopJob>,
    pub list_at_top: bool,
    pub inline_editor_focused: bool,
    pub note_save_state: NoteSaveState,
    pub note_save_error: Option<String>,
    pub note_autosave_due: Option<f64>,
    note_autosave_needs_arm: bool,
    // Single shared private-notes editor state across Inbox, Bookmarked, and Tracked (#30).
    pub note_editor: TextEdit,
    pub note_job_id: Option<i64>,
    /// Floating sticky-note popover state in Inbox / Bookmarked / Tracked toolbar (A2).
    pub note_popover_open: bool,
    pub list_filter_menu_open: bool,
    /// Right inspector rail visibility on Inbox / Bookmarked / Tracked.
    pub inspector_open: bool,
    // Dedicated Notes page state (N1/N2).
    pub notes_search_query: TextEdit,
    pub notes_sort_newest: bool,
    pub selected_note_ref: Option<NoteEntryRef>,
    has_loaded_initial_jobs: bool,
    pub window_open: bool,
    pub window_state: crate::window_state::WindowStateController,
    pending_wake_domains: u8,
    static_store_loaded: bool,

    // Appearance
    pub theme_mode: ThemeMode,
    synced_color_scheme: Option<ThemeMode>,

    // Modals
    pub settings_open: bool,
    pub settings_tab: SettingsTab,
    pub settings_platform_scope: Option<Platform>,
    pub activity_log_tab: ActivityLogTab,
    pub license_dialog_open: bool,
    pub settings_search_input: TextEdit,
    pub filter_form_open: bool,
    pub filter_form_step: usize,
    pub filter_form_error: Option<String>,
    pub unsaved_dialog: Option<UnsavedChangesDialog>,
    pub cmd_palette_open: bool,
    pub cmd_query: TextEdit,
    quit_now_requested: bool,
    cancel_quit_requested: bool,
    pub reopen_window: Option<Arc<dyn Fn() + Send + Sync>>,

    // Filter profile form state
    pub profiles: Vec<FilterProfile>,
    pub draft: ProfileDraft,
    pub filter_dirty: DirtyEditor<ProfileSnapshot>,
    pub dry_run: DryRunReport,

    // Settings state
    pub monitoring_mode: MonitoringMode,
    pub quiet_hours: QuietHoursConfig,
    pub quiet_start_input: TextEdit,
    pub quiet_end_input: TextEdit,
    pub server_url_input: TextEdit,
    pub server_url_error: Option<String>,
    pub server_start_input: TextEdit,
    pub server_end_input: TextEdit,
    pub server_health: Option<ServerHealthSnapshot>,
    pub connection_state: ServerConnectionState,
    pub local_paused: bool,
    pub local_start_input: TextEdit,
    pub local_end_input: TextEdit,
    pub moli_enabled: bool,
    pub moli_path_input: TextEdit,
    pub moli_readiness_timeout_input: TextEdit,
    pub moli_process_timeout_input: TextEdit,
    pub moli_env_overrides: BrowserFallbackEnvOverrides,
    pub moli_timeout_error: Option<String>,
    synced_moli_path: String,
    synced_moli_readiness_secs: String,
    synced_moli_process_secs: String,
    pub browser_fallback_status: BrowserFallbackStatus,
    pub proxy_mode: ProxyMode,
    pub proxy_url_input: TextEdit,
    pub proxy_url_error: Option<String>,
    pub proxy_username_input: TextEdit,
    pub proxy_password_input: TextEdit,
    pub proxy_credentials_configured: bool,
    pub proxy_status_summary: String,
    synced_proxy_url: String,
    pub local_scrapers: Vec<LocalScraperEntry>,
    toasted_coverage_warnings: BTreeSet<(Platform, i64)>,
    pub platform_preferences: Vec<PlatformPreference>,
    pub secret_store_ready: bool,
    pub autostart: Arc<dyn AutostartPort>,
    pub autostart_status: AutostartStatus,
    pub autostart_busy: bool,
    pub last_synced_seq_id: i64,
    synced_server_url: String,
    synced_local_start: String,
    synced_local_end: String,
    synced_schedule_url: Option<String>,
    last_synced_server_start: String,
    last_synced_server_end: String,
    last_engine_status_seq: u64,

    // Test notification diagnostic state
    pub test_notification_sending: bool,
    test_notification_result: Arc<Mutex<Option<Result<(), String>>>>,

    // On-demand Stage 2 detail refresh state (#29)
    pub refreshing_job_ids: BTreeSet<i64>,
    detail_refresh_results: Arc<Mutex<Vec<(i64, DesktopRefreshOutcome)>>>,

    // Project tracking state (#18)
    pub tracked_jobs: BTreeMap<String, TrackedJob>,
    pub tracked_events: BTreeMap<String, Vec<TrackedEvent>>,
    pub tracked_tab: TrackedTab,
    pub checking_tracked_keys: BTreeSet<String>,
    tracked_async_results: Arc<Mutex<Vec<TrackedAsyncOutcome>>>,

    // Toast stack state
    pub toasts: ToastStack<ToastItem>,
    pub(crate) last_clock: f64,
    pending_toasts: Vec<ToastItem>,

    // Live background engine (None in headless/scene tests)
    pub engine: Option<DesktopEngine>,
    pub tokio_handle: Option<tokio::runtime::Handle>,

    // V2 Applications (Sent bids & Drafts) and Drafting state (#12, #13, #14, #21)
    pub applications_tab: ApplicationsTab,
    pub sent_applications: Vec<ProposalRecord>,
    pub selected_sent_id: Option<i64>,
    pub sent_status_filters: Vec<ProposalStatus>,
    pub sent_show_hidden: bool,
    pub sent_pinned_only: bool,
    pub applications_filter_menu_open: bool,
    pub proposal_sync_states: BTreeMap<Platform, ProposalSyncState>,
    pub proposal_sync_in_flight: BTreeSet<Platform>,
    pub auth_fetch_port: Option<Arc<dyn AuthFetchPort>>,
    pub proposal_sync_gate: crate::proposal_sync::ProposalSyncGate,
    pub proposal_sync_trigger:
        Option<tokio::sync::mpsc::UnboundedSender<crate::proposal_sync::ProposalSyncTrigger>>,
    pub(crate) proposal_sync_results: Arc<Mutex<Vec<ProposalSyncAsyncEvent>>>,
    pub proposal_note_id: Option<i64>,
    pub proposal_note_editor: TextEdit,
    pub proposal_note_popover_open: bool,
    pub proposal_note_save_state: NoteSaveState,
    pub proposal_note_save_error: Option<String>,
    pub proposal_note_autosave_due: Option<f64>,
    pub(crate) proposal_note_autosave_needs_arm: bool,
    pub all_drafts: Vec<ProposalDraft>,
    pub selected_draft_id: Option<i64>,
    pub system_prompts: Vec<SystemPrompt>,
    pub prompt_templates: Vec<PromptTemplate>,
    pub last_used_template_id: Option<i64>,
    pub ai_settings: AiSettings,
    pub composer: Option<ProposalComposerState>,
    pub composer_tpl_select: SelectState,
    pub composer_persona_select: SelectState,
    pub composer_target_select: SelectState,
    pub gemini_privacy_dialog_open: bool,
    pub pending_gemini_privacy_action: Option<PendingGeminiPrivacyAction>,
    pub gemini_key_configured: bool,
    pub gemini_key_input: TextEdit,
    pub gemini_base_url_input: TextEdit,
    pub gemini_base_url_error: Option<String>,
    pub gemini_test_status: Option<String>,
    pub gemini_testing: bool,
    // Per-feature model config inputs (Drafting, Estimates, Scoring refinement)
    pub drafting_model_input: TextEdit,
    pub drafting_temp_enabled: bool,
    pub drafting_temp_input: TextEdit,
    pub drafting_max_tokens_input: TextEdit,
    pub drafting_mode_select: SelectState,
    pub drafting_thinking_select: SelectState,
    pub estimate_decisions_model_input: TextEdit,
    pub estimate_model_input: TextEdit,
    pub estimate_temp_enabled: bool,
    pub estimate_temp_input: TextEdit,
    pub estimate_max_tokens_input: TextEdit,
    pub estimate_mode_select: SelectState,
    pub estimate_thinking_select: SelectState,
    pub scoring_decisions_model_input: TextEdit,
    pub scoring_model_input: TextEdit,
    pub scoring_temp_enabled: bool,
    pub scoring_temp_input: TextEdit,
    pub scoring_max_tokens_input: TextEdit,
    pub scoring_mode_select: SelectState,
    pub scoring_thinking_select: SelectState,
    pub bridge_port_input: TextEdit,
    pub bridge_port_error: Option<String>,
    pub proposal_auto_sync_interval_input: TextEdit,
    pub proposal_post_prefill_delay_input: TextEdit,
    pub proposal_auto_sync_error: Option<String>,
    pub bridge_status: BridgeServerStatus,
    pub sys_prompt_editor: Option<SystemPromptEditorState>,
    pub tpl_editor: Option<PromptTemplateEditorState>,
    pub tpl_editor_sys_select: SelectState,
    pub confirm_delete_system_prompt: Option<(i64, String)>,
    pub confirm_delete_prompt_template: Option<(i64, String)>,
    pub secrets: SecretStore,
    pub clipboard: Arc<dyn ClipboardPort>,
    pub url_launcher: Arc<dyn UrlLauncher>,
    pub bridge_dispatch: Option<Arc<dyn BridgeDispatchPort>>,
    pub bridge_server: Option<BridgeServer>,
    pub bridge_config_tx: Option<tokio::sync::watch::Sender<BridgeRuntimeConfig>>,
    pub ai_http_transport: Option<Arc<dyn HttpTransport>>,
    pub(crate) ai_async_result: AiAsyncResultSlot,
    pub(crate) gemini_test_async_result: GeminiTestAsyncResultSlot,
    pub(crate) bridge_async_result: BridgeAsyncResultSlot,
    pub in_flight_ai: Option<InFlightDraftMeta>,
    pub in_flight_bridge: Option<InFlightDraftMeta>,
    pub(crate) next_in_flight_seq: u64,

    // Read-only Analytics page state (#17)
    pub analytics: AnalyticsState,

    // Settings -> Maintenance Data management state (#28, #95)
    pub auto_vacuum_mode: AutoVacuumMode,
    pub cleanup_cutoff_days: u32,
    pub cleanup_cutoff_input: TextEdit,
    pub cleanup_cutoff_error: Option<String>,
    pub history_auto_prune_schedule: HistoryAutoPruneSchedule,
    pub tracked_event_retention_days: u32,
    pub tracked_event_retention_input: TextEdit,
    pub tracked_event_retention_error: Option<String>,
    pub(crate) synced_tracked_event_retention: String,
    pub pending_settings_import: Option<(SettingsExport, SettingsImportPreview)>,
    pub import_settings_mode: SettingsImportMode,
    pub pending_cleanup_preview: Option<CleanupPreview>,
    pub desktop_backup_in_flight: bool,
    pub server_backup_in_flight: bool,
    pub auto_backup_enabled: bool,
    pub backup_cadence: BackupCadence,
    pub backup_retention_count: u32,
    pub backup_retention_input: TextEdit,
    pub backup_retention_error: Option<String>,
    pub backup_dir: String,
    pub effective_backup_dir_display: String,
    pub last_auto_backup_at: Option<DateTime<Utc>>,
    pub auto_backup_in_flight: bool,
    pub restore_in_flight: bool,
    pub pending_restore_backup: Option<BackupValidationInfo>,
    pub startup_recovery: Option<StartupRecoveryState>,
    pub recovery_complete_cb: Option<Arc<dyn Fn(DesktopStore, String) + Send + Sync>>,
    pub recovery_ui_wake: Option<Arc<dyn Fn() + Send + Sync>>,
    pub file_dialog: Arc<dyn FileDialogPort>,
    pub(crate) storage_async_results: Arc<Mutex<Vec<StorageAsyncEvent>>>,

    // Appearance & desktop basics (#95)
    pub ui_zoom: f32,
    pub ui_zoom_input: TextEdit,
    pub ui_zoom_error: Option<String>,
    pub start_minimized: bool,
    pub preferred_browser: String,
    pub preferred_browser_select: SelectState,
    pub preferred_browser_custom_input: TextEdit,
    pub(crate) synced_preferred_browser: String,
    pub inbox_auto_mark_read: bool,
    pub inbox_show_deferred_banner: bool,
    pub analytics_timezone: AnalyticsTimezone,
    pub(crate) analytics_range_loaded_from_store: bool,

    // Collapsible Advanced tuning sections (#96)
    pub tuning: TuningSettings,
    pub tuning_inputs: crate::ui::settings_advanced::TuningInputs,
    pub advanced_server_expanded: bool,
    pub advanced_general_expanded: bool,
    pub advanced_inbox_expanded: bool,
    pub advanced_platform_expanded: bool,
    pub advanced_about_expanded: bool,
    pub advanced_providers_expanded: bool,
    pub advanced_bridge_expanded: bool,
    pub advanced_drafting_expanded: bool,
    pub advanced_appearance_expanded: bool,

    // In-app Rune self-updater (#107)
    pub updater: Option<crate::updater::DesktopUpdater>,
    pub update_channel: UpdateChannel,
    pub update_auto_check: bool,
    pub update_server_url: String,
    pub update_server_url_input: TextEdit,
    pub update_server_url_error: Option<String>,
    pub(crate) synced_update_server_url: String,
    pub update_status: crate::updater::UpdateUiStatus,
    pub update_release_notes: Option<(String, String)>,

    // Named freelancer personas (#31)
    pub personas: Vec<radar_core::FreelancerPersona>,
    pub persona_editor: Option<PersonaEditorState>,

    // Prefill & static default templates (#19, #32)
    pub default_templates: Vec<DefaultTemplate>,
    pub default_tpl_editor: Option<DefaultTemplateEditorState>,
    pub confirm_delete_default_template: Option<(i64, String)>,
    pub prefill_settings: PrefillPricingConfig,
    pub prefill_price_pct_input: TextEdit,
    pub prefill_extra_days_input: TextEdit,
    pub prefill_save_seq: u64,
    pub apply_menu_open: bool,
    pub prefill_preview: Option<PrefillPreviewState>,
    pub prefill_preview_tpl_select: SelectState,
    pub prefill_already_applied: Option<PrefillAlreadyAppliedDialog>,
    pub prefill_overwrite_confirm: Option<PrefillOverwriteDialog>,
    pub prefill_transport: Option<Arc<dyn PrefillTransportPort>>,
    pub form_limits_cache: PrefillFormLimitsCache,
    pub(crate) prefill_async_results: Arc<Mutex<Vec<PrefillAsyncResult>>>,
    pub job_estimates: BTreeMap<i64, JobOfferEstimate>,
    pub estimating_job_id: Option<i64>,
    pub(crate) offer_estimate_async_result: Arc<Mutex<Option<OfferEstimateAsyncResult>>>,
    pub ai_prefill_in_flight: BTreeMap<i64, crate::ai_pipeline::AiPrefillStage>,
    pub(crate) ai_prefill_async_events: Arc<Mutex<Vec<crate::ai_pipeline::AiPrefillPipelineEvent>>>,

    // Ordered Apply Rules & Guarded Auto-submit (#63, #166)
    pub apply_rules: Vec<ApplyRule>,
    pub default_apply_action: ApplyAction,
    pub app_apply_action: ApplyAction,
    pub notification_apply_action: ApplyAction,
    pub app_apply_auto_submit: bool,
    pub notification_apply_auto_submit: bool,
    pub app_apply_override_rules: bool,
    pub notification_apply_override_rules: bool,
    pub scoring_app_apply_action_select: SelectState,
    pub notif_apply_action_select: SelectState,
    pub apply_rule_editor: Option<Box<ApplyRuleEditorState>>,
    pub apply_rule_preview_job_id: Option<i64>,
    pub apply_rule_preview_job_select: SelectState,
    pub ar_apply_action_select: SelectState,
    pub ar_app_apply_action_select: SelectState,
    pub ar_notif_apply_action_select: SelectState,
    pub ar_app_auto_submit_select: SelectState,
    pub ar_notif_auto_submit_select: SelectState,
    pub ar_filter_profile_select: SelectState,
    pub ar_default_tpl_select: SelectState,
    pub ar_persona_select: SelectState,
    pub ar_sys_prompt_select: SelectState,
    pub ar_prompt_tpl_select: SelectState,
    pub ar_auto_submit_select: SelectState,
    pub ar_auto_apply_select: SelectState,
    pub auto_submit_min_score_input: TextEdit,
    pub auto_submit_min_score_error: Option<String>,
    pub pending_auto_submit_mode_confirm: Option<radar_core::AutoSubmitMode>,
    pub pending_auto_apply_enable_confirm: bool,
    pub auto_submit_audit_log: Vec<ApplyAuditEntry>,
    pub automation_audit_summary: Option<AutomationAuditSummary>,
    pub automation_audit_30_days: bool,
    pub auto_apply_handle: Option<crate::auto_apply::AutoApplyHandle>,

    // Client-metric scoring, drafting policy, and ranked prefill queue (#23)
    pub freelancer_profile: FreelancerProfile,
    pub apply_policy: ApplyPolicy,
    pub apply_decisions: BTreeMap<i64, ApplyDecisionRecord>,
    pub apply_audit_log: Vec<ApplyAuditEntry>,
    pub scoring_save_seq: u64,
    pub fp_min_budget_input: TextEdit,
    pub fp_max_budget_input: TextEdit,
    pub fp_min_days_input: TextEdit,
    pub fp_max_days_input: TextEdit,
    pub fp_target_skills_input: TextEdit,
    pub fp_preferred_langs_input: TextEdit,
    pub fp_hard_exclusions_input: TextEdit,
    pub fp_khamsat_cats_input: TextEdit,
    pub fp_available: bool,
    pub pol_min_score_input: TextEdit,
    pub pol_draft_threshold_input: TextEdit,
    pub pol_high_threshold_input: TextEdit,
    pub pol_mid_threshold_input: TextEdit,
    pub pol_weight_client_trust_input: TextEdit,
    pub pol_weight_fit_input: TextEdit,
    pub pol_weight_budget_input: TextEdit,
    pub pol_min_hiring_rate_input: TextEdit,
    pub pol_min_age_days_input: TextEdit,
    pub pol_daily_cap_input: TextEdit,
    pub pol_cooldown_secs_input: TextEdit,
    pub pol_credit_floor_input: TextEdit,
    pub pol_active_limit_input: TextEdit,
    pub pol_max_open_input: TextEdit,
    pub pol_max_in_progress_input: TextEdit,
    pub pol_max_comms_input: TextEdit,
    pub pol_max_offers_input: TextEdit,
    pub pol_style_limit_input: TextEdit,
    pub pol_max_example_chars_input: TextEdit,
    pub pol_quota_stale_hours_input: TextEdit,
    pub pol_allow_new_client: bool,
    pub pol_allow_missing_client: bool,
    pub pol_allow_missing_budget: bool,
    pub pol_enforce_account_guardrails: bool,
    pub pol_system_prompt_id: Option<i64>,
    pub pol_system_prompt_select: SelectState,
    pub quota_available_bids_input: TextEdit,
    pub quota_active_projects_input: TextEdit,
    pub draft_editor_id: Option<i64>,
    pub draft_editor_body: TextEdit,
    pub draft_regenerate_confirm: Option<i64>,
    pub scoring_in_flight_jobs: BTreeSet<i64>,
    pub(crate) scoring_async_results: Arc<Mutex<Vec<ScoringAsyncResult>>>,

    // Auto-detect freelancer profile defaults from connected accounts (#90)
    pub profile_detect_in_flight: bool,
    pub profile_detect_dialog: Option<crate::ui::profile_detect::ProfileDetectDialogState>,
    pub(crate) profile_detect_async_result: Arc<Mutex<Option<radar_core::DetectedAccountDefaults>>>,
}

/// Completed background task results for Settings -> Maintenance and General actions (#28, #106).
pub(crate) enum StorageAsyncEvent {
    ExportSettingsResult(Result<std::path::PathBuf, String>),
    ImportFileLoaded(Box<Result<Option<(SettingsExport, SettingsImportPreview)>, String>>),
    DesktopBackupFinished(Result<(std::path::PathBuf, u64), String>),
    ServerBackupFinished(Result<(std::path::PathBuf, u64), String>),
    AutoBackupFinished(Result<BackupResult, String>),
    BackupDirPicked(Result<Option<std::path::PathBuf>, String>),
    RestoreFileValidated(Result<Option<BackupValidationInfo>, String>),
    RestoreFinished(Result<RestoreResult, String>),
    RecoveryFailed(String),
    AutostartUpdated(Result<AutostartStatus, String>),
    RetentionUpdated {
        days: u32,
        server_result: Result<(), String>,
    },
    TuningUpdated {
        label: &'static str,
        clamped: bool,
        server_result: Result<ServerTuning, String>,
    },
}

impl AppState {
    pub fn empty() -> Self {
        let default_profile = FilterProfile::default();
        let draft = ProfileDraft::from_profile(&default_profile);
        let filter_dirty = DirtyEditor::new(draft.normalized_snapshot());
        let local_scrapers = Platform::ALL
            .into_iter()
            .map(|platform| LocalScraperEntry {
                mode: MonitoringMode::Radar,
                platform,
                enabled: false,
                health: PlatformHealth::new(platform),
            })
            .collect();
        let platform_preferences = Platform::ALL
            .into_iter()
            .map(|platform| PlatformPreference {
                platform,
                enabled: true,
                alerts_muted: false,
                listing_source_mode: ListingSourceMode::HtmlOnly,
                auto_submit_enabled: false,
                auto_apply_on_arrival_enabled: false,
            })
            .collect();
        let quiet = QuietHoursConfig::default();
        let default_fp = FreelancerProfile::default();
        let default_pol = ApplyPolicy::default();

        Self {
            sidebar_view: SidebarView::Inbox,
            inbox_tab: InboxTab::Inbox,
            sidebar: PaneState::new(204.0).range(176.0, 290.0),
            last_persisted_sidebar_collapsed: AtomicBool::new(false),
            filters_expanded: true,
            filter_menu_id: None,
            active_profile_filter: None,
            confirm_delete_filter: None,
            platform_filters: Vec::new(),
            project_type_filter: ProjectTypeFilter::All,
            inbox_quality_filter: QualityTierFilter::All,
            inbox_sort_order: InboxSortOrder::Newest,
            inbox_has_note_only: false,
            inbox_tracked_only: false,
            bookmarked_has_note_only: false,
            bookmarked_not_proposed_only: false,
            tracked_with_changes_only: false,
            tracked_unread_only: false,
            search_query: TextEdit::new(""),
            search_results: None,
            search_error: None,
            applications_search_query: TextEdit::new(""),
            applications_search_results_sent: None,
            applications_search_results_drafts: None,
            applications_search_error: None,
            jobs: Vec::new(),
            jobs_page_size: DEFAULT_JOBS_PAGE_SIZE,
            jobs_next_cursor: None,
            jobs_has_more: false,
            inbox_counts: InboxCounts::default(),
            inbox_tab_counts_cached: InboxTabCounts::default(),
            selected_job_detail: None,
            selected_client_history: None,
            selected_client_history_job_id: None,
            jumped_job_id: None,
            notes_jobs: Vec::new(),
            draft_linked_jobs: BTreeMap::new(),
            pending_inbox_scroll_top: false,
            all_jobs_archive: Vec::new(),
            selected_job_id: None,
            unread_pinned_job_id: None,
            unread_inbox_count: 0,
            alerts_paused: false,
            notification_prefs: NotificationPreferences::default(),
            notification_batch_threshold_input: TextEdit::new(
                DEFAULT_NOTIFICATION_BATCH_THRESHOLD.to_string(),
            ),
            notification_batch_threshold_error: None,
            synced_notification_batch_threshold: DEFAULT_NOTIFICATION_BATCH_THRESHOLD.to_string(),
            pending_new_job_ids: BTreeSet::new(),
            deferred_jobs: BTreeMap::new(),
            list_at_top: true,
            inline_editor_focused: false,
            note_save_state: NoteSaveState::Clean,
            note_save_error: None,
            note_autosave_due: None,
            note_autosave_needs_arm: false,
            note_editor: TextEdit::new(""),
            note_job_id: None,
            note_popover_open: false,
            list_filter_menu_open: false,
            inspector_open: true,
            notes_search_query: TextEdit::new(""),
            notes_sort_newest: true,
            selected_note_ref: None,
            has_loaded_initial_jobs: false,
            window_open: true,
            window_state: crate::window_state::WindowStateController::disabled(),
            pending_wake_domains: 0,
            static_store_loaded: false,
            theme_mode: ThemeMode::Auto,
            synced_color_scheme: None,
            settings_open: false,
            settings_tab: SettingsTab::General,
            settings_platform_scope: None,
            activity_log_tab: ActivityLogTab::default(),
            license_dialog_open: false,
            settings_search_input: TextEdit::new(""),
            filter_form_open: false,
            filter_form_step: 0,
            filter_form_error: None,
            unsaved_dialog: None,
            cmd_palette_open: false,
            cmd_query: TextEdit::new(""),
            quit_now_requested: false,
            cancel_quit_requested: false,
            reopen_window: None,
            profiles: Vec::new(),
            draft,
            filter_dirty,
            dry_run: DryRunReport {
                total_evaluated: 0,
                matched_count: 0,
                samples: Vec::new(),
            },
            monitoring_mode: MonitoringMode::Radar,
            quiet_hours: quiet.clone(),
            quiet_start_input: TextEdit::new(&quiet.start_eet),
            quiet_end_input: TextEdit::new(&quiet.end_eet),
            server_url_input: TextEdit::new("http://100.64.0.1:8787"),
            server_url_error: None,
            server_start_input: TextEdit::new("09:00"),
            server_end_input: TextEdit::new("21:00"),
            server_health: None,
            connection_state: ServerConnectionState::Disconnected,
            local_paused: false,
            local_start_input: TextEdit::new("00:00"),
            local_end_input: TextEdit::new("00:00"),
            moli_enabled: true,
            moli_path_input: TextEdit::new(DEFAULT_MOLI_PATH),
            moli_readiness_timeout_input: TextEdit::new(
                DEFAULT_MOLI_READINESS_TIMEOUT_SECS.to_string(),
            ),
            moli_process_timeout_input: TextEdit::new(
                DEFAULT_MOLI_PROCESS_TIMEOUT_SECS.to_string(),
            ),
            moli_env_overrides: BrowserFallbackEnvOverrides::default(),
            moli_timeout_error: None,
            synced_moli_path: DEFAULT_MOLI_PATH.to_string(),
            synced_moli_readiness_secs: DEFAULT_MOLI_READINESS_TIMEOUT_SECS.to_string(),
            synced_moli_process_secs: DEFAULT_MOLI_PROCESS_TIMEOUT_SECS.to_string(),
            browser_fallback_status: BrowserFallback::status_for_config(
                &BrowserFallbackConfig::default(),
                &BrowserFallbackEnvOverrides::default(),
            ),
            proxy_mode: ProxyMode::Direct,
            proxy_url_input: TextEdit::new(""),
            proxy_url_error: None,
            proxy_username_input: TextEdit::new(""),
            proxy_password_input: TextEdit::new("").secure(),
            proxy_credentials_configured: false,
            proxy_status_summary: ProxyConfig::direct()
                .resolve()
                .map(|r| r.safe_summary())
                .unwrap_or_else(|_| {
                    "Direct egress — bypasses environment and OS proxies".to_string()
                }),
            synced_proxy_url: String::new(),
            local_scrapers,
            toasted_coverage_warnings: BTreeSet::new(),
            platform_preferences,
            secret_store_ready: true,
            autostart: Arc::new(MemoryAutostart::default()),
            autostart_status: AutostartStatus::Disabled,
            autostart_busy: false,
            last_synced_seq_id: 0,
            synced_server_url: "http://100.64.0.1:8787".to_string(),
            synced_local_start: "00:00".to_string(),
            synced_local_end: "00:00".to_string(),
            synced_schedule_url: None,
            last_synced_server_start: "09:00".to_string(),
            last_synced_server_end: "21:00".to_string(),
            last_engine_status_seq: 0,
            test_notification_sending: false,
            test_notification_result: Arc::new(Mutex::new(None)),
            refreshing_job_ids: BTreeSet::new(),
            detail_refresh_results: Arc::new(Mutex::new(Vec::new())),
            tracked_jobs: BTreeMap::new(),
            tracked_events: BTreeMap::new(),
            tracked_tab: TrackedTab::default(),
            checking_tracked_keys: BTreeSet::new(),
            tracked_async_results: Arc::new(Mutex::new(Vec::new())),
            toasts: ToastStack::default(),
            last_clock: 0.0,
            pending_toasts: Vec::new(),
            engine: None,
            tokio_handle: None,
            applications_tab: ApplicationsTab::Sent,
            sent_applications: Vec::new(),
            selected_sent_id: None,
            sent_status_filters: Vec::new(),
            sent_show_hidden: false,
            sent_pinned_only: false,
            applications_filter_menu_open: false,
            proposal_sync_states: Platform::ALL
                .into_iter()
                .map(|p| (p, ProposalSyncState::not_connected(p)))
                .collect(),
            proposal_sync_in_flight: BTreeSet::new(),
            auth_fetch_port: None,
            proposal_sync_gate: crate::proposal_sync::ProposalSyncGate::default(),
            proposal_sync_trigger: None,
            proposal_sync_results: Arc::new(Mutex::new(Vec::new())),
            proposal_note_id: None,
            proposal_note_editor: TextEdit::new(""),
            proposal_note_popover_open: false,
            proposal_note_save_state: NoteSaveState::Clean,
            proposal_note_save_error: None,
            proposal_note_autosave_due: None,
            proposal_note_autosave_needs_arm: false,
            all_drafts: Vec::new(),
            selected_draft_id: None,
            system_prompts: Vec::new(),
            prompt_templates: Vec::new(),
            last_used_template_id: None,
            ai_settings: AiSettings::default(),
            composer: None,
            composer_tpl_select: SelectState::default(),
            composer_persona_select: SelectState::default(),
            composer_target_select: SelectState::default(),
            gemini_privacy_dialog_open: false,
            pending_gemini_privacy_action: None,
            gemini_key_configured: false,
            gemini_key_input: TextEdit::new("").secure(),
            gemini_base_url_input: TextEdit::new(""),
            gemini_base_url_error: None,
            gemini_test_status: None,
            gemini_testing: false,
            drafting_model_input: TextEdit::new(DEFAULT_GEMINI_MODEL_ID),
            drafting_temp_enabled: false,
            drafting_temp_input: TextEdit::new(""),
            drafting_max_tokens_input: TextEdit::new(GEMINI_DEFAULT_MAX_OUTPUT_TOKENS.to_string()),
            drafting_mode_select: SelectState::default(),
            drafting_thinking_select: SelectState::default(),
            estimate_decisions_model_input: TextEdit::new(DEFAULT_GEMINI_DECISION_MODEL_ID),
            estimate_model_input: TextEdit::new(DEFAULT_GEMINI_MODEL_ID),
            estimate_temp_enabled: false,
            estimate_temp_input: TextEdit::new(""),
            estimate_max_tokens_input: TextEdit::new(GEMINI_DEFAULT_MAX_OUTPUT_TOKENS.to_string()),
            estimate_mode_select: SelectState::default(),
            estimate_thinking_select: SelectState::default(),
            scoring_decisions_model_input: TextEdit::new(DEFAULT_GEMINI_DECISION_MODEL_ID),
            scoring_model_input: TextEdit::new(DEFAULT_GEMINI_MODEL_ID),
            scoring_temp_enabled: false,
            scoring_temp_input: TextEdit::new(""),
            scoring_max_tokens_input: TextEdit::new(GEMINI_DEFAULT_MAX_OUTPUT_TOKENS.to_string()),
            scoring_mode_select: SelectState::default(),
            scoring_thinking_select: SelectState::default(),
            bridge_port_input: TextEdit::new("8788"),
            bridge_port_error: None,
            proposal_auto_sync_interval_input: TextEdit::new(
                DEFAULT_PROPOSAL_AUTO_SYNC_INTERVAL_MINS.to_string(),
            ),
            proposal_post_prefill_delay_input: TextEdit::new(
                DEFAULT_PROPOSAL_POST_PREFILL_DELAY_SECS.to_string(),
            ),
            proposal_auto_sync_error: None,
            bridge_status: BridgeServerStatus::default(),
            sys_prompt_editor: None,
            tpl_editor: None,
            tpl_editor_sys_select: SelectState::default(),
            confirm_delete_system_prompt: None,
            confirm_delete_prompt_template: None,
            secrets: SecretStore::in_memory(),
            clipboard: Arc::new(MemoryClipboard::new("")),
            url_launcher: Arc::new(RecordingUrlLauncher::default()),
            bridge_dispatch: None,
            bridge_server: None,
            bridge_config_tx: None,
            ai_http_transport: None,
            ai_async_result: Arc::new(Mutex::new(None)),
            gemini_test_async_result: Arc::new(Mutex::new(None)),
            bridge_async_result: Arc::new(Mutex::new(None)),
            in_flight_ai: None,
            in_flight_bridge: None,
            next_in_flight_seq: 1,
            analytics: AnalyticsState::new(),
            auto_vacuum_mode: AutoVacuumMode::Incremental,
            cleanup_cutoff_days: DEFAULT_CLEANUP_CUTOFF_DAYS,
            cleanup_cutoff_input: TextEdit::new(DEFAULT_CLEANUP_CUTOFF_DAYS.to_string()),
            cleanup_cutoff_error: None,
            history_auto_prune_schedule: HistoryAutoPruneSchedule::Off,
            tracked_event_retention_days: DEFAULT_TRACKED_EVENT_RETENTION_DAYS,
            tracked_event_retention_input: TextEdit::new(
                DEFAULT_TRACKED_EVENT_RETENTION_DAYS.to_string(),
            ),
            tracked_event_retention_error: None,
            synced_tracked_event_retention: DEFAULT_TRACKED_EVENT_RETENTION_DAYS.to_string(),
            pending_settings_import: None,
            import_settings_mode: SettingsImportMode::Merge,
            pending_cleanup_preview: None,
            desktop_backup_in_flight: false,
            server_backup_in_flight: false,
            auto_backup_enabled: DEFAULT_AUTO_BACKUP_ENABLED,
            backup_cadence: BackupCadence::Daily,
            backup_retention_count: DEFAULT_BACKUP_RETENTION_COUNT,
            backup_retention_input: TextEdit::new(DEFAULT_BACKUP_RETENTION_COUNT.to_string()),
            backup_retention_error: None,
            backup_dir: String::new(),
            effective_backup_dir_display: "backups/ (next to desktop.db)".to_string(),
            last_auto_backup_at: None,
            auto_backup_in_flight: false,
            restore_in_flight: false,
            pending_restore_backup: None,
            startup_recovery: None,
            recovery_complete_cb: None,
            recovery_ui_wake: None,
            file_dialog: Arc::new(SystemFileDialog),
            storage_async_results: Arc::new(Mutex::new(Vec::new())),
            ui_zoom: DEFAULT_UI_ZOOM,
            ui_zoom_input: TextEdit::new(format!("{DEFAULT_UI_ZOOM:.2}")),
            ui_zoom_error: None,
            start_minimized: false,
            preferred_browser: String::new(),
            preferred_browser_select: SelectState::default(),
            preferred_browser_custom_input: TextEdit::new(""),
            synced_preferred_browser: String::new(),
            inbox_auto_mark_read: true,
            inbox_show_deferred_banner: true,
            analytics_timezone: AnalyticsTimezone::UtcPlus2,
            analytics_range_loaded_from_store: false,
            tuning: TuningSettings::default(),
            tuning_inputs: crate::ui::settings_advanced::TuningInputs::default(),
            advanced_server_expanded: false,
            advanced_general_expanded: false,
            advanced_inbox_expanded: false,
            advanced_platform_expanded: false,
            advanced_about_expanded: false,
            advanced_providers_expanded: false,
            advanced_bridge_expanded: false,
            advanced_drafting_expanded: false,
            advanced_appearance_expanded: false,
            updater: None,
            update_channel: UpdateChannel::Stable,
            update_auto_check: DEFAULT_UPDATE_AUTO_CHECK,
            update_server_url: String::new(),
            update_server_url_input: TextEdit::new(""),
            update_server_url_error: None,
            synced_update_server_url: String::new(),
            update_status: crate::updater::UpdateUiStatus::Idle,
            update_release_notes: None,
            personas: Vec::new(),
            persona_editor: None,
            default_templates: Vec::new(),
            default_tpl_editor: None,
            confirm_delete_default_template: None,
            prefill_settings: PrefillPricingConfig::default(),
            prefill_price_pct_input: TextEdit::new("0"),
            prefill_extra_days_input: TextEdit::new("0"),
            prefill_save_seq: 0,
            apply_menu_open: false,
            prefill_preview: None,
            prefill_preview_tpl_select: SelectState::default(),
            prefill_already_applied: None,
            prefill_overwrite_confirm: None,
            prefill_transport: None,
            form_limits_cache: PrefillFormLimitsCache::new(),
            prefill_async_results: Arc::new(Mutex::new(Vec::new())),
            job_estimates: BTreeMap::new(),
            estimating_job_id: None,
            offer_estimate_async_result: Arc::new(Mutex::new(None)),
            ai_prefill_in_flight: BTreeMap::new(),
            ai_prefill_async_events: Arc::new(Mutex::new(Vec::new())),
            apply_rules: Vec::new(),
            default_apply_action: ApplyAction::default(),
            app_apply_action: ApplyAction::default(),
            notification_apply_action: ApplyAction::default(),
            app_apply_auto_submit: false,
            notification_apply_auto_submit: false,
            app_apply_override_rules: false,
            notification_apply_override_rules: false,
            scoring_app_apply_action_select: SelectState::default(),
            notif_apply_action_select: SelectState::default(),
            apply_rule_editor: None,
            apply_rule_preview_job_id: None,
            apply_rule_preview_job_select: SelectState::default(),
            ar_apply_action_select: SelectState::default(),
            ar_app_apply_action_select: SelectState::default(),
            ar_notif_apply_action_select: SelectState::default(),
            ar_app_auto_submit_select: SelectState::default(),
            ar_notif_auto_submit_select: SelectState::default(),
            ar_filter_profile_select: SelectState::default(),
            ar_default_tpl_select: SelectState::default(),
            ar_persona_select: SelectState::default(),
            ar_sys_prompt_select: SelectState::default(),
            ar_prompt_tpl_select: SelectState::default(),
            ar_auto_submit_select: SelectState::default(),
            ar_auto_apply_select: SelectState::default(),
            auto_submit_min_score_input: TextEdit::new(""),
            auto_submit_min_score_error: None,
            pending_auto_submit_mode_confirm: None,
            pending_auto_apply_enable_confirm: false,
            auto_submit_audit_log: Vec::new(),
            automation_audit_summary: None,
            automation_audit_30_days: false,
            auto_apply_handle: None,
            fp_min_budget_input: TextEdit::new(
                default_fp
                    .min_budget
                    .map(|v| format!("{v:.0}"))
                    .unwrap_or_default(),
            ),
            fp_max_budget_input: TextEdit::new(
                default_fp
                    .max_budget
                    .map(|v| format!("{v:.0}"))
                    .unwrap_or_default(),
            ),
            fp_min_days_input: TextEdit::new(
                default_fp
                    .min_delivery_days
                    .map(|v| v.to_string())
                    .unwrap_or_default(),
            ),
            fp_max_days_input: TextEdit::new(
                default_fp
                    .max_delivery_days
                    .map(|v| v.to_string())
                    .unwrap_or_default(),
            ),
            fp_target_skills_input: TextEdit::new(default_fp.target_skills.join(", ")),
            fp_preferred_langs_input: TextEdit::new(default_fp.preferred_languages.join(", ")),
            fp_hard_exclusions_input: TextEdit::new(default_fp.hard_exclusions.join(", ")),
            fp_khamsat_cats_input: TextEdit::new(default_fp.khamsat_categories.join(", ")),
            fp_available: default_fp.available,
            pol_min_score_input: TextEdit::new(default_pol.min_llm_score.to_string()),
            pol_draft_threshold_input: TextEdit::new(default_pol.draft_threshold.to_string()),
            pol_high_threshold_input: TextEdit::new(default_pol.high_score_threshold.to_string()),
            pol_mid_threshold_input: TextEdit::new(default_pol.mid_score_threshold.to_string()),
            pol_weight_client_trust_input: TextEdit::new(
                default_pol.weight_client_trust.to_string(),
            ),
            pol_weight_fit_input: TextEdit::new(default_pol.weight_fit.to_string()),
            pol_weight_budget_input: TextEdit::new(default_pol.weight_budget.to_string()),
            pol_min_hiring_rate_input: TextEdit::new(format!("{:.0}", default_pol.min_hiring_rate)),
            pol_min_age_days_input: TextEdit::new(default_pol.min_account_age_days.to_string()),
            pol_daily_cap_input: TextEdit::new(default_pol.daily_cap_cairo.to_string()),
            pol_cooldown_secs_input: TextEdit::new(default_pol.cooldown_base_secs.to_string()),
            pol_credit_floor_input: TextEdit::new(default_pol.credit_floor.to_string()),
            pol_active_limit_input: TextEdit::new(default_pol.active_project_limit.to_string()),
            pol_max_open_input: TextEdit::new(
                default_pol
                    .max_open_projects
                    .map(|v| v.to_string())
                    .unwrap_or_default(),
            ),
            pol_max_in_progress_input: TextEdit::new(
                default_pol
                    .max_in_progress_projects
                    .map(|v| v.to_string())
                    .unwrap_or_default(),
            ),
            pol_max_comms_input: TextEdit::new(
                default_pol
                    .max_ongoing_communications
                    .map(|v| v.to_string())
                    .unwrap_or_default(),
            ),
            pol_max_offers_input: TextEdit::new(
                default_pol
                    .max_offers
                    .map(|v| v.to_string())
                    .unwrap_or_default(),
            ),
            pol_style_limit_input: TextEdit::new(default_pol.style_example_limit.to_string()),
            pol_max_example_chars_input: TextEdit::new(default_pol.max_example_chars.to_string()),
            pol_quota_stale_hours_input: TextEdit::new(default_pol.quota_stale_hours.to_string()),
            pol_allow_new_client: default_pol.allow_new_client_metrics,
            pol_allow_missing_client: default_pol.allow_missing_client_metrics,
            pol_allow_missing_budget: default_pol.allow_missing_budget,
            pol_enforce_account_guardrails: default_pol.enforce_account_guardrails,
            pol_system_prompt_id: default_pol.system_prompt_id,
            pol_system_prompt_select: SelectState::default(),
            scoring_save_seq: 0,
            freelancer_profile: default_fp,
            apply_policy: default_pol,
            apply_decisions: BTreeMap::new(),
            apply_audit_log: Vec::new(),
            quota_available_bids_input: TextEdit::new(""),
            quota_active_projects_input: TextEdit::new(""),
            draft_editor_id: None,
            draft_editor_body: TextEdit::new(""),
            draft_regenerate_confirm: None,
            scoring_in_flight_jobs: BTreeSet::new(),
            scoring_async_results: Arc::new(Mutex::new(Vec::new())),
            profile_detect_in_flight: false,
            profile_detect_dialog: None,
            profile_detect_async_result: Arc::new(Mutex::new(None)),
        }
    }

    pub fn from_engine(
        engine: DesktopEngine,
        tokio_handle: tokio::runtime::Handle,
        secret_store_ready: bool,
    ) -> Self {
        let mut s = Self::empty();
        s.moli_env_overrides = engine.moli_env_overrides();
        s.engine = Some(engine);
        s.tokio_handle = Some(tokio_handle);
        s.secret_store_ready = secret_store_ready;
        s.reload_from_store_immediate();
        s
    }

    /// Populates realistic Arabic + English sample data for headless UI verification scenes.
    pub fn seed_demo_data(&mut self) {
        let now = Utc::now();
        let p1 = FilterProfile {
            id: 1,
            name: "Rust & Systems".to_string(),
            enabled: true,
            platforms: vec![Platform::Mostaql, Platform::Nafezly, Platform::Kafiil],
            categories: Vec::new(),
            allow_missing_category: false,
            project_type_filter: ProjectTypeFilter::All,
            include_keywords: vec!["rust".into(), "اضافه".into(), "extension".into()],
            include_mode: KeywordMode::Any,
            exclude_keywords: vec!["wordpress".into()],
            tags: vec!["Rust".into(), "TypeScript".into()],
            min_budget: Some(150.0),
            max_budget: Some(1500.0),
            allow_missing_budget: true,
            max_offers: Some(12),
        };
        let p2 = FilterProfile {
            id: 2,
            name: "SQL & DB".to_string(),
            enabled: true,
            platforms: vec![Platform::Khamsat, Platform::Mostaql],
            categories: Vec::new(),
            allow_missing_category: false,
            project_type_filter: ProjectTypeFilter::All,
            include_keywords: vec!["sql".into(), "database".into(), "قواعد البيانات".into()],
            include_mode: KeywordMode::Any,
            exclude_keywords: vec![],
            tags: vec![],
            min_budget: None,
            max_budget: None,
            allow_missing_budget: true,
            max_offers: None,
        };
        self.profiles = vec![p1.clone(), p2];
        self.draft = ProfileDraft::from_profile(&p1);

        let demo_jobs = vec![
            DesktopJob {
                id: 1,
                server_seq_id: Some(42),
                source: JobSource::Server,
                job: ScrapedJob {
                    platform: Platform::Mostaql,
                    external_id: "1293010".into(),
                    title: "Build Browser Extension with Rust & TypeScript (RTL Support)".into(),
                    description: "نحتاج إلى بناء إضافة متصفح حديثة تدعم اتجاه النص العربي وحقول RTL بدون كسر التخطيط.\n\n- Rust + WASM core module or lightweight native host\n- Clean TypeScript popup UI\n- Deterministic Arabic/English keyword filtering".into(),
                    url: "https://mostaql.com/project/1293010-design".into(),
                    budget_min: Some(500.0),
                    budget_max: Some(1000.0),
                    currency: Some("USD".into()),
                    budget_raw: Some("$500 - $1000".into()),
                    category: Some("برمجة، تطوير المواقع والتطبيقات".into()),
                    skills: vec!["Rust".into(), "TypeScript".into(), "Browser Extension".into()],
                    offers_count: Some(3),
                    offers_count_is_lower_bound: false,
                    project_type: Some(ProjectType::Fixed),
                    renew_every: None,
                    renew_raw: None,
                    duration_raw: Some("15 يوم".into()),
                    duration_days: Some(15),
                    project_status: None,
                    client_metrics_json: None,
                    attachments_json: None,
                    last_activity_at: None,
                    agreed_price: None,
                    agreed_duration_days: None,
                    views_count: None,
                    work_started_at: None,
                    completed_at: None,
                    category_id: None,
                    posted_at: Some(now - Duration::minutes(18)),
                    posted_raw: Some("18 min ago".into()),
                    scraped_at: now - Duration::minutes(1),
                },
                is_read: true,
                is_bookmarked: false,
                is_applied: false,
                is_hidden: false,
                is_matched: true,
                matched_profile_ids: vec![1],
                notification_state: NotificationState::Dispatched,
                detail_status: DetailFetchStatus::Ready,
                detail_fetched_at: Some(now - Duration::minutes(12)),
                detail_last_attempt_at: Some(now - Duration::minutes(12)),
                detail_error: None,
                notes: None,
            },
            DesktopJob {
                id: 2,
                server_seq_id: Some(41),
                source: JobSource::Server,
                job: ScrapedJob {
                    platform: Platform::Khamsat,
                    external_id: "801895".into(),
                    title: "مطلوب متخصص في قواعد البيانات لتنفيذ مشروع SQL".into(),
                    description: "Need an experienced database specialist to design normalized tables, write analytical SQL queries, and optimize indexing latency.".into(),
                    url: "https://khamsat.com/requests/801895".into(),
                    budget_min: None,
                    budget_max: None,
                    currency: None,
                    budget_raw: None,
                    category: Some("community_requests".into()),
                    skills: vec!["SQL".into(), "PostgreSQL".into()],
                    offers_count: Some(8),
                    offers_count_is_lower_bound: false,
                    project_type: None,
                    renew_every: None,
                    renew_raw: None,
                    duration_raw: None,
                    duration_days: None,
                    project_status: None,
                    client_metrics_json: None,
                    attachments_json: None,
                    last_activity_at: None,
                    agreed_price: None,
                    agreed_duration_days: None,
                    views_count: None,
                    work_started_at: None,
                    completed_at: None,
                    category_id: None,
                    posted_at: Some(now - Duration::hours(1)),
                    posted_raw: Some("1 hr ago".into()),
                    scraped_at: now - Duration::minutes(12),
                },
                is_read: false,
                is_bookmarked: false,
                is_applied: false,
                is_hidden: false,
                is_matched: true,
                matched_profile_ids: vec![2],
                notification_state: NotificationState::SuppressedQuietHours,
                detail_status: DetailFetchStatus::Ready,
                detail_fetched_at: Some(now - Duration::minutes(18)),
                detail_last_attempt_at: Some(now - Duration::minutes(18)),
                detail_error: None,
                notes: None,
            },
            DesktopJob {
                id: 3,
                server_seq_id: Some(40),
                source: JobSource::LocalFallback,
                job: ScrapedJob {
                    platform: Platform::Nafezly,
                    external_id: "902".into(),
                    title: "تطبيق موبايل لإدارة حجوزات مع لوحة تحكم TypeScript".into(),
                    description: "نحتاج إلى بناء لوحة إدارة بسيطة ومتجاوبة باستخدام TypeScript و REST API مع دعم الإشعارات الفورية.".into(),
                    url: "https://nafezly.com/project/902-mobile-app".into(),
                    budget_min: Some(300.0),
                    budget_max: Some(600.0),
                    currency: Some("USD".into()),
                    budget_raw: Some("$300 - $600".into()),
                    category: Some("برمجة، تطوير المواقع والتطبيقات".into()),
                    skills: vec!["TypeScript".into(), "REST API".into()],
                    offers_count: Some(5),
                    offers_count_is_lower_bound: false,
                    project_type: None,
                    renew_every: None,
                    renew_raw: None,
                    duration_raw: None,
                    duration_days: None,
                    project_status: None,
                    client_metrics_json: None,
                    attachments_json: None,
                    last_activity_at: None,
                    agreed_price: None,
                    agreed_duration_days: None,
                    views_count: None,
                    work_started_at: None,
                    completed_at: None,
                    category_id: None,
                    posted_at: Some(now - Duration::hours(3)),
                    posted_raw: Some("3 hr ago".into()),
                    scraped_at: now - Duration::minutes(35),
                },
                is_read: true,
                is_bookmarked: true,
                is_applied: false,
                is_hidden: false,
                is_matched: true,
                matched_profile_ids: vec![1],
                notification_state: NotificationState::Dispatched,
                detail_status: DetailFetchStatus::Ready,
                detail_fetched_at: Some(now - Duration::minutes(35)),
                detail_last_attempt_at: Some(now - Duration::minutes(35)),
                detail_error: None,
                notes: None,
            },
            DesktopJob {
                id: 4,
                server_seq_id: Some(39),
                source: JobSource::Server,
                job: ScrapedJob {
                    platform: Platform::Kafiil,
                    external_id: "26920".into(),
                    title: "مطلوب مترجم محترف لترجمة ملف من العربية إلى الألمانية".into(),
                    description: "أبحث عن مترجم محترف لترجمة مستند تقني بدقة عالية مع الحفاظ على المصطلحات الرسمية والتنسيق الأصلي.".into(),
                    url: "https://kafiil.com/project/26920".into(),
                    budget_min: Some(25.0),
                    budget_max: Some(50.0),
                    currency: Some("USD".into()),
                    budget_raw: Some("$25 - $50".into()),
                    category: Some("كتابة, صناعة محتوي, ترجمة و لغات".into()),
                    skills: vec!["Translation".into(), "German".into()],
                    offers_count: Some(22),
                    offers_count_is_lower_bound: false,
                    project_type: None,
                    renew_every: None,
                    renew_raw: None,
                    duration_raw: None,
                    duration_days: None,
                    project_status: None,
                    client_metrics_json: None,
                    attachments_json: None,
                    last_activity_at: None,
                    agreed_price: None,
                    agreed_duration_days: None,
                    views_count: None,
                    work_started_at: None,
                    completed_at: None,
                    category_id: None,
                    posted_at: Some(now - Duration::days(2)),
                    posted_raw: Some("2 days ago".into()),
                    scraped_at: now - Duration::hours(4),
                },
                is_read: true,
                is_bookmarked: false,
                is_applied: false,
                is_hidden: false,
                is_matched: true,
                matched_profile_ids: vec![2],
                notification_state: NotificationState::Dispatched,
                detail_status: DetailFetchStatus::Ready,
                detail_fetched_at: Some(now - Duration::hours(4)),
                detail_last_attempt_at: Some(now - Duration::hours(4)),
                detail_error: None,
                notes: None,
            },
        ];

        self.all_jobs_archive = demo_jobs.iter().map(|d| d.job.clone()).collect();
        self.jobs = demo_jobs;
        self.selected_job_id = Some(1);
        self.sync_note_editor_for_selection();
        self.refresh_unread_count();
        self.last_synced_seq_id = 42;
        self.connection_state = ServerConnectionState::Connected {
            url: self.server_url_input.text.clone(),
            sse_live: true,
        };
        self.recompute_dry_run();
        if self.system_prompts.is_empty() {
            self.system_prompts.push(SystemPrompt {
                id: 1,
                name: DEFAULT_SYSTEM_PROMPT_NAME.into(),
                prompt_text: DEFAULT_SYSTEM_PROMPT_TEXT.into(),
                is_default: true,
                updated_at: now,
            });
        }
        if self.prompt_templates.is_empty() {
            self.prompt_templates = vec![
                PromptTemplate {
                    id: 1,
                    name: DEFAULT_TEMPLATE_NAME.into(),
                    category: None,
                    body: DEFAULT_TEMPLATE_BODY.into(),
                    system_prompt_id: Some(1),
                    updated_at: now,
                },
                PromptTemplate {
                    id: 2,
                    name: DEFAULT_SHORT_TEMPLATE_NAME.into(),
                    category: None,
                    body: DEFAULT_SHORT_TEMPLATE_BODY.into(),
                    system_prompt_id: Some(1),
                    updated_at: now,
                },
                PromptTemplate {
                    id: 3,
                    name: DEFAULT_CLARIFYING_TEMPLATE_NAME.into(),
                    category: None,
                    body: DEFAULT_CLARIFYING_TEMPLATE_BODY.into(),
                    system_prompt_id: Some(1),
                    updated_at: now,
                },
            ];
        }
        if self.sent_applications.is_empty() {
            self.sent_applications = vec![
                ProposalRecord {
                    id: 1,
                    job_id: Some(3),
                    platform: Platform::Mostaql,
                    external_job_id: Some("120001".into()),
                    external_bid_id: None,
                    source: ProposalOrigin::Manual,
                    project_title: "Rust CLI & SQLite Automation".into(),
                    project_url: "https://mostaql.com/project/120001".into(),
                    status: ProposalStatus::Completed,
                    raw_status: None,
                    bid_amount: Some(450.0),
                    currency: Some("USD".into()),
                    duration_days: Some(7),
                    body: Some("Built a zero-dependency Rust CLI with WAL-backed SQLite sync and full integration tests. Happy to deliver a milestone plan today.".into()),
                    notes: None,
                    submitted_at: Some(now - Duration::days(3)),
                    last_seen_at: None,
                    is_hidden: false,
                    is_pinned: true,
                    language: Some("en".into()),
                    skills: vec!["Rust".into(), "SQLite".into()],
                    category: None,
                    outcome: Some(ProposalOutcome::Won),
                    created_at: now - Duration::days(3),
                    updated_at: now - Duration::days(3),
                },
                ProposalRecord {
                    id: 2,
                    job_id: None,
                    platform: Platform::Mostaql,
                    external_job_id: Some("1293099".into()),
                    external_bid_id: Some("900201".into()),
                    source: ProposalOrigin::Extension,
                    project_title: "بناء واجهة برمجية لمزامنة الفواتير مع SQLite".into(),
                    project_url: "https://mostaql.com/project/1293099".into(),
                    status: ProposalStatus::Pending,
                    raw_status: Some("بانتظار الموافقة".into()),
                    bid_amount: Some(320.0),
                    currency: Some("USD".into()),
                    duration_days: Some(6),
                    body: Some("خبرة عملية في بناء واجهات API سريعة وموثوقة مع SQLite WAL واختبارات تكامل شاملة.".into()),
                    notes: None,
                    submitted_at: Some(now - Duration::hours(4)),
                    last_seen_at: Some(now - Duration::minutes(14)),
                    is_hidden: false,
                    is_pinned: false,
                    language: Some("ar".into()),
                    skills: vec!["Rust".into(), "API".into()],
                    category: None,
                    outcome: None,
                    created_at: now - Duration::hours(4),
                    updated_at: now - Duration::minutes(14),
                },
                ProposalRecord {
                    id: 3,
                    job_id: None,
                    platform: Platform::Nafezly,
                    external_job_id: Some("60652".into()),
                    external_bid_id: Some("700112".into()),
                    source: ProposalOrigin::Extension,
                    project_title: "Refactoring Webhook Worker & Rate Limiting".into(),
                    project_url: "https://nafezly.com/project/60652".into(),
                    status: ProposalStatus::InProgress,
                    raw_status: Some("قيد التنفيذ".into()),
                    bid_amount: Some(280.0),
                    currency: Some("USD".into()),
                    duration_days: Some(5),
                    body: Some("Will refactor the worker queue with bounded retries, exponential backoff, and structured metrics.".into()),
                    notes: None,
                    submitted_at: Some(now - Duration::days(6)),
                    last_seen_at: Some(now - Duration::minutes(40)),
                    is_hidden: false,
                    is_pinned: false,
                    language: Some("en".into()),
                    skills: vec!["TypeScript".into(), "Queues".into()],
                    category: None,
                    outcome: None,
                    created_at: now - Duration::days(6),
                    updated_at: now - Duration::minutes(40),
                },
            ];
            self.proposal_sync_states.insert(
                Platform::Mostaql,
                ProposalSyncState {
                    platform: Platform::Mostaql,
                    auth_status: ProposalSyncAuthStatus::Ok,
                    last_attempted_at: Some(now - Duration::minutes(14)),
                    last_synced_at: Some(now - Duration::minutes(14)),
                    last_error: None,
                    available_bids: Some(8),
                    active_projects_count: Some(1),
                    total_bids_count: None,
                    waiting_bids_count: None,
                    max_bids_limit: None,
                    active_projects_is_manual: false,
                    quota_fetched_at: Some(now - Duration::minutes(14)),
                    quota_warning: None,
                },
            );
            self.sync_proposal_note_editor_for_selection();
        }
        self.refresh_selected_client_history();
        if self.personas.is_empty() {
            self.personas = vec![
                radar_core::FreelancerPersona {
                    id: "11111111-1111-4111-8111-111111111111".into(),
                    name: "Default".into(),
                    experience: "مهندس برمجيات متخصص في Rust وقواعد البيانات وبناء إضافات المتصفح.".into(),
                    portfolio: "https://github.com/MahmoudAhmed184".into(),
                    tone: "مباشر وواضح وعملي دون حشو.".into(),
                    language: radar_core::PersonaLanguage::Ar,
                    is_default: true,
                    created_at: now - Duration::days(3),
                    updated_at: now - Duration::days(1),
                },
                radar_core::FreelancerPersona {
                    id: "22222222-2222-4222-8222-222222222222".into(),
                    name: "Rust and Extensions".into(),
                    experience: "Built production Rust CLI/API tools, SQLite FTS5 apps, and MV3 browser extensions.".into(),
                    portfolio: "https://github.com/MahmoudAhmed184/Radar".into(),
                    tone: "Concise, technical, and milestone-focused.".into(),
                    language: radar_core::PersonaLanguage::En,
                    is_default: false,
                    created_at: now - Duration::days(2),
                    updated_at: now - Duration::hours(6),
                },
            ];
        }
        if self.all_drafts.is_empty() {
            self.all_drafts.push(ProposalDraft {
                id: 1,
                job_id: Some(1),
                platform: Platform::Mostaql,
                external_job_id: Some("1293010".into()),
                system_prompt_id: Some(1),
                template_id: None,
                prompt_template_id: Some(1),
                draft_text: "I can build this RTL-safe Rust + TypeScript browser extension with clean MV3 isolation and automated tests. First milestone: core protocol and popup layout in 3 days.".into(),
                model_name: Some(DEFAULT_GEMINI_MODEL_ID.into()),
                execution_mode: Some(ExecutionMode::DirectApi),
                provider: Some("gemini".into()),
                prompt_snapshot: Some("Rendered prompt snapshot".into()),
                suggested_bid: Some(700.0),
                suggested_days: Some(7),
                currency: Some("USD".into()),
                request_id: None,
                error_reason: None,
                expires_at: None,
                user_edited: false,
                style_example_ids: vec![1],
                linter_flags: vec![],
                persona_id: None,
                persona_name: None,
                status: DraftStatus::Draft,
                created_at: now - Duration::minutes(12),
                updated_at: now - Duration::minutes(12),
            });
        }
        if self.tracked_jobs.is_empty()
            && let Some(first) = self.jobs.first().cloned()
        {
            let snap = TrackedSnapshot {
                project_status: Some(radar_core::ProjectStatus::Open),
                project_status_raw: Some("مفتوح".into()),
                offers_count: Some(14),
                avg_offer_amount: Some(420.0),
                ongoing_communications: Some(2),
                client_hiring_rate: Some(78.0),
                client_open_projects: Some(1),
                client_in_progress_projects: Some(2),
                client_name: Some("Ahmed Hassan".into()),
                client_joined: Some("2022-04-12".into()),
            };
            let key = first.job.composite_key();
            self.tracked_jobs.insert(
                key.clone(),
                TrackedJob {
                    platform: first.job.platform,
                    external_id: first.job.external_id.clone(),
                    is_tracked: true,
                    tracking_state: TrackingState::Active,
                    stop_reason: None,
                    is_applied: first.is_applied,
                    manual_retrack_on_closed: false,
                    next_poll_at: Some(now + Duration::minutes(6)),
                    last_poll_at: Some(now - Duration::minutes(2)),
                    last_change_at: Some(now - Duration::minutes(2)),
                    last_manual_check_at: None,
                    consecutive_not_found: 0,
                    consecutive_poll_failures: 0,
                    ownership_epoch: 0,
                    client_updated_at: now - Duration::minutes(2),
                    first_seen_at: now - Duration::hours(3),
                    latest_snapshot: Some(snap.clone()),
                    sync_pending: false,
                    has_unread_high_signal: true,
                },
            );
            self.tracked_events.insert(
                key,
                vec![
                    TrackedEvent {
                        event_seq_id: 2,
                        platform: first.job.platform,
                        external_id: first.job.external_id.clone(),
                        event_kind: radar_core::TrackedEventKind::CommsIncreased,
                        changed_fields: vec![
                            radar_core::TrackedFieldChange {
                                field: "ongoing_communications".into(),
                                label: "Ongoing comms".into(),
                                old_value: Some("0".into()),
                                new_value: Some("2".into()),
                                is_high_signal: true,
                            },
                            radar_core::TrackedFieldChange {
                                field: "offers_count".into(),
                                label: "Offers".into(),
                                old_value: Some("10".into()),
                                new_value: Some("14".into()),
                                is_high_signal: false,
                            },
                        ],
                        is_high_signal: true,
                        snapshot: snap.clone(),
                        recorded_at: now - Duration::minutes(2),
                        job_title: Some(first.job.title.clone()),
                    },
                    TrackedEvent {
                        event_seq_id: 1,
                        platform: first.job.platform,
                        external_id: first.job.external_id,
                        event_kind: radar_core::TrackedEventKind::Baseline,
                        changed_fields: vec![],
                        is_high_signal: false,
                        snapshot: snap,
                        recorded_at: now - Duration::hours(2),
                        job_title: Some(first.job.title),
                    },
                ],
            );
        }

        self.server_health = Some(ServerHealthSnapshot {
            config: ServerConfig {
                window_start_eet: "09:00".into(),
                window_end_eet: "21:00".into(),
                global_paused: false,
                enabled_platforms: vec![Platform::Mostaql, Platform::Khamsat, Platform::Kafiil],
                tracked_event_retention_days: DEFAULT_TRACKED_EVENT_RETENTION_DAYS,
                tuning: ServerTuning::default(),
                listing_sources: BTreeMap::new(),
            },
            platforms: vec![
                PlatformHealth {
                    platform: Platform::Mostaql,
                    status: HealthStatus::Warning,
                    last_check_at: Some(now - Duration::seconds(42)),
                    last_success_at: None,
                    last_new_job_at: Some(now - Duration::minutes(46)),
                    last_http_status: Some(202),
                    consecutive_http_failures: 3,
                    consecutive_zero_parses: 0,
                    backoff_until: Some(now + Duration::minutes(4)),
                    last_etag: None,
                    last_modified: None,
                    last_rss_etag: None,
                    last_rss_modified: None,
                    rss_fallback_active: false,
                    last_error: Some("AWS WAF challenge".into()),
                    total_inserted: 18,
                    coverage_warning: None,
                    last_listing_ids: Vec::new(),
                },
                PlatformHealth {
                    platform: Platform::Khamsat,
                    status: HealthStatus::Backoff,
                    last_check_at: Some(now - Duration::seconds(28)),
                    last_success_at: Some(now - Duration::minutes(12)),
                    last_new_job_at: Some(now - Duration::minutes(18)),
                    last_http_status: Some(202),
                    consecutive_http_failures: 1,
                    consecutive_zero_parses: 0,
                    backoff_until: Some(now + Duration::seconds(52)),
                    last_etag: None,
                    last_modified: None,
                    last_rss_etag: None,
                    last_rss_modified: None,
                    rss_fallback_active: false,
                    last_error: Some("Backoff 60s".into()),
                    total_inserted: 14,
                    coverage_warning: None,
                    last_listing_ids: Vec::new(),
                },
                PlatformHealth {
                    platform: Platform::Nafezly,
                    status: HealthStatus::Disabled,
                    last_check_at: Some(now - Duration::minutes(8)),
                    last_success_at: Some(now - Duration::minutes(9)),
                    last_new_job_at: Some(now - Duration::minutes(15)),
                    last_http_status: Some(403),
                    consecutive_http_failures: 3,
                    consecutive_zero_parses: 0,
                    backoff_until: None,
                    last_etag: None,
                    last_modified: None,
                    last_rss_etag: None,
                    last_rss_modified: None,
                    rss_fallback_active: false,
                    last_error: Some("Local residential IP".into()),
                    total_inserted: 10,
                    coverage_warning: None,
                    last_listing_ids: Vec::new(),
                },
                PlatformHealth {
                    platform: Platform::Kafiil,
                    status: HealthStatus::Healthy,
                    last_check_at: Some(now - Duration::seconds(11)),
                    last_success_at: Some(now - Duration::seconds(11)),
                    last_new_job_at: Some(now - Duration::minutes(4)),
                    last_http_status: Some(200),
                    consecutive_http_failures: 0,
                    consecutive_zero_parses: 0,
                    backoff_until: None,
                    last_etag: Some("\"k-89\"".into()),
                    last_modified: None,
                    last_rss_etag: None,
                    last_rss_modified: None,
                    rss_fallback_active: false,
                    last_error: None,
                    total_inserted: 31,
                    coverage_warning: None,
                    last_listing_ids: Vec::new(),
                },
            ],
            latest_seq_id: 42,
            total_jobs: 73,
            server_time: now,
        });

        self.local_scrapers = vec![
            LocalScraperEntry {
                mode: MonitoringMode::Radar,
                platform: Platform::Mostaql,
                enabled: false,
                health: PlatformHealth::new(Platform::Mostaql),
            },
            LocalScraperEntry {
                mode: MonitoringMode::Radar,
                platform: Platform::Khamsat,
                enabled: false,
                health: PlatformHealth::new(Platform::Khamsat),
            },
            LocalScraperEntry {
                mode: MonitoringMode::Radar,
                platform: Platform::Nafezly,
                enabled: true,
                health: PlatformHealth {
                    platform: Platform::Nafezly,
                    status: HealthStatus::Healthy,
                    last_check_at: Some(now - Duration::seconds(19)),
                    last_success_at: Some(now - Duration::seconds(19)),
                    last_new_job_at: Some(now - Duration::minutes(7)),
                    last_http_status: Some(200),
                    consecutive_http_failures: 0,
                    consecutive_zero_parses: 0,
                    backoff_until: None,
                    last_etag: Some("\"nf-4\"".into()),
                    last_modified: None,
                    last_rss_etag: None,
                    last_rss_modified: None,
                    rss_fallback_active: false,
                    last_error: None,
                    total_inserted: 6,
                    coverage_warning: None,
                    last_listing_ids: Vec::new(),
                },
            },
            LocalScraperEntry {
                mode: MonitoringMode::Radar,
                platform: Platform::Kafiil,
                enabled: false,
                health: PlatformHealth::new(Platform::Kafiil),
            },
        ];

        self.default_templates = vec![
            DefaultTemplate {
                id: 1,
                name: "Rust and Web Development".to_string(),
                category: Some("برمجة، تطوير المواقع والتطبيقات".to_string()),
                normalized_category: Some("programming_development".to_string()),
                body: "مرحباً، قرأت تفاصيل المشروع بعناية ولدي خبرة عملية في بناء تطبيقات Rust وTypeScript وإضافات المتصفح مع دعم كامل للغة العربية وRTL.\n\nأستطيع البدء فوراً وتسليم نسخة أولية قابلة للاختبار مع توثيق واضح.".to_string(),
                is_default: false,
                updated_at: now - Duration::minutes(40),
            },
            DefaultTemplate {
                id: 2,
                name: "General Fallback Proposal".to_string(),
                category: None,
                normalized_category: None,
                body: "Hello! I reviewed your project requirements carefully and would be glad to help deliver a clean, well-tested solution on time.\n\nPlease share any extra technical constraints or preferred milestones so we can get started quickly.".to_string(),
                is_default: true,
                updated_at: now - Duration::hours(2),
            },
        ];
        self.seed_scoring_demo_data();
    }

    pub fn reload_from_store(&mut self) {
        self.reload_domains(UiDirty::ALL, false);
    }

    pub fn reload_from_store_immediate(&mut self) {
        self.reload_domains(UiDirty::ALL, true);
    }

    /// Handles a background `DesktopEngine` UI wake: defers all SQLite work while the window is
    /// closed to the tray, and reloads only the domains actually dirtied when the window is open.
    pub fn on_engine_wake(&mut self) {
        let Some(engine) = &self.engine else {
            return;
        };
        let dirty = engine.take_dirty_domains();
        let domains = if dirty == 0 { UiDirty::ALL } else { dirty };
        if !self.window_open {
            self.pending_wake_domains |= domains;
            return;
        }
        self.reload_domains(domains, false);
    }

    /// Marks the desktop window visible and flushes any background wake domains accumulated while
    /// minimized/closed to the system tray.
    pub fn on_window_opened(&mut self) {
        self.window_open = true;
        self.window_state
            .on_window_opened(std::time::Instant::now());
        let pending = std::mem::take(&mut self.pending_wake_domains);
        if pending != 0 {
            self.reload_domains(pending, false);
        }
    }

    /// Flushes active job/proposal note buffers and pending window geometry before hiding to tray.
    pub fn on_window_closed(&mut self) {
        let _ = self.flush_active_note();
        let _ = self.flush_active_proposal_note();
        self.window_state.flush_now();
        self.window_open = false;
    }

    fn reload_domains(&mut self, domains: u8, flush_pending: bool) {
        let Some(engine) = self.engine.clone() else {
            return;
        };
        let full = domains == UiDirty::ALL;
        let load_config = full || (domains & UiDirty::CONFIG) != 0;
        let load_jobs = full || (domains & UiDirty::JOBS) != 0;
        let load_health = full || (domains & UiDirty::HEALTH) != 0;
        let load_tracked = full || (domains & UiDirty::TRACKED) != 0;
        let load_proposals = full || (domains & UiDirty::PROPOSALS) != 0;

        if load_config && let Ok(profiles) = engine.store.list_filter_profiles() {
            self.profiles = profiles;
        }
        if load_jobs && let Ok(decisions) = engine.store.list_latest_apply_decisions() {
            self.apply_decisions = decisions;
        }
        let reload_job_view =
            load_jobs || load_config || (load_tracked && self.sidebar_view == SidebarView::Tracked);
        if reload_job_view {
            if let Ok(pol) = engine.store.get_apply_policy() {
                self.sync_auto_submit_inputs_from_policy(&pol);
                self.apply_policy = pol;
            }
            self.refresh_counts_from_store();
            let query = self.build_current_job_list_query(false);
            if let Ok(page) = engine
                .store
                .list_jobs_page(&query, None, self.jobs_page_size)
            {
                if flush_pending {
                    self.flush_active_note();
                    self.has_loaded_initial_jobs = true;
                    self.pending_new_job_ids.clear();
                    self.deferred_jobs.clear();
                    self.apply_loaded_page_1(page);
                    if self.search_query.text.trim().is_empty() {
                        self.search_results = None;
                        self.search_error = None;
                        self.ensure_valid_selection();
                    } else {
                        self.refresh_search();
                    }
                } else {
                    self.apply_store_page(page);
                }
            }
        }
        // Only hold the full dry-run archive while the Filter Profile modal is open.
        if self.filter_form_open && load_jobs {
            if let Ok(archive) = engine.store.all_jobs_for_dry_run() {
                self.all_jobs_archive = archive;
            }
        } else if !self.filter_form_open && !self.all_jobs_archive.is_empty() {
            self.all_jobs_archive.clear();
            self.all_jobs_archive.shrink_to_fit();
        }
        if (load_config || load_jobs)
            && let Ok(sync) = engine.store.get_sync_state()
        {
            self.sync_backup_settings_from_store(&sync, engine.store.db_path());
            self.monitoring_mode = sync.monitoring_mode;
            self.last_synced_seq_id = sync.last_synced_seq_id;
            self.alerts_paused = sync.alerts_paused;
            let notif_prefs = sync.notification_preferences();
            let b_str = notif_prefs.batch_summary_threshold.to_string();
            if b_str != self.synced_notification_batch_threshold
                && self.notification_batch_threshold_input.text
                    == self.synced_notification_batch_threshold
            {
                self.notification_batch_threshold_input = TextEdit::new(&b_str);
                self.synced_notification_batch_threshold = b_str;
            }
            self.notification_prefs = notif_prefs;
            self.local_paused = sync.local_paused;
            self.theme_mode = sync.theme_mode;
            self.sidebar.set_open(!sync.sidebar_collapsed);
            self.last_persisted_sidebar_collapsed
                .store(sync.sidebar_collapsed, Ordering::Relaxed);
            if sync.server_base_url != self.synced_server_url
                && self.server_url_input.text == self.synced_server_url
            {
                self.server_url_input = TextEdit::new(&sync.server_base_url);
                self.synced_server_url = sync.server_base_url;
            }
            if sync.local_window_start_eet != self.synced_local_start
                && self.local_start_input.text == self.synced_local_start
            {
                self.local_start_input = TextEdit::new(&sync.local_window_start_eet);
                self.synced_local_start = sync.local_window_start_eet;
            }
            if sync.local_window_end_eet != self.synced_local_end
                && self.local_end_input.text == self.synced_local_end
            {
                self.local_end_input = TextEdit::new(&sync.local_window_end_eet);
                self.synced_local_end = sync.local_window_end_eet;
            }
            self.moli_enabled = sync.moli_enabled;
            let norm_path = normalize_moli_path(&sync.moli_path);
            if let Some(env_path) = &self.moli_env_overrides.moli_path {
                let env_str = env_path.to_string_lossy().into_owned();
                if self.moli_path_input.text != env_str {
                    self.moli_path_input = TextEdit::new(&env_str);
                }
                self.synced_moli_path = norm_path;
            } else if norm_path != self.synced_moli_path
                && self.moli_path_input.text == self.synced_moli_path
            {
                self.moli_path_input = TextEdit::new(&norm_path);
                self.synced_moli_path = norm_path;
            }
            let r_str = sync.moli_readiness_timeout_secs.to_string();
            if r_str != self.synced_moli_readiness_secs
                && self.moli_readiness_timeout_input.text == self.synced_moli_readiness_secs
            {
                self.moli_readiness_timeout_input = TextEdit::new(&r_str);
                self.synced_moli_readiness_secs = r_str;
            }
            let p_str = sync.moli_process_timeout_secs.to_string();
            if p_str != self.synced_moli_process_secs
                && self.moli_process_timeout_input.text == self.synced_moli_process_secs
            {
                self.moli_process_timeout_input = TextEdit::new(&p_str);
                self.synced_moli_process_secs = p_str;
            }
            self.refresh_browser_fallback_status();
            self.proxy_mode = sync.proxy_mode;
            let norm_proxy_url = if sync.proxy_custom_url.trim().is_empty() {
                String::new()
            } else {
                strip_proxy_credentials(&sync.proxy_custom_url)
            };
            if norm_proxy_url != self.synced_proxy_url
                && self.proxy_url_input.text == self.synced_proxy_url
            {
                self.proxy_url_input = TextEdit::new(&norm_proxy_url);
                self.synced_proxy_url = norm_proxy_url;
            }
            self.refresh_proxy_status();
            let zoom = clamp_ui_zoom(sync.ui_zoom);
            self.ui_zoom = zoom;
            if !self.ui_zoom_input.focused && self.ui_zoom_error.is_none() {
                self.ui_zoom_input = TextEdit::new(format!("{zoom:.2}"));
            }
            self.start_minimized = sync.start_minimized;
            if sync.preferred_browser != self.synced_preferred_browser
                && self.preferred_browser_custom_input.text == self.synced_preferred_browser
            {
                self.preferred_browser_custom_input = TextEdit::new(&sync.preferred_browser);
                self.synced_preferred_browser = sync.preferred_browser.clone();
            }
            self.preferred_browser = sync.preferred_browser;
            if let Some(srv) = &self.bridge_server {
                srv.set_preferred_browser(&self.preferred_browser);
            }
            self.inbox_auto_mark_read = sync.inbox_auto_mark_read;
            self.inbox_show_deferred_banner = sync.inbox_show_deferred_banner;
            self.default_apply_action = sync.default_apply_action;
            self.app_apply_action = sync.app_apply_action;
            self.notification_apply_action = sync.notification_apply_action;
            self.app_apply_auto_submit = sync.app_apply_auto_submit;
            self.notification_apply_auto_submit = sync.notification_apply_auto_submit;
            self.app_apply_override_rules = sync.app_apply_override_rules;
            self.notification_apply_override_rules = sync.notification_apply_override_rules;
            self.analytics_timezone = sync.analytics_timezone;
            if !self.analytics_range_loaded_from_store || full {
                self.analytics.time_range = sync.analytics_time_range;
                self.analytics_range_loaded_from_store = true;
            }
            self.cleanup_cutoff_days = sync.cleanup_cutoff_days;
            if !self.cleanup_cutoff_input.focused && self.cleanup_cutoff_error.is_none() {
                self.cleanup_cutoff_input = TextEdit::new(sync.cleanup_cutoff_days.to_string());
            }
            self.history_auto_prune_schedule = sync.history_auto_prune_schedule;
            self.tracked_event_retention_days = sync.tracked_event_retention_days;
            let ret_str = sync.tracked_event_retention_days.to_string();
            if ret_str != self.synced_tracked_event_retention
                && self.tracked_event_retention_input.text == self.synced_tracked_event_retention
            {
                self.tracked_event_retention_input = TextEdit::new(&ret_str);
                self.synced_tracked_event_retention = ret_str;
            }
            self.update_channel = sync.update_channel;
            self.update_auto_check = sync.update_auto_check;
            if sync.update_server_url != self.synced_update_server_url
                && self.update_server_url_input.text == self.synced_update_server_url
            {
                self.update_server_url_input = TextEdit::new(&sync.update_server_url);
                self.synced_update_server_url = sync.update_server_url.clone();
            }
            self.update_server_url = sync.update_server_url;
            let loaded_tuning = sync.tuning.clamped();
            if loaded_tuning != self.tuning && !self.tuning_inputs.any_server_input_focused() {
                self.tuning = loaded_tuning;
                self.tuning_inputs =
                    crate::ui::settings_advanced::TuningInputs::from_tuning(&loaded_tuning);
            }
        }
        if load_config {
            if let Ok(quiet) = engine.store.get_quiet_hours() {
                self.quiet_hours = quiet;
            }
            if let Ok(prefs) = engine.store.list_platform_preferences() {
                self.platform_preferences = prefs;
            }
            if let Ok(prefill_cfg) = engine.store.get_prefill_settings() {
                self.sync_prefill_settings_from_store(prefill_cfg, false);
            }
            if let Ok(rules) = engine.store.list_apply_rules() {
                self.apply_rules = rules;
            }
            self.refresh_automation_audit_log();
        }
        // Only query `local_scraper_state` when config changed or local scraping is actually active.
        let local_active = self.monitoring_mode == MonitoringMode::Local
            || self.local_scrapers.iter().any(|e| e.enabled);
        if (load_config || (load_health && local_active))
            && let Ok(scrapers) = engine.store.list_local_scraper_state(self.monitoring_mode)
        {
            self.local_scrapers = scrapers;
        }
        if !self.static_store_loaded {
            self.refresh_browser_fallback_status();
            if let Ok(mode) = engine.store.auto_vacuum_mode() {
                self.auto_vacuum_mode = mode;
            }
            self.static_store_loaded = true;
        }
        for msg in engine.drain_pending_toasts() {
            self.push_toast(msg, None);
        }
        self.server_health = engine.cached_server_health();
        self.connection_state = engine.connection_state();
        if let Some((seq, msg)) = engine.latest_status_message()
            && seq != self.last_engine_status_seq
        {
            self.last_engine_status_seq = seq;
            if self.monitoring_mode == MonitoringMode::Radar
                && matches!(self.connection_state, ServerConnectionState::Error { .. })
            {
                self.push_toast(msg, None);
            }
        }
        if let (ServerConnectionState::Connected { url, .. }, Some(snap)) =
            (&self.connection_state, &self.server_health)
            && self.synced_schedule_url.as_deref() != Some(url.as_str())
        {
            if !self.tuning_inputs.any_server_input_focused()
                && snap.config.tuning != self.tuning.server
            {
                self.tuning.server = snap.config.tuning.clamped();
                self.tuning_inputs
                    .sync_server_discovery(&self.tuning.server);
                self.tuning_inputs.sync_server_tracking(&self.tuning.server);
            }
            if self.server_start_input.text == self.last_synced_server_start {
                self.server_start_input = TextEdit::new(&snap.config.window_start_eet);
                self.last_synced_server_start = snap.config.window_start_eet.clone();
            }
            if self.server_end_input.text == self.last_synced_server_end {
                self.server_end_input = TextEdit::new(&snap.config.window_end_eet);
                self.last_synced_server_end = snap.config.window_end_eet.clone();
            }
            self.synced_schedule_url = Some(url.clone());
        }
        self.drain_test_notification_result();
        self.drain_detail_refresh_results();
        self.drain_tracked_async_results();
        if load_tracked {
            self.reload_tracked_from_store();
        }
        self.drain_ai_async_result();
        self.drain_bridge_async_result();
        self.drain_ai_prefill_async_results();
        self.drain_gemini_test_async_result();
        self.drain_proposal_sync_results();
        if load_config {
            self.sanitize_analytics_profile_selection();
        }
        if load_proposals {
            self.reload_ai_from_store();
            if !self.applications_search_query.text.trim().is_empty() {
                self.refresh_applications_search();
            }
        }
        if self.filter_form_open && (load_jobs || load_config) {
            self.recompute_dry_run();
        }
    }

    fn spawn_blocking_work(&self, name: &'static str, work: impl FnOnce() + Send + 'static) {
        if let Some(handle) = &self.tokio_handle {
            handle.spawn_blocking(work);
        } else {
            let _ = std::thread::Builder::new().name(name.into()).spawn(work);
        }
    }

    /// Returns whether quiet hours currently silence live job alerts and health popups.
    pub fn is_quiet_hours_active(&self, now_utc: DateTime<Utc>) -> bool {
        self.quiet_hours.enabled
            && is_within_cairo_window(
                now_utc,
                &self.quiet_hours.start_eet,
                &self.quiet_hours.end_eet,
            )
    }

    /// Returns the combined four-state live job alert status for Settings and the sidebar footer.
    pub fn alert_delivery_status(&self, now_utc: DateTime<Utc>) -> AlertDeliveryStatus {
        let in_quiet = self.is_quiet_hours_active(now_utc);
        match (self.alerts_paused, in_quiet) {
            (false, false) => AlertDeliveryStatus::Active,
            (true, false) => AlertDeliveryStatus::Paused,
            (false, true) => AlertDeliveryStatus::QuietHours,
            (true, true) => AlertDeliveryStatus::PausedAndQuietHours,
        }
    }

    /// Drains any completed background test notification result into UI state.
    pub fn drain_test_notification_result(&mut self) -> bool {
        let result = self
            .test_notification_result
            .lock()
            .expect("test notification result mutex")
            .take();
        let Some(res) = result else {
            return false;
        };
        self.test_notification_sending = false;
        match res {
            Ok(()) => self.push_toast("Test notification sent", None),
            Err(err) => self.push_toast(format!("Test notification failed: {err}"), None),
        }
        true
    }

    /// Returns the Stage 2 detail refresh routing decision for `platform` under current mode.
    pub fn detail_refresh_route(&self, platform: Platform) -> DetailRefreshRoute {
        let local_ip = self
            .local_scrapers
            .iter()
            .find(|e| e.platform == platform)
            .is_some_and(|e| e.enabled);
        resolve_detail_refresh_route(self.monitoring_mode, local_ip)
    }

    /// Returns `true` when any modal dialog or palette overlay is currently open.
    pub fn has_open_modal(&self) -> bool {
        self.settings_open
            || self.license_dialog_open
            || self.filter_form_open
            || self.cmd_palette_open
            || self.composer.is_some()
            || self.gemini_privacy_dialog_open
            || self.sys_prompt_editor.is_some()
            || self.tpl_editor.is_some()
            || self.confirm_delete_system_prompt.is_some()
            || self.confirm_delete_prompt_template.is_some()
            || self.default_tpl_editor.is_some()
            || self.persona_editor.is_some()
            || self.apply_rule_editor.is_some()
            || self.confirm_delete_default_template.is_some()
            || self.prefill_preview.is_some()
            || self.prefill_already_applied.is_some()
            || self.prefill_overwrite_confirm.is_some()
            || self.profile_detect_dialog.is_some()
            || self.draft_regenerate_confirm.is_some()
            || self.confirm_delete_filter.is_some()
            || self.unsaved_dialog.is_some()
            || self.pending_settings_import.is_some()
            || self.pending_cleanup_preview.is_some()
            || self.pending_restore_backup.is_some()
            || self.startup_recovery.is_some()
    }

    /// Returns `true` when single-key reading shortcuts (`J`, `K`, `B`, `O`, `A`, `T`)
    /// must be suppressed because a modal, dropdown menu, delete dialog, or text input is active (#21).
    pub fn should_block_single_key_shortcuts(&self) -> bool {
        self.has_open_modal()
            || self.note_popover_open
            || self.proposal_note_popover_open
            || self.list_filter_menu_open
            || self.applications_filter_menu_open
            || self.analytics.filter_menu_open
            || self.apply_menu_open
            || self.filter_menu_id.is_some()
            || self.search_query.focused
            || self.notes_search_query.focused
            || self.applications_search_query.focused
            || self.analytics.profiles_search.focused
            || self.inline_editor_focused
            || self.note_editor.focused
            || self.proposal_note_editor.focused
            || self.draft_editor_body.focused
    }

    /// Dismisses only the topmost open overlay (delete confirm before editor modal,
    /// editor modal before Settings, dropdown menu before background view). Returns `true`
    /// if an overlay was dismissed (#21).
    pub fn dismiss_topmost_overlay(&mut self) -> bool {
        if self.unsaved_dialog.is_some() {
            self.cancel_unsaved_dialog();
            return true;
        }
        // Startup recovery dialog is mandatory until the user restores or starts fresh (#84).
        if self.startup_recovery.is_some() {
            return true;
        }
        if self.confirm_delete_system_prompt.take().is_some()
            || self.confirm_delete_prompt_template.take().is_some()
            || self.confirm_delete_default_template.take().is_some()
            || self.confirm_delete_filter.take().is_some()
        {
            return true;
        }
        if self.gemini_privacy_dialog_open {
            self.cancel_gemini_privacy_dialog();
            return true;
        }
        if self.prefill_overwrite_confirm.take().is_some()
            || self.profile_detect_dialog.take().is_some()
            || self.draft_regenerate_confirm.take().is_some()
            || self.prefill_already_applied.take().is_some()
            || self.prefill_preview.take().is_some()
        {
            return true;
        }
        if self.pending_settings_import.take().is_some()
            || self.pending_cleanup_preview.take().is_some()
            || self.pending_restore_backup.take().is_some()
        {
            return true;
        }
        if self.sys_prompt_editor.is_some() {
            self.request_close_system_prompt_editor();
            return true;
        }
        if self.tpl_editor.is_some() {
            self.request_close_template_editor();
            return true;
        }
        if self.default_tpl_editor.is_some() {
            self.request_close_default_template_editor();
            return true;
        }
        if self.persona_editor.is_some() {
            self.request_close_persona_editor();
            return true;
        }
        if self.apply_rule_editor.is_some() {
            self.close_apply_rule_editor();
            return true;
        }
        if self.composer.is_some() {
            self.close_composer();
            return true;
        }
        if self.filter_form_open {
            self.close_filter_form();
            return true;
        }
        if self.cmd_palette_open {
            self.cmd_palette_open = false;
            return true;
        }
        if self.list_filter_menu_open {
            self.list_filter_menu_open = false;
            return true;
        }
        if self.applications_filter_menu_open {
            self.applications_filter_menu_open = false;
            return true;
        }
        if self.analytics.profiles_dropdown_open {
            self.analytics.profiles_dropdown_open = false;
            return true;
        }
        if self.analytics.filter_menu_open {
            self.analytics.filter_menu_open = false;
            return true;
        }
        if self.note_popover_open {
            self.close_note_popover();
            return true;
        }
        if self.proposal_note_popover_open {
            self.close_proposal_note_popover();
            return true;
        }
        if self.apply_menu_open {
            self.apply_menu_open = false;
            return true;
        }
        if self.filter_menu_id.take().is_some() {
            return true;
        }
        if self.license_dialog_open {
            self.license_dialog_open = false;
            return true;
        }
        if self.settings_open {
            self.request_close_settings();
            return true;
        }
        false
    }

    // --- Unsaved changes guard for explicit-save editors (#35) ---

    pub fn is_filter_draft_dirty(&self) -> bool {
        self.filter_form_open && self.draft.normalized_snapshot() != *self.filter_dirty.saved()
    }

    pub fn is_system_prompt_dirty(&self) -> bool {
        self.sys_prompt_editor
            .as_ref()
            .is_some_and(SystemPromptEditorState::is_dirty)
    }

    pub fn is_template_dirty(&self) -> bool {
        self.tpl_editor
            .as_ref()
            .is_some_and(PromptTemplateEditorState::is_dirty)
    }

    /// Returns the active dirty explicit-save editor (`FilterProfile` only; Settings instant-save / auto-save).
    pub fn any_explicit_editor_dirty(&self) -> Option<UnsavedEditorKind> {
        self.is_filter_draft_dirty()
            .then_some(UnsavedEditorKind::FilterProfile)
    }

    pub(crate) fn open_unsaved_dialog(
        &mut self,
        editor: UnsavedEditorKind,
        pending: PendingAction,
    ) {
        self.unsaved_dialog = Some(UnsavedChangesDialog { editor, pending });
    }

    /// Dismisses only the Unsaved changes dialog and leaves the editor untouched (`Stay` / `Esc`).
    pub fn cancel_unsaved_dialog(&mut self) {
        if let Some(dialog) = self.unsaved_dialog.take()
            && dialog.pending == PendingAction::QuitApp
        {
            self.cancel_quit_requested = true;
            if let Some(ref mut upd) = self.updater {
                upd.cancel_pending_quit();
            }
        }
    }

    /// Reverts the guarded editor to its saved snapshot and runs the interrupted action (`Discard`).
    pub fn resolve_unsaved_discard(&mut self) {
        let Some(dialog) = self.unsaved_dialog.take() else {
            return;
        };
        match dialog.editor {
            UnsavedEditorKind::FilterProfile => {
                self.filter_dirty.discard();
                self.draft.apply_snapshot(self.filter_dirty.saved());
                self.filter_form_error = None;
            }
        }
        self.execute_pending_action(dialog.editor, dialog.pending);
    }

    /// Saves the guarded editor; executes `PendingAction` only on `Ok(())`.
    /// On `Err(msg)`, keeps the editor open with edits intact and toasts the error.
    pub fn resolve_unsaved_save(&mut self) {
        let Some(dialog) = self.unsaved_dialog.take() else {
            return;
        };
        let result = match dialog.editor {
            UnsavedEditorKind::FilterProfile => self.try_save_draft_profile(),
        };
        match result {
            Ok(()) => self.execute_pending_action(dialog.editor, dialog.pending),
            Err(msg) => {
                self.filter_form_error = Some(msg.clone());
                self.push_toast(msg, None);
            }
        }
    }

    fn execute_pending_action(&mut self, editor: UnsavedEditorKind, pending: PendingAction) {
        match (editor, pending) {
            (UnsavedEditorKind::FilterProfile, PendingAction::CloseModal) => {
                self.close_filter_form_force();
            }
            (UnsavedEditorKind::FilterProfile, PendingAction::SwitchSettingsTab(tab)) => {
                self.close_filter_form_force();
                self.show_settings_tab(tab);
            }
            (UnsavedEditorKind::FilterProfile, PendingAction::SwitchSidebarView(view)) => {
                self.close_filter_form_force();
                self.set_sidebar_view_force(view);
            }
            (UnsavedEditorKind::FilterProfile, PendingAction::SwitchItem { id }) => {
                if id == "new" {
                    self.open_new_filter_force();
                } else if let Ok(pid) = id.parse::<i64>() {
                    self.open_edit_filter_force(pid);
                }
            }
            (_, PendingAction::QuitApp) => {
                if self.prepare_quit() {
                    self.quit_now_requested = true;
                }
            }
        }
    }

    /// Flushes any pending Settings edits and open modal editors on leave.
    /// Validation errors revert cleanly and surface as toasts.
    pub fn auto_save_settings_on_leave(&mut self) {
        self.flush_prefill_settings_on_leave();
        self.flush_scoring_policy_on_leave();
        if self.is_system_prompt_dirty() {
            if let Err(err) = self.try_save_system_prompt_editor() {
                self.push_toast(err, None);
            }
            self.sys_prompt_editor = None;
        }
        if self.is_template_dirty() {
            if let Err(err) = self.try_save_template_editor() {
                self.push_toast(err, None);
            }
            self.tpl_editor = None;
        }
        if self.is_default_template_dirty() {
            if let Err(err) = self.try_save_default_template_editor() {
                self.push_toast(err, None);
            }
            self.default_tpl_editor = None;
        }
        if self.is_persona_editor_dirty() {
            if let Err(err) = self.try_save_persona_editor() {
                self.push_toast(err, None);
            }
            self.persona_editor = None;
        }
    }

    pub fn request_close_settings(&mut self) {
        self.auto_save_settings_on_leave();
        self.settings_search_input = TextEdit::new("");
        self.settings_open = false;
    }

    pub fn request_switch_settings_tab(&mut self, tab: SettingsTab) {
        if self.settings_tab == tab && self.settings_open {
            return;
        }
        self.auto_save_settings_on_leave();
        self.show_settings_tab(tab);
    }

    fn show_settings_tab(&mut self, tab: SettingsTab) {
        self.settings_tab = tab;
        self.settings_open = true;
        self.refresh_automation_audit_log();
    }

    pub(crate) fn refresh_automation_audit_log(&mut self) {
        if !self.settings_open
            || self.settings_tab != SettingsTab::Activity
            || self.activity_log_tab != ActivityLogTab::AutomationLog
        {
            return;
        }
        self.automation_audit_summary = if let Some(engine) = &self.engine {
            if let Ok(log) = engine.store.list_automation_audit_log(15) {
                self.auto_submit_audit_log = log;
            }
            engine.store.automation_audit_summary(engine.now_utc()).ok()
        } else {
            Some(AutomationAuditSummary::from_entries(
                &self.auto_submit_audit_log,
                Utc::now(),
            ))
        };
    }

    /// Handles a window/session quit request, flushing both note buffers and window state on
    /// `SessionEnd` and running the full interactive quit guard otherwise.
    pub fn handle_quit_request(&mut self, reason: rune::QuitReason) -> rune::QuitResponse {
        if reason == rune::QuitReason::SessionEnd {
            let _ = self.flush_active_note();
            let _ = self.flush_active_proposal_note();
            self.window_state.flush_now();
            return rune::QuitResponse::Quit;
        }
        if self.prepare_quit() {
            self.window_state.flush_now();
            rune::QuitResponse::Quit
        } else {
            rune::QuitResponse::Defer
        }
    }

    /// Validates `#30` note flush and auto-saves any dirty Settings state before quitting Radar.
    /// Returns `true` when Radar may exit immediately, or `false` when quit must be deferred.
    pub fn prepare_quit(&mut self) -> bool {
        if !self.flush_active_note() {
            if let Some(note_job_id) = self.note_job_id {
                self.selected_job_id = Some(note_job_id);
                self.note_popover_open = true;
            }
            if let Some(ref reopen) = self.reopen_window {
                reopen();
            }
            return false;
        }
        if !self.flush_active_proposal_note() {
            if let Some(pid) = self.proposal_note_id {
                self.selected_sent_id = Some(pid);
                self.proposal_note_popover_open = true;
            }
            if let Some(ref reopen) = self.reopen_window {
                reopen();
            }
            return false;
        }
        self.auto_save_settings_on_leave();
        if self.is_filter_draft_dirty() {
            self.open_unsaved_dialog(UnsavedEditorKind::FilterProfile, PendingAction::QuitApp);
            if let Some(ref reopen) = self.reopen_window {
                reopen();
            }
            return false;
        }
        true
    }

    pub fn take_quit_now_request(&mut self) -> bool {
        std::mem::take(&mut self.quit_now_requested)
    }

    pub fn take_cancel_quit_request(&mut self) -> bool {
        std::mem::take(&mut self.cancel_quit_requested)
    }

    /// Switches the persisted release channel and notifies the live off-UI updater service (#107).
    pub fn set_update_channel(&mut self, channel: UpdateChannel) {
        if self.update_channel == channel {
            return;
        }
        if let Some(engine) = &self.engine
            && let Err(err) = engine.store.set_update_channel(channel)
        {
            self.push_toast(format!("Failed to save update channel: {err}"), None);
            return;
        }
        self.update_channel = channel;
        if let Some(ref mut upd) = self.updater {
            upd.switch_channel(channel);
            self.update_status = upd.status().clone();
            self.update_release_notes = upd
                .release_notes()
                .map(|(v, n)| (v.to_owned(), n.to_owned()));
        }
        self.push_toast(
            format!("Update channel set to {}", channel.display_name()),
            None,
        );
    }

    /// Toggles automatic background update checks and syncs the live `UpdaterService` (#107).
    pub fn toggle_update_auto_check(&mut self) {
        let next = !self.update_auto_check;
        if let Some(engine) = &self.engine
            && let Err(err) = engine.store.set_update_auto_check(next)
        {
            self.push_toast(format!("Failed to save update setting: {err}"), None);
            return;
        }
        self.update_auto_check = next;
        if let Some(ref mut upd) = self.updater {
            upd.set_auto_check(next);
        }
        self.push_toast(
            if next {
                "Automatic update checks enabled"
            } else {
                "Automatic update checks disabled"
            },
            None,
        );
    }

    /// Silently validates and persists a custom update server URL override as the user types (#107).
    pub fn auto_save_update_server_url(&mut self) {
        let Ok(normalized) = validate_update_server_url(&self.update_server_url_input.text) else {
            return;
        };
        if normalized == self.update_server_url {
            self.update_server_url_error = None;
            return;
        }
        if let Some(engine) = &self.engine
            && engine.store.set_update_server_url(&normalized).is_err()
        {
            return;
        }
        self.update_server_url_error = None;
        self.update_server_url = normalized.clone();
        self.synced_update_server_url = normalized.clone();
        if let Some(ref mut upd) = self.updater {
            upd.set_custom_server_url(normalized);
        }
    }

    /// Validates, persists, and applies the optional custom update server URL override (#107).
    pub fn save_update_server_url(&mut self) {
        let raw = self.update_server_url_input.text.clone();
        let normalized = match validate_update_server_url(&raw) {
            Ok(v) => v,
            Err(err) => {
                self.update_server_url_error = Some(err.clone());
                self.push_toast(err, None);
                return;
            }
        };
        if let Some(engine) = &self.engine
            && let Err(err) = engine.store.set_update_server_url(&normalized)
        {
            let msg = err.to_string();
            self.update_server_url_error = Some(msg.clone());
            self.push_toast(format!("Failed to save update server URL: {msg}"), None);
            return;
        }
        self.update_server_url_error = None;
        self.update_server_url = normalized.clone();
        self.synced_update_server_url = normalized.clone();
        self.update_server_url_input = TextEdit::new(&normalized);
        if let Some(ref mut upd) = self.updater {
            upd.set_custom_server_url(normalized.clone());
        }
        self.push_toast(
            if normalized.is_empty() {
                "Cleared custom update server URL (using default feed)"
            } else {
                "Saved custom update server URL"
            },
            None,
        );
    }

    /// Triggers a manual off-UI update check (#107).
    pub fn check_for_updates(&mut self) {
        if let Some(ref mut upd) = self.updater {
            upd.check_now();
            self.update_status = upd.status().clone();
        } else {
            self.update_status = crate::updater::UpdateUiStatus::Checking;
            self.push_toast(
                "Update checks are disabled in headless or test sessions",
                None,
            );
        }
    }

    /// Installs a verified ready update (driving `QuitReason::Update` consent and atomic swap)
    /// or opens the verified external download URL when in-place swap is unavailable (#107).
    pub fn install_ready_update(&mut self) {
        if let Some(ref mut upd) = self.updater {
            upd.install_now();
            self.update_status = upd.status().clone();
            return;
        }
        if let crate::updater::UpdateUiStatus::DownloadRequired {
            url: Some(ref u), ..
        } = self.update_status
            && let Err(err) = self.url_launcher.open_url(u)
        {
            self.push_toast(format!("Could not open download URL: {err}"), None);
        }
    }

    /// Polls the live off-UI `DesktopUpdater` and mirrors status/release notes onto `AppState`.
    pub fn poll_updater(&mut self) -> crate::updater::UpdaterPollOutcome {
        let Some(ref mut upd) = self.updater else {
            return crate::updater::UpdaterPollOutcome::default();
        };
        let outcome = upd.poll();
        self.update_status = upd.status().clone();
        self.update_release_notes = upd
            .release_notes()
            .map(|(v, n)| (v.to_owned(), n.to_owned()));
        if let Some(ref err) = outcome.toast_error {
            self.push_toast(err.clone(), None);
        }
        outcome
    }

    pub fn take_pending_inbox_scroll_top(&mut self) -> bool {
        std::mem::take(&mut self.pending_inbox_scroll_top)
    }

    /// Builds the SQLite [`JobListQuery`] matching the active sidebar view, Inbox/Tracked tab,
    /// platform/profile filters, temporary view switches, and optional search string (#148).
    pub fn build_current_job_list_query(&self, include_search: bool) -> JobListQuery {
        let search_query = if include_search && !self.search_query.text.trim().is_empty() {
            Some(self.search_query.text.clone())
        } else {
            None
        };
        let quality_thresholds = Some((
            self.apply_policy.high_score_threshold,
            self.apply_policy.mid_score_threshold,
        ));
        match self.sidebar_view {
            SidebarView::Inbox => JobListQuery {
                filter: match self.inbox_tab {
                    InboxTab::Inbox => JobListFilter::Inbox,
                    InboxTab::Unread => JobListFilter::Unread,
                },
                platforms: self.platform_filters.clone(),
                profile_id: self.active_profile_filter,
                project_type: self.project_type_filter,
                quality_tier: self.inbox_quality_filter,
                sort_order: self.inbox_sort_order,
                has_note_only: self.inbox_has_note_only,
                not_applied_only: false,
                tracked_filter: self
                    .inbox_tracked_only
                    .then_some(JobTrackedFilter::ActiveOnly {
                        with_changes_only: false,
                        unread_only: false,
                    }),
                search_query,
                projection: JobRowProjection::ListSummary,
                quality_thresholds,
            },
            SidebarView::Bookmarked => JobListQuery {
                filter: JobListFilter::Bookmarked,
                platforms: self.platform_filters.clone(),
                profile_id: self.active_profile_filter,
                project_type: ProjectTypeFilter::All,
                quality_tier: QualityTierFilter::All,
                sort_order: InboxSortOrder::Newest,
                has_note_only: self.bookmarked_has_note_only,
                not_applied_only: self.bookmarked_not_proposed_only,
                tracked_filter: None,
                search_query,
                projection: JobRowProjection::ListSummary,
                quality_thresholds: None,
            },
            SidebarView::Tracked => JobListQuery {
                filter: JobListFilter::AllVisible,
                platforms: self.platform_filters.clone(),
                profile_id: self.active_profile_filter,
                project_type: ProjectTypeFilter::All,
                quality_tier: QualityTierFilter::All,
                sort_order: InboxSortOrder::Newest,
                has_note_only: false,
                not_applied_only: false,
                tracked_filter: Some(match self.tracked_tab {
                    TrackedTab::Active => JobTrackedFilter::ActiveOnly {
                        with_changes_only: self.tracked_with_changes_only,
                        unread_only: self.tracked_unread_only,
                    },
                    TrackedTab::Stopped => JobTrackedFilter::StoppedOnly {
                        with_changes_only: self.tracked_with_changes_only,
                        unread_only: self.tracked_unread_only,
                    },
                }),
                search_query,
                projection: JobRowProjection::ListSummary,
                quality_thresholds: None,
            },
            SidebarView::Notes | SidebarView::Applications | SidebarView::Analytics => {
                JobListQuery {
                    filter: JobListFilter::Inbox,
                    platforms: self.platform_filters.clone(),
                    profile_id: self.active_profile_filter,
                    project_type: self.project_type_filter,
                    quality_tier: self.inbox_quality_filter,
                    sort_order: self.inbox_sort_order,
                    has_note_only: self.inbox_has_note_only,
                    not_applied_only: false,
                    tracked_filter: self.inbox_tracked_only.then_some(
                        JobTrackedFilter::ActiveOnly {
                            with_changes_only: false,
                            unread_only: false,
                        },
                    ),
                    search_query: None,
                    projection: JobRowProjection::ListSummary,
                    quality_thresholds,
                }
            }
        }
    }

    fn build_inbox_tab_count_query(&self) -> JobListQuery {
        JobListQuery {
            filter: JobListFilter::Inbox,
            platforms: self.platform_filters.clone(),
            profile_id: self.active_profile_filter,
            project_type: self.project_type_filter,
            quality_tier: self.inbox_quality_filter,
            sort_order: InboxSortOrder::Newest,
            has_note_only: self.inbox_has_note_only,
            not_applied_only: false,
            tracked_filter: self
                .inbox_tracked_only
                .then_some(JobTrackedFilter::ActiveOnly {
                    with_changes_only: false,
                    unread_only: false,
                }),
            search_query: (!self.search_query.text.trim().is_empty())
                .then(|| self.search_query.text.clone()),
            projection: JobRowProjection::ListSummary,
            quality_thresholds: Some((
                self.apply_policy.high_score_threshold,
                self.apply_policy.mid_score_threshold,
            )),
        }
    }

    /// Refreshes unfiltered base counts (`InboxCounts`), binds the sidebar + OS tray badges
    /// directly to `counts.unread`, updates `notes_jobs` when job notes exist, and updates the
    /// active Inbox tab counts (#148).
    pub(crate) fn refresh_counts_from_store(&mut self) {
        let Some(engine) = self.engine.clone() else {
            return;
        };
        if let Ok(counts) = engine.store.inbox_counts() {
            self.inbox_counts = counts;
            self.unread_inbox_count = counts.unread;
            engine.sync_unread_badge(counts.unread);
            if counts.job_notes > 0 {
                if let Ok(noted) = engine.store.list_jobs_with_notes() {
                    self.notes_jobs = noted;
                }
            } else if !self.notes_jobs.is_empty() {
                self.notes_jobs.clear();
            }
        }
        let tab_q = self.build_inbox_tab_count_query();
        if !tab_q.has_inbox_view_filters() {
            self.inbox_tab_counts_cached = InboxTabCounts {
                inbox: self.inbox_counts.inbox,
                unread: self.inbox_counts.unread,
            };
        } else if let Ok(tab_counts) = engine.store.count_inbox_tabs(&tab_q) {
            self.inbox_tab_counts_cached = tab_counts;
        }
    }

    /// Reloads page 1 for the active view/tab from SQLite and updates counts and selection (#148).
    pub(crate) fn reload_current_jobs_page(&mut self) {
        let Some(engine) = self.engine.clone() else {
            return;
        };
        self.refresh_counts_from_store();
        let query = self.build_current_job_list_query(false);
        if let Ok(page) = engine
            .store
            .list_jobs_page(&query, None, self.jobs_page_size)
        {
            self.has_loaded_initial_jobs = true;
            self.apply_loaded_page_1(page);
            self.ensure_valid_selection();
        }
    }

    /// Fetches the next bounded keyset page for the active view/tab and appends duplicate-free
    /// rows into `self.jobs` (#148). Returns `true` if `self.jobs` or `jobs_has_more` changed.
    pub fn load_next_jobs_page(&mut self) -> bool {
        if !self.jobs_has_more || self.search_results.is_some() {
            return false;
        }
        let (Some(engine), Some(cursor)) = (self.engine.clone(), self.jobs_next_cursor.clone())
        else {
            self.jobs_has_more = false;
            return false;
        };
        let query = self.build_current_job_list_query(false);
        let Ok(page) = engine
            .store
            .list_jobs_page(&query, Some(&cursor), self.jobs_page_size)
        else {
            return false;
        };
        let existing: BTreeSet<i64> = self.jobs.iter().map(|j| j.id).collect();
        let mut appended = 0usize;
        for item in page.items {
            if !existing.contains(&item.id) {
                self.jobs.push(item);
                appended += 1;
            }
        }
        let prev_has_more = self.jobs_has_more;
        self.jobs_next_cursor = page.next_cursor;
        self.jobs_has_more = page.has_more;
        appended > 0 || prev_has_more != self.jobs_has_more
    }

    fn apply_loaded_page_1(&mut self, page: JobPage) {
        let pinned_job = self.unread_pinned_job_id.and_then(|pid| {
            (self.sidebar_view == SidebarView::Inbox && self.inbox_tab == InboxTab::Unread)
                .then(|| {
                    self.jobs.iter().find(|j| j.id == pid).cloned().or_else(|| {
                        self.selected_job_detail
                            .as_ref()
                            .filter(|d| d.id == pid)
                            .cloned()
                    })
                })
                .flatten()
        });

        self.jobs = page.items;
        self.jobs_next_cursor = page.next_cursor;
        self.jobs_has_more = page.has_more;

        if let Some(pinned) = pinned_job
            && !pinned.is_hidden
            && !self.jobs.iter().any(|j| j.id == pinned.id)
        {
            self.jobs.push(pinned);
            if self.inbox_sort_order == InboxSortOrder::Newest {
                self.jobs.sort_by(|a, b| {
                    let ta = a.job.posted_at.unwrap_or(a.job.scraped_at);
                    let tb = b.job.posted_at.unwrap_or(b.job.scraped_at);
                    tb.cmp(&ta).then_with(|| b.id.cmp(&a.id))
                });
            }
        }
    }

    /// Hydrates full `DesktopJob` details (description, skills, client_metrics, attachments) for
    /// `self.selected_job_id` by PK lookup when backed by SQLite (#148).
    pub(crate) fn hydrate_selected_job_detail(&mut self, force: bool) {
        let Some(engine) = &self.engine else {
            self.selected_job_detail = None;
            if force || self.selected_client_history_job_id != self.selected_job_id {
                self.refresh_selected_client_history();
            }
            return;
        };
        let Some(id) = self.selected_job_id else {
            self.selected_job_detail = None;
            self.selected_client_history = None;
            self.selected_client_history_job_id = None;
            return;
        };
        let need_detail = force
            || !self
                .selected_job_detail
                .as_ref()
                .is_some_and(|d| d.id == id);
        if need_detail {
            self.selected_job_detail = engine.store.get_job_by_id(id).ok().flatten();
        }
        if need_detail || self.selected_client_history_job_id != Some(id) {
            self.refresh_selected_client_history();
        }
    }

    /// Recomputes local repeat-client history and repost flags for `self.selected_job_id` (#7).
    pub fn refresh_selected_client_history(&mut self) {
        let Some(id) = self.selected_job_id else {
            self.selected_client_history = None;
            self.selected_client_history_job_id = None;
            return;
        };
        self.selected_client_history_job_id = Some(id);
        if let Some(engine) = &self.engine {
            self.selected_client_history =
                engine.store.get_client_history_for_job(id).ok().flatten();
            return;
        }
        let Some(current) = self
            .jobs
            .iter()
            .chain(self.search_results.iter().flatten())
            .find(|j| j.id == id)
        else {
            self.selected_client_history = None;
            return;
        };
        self.selected_client_history = compute_client_history_in_memory(
            current,
            &self.jobs,
            &self.sent_applications,
            &self.tracked_jobs,
        );
    }

    /// Returns cached repeat-client history for the currently selected job (#7).
    pub fn selected_client_history(&self) -> Option<&ClientHistorySummary> {
        let id = self.selected_job_id?;
        if self.selected_client_history_job_id != Some(id) {
            return None;
        }
        self.selected_client_history.as_ref()
    }

    /// Resolves the full `DesktopJob` for `job_id` (using `selected_job_detail`, PK lookup in
    /// SQLite, or in-memory demo slices when running without an engine) (#148).
    pub(crate) fn resolve_full_job(&self, job_id: i64) -> Option<DesktopJob> {
        if let Some(detail) = &self.selected_job_detail
            && detail.id == job_id
        {
            return Some(detail.clone());
        }
        if let Some(engine) = &self.engine {
            return engine.store.get_job_by_id(job_id).ok().flatten();
        }
        self.jobs
            .iter()
            .chain(self.search_results.iter().flatten())
            .chain(self.notes_jobs.iter())
            .chain(self.draft_linked_jobs.values())
            .find(|j| j.id == job_id)
            .cloned()
    }

    /// Resolves a draft's linked job for Applications -> Drafts (checking `draft_linked_jobs`
    /// first so jobs older than page 1 still display their title and support Prefill).
    pub(crate) fn linked_job_for_draft(&self, d: &ProposalDraft) -> Option<&DesktopJob> {
        let jid = d.job_id?;
        self.draft_linked_jobs
            .get(&jid)
            .or_else(|| self.jobs.iter().find(|j| j.id == jid))
            .or_else(|| self.selected_job_detail.as_ref().filter(|j| j.id == jid))
    }

    pub(crate) fn reload_draft_linked_jobs(&mut self) {
        let Some(engine) = &self.engine else {
            return;
        };
        let mut ids: Vec<i64> = self
            .all_drafts
            .iter()
            .filter_map(|d| d.job_id)
            .chain(self.sent_applications.iter().filter_map(|p| p.job_id))
            .collect();
        ids.sort_unstable();
        ids.dedup();
        if ids.is_empty() {
            self.draft_linked_jobs.clear();
            return;
        }
        if let Ok(map) = engine.store.get_jobs_by_ids(&ids) {
            self.draft_linked_jobs = map;
        }
    }

    pub(crate) fn sync_local_job_read(&mut self, job_id: i64, read: bool) {
        if let Some(j) = self.jobs.iter_mut().find(|j| j.id == job_id) {
            j.is_read = read;
        }
        if let Some(results) = &mut self.search_results
            && let Some(j) = results.iter_mut().find(|j| j.id == job_id)
        {
            j.is_read = read;
        }
        if let Some(d) = self.selected_job_detail.as_mut()
            && d.id == job_id
        {
            d.is_read = read;
        }
        if let Some(j) = self.notes_jobs.iter_mut().find(|j| j.id == job_id) {
            j.is_read = read;
        }
        if let Some(j) = self.draft_linked_jobs.get_mut(&job_id) {
            j.is_read = read;
        }
    }

    pub(crate) fn sync_local_job_applied(&mut self, job_id: i64, applied: bool) {
        if let Some(j) = self.jobs.iter_mut().find(|j| j.id == job_id) {
            j.is_applied = applied;
        }
        if let Some(results) = &mut self.search_results
            && let Some(j) = results.iter_mut().find(|j| j.id == job_id)
        {
            j.is_applied = applied;
        }
        if let Some(d) = self.selected_job_detail.as_mut()
            && d.id == job_id
        {
            d.is_applied = applied;
        }
        if let Some(j) = self.draft_linked_jobs.get_mut(&job_id) {
            j.is_applied = applied;
        }
    }

    pub(crate) fn sync_local_job_note(&mut self, job_id: i64, saved: Option<String>) {
        if let Some(j) = self.jobs.iter_mut().find(|j| j.id == job_id) {
            j.notes = saved.clone();
        }
        if let Some(results) = &mut self.search_results
            && let Some(j) = results.iter_mut().find(|j| j.id == job_id)
        {
            j.notes = saved.clone();
        }
        if let Some(j) = self.deferred_jobs.get_mut(&job_id) {
            j.notes = saved.clone();
        }
        if let Some(d) = self.selected_job_detail.as_mut()
            && d.id == job_id
        {
            d.notes = saved.clone();
        }
        if let Some(j) = self.draft_linked_jobs.get_mut(&job_id) {
            j.notes = saved.clone();
        }
        if let Some(note_str) = &saved {
            if let Some(j) = self.notes_jobs.iter_mut().find(|j| j.id == job_id) {
                j.notes = Some(note_str.clone());
            } else if let Some(mut full) = self.resolve_full_job(job_id) {
                full.notes = Some(note_str.clone());
                self.notes_jobs.insert(0, full);
            }
        } else {
            self.notes_jobs.retain(|j| j.id != job_id);
        }
        if self.engine.is_some() {
            self.refresh_counts_from_store();
        }
    }

    /// Updates an already-loaded job in place without reordering the list or raising the
    /// deferred-arrivals banner. Preserves any active unsaved note buffer (#30, #34).
    fn apply_refreshed_job(&mut self, updated: DesktopJob) {
        let preserve_active_note = self.note_job_id == Some(updated.id)
            && (self.is_note_dirty() || self.note_save_state != NoteSaveState::Clean);
        if let Some(slot) = self.jobs.iter_mut().find(|j| j.id == updated.id) {
            *slot = updated.clone();
        }
        if let Some(results) = &mut self.search_results
            && let Some(slot) = results.iter_mut().find(|j| j.id == updated.id)
        {
            *slot = updated.clone();
        }
        if let Some(slot) = self.deferred_jobs.get_mut(&updated.id) {
            *slot = updated.clone();
        }
        if self.selected_job_id == Some(updated.id) {
            if self.engine.is_some() {
                self.hydrate_selected_job_detail(true);
            } else {
                if let Some(slot) = self.selected_job_detail.as_mut() {
                    *slot = updated.clone();
                }
                self.refresh_selected_client_history();
            }
        }
        if let Some(slot) = self.notes_jobs.iter_mut().find(|j| j.id == updated.id)
            && !updated.job.description.is_empty()
        {
            *slot = updated.clone();
        }
        if !preserve_active_note && self.note_job_id == Some(updated.id) {
            let next_text = updated.notes.as_deref().unwrap_or("");
            if self.note_editor.text != next_text {
                self.note_editor = TextEdit::new(next_text);
            }
        }
    }

    fn merge_deferred_jobs_into_list(&mut self) {
        self.pending_new_job_ids.clear();
        if self.deferred_jobs.is_empty() {
            return;
        }
        let existing_ids: BTreeSet<i64> = self.jobs.iter().map(|j| j.id).collect();
        let buffered = std::mem::take(&mut self.deferred_jobs);
        let mut added = false;
        for (id, job) in buffered {
            if existing_ids.contains(&id) {
                self.apply_refreshed_job(job);
            } else {
                self.jobs.push(job);
                added = true;
            }
        }
        if added {
            // Match `DesktopStore::list_jobs` ordering: `COALESCE(posted_at, scraped_at) DESC, id DESC`.
            self.jobs.sort_by(|a, b| {
                let ta = a.job.posted_at.unwrap_or(a.job.scraped_at);
                let tb = b.job.posted_at.unwrap_or(b.job.scraped_at);
                tb.cmp(&ta).then_with(|| b.id.cmp(&a.id))
            });
        }
    }

    /// Merges a single incoming or updated job into UI state, deferring new rows behind
    /// `pending_new_job_ids` when [`should_defer_new_arrivals`] is `true` (#34).
    ///
    /// Returns `true` if the row was inserted immediately or updated in place without raising the banner.
    pub fn ingest_ui_job(&mut self, incoming: DesktopJob) -> bool {
        let id = incoming.id;
        // Stage 2 / detail updates to an already-loaded job update in place without raising the banner.
        if self.jobs.iter().any(|j| j.id == id) {
            self.apply_refreshed_job(incoming);
            self.refresh_unread_count();
            return true;
        }

        if should_defer_new_arrivals(self) {
            let matches = self.job_matches_active_view_and_search(&incoming);
            self.deferred_jobs.insert(id, incoming);
            if matches {
                self.pending_new_job_ids.insert(id);
            }
            self.refresh_unread_count();
            return false;
        }

        if !self.deferred_jobs.is_empty() || !self.pending_new_job_ids.is_empty() {
            self.merge_deferred_jobs_into_list();
        }
        self.pending_new_job_ids.remove(&id);
        self.deferred_jobs.remove(&id);
        self.jobs.insert(0, incoming);
        if !self.search_query.text.trim().is_empty() {
            self.refresh_search();
        } else {
            self.ensure_valid_selection();
        }
        self.refresh_unread_count();
        true
    }

    fn apply_store_page(&mut self, page: JobPage) {
        if !self.has_loaded_initial_jobs || !should_defer_new_arrivals(self) {
            self.has_loaded_initial_jobs = true;
            self.pending_new_job_ids.clear();
            self.deferred_jobs.clear();
            self.apply_loaded_page_1(page);
            if self.search_query.text.trim().is_empty() {
                self.search_results = None;
                self.search_error = None;
                self.ensure_valid_selection();
            } else {
                self.refresh_search();
            }
            return;
        }

        let existing_ids: BTreeSet<i64> = self.jobs.iter().map(|j| j.id).collect();
        // Guard against older rows sliding into page 1 when a visible row is hidden.
        let tail_key = (self.jobs_has_more && self.inbox_sort_order == InboxSortOrder::Newest)
            .then(|| {
                self.jobs
                    .last()
                    .map(|j| (j.job.posted_at.unwrap_or(j.job.scraped_at), j.id))
            })
            .flatten();

        for incoming in page.items {
            if existing_ids.contains(&incoming.id) {
                self.apply_refreshed_job(incoming);
            } else {
                let incoming_key = (
                    incoming.job.posted_at.unwrap_or(incoming.job.scraped_at),
                    incoming.id,
                );
                let is_newer_than_tail = tail_key.is_none_or(|tail| incoming_key > tail);
                if is_newer_than_tail {
                    let id = incoming.id;
                    let matches = self.search_query.text.trim().is_empty()
                        || self.job_matches_active_view_and_search(&incoming);
                    self.deferred_jobs.insert(id, incoming);
                    if matches {
                        self.pending_new_job_ids.insert(id);
                    }
                }
            }
        }
    }

    fn reload_view_after_filter_change(&mut self) {
        self.jumped_job_id = None;
        self.pending_inbox_scroll_top = true;
        if self.engine.is_some() {
            self.pending_new_job_ids.clear();
            self.deferred_jobs.clear();
            if self.search_query.text.trim().is_empty() {
                self.search_results = None;
                self.search_error = None;
                self.reload_current_jobs_page();
            } else {
                self.refresh_counts_from_store();
                self.refresh_search();
            }
        } else {
            self.merge_deferred_jobs_into_list();
            if self.search_query.text.trim().is_empty() {
                self.search_results = None;
                self.search_error = None;
                self.ensure_valid_selection();
            } else {
                self.refresh_search();
            }
        }
    }

    /// Clears deferred arrival counts and immediately reveals all buffered jobs, keeping
    /// `selected_job_id` locked to the same job when it remains visible (#34).
    pub fn flush_pending_new_jobs(&mut self) {
        let had_deferred = !self.pending_new_job_ids.is_empty() || !self.deferred_jobs.is_empty();
        self.pending_new_job_ids.clear();
        if had_deferred {
            if self.engine.is_some() {
                self.deferred_jobs.clear();
                self.reload_current_jobs_page();
            } else {
                self.merge_deferred_jobs_into_list();
            }
        }
        if self.search_query.text.trim().is_empty() {
            let had_search = self.search_results.is_some() || self.search_error.is_some();
            self.search_results = None;
            self.search_error = None;
            if had_search && self.engine.is_some() {
                self.refresh_counts_from_store();
            }
            self.ensure_valid_selection();
        } else {
            self.refresh_search();
        }
    }

    /// Switches the primary sidebar view (guarding dirty explicit editors) and flushes deferred arrivals cleanly (#34, #35).
    pub fn set_sidebar_view(&mut self, view: SidebarView) {
        self.auto_save_settings_on_leave();
        if self.is_filter_draft_dirty() {
            self.open_unsaved_dialog(
                UnsavedEditorKind::FilterProfile,
                PendingAction::SwitchSidebarView(view),
            );
            return;
        }
        self.set_sidebar_view_force(view);
    }

    pub(crate) fn set_sidebar_view_force(&mut self, view: SidebarView) {
        if !self.flush_active_note() || !self.flush_active_proposal_note() {
            return;
        }
        self.note_popover_open = false;
        self.proposal_note_popover_open = false;
        self.list_filter_menu_open = false;
        self.applications_filter_menu_open = false;
        self.analytics.filter_menu_open = false;
        self.analytics.profiles_dropdown_open = false;
        self.sidebar_view = view;
        self.unread_pinned_job_id = None;
        self.reload_view_after_filter_change();
        match view {
            SidebarView::Applications => self.refresh_applications_search(),
            SidebarView::Analytics => self.refresh_analytics(),
            SidebarView::Notes => self.ensure_notes_selection_synced(),
            SidebarView::Inbox | SidebarView::Bookmarked | SidebarView::Tracked => {}
        }
    }

    /// Switches the active Inbox tab (`Inbox` | `Unread`), reloads page 1 from SQLite, and
    /// flushes any deferred arrivals cleanly (#34, #148).
    pub fn set_inbox_tab(&mut self, tab: InboxTab) {
        if !self.flush_active_note() || !self.flush_active_proposal_note() {
            return;
        }
        self.inbox_tab = tab;
        self.unread_pinned_job_id = None;
        self.reload_view_after_filter_change();
    }

    /// Toggles the sidebar filter profile for the currently opened view.
    pub fn toggle_profile_filter(&mut self, id: i64) {
        if !self.flush_active_note() || !self.flush_active_proposal_note() {
            return;
        }
        self.filter_menu_id = None;
        self.active_profile_filter = if self.active_profile_filter == Some(id) {
            None
        } else {
            Some(id)
        };
        self.unread_pinned_job_id = None;
        self.reload_view_after_filter_change();
        match self.sidebar_view {
            SidebarView::Applications => self.refresh_applications_search(),
            SidebarView::Notes => self.ensure_notes_selection_synced(),
            SidebarView::Analytics => {
                self.analytics.profile_ids = self
                    .active_profile_filter
                    .into_iter()
                    .filter(|pid| self.profiles.iter().any(|p| p.id == *pid && p.enabled))
                    .collect();
                self.refresh_analytics();
            }
            SidebarView::Inbox | SidebarView::Bookmarked | SidebarView::Tracked => {
                self.ensure_valid_selection();
            }
        }
    }

    /// Returns `true` when `platform` matches the multi-select sidebar `Sources` filter
    /// (empty = all platforms).
    pub fn matches_platform_filter(&self, platform: Platform) -> bool {
        self.platform_filters.is_empty() || self.platform_filters.contains(&platform)
    }

    /// Returns a single SQL-compatible platform hint when exactly one source is selected.
    pub(crate) fn single_platform_filter(&self) -> Option<Platform> {
        (self.platform_filters.len() == 1).then(|| self.platform_filters[0])
    }

    /// Toggles a platform in the multi-select sidebar `Sources` filter and reloads page 1.
    pub fn toggle_platform_filter(&mut self, platform: Platform) {
        if !self.flush_active_note() || !self.flush_active_proposal_note() {
            return;
        }
        if let Some(pos) = self.platform_filters.iter().position(|p| *p == platform) {
            self.platform_filters.remove(pos);
        } else {
            self.platform_filters.push(platform);
            self.platform_filters.sort_by_key(|p| match p {
                Platform::Mostaql => 0,
                Platform::Khamsat => 1,
                Platform::Nafezly => 2,
                Platform::Kafiil => 3,
            });
        }
        self.reload_view_after_filter_change();
        self.refresh_applications_search();
    }

    /// Replaces the sidebar `Sources` platform filter set (empty = all platforms).
    pub fn set_platform_filters(&mut self, mut platforms: Vec<Platform>) {
        if !self.flush_active_note() || !self.flush_active_proposal_note() {
            return;
        }
        platforms.sort_by_key(|p| match p {
            Platform::Mostaql => 0,
            Platform::Khamsat => 1,
            Platform::Nafezly => 2,
            Platform::Kafiil => 3,
        });
        platforms.dedup();
        if self.platform_filters == platforms {
            return;
        }
        self.platform_filters = platforms;
        self.reload_view_after_filter_change();
        self.refresh_applications_search();
        self.sync_proposal_note_editor_for_selection();
    }

    /// Updates the Inbox project type filter and reloads page 1 cleanly (#34, #148).
    pub fn set_project_type_filter(&mut self, filter: ProjectTypeFilter) {
        if !self.flush_active_note() || !self.flush_active_proposal_note() {
            return;
        }
        self.project_type_filter = filter;
        self.reload_view_after_filter_change();
    }

    pub fn set_inbox_quality_filter(&mut self, filter: QualityTierFilter) {
        if !self.flush_active_note() || !self.flush_active_proposal_note() {
            return;
        }
        self.inbox_quality_filter = filter;
        self.reload_view_after_filter_change();
    }

    pub fn set_inbox_sort_order(&mut self, order: InboxSortOrder) {
        self.inbox_sort_order = order;
        self.reload_view_after_filter_change();
    }

    pub fn effective_quality_tier_for_job(&self, j: &DesktopJob) -> Option<ScoreTier> {
        self.apply_decisions
            .get(&j.id)
            .and_then(|d| d.effective_tier(&self.apply_policy))
    }

    pub fn toggle_inbox_has_note_only(&mut self) {
        self.inbox_has_note_only = !self.inbox_has_note_only;
        self.reload_view_after_filter_change();
    }

    pub fn toggle_inbox_tracked_only(&mut self) {
        self.inbox_tracked_only = !self.inbox_tracked_only;
        self.reload_view_after_filter_change();
    }

    pub fn toggle_bookmarked_has_note_only(&mut self) {
        self.bookmarked_has_note_only = !self.bookmarked_has_note_only;
        self.reload_view_after_filter_change();
    }

    pub fn toggle_bookmarked_not_proposed_only(&mut self) {
        self.bookmarked_not_proposed_only = !self.bookmarked_not_proposed_only;
        self.reload_view_after_filter_change();
    }

    pub fn toggle_tracked_with_changes_only(&mut self) {
        self.tracked_with_changes_only = !self.tracked_with_changes_only;
        self.reload_view_after_filter_change();
    }

    pub fn toggle_tracked_unread_only(&mut self) {
        self.tracked_unread_only = !self.tracked_unread_only;
        self.reload_view_after_filter_change();
    }

    pub fn clear_list_filters_for_current_view(&mut self) {
        match self.sidebar_view {
            SidebarView::Inbox => {
                self.project_type_filter = ProjectTypeFilter::All;
                self.inbox_quality_filter = QualityTierFilter::All;
                self.inbox_sort_order = InboxSortOrder::Newest;
                self.inbox_has_note_only = false;
                self.inbox_tracked_only = false;
            }
            SidebarView::Bookmarked => {
                self.bookmarked_has_note_only = false;
                self.bookmarked_not_proposed_only = false;
            }
            SidebarView::Tracked => {
                self.tracked_with_changes_only = false;
                self.tracked_unread_only = false;
            }
            SidebarView::Notes | SidebarView::Applications | SidebarView::Analytics => {}
        }
        self.reload_view_after_filter_change();
    }

    pub fn list_active_filter_count(&self) -> usize {
        match self.sidebar_view {
            SidebarView::Inbox => {
                usize::from(self.project_type_filter != ProjectTypeFilter::All)
                    + usize::from(self.inbox_quality_filter != QualityTierFilter::All)
                    + usize::from(self.inbox_sort_order != InboxSortOrder::Newest)
                    + usize::from(self.inbox_has_note_only)
                    + usize::from(self.inbox_tracked_only)
            }
            SidebarView::Bookmarked => {
                usize::from(self.bookmarked_has_note_only)
                    + usize::from(self.bookmarked_not_proposed_only)
            }
            SidebarView::Tracked => {
                usize::from(self.tracked_with_changes_only) + usize::from(self.tracked_unread_only)
            }
            SidebarView::Notes | SidebarView::Applications | SidebarView::Analytics => 0,
        }
    }

    /// Drains completed background Stage 2 detail refresh outcomes into UI state (#29).
    pub fn drain_detail_refresh_results(&mut self) -> bool {
        let batch = {
            let mut guard = self
                .detail_refresh_results
                .lock()
                .expect("detail refresh results mutex");
            std::mem::take(&mut *guard)
        };
        if batch.is_empty() {
            return false;
        }
        for (job_id, outcome) in batch {
            self.refreshing_job_ids.remove(&job_id);
            match outcome {
                DesktopRefreshOutcome::Refreshed(updated) => {
                    self.apply_refreshed_job(updated);
                    self.push_toast("Details refreshed", None);
                }
                DesktopRefreshOutcome::Deferred(updated) => {
                    let msg = updated
                        .detail_error
                        .clone()
                        .unwrap_or_else(|| "Detail refresh deferred".to_string());
                    self.apply_refreshed_job(updated);
                    self.push_toast(msg, None);
                }
                DesktopRefreshOutcome::Throttled(cd) => {
                    self.push_toast(
                        format!(
                            "Wait {}s before refreshing details ({})",
                            cd.retry_after_secs,
                            cd.reason.display_name()
                        ),
                        None,
                    );
                }
                DesktopRefreshOutcome::Failed { error, job, .. } => {
                    if let Some(updated) = job {
                        self.apply_refreshed_job(updated);
                    }
                    self.push_toast(format!("Refresh failed: {error}"), None);
                }
            }
        }
        true
    }

    /// Refreshes cached tracked watches and recent events from `DesktopStore`.
    pub fn reload_tracked_from_store(&mut self) {
        let Some(engine) = &self.engine else {
            return;
        };
        if let Ok(rows) = engine.store.list_tracked(true) {
            self.tracked_jobs = rows.into_iter().map(|r| (r.composite_key(), r)).collect();
        }
        if let Ok(events) = engine.store.list_all_recent_tracked_events(30) {
            self.tracked_events = events.into_iter().collect();
        }
    }

    pub fn tracked_for_job(&self, item: &DesktopJob) -> Option<&TrackedJob> {
        self.tracked_jobs.get(&item.job.composite_key())
    }

    pub fn is_job_tracked(&self, item: &DesktopJob) -> bool {
        self.tracked_for_job(item)
            .is_some_and(TrackedJob::is_active_watch)
    }

    pub fn tracked_events_for_job(&self, item: &DesktopJob) -> &[TrackedEvent] {
        self.tracked_events
            .get(&item.job.composite_key())
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn unread_tracked_count(&self) -> usize {
        self.tracked_jobs
            .values()
            .filter(|t| t.has_unread_high_signal)
            .count()
    }

    pub fn active_tracked_count(&self) -> usize {
        self.tracked_jobs
            .values()
            .filter(|t| t.is_active_watch())
            .count()
    }

    pub fn set_tracked_tab(&mut self, tab: TrackedTab) {
        if self.tracked_tab == tab {
            return;
        }
        self.tracked_tab = tab;
        self.reload_view_after_filter_change();
    }

    pub fn tracked_cooldown_secs(&self, item: &DesktopJob, now_utc: DateTime<Utc>) -> Option<u64> {
        let t = self.tracked_for_job(item)?;
        check_tracking_manual_cooldown_with_secs(
            t.last_manual_check_at,
            None,
            now_utc,
            self.tuning.server.tracked_manual_check_cooldown_secs,
        )
        .err()
        .map(|cd| cd.retry_after_secs)
    }

    pub fn drain_tracked_async_results(&mut self) -> bool {
        let batch = {
            let mut guard = self
                .tracked_async_results
                .lock()
                .expect("tracked async results mutex");
            std::mem::take(&mut *guard)
        };
        if batch.is_empty() {
            return false;
        }
        for outcome in batch {
            match outcome {
                TrackedAsyncOutcome::Toggled { key, result } => match result {
                    Ok((tracked, warn_20)) => {
                        let enabled =
                            tracked.is_tracked && tracked.tracking_state != TrackingState::Stopped;
                        self.tracked_jobs.insert(key, *tracked);
                        self.refresh_selected_client_history();
                        if warn_20 && enabled {
                            self.push_toast(
                                format!(
                                    "Warning: {}/{} active tracked jobs",
                                    self.active_tracked_count(),
                                    self.tuning.server.tracked_active_cap
                                ),
                                None,
                            );
                        } else if enabled {
                            self.push_toast("Project tracked", None);
                        } else {
                            self.push_toast("Stopped tracking project", None);
                        }
                    }
                    Err(err) => {
                        self.reload_tracked_from_store();
                        self.push_toast(err, None);
                    }
                },
                TrackedAsyncOutcome::Checked { key, result } => {
                    self.checking_tracked_keys.remove(&key);
                    match result {
                        Ok(resp) => {
                            let has_ev = resp.event.is_some();
                            self.tracked_jobs.insert(key.clone(), resp.tracked);
                            if let Some(ev) = resp.event {
                                self.tracked_events.entry(key).or_default().insert(0, ev);
                            }
                            self.refresh_selected_client_history();
                            self.push_toast(
                                if has_ev {
                                    "Tracked project updated"
                                } else {
                                    "Checked — no changes"
                                },
                                None,
                            );
                        }
                        Err(err) => {
                            self.push_toast(err, None);
                        }
                    }
                }
            }
        }
        true
    }

    pub fn toggle_job_tracked(&mut self, job_id: i64) {
        let Some(job) = self
            .jobs
            .iter()
            .chain(self.search_results.iter().flatten())
            .find(|j| j.id == job_id)
            .cloned()
        else {
            return;
        };
        let key = job.job.composite_key();
        let enable = !self.is_job_tracked(&job);

        if let (Some(engine), Some(rt)) = (self.engine.clone(), self.tokio_handle.clone()) {
            let slot = Arc::clone(&self.tracked_async_results);
            let plat = job.job.platform;
            let ext_id = job.job.external_id.clone();
            rt.spawn(async move {
                let result = engine
                    .toggle_job_tracked(plat, &ext_id, enable)
                    .await
                    .map(|(t, w)| (Box::new(t), w));
                slot.lock()
                    .expect("tracked async results mutex")
                    .push(TrackedAsyncOutcome::Toggled { key, result });
                engine.notify_ui();
            });
            return;
        }

        // Preview/headless mode (no background runtime).
        let now = Utc::now();
        if enable {
            let active = self.active_tracked_count();
            let already = self
                .tracked_jobs
                .get(&key)
                .is_some_and(TrackedJob::is_active_watch);
            match radar_core::check_track_cap_with_limits(
                active,
                already,
                self.tuning.server.tracked_warning_cap as usize,
                self.tuning.server.tracked_active_cap as usize,
            ) {
                Ok(cap) => {
                    let snap = TrackedSnapshot::from_job(&job.job);
                    let (st, manual) = radar_core::initial_tracking_state(
                        job.job.platform,
                        Some(&snap),
                        job.is_applied,
                        None,
                    );
                    self.tracked_jobs.insert(
                        key.clone(),
                        TrackedJob {
                            platform: job.job.platform,
                            external_id: job.job.external_id.clone(),
                            is_tracked: true,
                            tracking_state: st,
                            stop_reason: None,
                            is_applied: job.is_applied,
                            manual_retrack_on_closed: manual,
                            next_poll_at: Some(now + Duration::minutes(6)),
                            last_poll_at: None,
                            last_change_at: Some(now),
                            last_manual_check_at: None,
                            consecutive_not_found: 0,
                            consecutive_poll_failures: 0,
                            ownership_epoch: 0,
                            client_updated_at: now,
                            first_seen_at: job.job.scraped_at,
                            latest_snapshot: Some(snap),
                            sync_pending: false,
                            has_unread_high_signal: false,
                        },
                    );
                    if cap.warn_threshold_reached {
                        self.push_toast(
                            format!(
                                "Warning: {}/{} active tracked jobs",
                                cap.active_count_after, self.tuning.server.tracked_active_cap
                            ),
                            None,
                        );
                    } else {
                        self.push_toast("Project tracked", None);
                    }
                }
                Err(msg) => {
                    self.push_toast(msg, None);
                }
            }
        } else {
            if let Some(t) = self.tracked_jobs.get_mut(&key) {
                t.is_tracked = false;
                t.tracking_state = TrackingState::Stopped;
                t.stop_reason = Some(radar_core::TrackStopReason::UserUntracked);
                t.next_poll_at = None;
                t.client_updated_at = now;
            }
            self.push_toast("Stopped tracking project", None);
        }
    }

    pub fn check_tracked_now(&mut self, job_id: i64) {
        let Some(job) = self
            .jobs
            .iter()
            .chain(self.search_results.iter().flatten())
            .find(|j| j.id == job_id)
            .cloned()
        else {
            return;
        };
        let key = job.job.composite_key();
        if self.checking_tracked_keys.contains(&key) {
            return;
        }
        let now = Utc::now();
        if let Some(secs) = self.tracked_cooldown_secs(&job, now) {
            self.push_toast(format!("Check now cooldown active ({secs}s left)"), None);
            return;
        }
        let (Some(engine), Some(rt)) = (self.engine.clone(), self.tokio_handle.clone()) else {
            if let Some(t) = self.tracked_jobs.get_mut(&key) {
                t.last_manual_check_at = Some(now);
            }
            self.push_toast("Check now unavailable in preview mode", None);
            return;
        };
        self.checking_tracked_keys.insert(key.clone());
        let plat = job.job.platform;
        let ext_id = job.job.external_id.clone();
        let slot = Arc::clone(&self.tracked_async_results);
        rt.spawn(async move {
            let result = engine.check_tracked_now(plat, &ext_id).await.map(Box::new);
            slot.lock()
                .expect("tracked async results mutex")
                .push(TrackedAsyncOutcome::Checked { key, result });
            engine.notify_ui();
        });
    }

    /// Triggers a one-shot manual Stage 2 detail refresh for `job_id` (#29).
    pub fn refresh_job_detail(&mut self, job_id: i64) {
        if self.refreshing_job_ids.contains(&job_id) {
            return;
        }
        let Some((platform, external_id)) = self
            .jobs
            .iter()
            .chain(self.search_results.iter().flatten())
            .find(|j| j.id == job_id)
            .map(|j| (j.job.platform, j.job.external_id.clone()))
        else {
            return;
        };

        let (Some(engine), Some(rt)) = (self.engine.clone(), self.tokio_handle.clone()) else {
            self.push_toast("Detail refresh unavailable in preview mode", None);
            return;
        };

        self.refreshing_job_ids.insert(job_id);
        let slot = Arc::clone(&self.detail_refresh_results);
        rt.spawn(async move {
            let outcome = engine.refresh_job_detail(platform, &external_id).await;
            slot.lock()
                .expect("detail refresh results mutex")
                .push((job_id, outcome));
            engine.notify_ui();
        });
    }

    /// Dispatches a test notification off the UI thread through the real sink, bypassing
    /// `alerts_paused`, quiet hours, and filter profiles.
    pub fn send_test_notification(&mut self) {
        if self.test_notification_sending {
            return;
        }
        let Some(engine) = self.engine.clone() else {
            self.push_toast("Notification backend unavailable in preview mode", None);
            return;
        };
        self.test_notification_sending = true;
        *self
            .test_notification_result
            .lock()
            .expect("test notification result mutex") = None;
        let slot = Arc::clone(&self.test_notification_result);
        self.spawn_blocking_work("radar-test-notify", move || {
            let res = engine.send_test_notification();
            *slot.lock().expect("test notification result mutex") = Some(res);
            engine.notify_ui_domains(UiDirty::HEALTH);
        });
    }

    pub fn sync_sidebar_persistence(&self) {
        let collapsed = !self.sidebar.is_open();
        if self
            .last_persisted_sidebar_collapsed
            .load(Ordering::Relaxed)
            == collapsed
        {
            return;
        }
        self.last_persisted_sidebar_collapsed
            .store(collapsed, Ordering::Relaxed);
        if let Some(eng) = &self.engine {
            let _ = eng.store.set_sidebar_collapsed(collapsed);
        }
    }

    pub fn toggle_sidebar(&mut self) {
        self.sidebar.toggle();
        self.sync_sidebar_persistence();
    }

    pub fn set_theme_mode(&mut self, mode: ThemeMode) {
        self.theme_mode = mode;
        if let Some(eng) = &self.engine {
            let _ = eng.store.set_theme_mode(mode);
        }
    }

    /// Returns the new `ThemeMode` whenever native OS window chrome `ColorScheme` needs syncing.
    pub fn take_pending_color_scheme(&mut self) -> Option<ThemeMode> {
        if self.synced_color_scheme == Some(self.theme_mode) {
            return None;
        }
        self.synced_color_scheme = Some(self.theme_mode);
        Some(self.theme_mode)
    }

    pub fn recompute_dry_run(&mut self) {
        let profile = self.draft.to_profile();
        self.dry_run = dry_run_profile(&profile, &self.all_jobs_archive, 8);
    }

    /// Computes `(bookmarked, applications)` sidebar counts (backed by SQLite `InboxCounts` when
    /// an engine is attached so bookmarked jobs past page 1 are always counted accurately, #148).
    pub fn sidebar_counts(&self) -> (usize, usize) {
        let bookmarked = if self.engine.is_some() {
            self.inbox_counts.bookmarked as usize
        } else {
            self.jobs
                .iter()
                .filter(|j| !j.is_hidden && j.is_bookmarked)
                .count()
        };
        let applications = self
            .sent_applications
            .iter()
            .filter(|p| !p.is_hidden)
            .count();
        (bookmarked, applications)
    }

    pub fn bookmarked_count(&self) -> usize {
        self.sidebar_counts().0
    }

    pub fn applications_count(&self) -> usize {
        self.sidebar_counts().1
    }

    pub fn has_active_filters(&self) -> bool {
        self.profiles.iter().any(|p| p.enabled)
    }

    /// Re-evaluates `is_matched` and `matched_profile_ids` for in-memory jobs against currently
    /// enabled profiles without touching `notification_state` or user read/bookmark/hidden flags.
    pub fn reevaluate_local_jobs(&mut self) {
        let compiled: Vec<radar_core::CompiledProfile> = self
            .profiles
            .iter()
            .map(radar_core::CompiledProfile::compile)
            .collect();
        for job in &mut self.jobs {
            let matched = evaluate_compiled_profiles(&job.job, &compiled);
            job.is_matched = !matched.is_empty();
            job.matched_profile_ids = matched;
        }
    }

    pub fn refresh_unread_count(&mut self) {
        if self.engine.is_some() {
            self.refresh_counts_from_store();
            return;
        }
        let has_active_filters = self.has_active_filters();
        self.unread_inbox_count = self
            .jobs
            .iter()
            .filter(|j| !j.is_hidden && !j.is_read && (!has_active_filters || j.is_matched))
            .count() as u32;
    }

    pub fn matches_profile_filter(&self, j: &DesktopJob) -> bool {
        self.active_profile_filter
            .is_none_or(|pid| j.matched_profile_ids.contains(&pid))
    }

    pub fn proposal_matches_profile_filter(
        &self,
        job_id: Option<i64>,
        platform: Platform,
        external_job_id: Option<&str>,
    ) -> bool {
        let Some(pid) = self.active_profile_filter else {
            return true;
        };
        let matched_job = job_id
            .and_then(|jid| {
                self.draft_linked_jobs
                    .get(&jid)
                    .or_else(|| self.jobs.iter().find(|j| j.id == jid))
            })
            .or_else(|| {
                let ext = external_job_id?;
                self.draft_linked_jobs
                    .values()
                    .chain(self.jobs.iter())
                    .find(|j| j.job.platform == platform && j.job.external_id == ext)
            });
        matched_job.is_some_and(|j| j.matched_profile_ids.contains(&pid))
    }

    fn job_matches_current_view(&self, j: &DesktopJob) -> bool {
        if j.is_hidden {
            return false;
        }
        let view_ok = match self.sidebar_view {
            SidebarView::Bookmarked => j.is_bookmarked,
            SidebarView::Applications => j.is_applied,
            SidebarView::Tracked => {
                self.tracked_for_job(j)
                    .is_some_and(|t| match self.tracked_tab {
                        TrackedTab::Active => t.is_active_watch(),
                        TrackedTab::Stopped => !t.is_active_watch(),
                    })
            }
            SidebarView::Inbox | SidebarView::Notes | SidebarView::Analytics => {
                let base_scope_ok = !self.has_active_filters() || j.is_matched;
                base_scope_ok
                    && match self.inbox_tab {
                        InboxTab::Inbox => true,
                        InboxTab::Unread => self.visible_on_unread_tab(j),
                    }
            }
        };
        if !view_ok {
            return false;
        }
        if !self.matches_platform_filter(j.job.platform) {
            return false;
        }
        if !self.matches_profile_filter(j) {
            return false;
        }
        self.matches_view_switches(j)
    }

    fn matches_view_switches(&self, j: &DesktopJob) -> bool {
        let has_note = || j.notes.as_deref().is_some_and(|n| !n.trim().is_empty());
        match self.sidebar_view {
            SidebarView::Inbox => {
                if !self.matches_project_type(j) {
                    return false;
                }
                if !self.matches_quality_filter(j) {
                    return false;
                }
                if self.inbox_has_note_only && !has_note() {
                    return false;
                }
                if self.inbox_tracked_only && !self.is_job_tracked(j) {
                    return false;
                }
                true
            }
            SidebarView::Bookmarked => {
                if self.bookmarked_has_note_only && !has_note() {
                    return false;
                }
                if self.bookmarked_not_proposed_only && j.is_applied {
                    return false;
                }
                true
            }
            SidebarView::Tracked => {
                if self.tracked_with_changes_only
                    && !self
                        .tracked_events_for_job(j)
                        .iter()
                        .any(|e| !e.changed_fields.is_empty())
                {
                    return false;
                }
                if self.tracked_unread_only
                    && !self
                        .tracked_for_job(j)
                        .is_some_and(|t| t.has_unread_high_signal)
                {
                    return false;
                }
                true
            }
            SidebarView::Notes | SidebarView::Applications | SidebarView::Analytics => true,
        }
    }

    fn matches_project_type(&self, j: &DesktopJob) -> bool {
        match self.project_type_filter {
            ProjectTypeFilter::All => true,
            ProjectTypeFilter::Fixed => j.job.project_type == Some(ProjectType::Fixed),
            ProjectTypeFilter::Recurring => j.job.project_type == Some(ProjectType::Recurring),
        }
    }

    fn matches_quality_filter(&self, j: &DesktopJob) -> bool {
        match self.inbox_quality_filter {
            QualityTierFilter::All => true,
            QualityTierFilter::High => {
                self.effective_quality_tier_for_job(j) == Some(ScoreTier::High)
            }
            QualityTierFilter::Mid => {
                self.effective_quality_tier_for_job(j) == Some(ScoreTier::Mid)
            }
            QualityTierFilter::Low => {
                self.effective_quality_tier_for_job(j) == Some(ScoreTier::Low)
            }
        }
    }

    fn compare_inbox_quality(&self, a: &DesktopJob, b: &DesktopJob) -> std::cmp::Ordering {
        let high_first = self.inbox_sort_order == InboxSortOrder::QualityHighFirst;
        let da = self.apply_decisions.get(&a.id);
        let db = self.apply_decisions.get(&b.id);
        let rank_a = da
            .and_then(|d| d.effective_tier(&self.apply_policy))
            .map_or(0, ScoreTier::sort_rank);
        let rank_b = db
            .and_then(|d| d.effective_tier(&self.apply_policy))
            .map_or(0, ScoreTier::sort_rank);
        let tier_ord = if high_first {
            rank_b.cmp(&rank_a)
        } else {
            match (rank_a, rank_b) {
                (0, 0) => std::cmp::Ordering::Equal,
                (0, _) => std::cmp::Ordering::Greater,
                (_, 0) => std::cmp::Ordering::Less,
                (ra, rb) => ra.cmp(&rb),
            }
        };
        tier_ord.then_with(|| {
            let sa = da.and_then(|d| d.score);
            let sb = db.and_then(|d| d.score);
            match (sa, sb) {
                (Some(xa), Some(xb)) => {
                    if high_first {
                        xb.cmp(&xa)
                    } else {
                        xa.cmp(&xb)
                    }
                }
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            }
        })
    }

    fn job_matches_active_view_and_search(&self, j: &DesktopJob) -> bool {
        if !self.job_matches_current_view(j) {
            return false;
        }
        let parsed = parse_search_query(&self.search_query.text);
        if parsed.is_empty() {
            return true;
        }
        let hay = build_search_text_norm(&j.job.title, &j.job.description, &j.job.skills);
        parsed.matches_normalized(&hay, j.job.platform)
    }

    /// Executes normalized full-archive search via `DesktopStore` (FTS5 trigram + escaped `LIKE`).
    /// When running without a live `DesktopEngine` (headless demo/snapshot mode), uses the exact
    /// same `radar_storage::search` tokenizer and normalization helper.
    pub fn refresh_search(&mut self) {
        let parsed = parse_search_query(&self.search_query.text);
        if parsed.is_empty() {
            self.search_results = None;
            self.search_error = None;
            if self.engine.is_some() {
                self.refresh_counts_from_store();
            }
            self.ensure_valid_selection();
            return;
        }

        if let Some(engine) = self.engine.clone() {
            let query = self.build_current_job_list_query(true);
            match engine.store.list_jobs_page(
                &query,
                None,
                self.tuning.search_result_limit as usize,
            ) {
                Ok(page) => {
                    self.search_results = Some(page.items);
                    self.search_error = None;
                    let tab_q = self.build_inbox_tab_count_query();
                    if let Ok(tab_counts) = engine.store.count_inbox_tabs(&tab_q) {
                        self.inbox_tab_counts_cached = tab_counts;
                    }
                }
                Err(err) => {
                    self.search_results = Some(Vec::new());
                    self.search_error = Some(err.to_string());
                }
            }
        } else {
            let rows = self
                .jobs
                .iter()
                .filter(|j| self.job_matches_current_view(j))
                .filter(|j| {
                    let hay =
                        build_search_text_norm(&j.job.title, &j.job.description, &j.job.skills);
                    parsed.matches_normalized(&hay, j.job.platform)
                })
                .cloned()
                .collect();
            self.search_results = Some(rows);
            self.search_error = None;
        }
        self.ensure_valid_selection();
    }

    /// Clears the Inbox/Bookmarked search box and immediately restores normal view ordering.
    pub fn clear_search(&mut self) {
        if !self.flush_active_note() || !self.flush_active_proposal_note() {
            return;
        }
        self.search_query = TextEdit::new("");
        self.search_results = None;
        self.search_error = None;
        self.reload_view_after_filter_change();
    }

    /// Executes normalized search across `Applications` (`Sent` and `Drafts`) using the shared
    /// `radar_storage::search` module without duplicating private text into `jobs_fts`.
    pub fn refresh_applications_search(&mut self) {
        let parsed = parse_search_query(&self.applications_search_query.text);
        if parsed.is_empty() {
            self.applications_search_results_sent = None;
            self.applications_search_results_drafts = None;
            self.applications_search_error = None;
            return;
        }

        if let Some(engine) = &self.engine {
            let pf = self.single_platform_filter();
            let sent = engine.store.search_proposals(
                self.sent_show_hidden,
                pf,
                &self.applications_search_query.text,
            );
            let drafts = engine
                .store
                .search_drafts(pf, &self.applications_search_query.text);
            match (sent, drafts) {
                (Ok(s_rows), Ok(d_rows)) => {
                    self.applications_search_results_sent = Some(
                        s_rows
                            .into_iter()
                            .filter(|p| self.matches_platform_filter(p.platform))
                            .collect(),
                    );
                    self.applications_search_results_drafts = Some(
                        d_rows
                            .into_iter()
                            .filter(|d| self.matches_platform_filter(d.platform))
                            .collect(),
                    );
                    self.applications_search_error = None;
                }
                (Err(err), _) | (_, Err(err)) => {
                    self.applications_search_results_sent = Some(Vec::new());
                    self.applications_search_results_drafts = Some(Vec::new());
                    self.applications_search_error = Some(err.to_string());
                }
            }
        } else {
            let sent = self
                .sent_applications
                .iter()
                .filter(|p| self.sent_show_hidden || !p.is_hidden)
                .filter(|p| self.matches_platform_filter(p.platform))
                .filter(|p| {
                    let mut extra = p.skills.clone();
                    if let Some(ext) = &p.external_job_id {
                        extra.push(ext.clone());
                    }
                    if let Some(notes) = &p.notes {
                        extra.push(notes.clone());
                    }
                    if let Some(raw_status) = &p.raw_status {
                        extra.push(raw_status.clone());
                    }
                    let hay = build_search_text_norm(
                        &p.project_title,
                        p.body.as_deref().unwrap_or(""),
                        &extra,
                    );
                    parsed.matches_normalized(&hay, p.platform)
                })
                .cloned()
                .collect();
            let drafts = self
                .all_drafts
                .iter()
                .filter(|d| self.matches_platform_filter(d.platform))
                .filter(|d| {
                    let job_title = d
                        .job_id
                        .and_then(|jid| self.jobs.iter().find(|j| j.id == jid))
                        .map(|j| j.job.title.as_str())
                        .unwrap_or("");
                    let extra: Vec<String> = d.external_job_id.iter().cloned().collect();
                    let hay = build_search_text_norm(job_title, &d.draft_text, &extra);
                    parsed.matches_normalized(&hay, d.platform)
                })
                .cloned()
                .collect();
            self.applications_search_results_sent = Some(sent);
            self.applications_search_results_drafts = Some(drafts);
            self.applications_search_error = None;
        }
    }

    /// Clears the Applications search box and immediately restores normal list ordering.
    pub fn clear_applications_search(&mut self) {
        self.applications_search_query = TextEdit::new("");
        self.applications_search_results_sent = None;
        self.applications_search_results_drafts = None;
        self.applications_search_error = None;
    }

    fn visible_on_unread_tab(&self, j: &DesktopJob) -> bool {
        !j.is_read || self.unread_pinned_job_id == Some(j.id)
    }

    fn job_visible_after_local_triage(&self, j: &DesktopJob) -> bool {
        if j.is_hidden {
            return false;
        }
        match self.sidebar_view {
            SidebarView::Inbox if self.inbox_tab == InboxTab::Unread => {
                self.visible_on_unread_tab(j)
            }
            SidebarView::Bookmarked => j.is_bookmarked,
            _ => true,
        }
    }

    /// Returns indices into `self.search_results.as_deref().unwrap_or(&self.jobs)` for all jobs
    /// visible in the current view (used by `El::virtual_rows_key_with` for O(1) lazy row mounting).
    pub fn visible_job_indices(&self) -> Vec<usize> {
        if self.search_error.is_some() {
            return Vec::new();
        }
        if self.engine.is_some() {
            let src = self.search_results.as_deref().unwrap_or(&self.jobs);
            return src
                .iter()
                .enumerate()
                .filter(|(_, j)| self.job_visible_after_local_triage(j))
                .map(|(idx, _)| idx)
                .collect();
        }
        let (source, mut indices): (&[DesktopJob], Vec<usize>) =
            if let Some(results) = &self.search_results {
                (
                    results,
                    results
                        .iter()
                        .enumerate()
                        .filter(|(_, j)| {
                            (self.sidebar_view != SidebarView::Inbox
                                || self.inbox_tab != InboxTab::Unread
                                || self.visible_on_unread_tab(j))
                                && self.matches_profile_filter(j)
                                && self.matches_view_switches(j)
                        })
                        .map(|(idx, _)| idx)
                        .collect(),
                )
            } else {
                (
                    &self.jobs,
                    self.jobs
                        .iter()
                        .enumerate()
                        .filter(|(_, j)| self.job_matches_current_view(j))
                        .map(|(idx, _)| idx)
                        .collect(),
                )
            };
        if self.sidebar_view == SidebarView::Inbox
            && self.inbox_sort_order != InboxSortOrder::Newest
        {
            indices.sort_by(|&a, &b| self.compare_inbox_quality(&source[a], &source[b]));
        }
        indices
    }

    pub fn visible_jobs(&self) -> Vec<&DesktopJob> {
        if self.search_error.is_some() {
            return Vec::new();
        }
        if self.engine.is_some() {
            let src = self.search_results.as_deref().unwrap_or(&self.jobs);
            return src
                .iter()
                .filter(|j| self.job_visible_after_local_triage(j))
                .collect();
        }
        let mut out: Vec<&DesktopJob> = if let Some(results) = &self.search_results {
            results
                .iter()
                .filter(|j| {
                    self.sidebar_view != SidebarView::Inbox
                        || self.inbox_tab != InboxTab::Unread
                        || self.visible_on_unread_tab(j)
                })
                .filter(|j| self.matches_profile_filter(j) && self.matches_view_switches(j))
                .collect()
        } else {
            self.jobs
                .iter()
                .filter(|j| self.job_matches_current_view(j))
                .collect()
        };
        if self.sidebar_view == SidebarView::Inbox
            && self.inbox_sort_order != InboxSortOrder::Newest
        {
            out.sort_by(|a, b| self.compare_inbox_quality(a, b));
        }
        out
    }

    /// Returns `(inbox_all, inbox_unread)` tab pill counts.
    ///
    /// When backed by SQLite, returns the full-archive SQL aggregate counts (`InboxTabCounts`)
    /// with active temporary view filters / search applied while keeping `self.unread_inbox_count`
    /// (sidebar + tray badge) bound to the unfiltered base Inbox scope (#148).
    pub fn inbox_tab_counts(&self) -> (usize, usize) {
        if self.search_error.is_some() {
            return (0, 0);
        }
        if self.engine.is_some() {
            return (
                self.inbox_tab_counts_cached.inbox as usize,
                self.inbox_tab_counts_cached.unread as usize,
            );
        }
        let has_active_filters = self.has_active_filters();
        let mut all = 0usize;
        let mut unread = 0usize;
        if let Some(results) = &self.search_results {
            for j in results {
                if (!has_active_filters || j.is_matched)
                    && self.matches_profile_filter(j)
                    && self.matches_view_switches(j)
                {
                    all += 1;
                    if !j.is_read {
                        unread += 1;
                    }
                }
            }
            return (all, unread);
        }
        for j in &self.jobs {
            if j.is_hidden
                || (has_active_filters && !j.is_matched)
                || !self.matches_platform_filter(j.job.platform)
                || !self.matches_profile_filter(j)
                || !self.matches_view_switches(j)
            {
                continue;
            }
            all += 1;
            if !j.is_read {
                unread += 1;
            }
        }
        (all, unread)
    }

    /// Count of stopped tracked watches matching active platform/profile filters.
    pub fn stopped_tracked_count(&self) -> usize {
        if self.engine.is_some() && self.active_profile_filter.is_none() {
            return self
                .tracked_jobs
                .values()
                .filter(|t| !t.is_active_watch() && self.matches_platform_filter(t.platform))
                .count();
        }
        self.jobs
            .iter()
            .filter(|j| {
                !j.is_hidden
                    && self.matches_platform_filter(j.job.platform)
                    && self.matches_profile_filter(j)
                    && self
                        .tracked_for_job(j)
                        .is_some_and(|t| !t.is_active_watch())
            })
            .count()
    }

    pub fn ensure_valid_selection(&mut self) {
        let visible = self.visible_jobs();
        let first_id = visible.first().map(|j| j.id);
        let jumped_valid = self
            .jumped_job_id
            .is_some_and(|jid| self.selected_job_id == Some(jid))
            && self
                .selected_job_detail
                .as_ref()
                .is_some_and(|d| self.selected_job_id == Some(d.id) && !d.is_hidden);
        let valid = jumped_valid
            || self
                .selected_job_id
                .is_some_and(|id| visible.iter().any(|j| j.id == id));
        if !valid {
            self.jumped_job_id = None;
            if self.note_job_id != first_id {
                self.flush_active_note();
            }
            self.selected_job_id = first_id;
        }
        self.hydrate_selected_job_detail(false);
        self.sync_note_editor_for_selection();
    }

    pub fn selected_job(&self) -> Option<&DesktopJob> {
        let id = self.selected_job_id?;
        let in_visible = self.visible_jobs().into_iter().find(|j| j.id == id);
        if self.engine.is_some() {
            if in_visible.is_some() || self.jumped_job_id == Some(id) {
                return self
                    .selected_job_detail
                    .as_ref()
                    .filter(|d| d.id == id && !d.is_hidden)
                    .or(in_visible);
            }
            return None;
        }
        in_visible
    }

    fn stored_note_for_job(&self, job_id: i64) -> Option<String> {
        if let Some(d) = &self.selected_job_detail
            && d.id == job_id
        {
            return d.notes.clone();
        }
        self.notes_jobs
            .iter()
            .chain(self.jobs.iter())
            .chain(self.search_results.iter().flatten())
            .chain(self.deferred_jobs.values())
            .find(|j| j.id == job_id)
            .and_then(|j| j.notes.clone())
    }

    /// Returns `true` when the shared private-notes editor differs from the persisted `jobs.notes`.
    pub fn is_note_dirty(&self) -> bool {
        let Some(job_id) = self.note_job_id else {
            return false;
        };
        normalize_note(&self.note_editor.text) != self.stored_note_for_job(job_id)
    }

    /// Synchronizes the single shared private-notes buffer to `self.selected_job_id` (#30).
    pub fn sync_note_editor_for_selection(&mut self) {
        if self.note_job_id == self.selected_job_id {
            return;
        }
        self.note_job_id = self.selected_job_id;
        let saved = self.note_job_id.and_then(|id| self.stored_note_for_job(id));
        self.note_editor = TextEdit::new(saved.as_deref().unwrap_or(""));
        self.note_save_state = NoteSaveState::Clean;
        self.note_save_error = None;
        self.note_autosave_due = None;
        self.note_autosave_needs_arm = false;
    }

    pub fn note_autosave_debounce_secs(&self) -> f64 {
        self.tuning.note_autosave_debounce_secs()
    }

    /// Updates `note_save_state` and arms the configured debounce timer when the user edits text (#35).
    pub fn on_note_editor_changed(&mut self) {
        if self.is_note_dirty() {
            self.note_save_state = NoteSaveState::Unsaved;
            self.note_save_error = None;
            self.note_autosave_due = Some(self.last_clock + self.note_autosave_debounce_secs());
            self.note_autosave_needs_arm = true;
        } else {
            self.note_save_state = NoteSaveState::Clean;
            self.note_save_error = None;
            self.note_autosave_due = None;
            self.note_autosave_needs_arm = false;
        }
    }

    /// Drives the `#30` debounced auto-save timers on Rune's poll clock (#35, #13).
    pub fn poll_note_autosave(&mut self, now: f64, tx: &mut Tx) -> bool {
        let mut dirty = false;
        if self.note_autosave_needs_arm {
            self.note_autosave_needs_arm = false;
            if self.is_note_dirty() {
                let due = now + self.note_autosave_debounce_secs();
                self.note_autosave_due = Some(due);
                tx.wake_at_key(NOTE_WAKE_KEY, due);
                dirty = true;
            } else {
                self.note_autosave_due = None;
                tx.cancel_wake(NOTE_WAKE_KEY);
            }
        } else if let Some(due) = self.note_autosave_due {
            if now >= due {
                self.note_autosave_due = None;
                tx.cancel_wake(NOTE_WAKE_KEY);
                self.flush_active_note();
                dirty = true;
            } else {
                tx.wake_at_key(NOTE_WAKE_KEY, due);
            }
        } else {
            tx.cancel_wake(NOTE_WAKE_KEY);
        }

        if self.proposal_note_autosave_needs_arm {
            self.proposal_note_autosave_needs_arm = false;
            if self.is_proposal_note_dirty() {
                let due = now + self.note_autosave_debounce_secs();
                self.proposal_note_autosave_due = Some(due);
                tx.wake_at_key(PROPOSAL_NOTE_WAKE_KEY, due);
                dirty = true;
            } else {
                self.proposal_note_autosave_due = None;
                tx.cancel_wake(PROPOSAL_NOTE_WAKE_KEY);
            }
        } else if let Some(due) = self.proposal_note_autosave_due {
            if now >= due {
                self.proposal_note_autosave_due = None;
                tx.cancel_wake(PROPOSAL_NOTE_WAKE_KEY);
                self.flush_active_proposal_note();
                dirty = true;
            } else {
                tx.wake_at_key(PROPOSAL_NOTE_WAKE_KEY, due);
            }
        } else {
            tx.cancel_wake(PROPOSAL_NOTE_WAKE_KEY);
        }

        dirty
    }

    /// Toggles the floating filter menu beside Search on Inbox, Bookmarked, and Tracked.
    pub fn toggle_list_filter_menu(&mut self) {
        self.list_filter_menu_open = !self.list_filter_menu_open;
    }

    /// Toggles the right inspector sidebar on Inbox / Bookmarked / Tracked.
    pub fn toggle_inspector(&mut self) {
        self.inspector_open = !self.inspector_open;
    }

    /// Toggles the floating sticky-note popover on Inbox / Bookmarked / Tracked (#A2).
    pub fn toggle_note_popover(&mut self) {
        if self.note_popover_open {
            self.close_note_popover();
        } else {
            self.sync_note_editor_for_selection();
            self.note_popover_open = true;
        }
    }

    /// Flushes and closes the floating sticky-note popover.
    pub fn close_note_popover(&mut self) {
        if self.flush_active_note() {
            self.note_popover_open = false;
        }
    }

    /// Builds the unified, filtered, and sorted list of note entries for the Notes page.
    /// Deliberately defers `meta_line` formatting (including `ClientMetrics` JSON parsing) to
    /// [`Self::note_entry_meta_line`] so unselected rows incur zero JSON parsing per frame.
    pub fn visible_note_entries(&self) -> Vec<NoteEntrySummary> {
        let q = self.notes_search_query.text.trim().to_lowercase();
        let mut entries = Vec::new();
        let has_prop_notes = self.sent_applications.iter().any(|p| {
            !p.is_hidden
                && p.notes
                    .as_deref()
                    .map(str::trim)
                    .is_some_and(|s| !s.is_empty())
        });
        let mut job_notes_by_id: std::collections::HashMap<i64, &str> =
            std::collections::HashMap::new();
        let note_job_slice: &[DesktopJob] = if self.engine.is_some() {
            &self.notes_jobs
        } else {
            &self.jobs
        };

        for job in note_job_slice {
            if job.is_hidden {
                continue;
            }
            let Some(note) = job
                .notes
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            if has_prop_notes {
                job_notes_by_id.insert(job.id, note);
            }
            if !self.matches_profile_filter(job) {
                continue;
            }
            let sort_ts = job.job.posted_at.unwrap_or(job.job.scraped_at);
            entries.push(NoteEntrySummary {
                id: NoteEntryRef::Job(job.id),
                platform: job.job.platform,
                external_id: job.job.external_id.clone(),
                title: job.job.title.clone(),
                note_text: note.to_string(),
                is_sent: false,
                sort_ts,
                meta_line: String::new(),
                open_url: Some(job.job.url.clone()),
            });
        }

        if has_prop_notes {
            for prop in &self.sent_applications {
                if prop.is_hidden {
                    continue;
                }
                let Some(note) = prop
                    .notes
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                // Deduplicate identical synced job notes.
                if let Some(jid) = prop.job_id
                    && job_notes_by_id.get(&jid).is_some_and(|jn| *jn == note)
                {
                    continue;
                }
                if !self.proposal_matches_profile_filter(
                    prop.job_id,
                    prop.platform,
                    prop.external_job_id.as_deref(),
                ) {
                    continue;
                }
                entries.push(NoteEntrySummary {
                    id: NoteEntryRef::Proposal(prop.id),
                    platform: prop.platform,
                    external_id: prop
                        .external_job_id
                        .clone()
                        .unwrap_or_else(|| prop.id.to_string()),
                    title: prop.project_title.clone(),
                    note_text: note.to_string(),
                    is_sent: true,
                    sort_ts: prop.submitted_at.unwrap_or(prop.updated_at),
                    meta_line: String::new(),
                    open_url: Some(prop.project_url.clone()),
                });
            }
        }

        if !q.is_empty() {
            entries.retain(|e| {
                e.title.to_lowercase().contains(&q)
                    || e.note_text.to_lowercase().contains(&q)
                    || e.external_id.to_lowercase().contains(&q)
                    || e.platform.display_name().to_lowercase().contains(&q)
            });
        }

        entries.sort_by(|a, b| {
            let ord = a.sort_ts.cmp(&b.sort_ts);
            if self.notes_sort_newest {
                ord.reverse()
            } else {
                ord
            }
        });
        entries
    }

    /// Formats the footer metadata line on demand for the single selected note on the Notes page.
    pub fn note_entry_meta_line(&self, id: NoteEntryRef) -> String {
        match id {
            NoteEntryRef::Job(jid) => {
                let job_opt = if self.engine.is_some() {
                    self.notes_jobs
                        .iter()
                        .find(|j| j.id == jid)
                        .or_else(|| self.jobs.iter().find(|j| j.id == jid))
                } else {
                    self.jobs.iter().find(|j| j.id == jid)
                };
                let Some(job) = job_opt else {
                    return String::new();
                };
                let budget = crate::ui::inbox::format_budget_short(job);
                let offers = job
                    .job
                    .offers_count_label()
                    .map(|lbl| {
                        if lbl == "1" {
                            "1 offer".to_string()
                        } else {
                            format!("{lbl} offers")
                        }
                    })
                    .unwrap_or_else(|| "—".to_string());
                let hire = job
                    .job
                    .client_metrics_json
                    .as_deref()
                    .and_then(radar_core::ClientMetrics::from_json_str)
                    .and_then(|m| match m.hiring_rate {
                        radar_core::MetricValue::Value(v) => Some(format!("{v:.0}% hire")),
                        _ => None,
                    });
                match hire {
                    Some(h) => format!("{budget} · {offers} · {h}"),
                    None => format!("{budget} · {offers}"),
                }
            }
            NoteEntryRef::Proposal(pid) => {
                let Some(prop) = self.sent_applications.iter().find(|p| p.id == pid) else {
                    return String::new();
                };
                let status = prop.status.display_name();
                if let Some(amount) = prop.bid_amount {
                    format!("Sent proposal · ${amount:.0} · {status}")
                } else {
                    format!("Sent proposal · {status}")
                }
            }
        }
    }

    /// Total deduplicated note count shown in the left sidebar badge.
    pub fn notes_count(&self) -> usize {
        let has_prop_notes = self.sent_applications.iter().any(|p| {
            !p.is_hidden
                && p.notes
                    .as_deref()
                    .map(str::trim)
                    .is_some_and(|s| !s.is_empty())
        });
        let note_job_slice: &[DesktopJob] = if self.engine.is_some() {
            &self.notes_jobs
        } else {
            &self.jobs
        };
        if !has_prop_notes {
            if self.engine.is_some() {
                return self.inbox_counts.job_notes as usize;
            }
            return note_job_slice
                .iter()
                .filter(|j| {
                    !j.is_hidden
                        && j.notes
                            .as_deref()
                            .map(str::trim)
                            .is_some_and(|s| !s.is_empty())
                })
                .count();
        }
        let mut job_notes_by_id = std::collections::HashMap::new();
        let mut count = 0usize;
        for job in note_job_slice {
            if job.is_hidden {
                continue;
            }
            if let Some(note) = job
                .notes
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                job_notes_by_id.insert(job.id, note);
                count += 1;
            }
        }
        for prop in &self.sent_applications {
            if prop.is_hidden {
                continue;
            }
            let Some(note) = prop
                .notes
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            if prop
                .job_id
                .and_then(|jid| job_notes_by_id.get(&jid))
                .is_some_and(|jn| *jn == note)
            {
                continue;
            }
            count += 1;
        }
        count
    }

    pub fn toggle_notes_sort(&mut self) {
        self.notes_sort_newest = !self.notes_sort_newest;
    }

    pub fn clear_notes_search(&mut self) {
        self.notes_search_query = TextEdit::new("");
        self.ensure_notes_selection_synced();
    }

    pub fn ensure_notes_selection_synced(&mut self) {
        let entries = self.visible_note_entries();
        let keep = self
            .selected_note_ref
            .filter(|cur| entries.iter().any(|e| e.id == *cur));
        let target = keep.or_else(|| entries.first().map(|e| e.id));
        self.selected_note_ref = target;
        match target {
            Some(NoteEntryRef::Job(jid)) => {
                let id_changed = self.note_job_id != Some(jid);
                if id_changed {
                    if !self.flush_active_note() {
                        return;
                    }
                    self.note_job_id = Some(jid);
                }
                if id_changed || !self.is_note_dirty() {
                    let saved = self.stored_note_for_job(jid);
                    self.note_editor = TextEdit::new(saved.as_deref().unwrap_or(""));
                    self.note_save_state = NoteSaveState::Clean;
                    self.note_save_error = None;
                }
            }
            Some(NoteEntryRef::Proposal(pid)) => {
                let id_changed = self.proposal_note_id != Some(pid);
                if id_changed {
                    if !self.flush_active_proposal_note() {
                        return;
                    }
                    self.proposal_note_id = Some(pid);
                }
                if id_changed || !self.is_proposal_note_dirty() {
                    let saved = self.stored_note_for_proposal(pid);
                    self.proposal_note_editor = TextEdit::new(saved.as_deref().unwrap_or(""));
                    self.proposal_note_save_state = NoteSaveState::Clean;
                    self.proposal_note_save_error = None;
                }
            }
            None => {}
        }
    }

    pub fn select_note_entry(&mut self, entry: NoteEntryRef) {
        if self.selected_note_ref == Some(entry) {
            return;
        }
        if !self.flush_active_note() || !self.flush_active_proposal_note() {
            return;
        }
        self.selected_note_ref = Some(entry);
        match entry {
            NoteEntryRef::Job(jid) => {
                self.note_job_id = Some(jid);
                let saved = self.stored_note_for_job(jid);
                self.note_editor = TextEdit::new(saved.as_deref().unwrap_or(""));
                self.note_save_state = NoteSaveState::Clean;
                self.note_save_error = None;
            }
            NoteEntryRef::Proposal(pid) => {
                self.proposal_note_id = Some(pid);
                let saved = self.stored_note_for_proposal(pid);
                self.proposal_note_editor = TextEdit::new(saved.as_deref().unwrap_or(""));
                self.proposal_note_save_state = NoteSaveState::Clean;
                self.proposal_note_save_error = None;
            }
        }
    }

    pub fn delete_selected_note(&mut self) {
        let Some(entry) = self.selected_note_ref else {
            return;
        };
        match entry {
            NoteEntryRef::Job(jid) => {
                self.note_job_id = Some(jid);
                self.note_editor = TextEdit::new("");
                if self.flush_active_note() {
                    self.push_toast("Note deleted", None);
                }
            }
            NoteEntryRef::Proposal(pid) => {
                self.proposal_note_id = Some(pid);
                self.proposal_note_editor = TextEdit::new("");
                if self.flush_active_proposal_note() {
                    self.push_toast("Note deleted", None);
                }
            }
        }
        self.selected_note_ref = None;
        self.ensure_notes_selection_synced();
    }

    /// Opens an earlier archived job referenced by the client history or repost banner (#7).
    pub fn open_client_history_job(&mut self, job_id: i64) {
        if !self.flush_active_note() {
            return;
        }
        self.note_popover_open = false;
        let already_visible = self.sidebar_view == SidebarView::Inbox
            && self.visible_jobs().iter().any(|j| j.id == job_id);
        if !already_visible {
            self.platform_filters.clear();
            self.active_profile_filter = None;
            self.inbox_tab = InboxTab::Inbox;
            self.sidebar_view = SidebarView::Inbox;
            self.reload_view_after_filter_change();
        }
        if self.engine.is_some() && !self.jobs.iter().any(|j| j.id == job_id) {
            self.jumped_job_id = Some(job_id);
        }
        self.select_job(job_id);
    }

    pub fn open_note_source(&mut self, entry: NoteEntryRef) {
        if !self.flush_active_note() || !self.flush_active_proposal_note() {
            return;
        }
        match entry {
            NoteEntryRef::Job(jid) => {
                self.platform_filters.clear();
                self.active_profile_filter = None;
                self.inbox_tab = InboxTab::Inbox;
                self.sidebar_view = SidebarView::Inbox;
                self.reload_view_after_filter_change();
                if self.engine.is_some() && !self.jobs.iter().any(|j| j.id == jid) {
                    self.jumped_job_id = Some(jid);
                }
                self.select_job(jid);
            }
            NoteEntryRef::Proposal(pid) => {
                self.applications_tab = ApplicationsTab::Sent;
                self.sidebar_view = SidebarView::Applications;
                self.select_sent_proposal(pid);
            }
        }
    }

    pub fn open_notes_for_job(&mut self, job_id: i64) {
        if !self.flush_active_note() {
            return;
        }
        self.note_popover_open = false;
        self.notes_search_query = TextEdit::new("");
        self.sidebar_view = SidebarView::Notes;
        if self.engine.is_some() {
            self.refresh_counts_from_store();
        }
        let note_slice: &[DesktopJob] = if self.engine.is_some() {
            &self.notes_jobs
        } else {
            &self.jobs
        };
        if note_slice
            .iter()
            .any(|j| j.id == job_id && j.notes.is_some())
        {
            self.selected_note_ref = Some(NoteEntryRef::Job(job_id));
        }
        self.ensure_notes_selection_synced();
    }

    /// Persists the shared private-notes editor immediately to `jobs.notes` (normalized via
    /// `normalize_note`) and propagates the saved value to linked in-memory `sent_applications`.
    /// Returns `true` on success or when there is nothing to save.
    ///
    /// On storage failure, records `note_save_error`, sets `NoteSaveState::SaveFailed`,
    /// and never emits a toast (errors surface purely inline with **Retry**).
    pub fn flush_active_note(&mut self) -> bool {
        self.note_autosave_due = None;
        self.note_autosave_needs_arm = false;
        let Some(job_id) = self.note_job_id else {
            self.note_save_state = NoteSaveState::Clean;
            self.note_save_error = None;
            return true;
        };
        let normalized = normalize_note(&self.note_editor.text);
        let current = self.stored_note_for_job(job_id);
        if normalized == current && self.note_save_state != NoteSaveState::SaveFailed {
            if matches!(
                self.note_save_state,
                NoteSaveState::Unsaved | NoteSaveState::Saving
            ) {
                self.note_save_state = NoteSaveState::Clean;
            }
            self.note_save_error = None;
            return true;
        }

        self.note_save_state = NoteSaveState::Saving;
        let saved = if let Some(engine) = &self.engine {
            match engine.store.set_job_note(job_id, &self.note_editor.text) {
                Ok(val) => val,
                Err(err) => {
                    self.note_save_error = Some(err.to_string());
                    self.note_save_state = NoteSaveState::SaveFailed;
                    return false;
                }
            }
        } else {
            normalized
        };

        self.sync_local_job_note(job_id, saved.clone());
        for app in &mut self.sent_applications {
            if app.job_id == Some(job_id) {
                app.notes = saved.clone();
            }
        }
        if let Some(results) = &mut self.applications_search_results_sent {
            for app in results.iter_mut() {
                if app.job_id == Some(job_id) {
                    app.notes = saved.clone();
                }
            }
        }
        if let Some(pid) = self.proposal_note_id
            && self
                .sent_applications
                .iter()
                .any(|p| p.id == pid && p.job_id == Some(job_id))
            && matches!(
                self.proposal_note_save_state,
                NoteSaveState::Clean | NoteSaveState::Saved
            )
        {
            self.proposal_note_editor = TextEdit::new(saved.as_deref().unwrap_or(""));
        }
        self.note_save_error = None;
        self.note_save_state = NoteSaveState::Saved;
        self.refresh_selected_client_history();
        true
    }

    /// Selects a job card, flushes any active note edit, marks it Read if unread,
    /// and clears any high-signal tracked unread badge.
    /// If flushing the active note fails, cancels the job switch so the user stays on the job.
    pub fn select_job(&mut self, job_id: i64) {
        if self.selected_job_id != Some(job_id) {
            if !self.flush_active_note() {
                return;
            }
            self.note_popover_open = false;
            if self.jumped_job_id != Some(job_id) {
                self.jumped_job_id = None;
            }
        }
        self.selected_job_id = Some(job_id);
        self.hydrate_selected_job_detail(false);
        self.sync_note_editor_for_selection();
        let found = self
            .jobs
            .iter()
            .chain(self.search_results.iter().flatten())
            .chain(self.selected_job_detail.iter())
            .find(|j| j.id == job_id)
            .map(|j| {
                (
                    !j.is_read,
                    j.job.platform,
                    j.job.external_id.clone(),
                    j.job.composite_key(),
                )
            });
        if let Some((was_unread, plat, ext_id, comp_key)) = found {
            if self.sidebar_view == SidebarView::Inbox && self.inbox_tab == InboxTab::Unread {
                if was_unread || self.unread_pinned_job_id == Some(job_id) {
                    self.unread_pinned_job_id = Some(job_id);
                }
            } else {
                self.unread_pinned_job_id = None;
            }
            if was_unread && self.inbox_auto_mark_read {
                self.set_job_read(job_id, true, false);
                self.push_toast("Marked as read", None);
            }
            if let Some(t) = self.tracked_jobs.get_mut(&comp_key)
                && t.has_unread_high_signal
            {
                t.has_unread_high_signal = false;
                if let Some(eng) = &self.engine {
                    let _ = eng.store.clear_tracked_unread(plat, &ext_id);
                }
            }
        }
    }

    pub fn move_selection(&mut self, delta: isize) {
        let mut ids: Vec<i64> = self.visible_jobs().iter().map(|j| j.id).collect();
        if ids.is_empty() {
            return;
        }
        let cur_idx = self
            .selected_job_id
            .and_then(|id| ids.iter().position(|x| *x == id))
            .unwrap_or(0);
        if delta > 0
            && cur_idx + 1 >= ids.len()
            && self.jobs_has_more
            && self.search_results.is_none()
            && self.load_next_jobs_page()
        {
            ids = self.visible_jobs().iter().map(|j| j.id).collect();
        }
        let next_idx = (cur_idx as isize + delta).clamp(0, ids.len() as isize - 1) as usize;
        if let Some(&next_id) = ids.get(next_idx) {
            self.select_job(next_id);
        }
    }

    pub fn open_url_with_toast(&mut self, url: &str) {
        if let Err(err) = self.url_launcher.open_url(url) {
            self.push_toast(err, None);
        } else {
            self.push_toast("Opened in browser", None);
        }
    }

    pub fn open_selected_job(&mut self) {
        let Some(url) = self.selected_job().map(|j| j.job.url.clone()) else {
            return;
        };
        self.open_url_with_toast(&url);
    }

    pub fn set_job_read(&mut self, job_id: i64, read: bool, announce: bool) {
        self.sync_local_job_read(job_id, read);
        if let Some(engine) = &self.engine {
            let _ = engine.store.set_job_read(job_id, read);
        }
        if announce && read && self.unread_pinned_job_id == Some(job_id) {
            self.unread_pinned_job_id = None;
        }
        self.refresh_unread_count();
        if announce {
            self.push_toast(if read { "Marked read" } else { "Marked unread" }, None);
        }
    }

    pub fn toggle_job_read(&mut self, job_id: i64) {
        let Some(cur) = self
            .jobs
            .iter()
            .chain(self.search_results.iter().flatten())
            .chain(self.selected_job_detail.iter())
            .find(|j| j.id == job_id)
            .map(|j| j.is_read)
        else {
            return;
        };
        self.set_job_read(job_id, !cur, true);
    }

    pub fn toggle_job_bookmarked(&mut self, job_id: i64) {
        let cur = self
            .jobs
            .iter()
            .chain(self.search_results.iter().flatten())
            .chain(self.selected_job_detail.iter())
            .find(|j| j.id == job_id)
            .map(|j| j.is_bookmarked);
        let Some(cur) = cur else {
            return;
        };
        let next = !cur;
        if let Some(job) = self.jobs.iter_mut().find(|j| j.id == job_id) {
            job.is_bookmarked = next;
        }
        if let Some(results) = &mut self.search_results
            && let Some(rjob) = results.iter_mut().find(|j| j.id == job_id)
        {
            rjob.is_bookmarked = next;
        }
        if let Some(detail) = self.selected_job_detail.as_mut()
            && detail.id == job_id
        {
            detail.is_bookmarked = next;
        }
        if let Some(engine) = &self.engine {
            let _ = engine.store.set_job_bookmarked(job_id, next);
            self.refresh_counts_from_store();
        }
        if self.search_results.is_some() && self.sidebar_view == SidebarView::Bookmarked {
            self.refresh_search();
        } else {
            self.ensure_valid_selection();
        }
        self.push_toast(
            if next {
                "Bookmarked"
            } else {
                "Removed bookmark"
            },
            None,
        );
    }

    pub fn hide_job(&mut self, job_id: i64) {
        if self.note_job_id == Some(job_id) {
            self.flush_active_note();
        }
        if let Some(job) = self.jobs.iter_mut().find(|j| j.id == job_id) {
            job.is_hidden = true;
        }
        if let Some(results) = &mut self.search_results {
            results.retain(|j| j.id != job_id);
        }
        if let Some(detail) = self.selected_job_detail.as_mut()
            && detail.id == job_id
        {
            detail.is_hidden = true;
        }
        if let Some(engine) = &self.engine {
            let _ = engine.store.set_job_hidden(job_id, true);
        }
        self.refresh_unread_count();
        self.ensure_valid_selection();
        self.push_toast("Removed from Inbox", Some(job_id));
    }

    pub fn undo_hide_job(&mut self, job_id: i64) {
        if let Some(job) = self.jobs.iter_mut().find(|j| j.id == job_id) {
            job.is_hidden = false;
        }
        if let Some(detail) = self.selected_job_detail.as_mut()
            && detail.id == job_id
        {
            detail.is_hidden = false;
        }
        if let Some(engine) = &self.engine {
            let _ = engine.store.set_job_hidden(job_id, false);
            if self.search_results.is_some() {
                self.refresh_search();
            } else {
                self.reload_current_jobs_page();
            }
        } else if self.search_results.is_some() {
            self.refresh_search();
        }
        self.refresh_unread_count();
        self.selected_job_id = Some(job_id);
        self.hydrate_selected_job_detail(true);
        self.dismiss_all_toasts();
    }

    pub fn push_toast(&mut self, message: impl Into<String>, undo_job_id: Option<i64>) {
        self.pending_toasts.push(ToastItem {
            message: message.into(),
            undo_job_id,
            undo_proposal_id: None,
            persistent: false,
            copy_and_open: None,
            open_templates_tab: false,
            coverage_warning_platform: None,
            open_composer_for_job: None,
        });
    }

    pub fn push_toast_item(&mut self, item: ToastItem) {
        self.pending_toasts.push(item);
    }

    pub fn pending_toasts_snapshot(&self) -> &[ToastItem] {
        &self.pending_toasts
    }

    pub fn dismiss_toast(&mut self, id: u64) {
        let _ = self.toasts.step(ToastEvent::Dismissed {
            id: Some(id),
            now: self.last_clock,
        });
    }

    pub fn dismiss_all_toasts(&mut self) {
        let _ = self.toasts.step(ToastEvent::Dismissed {
            id: None,
            now: self.last_clock,
        });
        self.pending_toasts.clear();
    }

    /// Flushes debounced window geometry/placement changes once their debounce window elapses.
    pub fn poll_window_state(&mut self, now: f64, tx: &mut Tx) {
        if now.is_finite() {
            self.last_clock = now;
        }
        self.schedule_window_state_flush(tx);
    }

    /// Evaluates the window state debounce deadline and arms or cancels `WINDOW_STATE_WAKE_KEY`.
    pub fn schedule_window_state_flush(&mut self, tx: &mut Tx) {
        if let Some(remaining) = self.window_state.flush_if_due(std::time::Instant::now()) {
            tx.wake_at_key(
                WINDOW_STATE_WAKE_KEY,
                self.last_clock + remaining.as_secs_f64(),
            );
        } else {
            tx.cancel_wake(WINDOW_STATE_WAKE_KEY);
        }
    }

    /// Drives pending toasts and auto-dismiss deadlines on Rune's clock.
    pub fn poll_toasts(&mut self, now: f64, tx: &mut Tx) -> bool {
        if now.is_finite() {
            self.last_clock = now;
        }
        let mut dirty = false;
        let mut wake_at: Option<f64> = None;

        // Surface newly detected coverage warnings as persistent toasts with Dismiss.
        for cw in self.unacknowledged_coverage_warnings(None) {
            if self
                .toasted_coverage_warnings
                .insert((cw.platform, cw.detected_at.timestamp_millis()))
            {
                self.pending_toasts.push(ToastItem {
                    message: cw.message,
                    undo_job_id: None,
                    undo_proposal_id: None,
                    persistent: true,
                    copy_and_open: None,
                    open_templates_tab: false,
                    coverage_warning_platform: Some(cw.platform),
                    open_composer_for_job: None,
                });
            }
        }

        if !self.pending_toasts.is_empty() {
            let batch = std::mem::take(&mut self.pending_toasts);
            let mut to_show: Vec<ToastItem> = Vec::new();
            let mut last_transient: Option<ToastItem> = None;
            for item in batch {
                if item.persistent {
                    to_show.push(item);
                } else {
                    last_transient = Some(item);
                }
            }
            if let Some(t) = last_transient {
                to_show.push(t);
            }

            // Preserve active persistent recovery toasts when transient toasts arrive.
            let non_persistent_ids: Vec<u64> = self
                .toasts
                .entries()
                .iter()
                .filter(|e| !e.options.persistent)
                .map(|e| e.id)
                .collect();
            for id in non_persistent_ids {
                let _ = self.toasts.step(ToastEvent::Dismissed {
                    id: Some(id),
                    now: self.last_clock,
                });
            }

            for item in to_show {
                let key = format!(
                    "{}:{}:{}:{:?}",
                    item.message,
                    item.undo_job_id.unwrap_or(0),
                    item.persistent as u8,
                    item.open_composer_for_job
                );
                let secs = (!item.persistent).then_some(self.tuning.toast_duration_secs);
                let effects = self.toasts.step(ToastEvent::Shown {
                    key,
                    options: item,
                    secs,
                    now: self.last_clock,
                });
                for eff in effects {
                    if let ToastEffect::WakeAt(due) = eff {
                        wake_at = Some(wake_at.map_or(due, |cur| cur.min(due)));
                    }
                }
                dirty = true;
            }
        }

        let tick_effects = self.toasts.step(ToastEvent::Tick {
            now: self.last_clock,
        });
        for eff in tick_effects {
            match eff {
                ToastEffect::Closed(_) => dirty = true,
                ToastEffect::WakeAt(due) => {
                    wake_at = Some(wake_at.map_or(due, |cur| cur.min(due)));
                }
                ToastEffect::Pulse(_) => {}
            }
        }

        if let Some(due) = wake_at.or_else(|| self.toasts.next_due()) {
            tx.wake_at_key(TOAST_WAKE_KEY, due);
        } else {
            tx.cancel_wake(TOAST_WAKE_KEY);
        }

        dirty
    }

    /// Resolves effective Apply settings for `job` using the shared `radar-core` resolver (`#63`, `#166`).
    pub fn resolve_apply_settings_for_job(&self, job: &DesktopJob) -> ResolvedApplySettings {
        let latest_score = self.apply_decisions.get(&job.id).and_then(|d| d.score);
        let ctx = ApplyRuleMatchContext::from_job(&job.job, latest_score, &job.matched_profile_ids);
        let defaults = ApplyResolutionDefaults {
            default_apply_action: self.default_apply_action,
            app_apply_action: self.app_apply_action,
            notification_apply_action: self.notification_apply_action,
            app_apply_auto_submit: self.app_apply_auto_submit,
            notification_apply_auto_submit: self.notification_apply_auto_submit,
            app_apply_override_rules: self.app_apply_override_rules,
            notification_apply_override_rules: self.notification_apply_override_rules,
            auto_submit_mode: self.apply_policy.auto_submit_mode,
            default_templates: &self.default_templates,
            personas: &self.personas,
            system_prompts: &self.system_prompts,
            prompt_templates: &self.prompt_templates,
            last_used_prompt_template_id: self.last_used_template_id,
            default_include_style_examples: self.ai_settings.default_include_style_examples,
            prefill_pricing: self.prefill_settings,
        };
        resolve_apply_settings(&self.apply_rules, &ctx, &defaults)
    }

    /// Returns the newest reusable saved draft (`Draft` or `Final` with non-empty text) for `job` (`#63`).
    pub fn reusable_draft_for_job(&self, job: &DesktopJob) -> Option<&ProposalDraft> {
        select_reusable_draft_for_job(
            &self.all_drafts,
            job.id,
            job.job.platform,
            &job.job.external_id,
        )
    }

    /// Opens Radar directly to **Composer** for `job_key` without running any background AI call (`#63`).
    pub fn open_from_notification_to_composer(&mut self, job_key: &str) {
        self.open_from_notification(Some(job_key), None);
        if let Some(job_id) = self.selected_job_id {
            self.open_composer_for_job(job_id);
        }
    }

    pub fn open_from_notification(&mut self, job_key: Option<&str>, view: Option<&str>) {
        if matches!(view, Some("settings") | Some("sources") | Some("platforms")) {
            self.settings_open = true;
            self.settings_tab = SettingsTab::Platforms;
            self.settings_platform_scope = None;
            return;
        }
        self.sidebar_view = SidebarView::Inbox;
        self.inbox_tab = InboxTab::Inbox;
        self.platform_filters.clear();
        self.active_profile_filter = None;
        self.settings_open = false;
        self.close_filter_form();
        self.reload_from_store_immediate();
        if let Some(key) = job_key {
            if let Some(job) = self.jobs.iter().find(|j| j.job.composite_key() == key) {
                self.jumped_job_id = None;
                self.selected_job_id = Some(job.id);
                self.hydrate_selected_job_detail(true);
                self.sync_note_editor_for_selection();
            } else if let Some(engine) = &self.engine
                && let Some((plat_raw, ext_id)) = key.split_once(':')
                && let Ok(plat) = plat_raw.parse::<Platform>()
                && let Ok(Some(full)) = engine.store.get_job_by_composite_key(plat, ext_id)
                && !full.is_hidden
            {
                self.jumped_job_id = Some(full.id);
                self.selected_job_id = Some(full.id);
                self.selected_job_detail = Some(full);
                self.sync_note_editor_for_selection();
            }
        }
        if view == Some("composer")
            && let Some(job_id) = self.selected_job_id
        {
            self.open_composer_for_job(job_id);
        }
    }

    // --- Filter Profile modal & sidebar ⋯ menu actions ---

    fn ensure_dry_run_archive_loaded(&mut self) {
        if let Some(engine) = &self.engine
            && let Ok(archive) = engine.store.all_jobs_for_dry_run()
        {
            self.all_jobs_archive = archive;
        }
    }

    pub fn close_filter_form(&mut self) {
        if self.is_filter_draft_dirty() {
            self.open_unsaved_dialog(UnsavedEditorKind::FilterProfile, PendingAction::CloseModal);
            return;
        }
        self.close_filter_form_force();
    }

    pub(crate) fn close_filter_form_force(&mut self) {
        self.filter_form_open = false;
        self.filter_form_step = 0;
        self.filter_form_error = None;
        if self.engine.is_some() && !self.all_jobs_archive.is_empty() {
            self.all_jobs_archive.clear();
            self.all_jobs_archive.shrink_to_fit();
        }
    }

    pub fn open_new_filter(&mut self) {
        if self.is_filter_draft_dirty() {
            self.open_unsaved_dialog(
                UnsavedEditorKind::FilterProfile,
                PendingAction::SwitchItem { id: "new".into() },
            );
            return;
        }
        self.open_new_filter_force();
    }

    pub fn set_filter_form_step(&mut self, step: usize) {
        self.filter_form_step = step.min(2);
    }

    pub(crate) fn open_new_filter_force(&mut self) {
        self.filter_menu_id = None;
        self.cmd_palette_open = false;
        self.settings_open = false;
        self.filter_form_error = None;
        self.filter_form_step = 0;
        self.ensure_dry_run_archive_loaded();
        self.draft = ProfileDraft::from_profile(&FilterProfile::default());
        self.filter_dirty = DirtyEditor::new(self.draft.normalized_snapshot());
        self.recompute_dry_run();
        self.filter_form_open = true;
    }

    pub fn open_edit_filter(&mut self, id: i64) {
        if self.is_filter_draft_dirty() && self.draft.id != id {
            self.open_unsaved_dialog(
                UnsavedEditorKind::FilterProfile,
                PendingAction::SwitchItem { id: id.to_string() },
            );
            return;
        }
        self.open_edit_filter_force(id);
    }

    pub(crate) fn open_edit_filter_force(&mut self, id: i64) {
        self.filter_menu_id = None;
        self.cmd_palette_open = false;
        self.filter_form_error = None;
        self.filter_form_step = 0;
        let Some(profile) = self.profiles.iter().find(|p| p.id == id).cloned() else {
            return;
        };
        self.ensure_dry_run_archive_loaded();
        self.draft = ProfileDraft::from_profile(&profile);
        self.filter_dirty = DirtyEditor::new(self.draft.normalized_snapshot());
        self.recompute_dry_run();
        self.filter_form_open = true;
    }

    pub fn toggle_filter_enabled(&mut self, id: i64) {
        self.filter_menu_id = None;
        let Some(profile) = self.profiles.iter_mut().find(|p| p.id == id) else {
            return;
        };
        profile.enabled = !profile.enabled;
        let name = profile.name.clone();
        let enabled = profile.enabled;
        if !enabled && self.active_profile_filter == Some(id) {
            self.active_profile_filter = None;
        }
        let updated = profile.clone();
        if let Some(engine) = self.engine.clone() {
            let _ = engine.store.update_filter_profile(&updated);
            self.reload_from_store_immediate();
            engine.refresh_unread_badge();
        } else {
            self.merge_deferred_jobs_into_list();
            self.reevaluate_local_jobs();
            self.refresh_unread_count();
            self.ensure_valid_selection();
            self.recompute_dry_run();
        }
        self.sanitize_analytics_profile_selection();
        if self.sidebar_view == SidebarView::Analytics {
            self.refresh_analytics();
        }
        self.push_toast(
            format!("{name} {}", if enabled { "enabled" } else { "disabled" }),
            None,
        );
    }

    pub fn request_delete_filter(&mut self, id: i64) {
        self.filter_menu_id = None;
        if let Some(profile) = self.profiles.iter().find(|p| p.id == id) {
            self.confirm_delete_filter = Some((profile.id, profile.name.clone()));
        }
    }

    pub fn confirm_delete_filter_now(&mut self) {
        let Some((id, name)) = self.confirm_delete_filter.take() else {
            return;
        };
        if self.active_profile_filter == Some(id) {
            self.active_profile_filter = None;
        }
        if let Some(engine) = self.engine.clone() {
            let _ = engine.store.delete_filter_profile(id);
            self.reload_from_store_immediate();
            engine.refresh_unread_badge();
        } else {
            self.profiles.retain(|p| p.id != id);
            self.merge_deferred_jobs_into_list();
            self.reevaluate_local_jobs();
            self.refresh_unread_count();
            self.ensure_valid_selection();
            self.recompute_dry_run();
        }
        self.sanitize_analytics_profile_selection();
        if self.sidebar_view == SidebarView::Analytics {
            self.refresh_analytics();
        }
        self.push_toast(format!("Deleted \"{name}\""), None);
    }

    pub fn save_draft_profile(&mut self) {
        if let Err(err) = self.try_save_draft_profile() {
            self.filter_form_error = Some(err.clone());
            self.push_toast(format!("Save failed: {err}"), None);
        }
    }

    pub fn try_save_draft_profile(&mut self) -> Result<(), String> {
        let min_raw = self.draft.min_budget.text.trim();
        let max_raw = self.draft.max_budget.text.trim();
        let offers_raw = self.draft.max_offers.text.trim();
        if !min_raw.is_empty() && min_raw.parse::<f64>().is_err() {
            return Err("Min budget must be a valid number.".into());
        }
        if !max_raw.is_empty() && max_raw.parse::<f64>().is_err() {
            return Err("Max budget must be a valid number.".into());
        }
        if !offers_raw.is_empty() && offers_raw.parse::<u32>().is_err() {
            return Err("Max offers must be a whole number.".into());
        }
        let profile = self.draft.to_profile();
        if let Some(engine) = self.engine.clone() {
            if profile.id == 0 {
                match engine.store.create_filter_profile(&profile) {
                    Ok(saved) => {
                        self.filter_dirty.commit(self.draft.normalized_snapshot());
                        self.close_filter_form_force();
                        self.push_toast(format!("Created \"{}\"", saved.name), None);
                        self.reload_from_store_immediate();
                        engine.refresh_unread_badge();
                        Ok(())
                    }
                    Err(err) => Err(err.to_string()),
                }
            } else {
                match engine.store.update_filter_profile(&profile) {
                    Ok(()) => {
                        self.filter_dirty.commit(self.draft.normalized_snapshot());
                        self.close_filter_form_force();
                        self.push_toast(format!("Saved \"{}\"", profile.name), None);
                        self.reload_from_store_immediate();
                        engine.refresh_unread_badge();
                        Ok(())
                    }
                    Err(err) => Err(err.to_string()),
                }
            }
        } else {
            if profile.id == 0 {
                let next_id = self.profiles.iter().map(|p| p.id).max().unwrap_or(0) + 1;
                let mut saved = profile;
                saved.id = next_id;
                let name = saved.name.clone();
                self.profiles.push(saved);
                self.push_toast(format!("Created \"{name}\""), None);
            } else if let Some(slot) = self.profiles.iter_mut().find(|p| p.id == profile.id) {
                let name = profile.name.clone();
                *slot = profile;
                self.push_toast(format!("Saved \"{name}\""), None);
            }
            self.filter_dirty.commit(self.draft.normalized_snapshot());
            self.close_filter_form_force();
            self.merge_deferred_jobs_into_list();
            self.reevaluate_local_jobs();
            self.refresh_unread_count();
            self.ensure_valid_selection();
            self.recompute_dry_run();
            Ok(())
        }
    }

    // --- Settings modal actions ---

    pub fn open_settings(&mut self, tab: SettingsTab) {
        self.auto_save_settings_on_leave();
        if self.is_filter_draft_dirty() {
            self.open_unsaved_dialog(
                UnsavedEditorKind::FilterProfile,
                PendingAction::SwitchSettingsTab(tab),
            );
            return;
        }
        self.filter_menu_id = None;
        self.cmd_palette_open = false;
        self.close_filter_form_force();
        self.show_settings_tab(tab);
    }

    pub fn open_platform_settings(&mut self, scope: Option<Platform>) {
        self.settings_platform_scope = scope;
        self.advanced_platform_expanded = false;
        self.open_settings(SettingsTab::Platforms);
    }

    pub fn toggle_autostart(&mut self) {
        if self.autostart_busy {
            return;
        }
        let target_enabled = !self.autostart_status.is_enabled();
        if self.engine.is_none() {
            match self.autostart.set_enabled(target_enabled) {
                Ok(status) => {
                    self.autostart_status = status;
                    self.push_autostart_status_toast(status);
                }
                Err(err) => {
                    self.push_toast(format!("Failed to update launch at login: {err}"), None);
                }
            }
            return;
        }
        let autostart = Arc::clone(&self.autostart);
        let slot = Arc::clone(&self.storage_async_results);
        let engine = self.engine.clone();
        self.autostart_busy = true;
        self.spawn_blocking_work("radar-autostart", move || {
            let res = autostart.set_enabled(target_enabled);
            slot.lock()
                .expect("storage async mutex")
                .push(StorageAsyncEvent::AutostartUpdated(res));
            if let Some(eng) = engine {
                eng.notify_ui_domains(UiDirty::HEALTH);
            }
        });
    }

    fn push_autostart_status_toast(&mut self, status: AutostartStatus) {
        let msg = match status {
            AutostartStatus::Enabled(backend) => {
                format!("Launch at login enabled ({})", backend.display_label())
            }
            AutostartStatus::RequiresApproval(backend) => format!(
                "Launch at login pending approval in {}",
                backend.display_label()
            ),
            AutostartStatus::Disabled => "Launch at login disabled".to_string(),
        };
        self.push_toast(msg, None);
    }

    pub fn auto_save_quiet_hours(&mut self) {
        let start = self.quiet_start_input.text.trim().to_string();
        let end = self.quiet_end_input.text.trim().to_string();
        if validate_hhmm_pair(&start, &end).is_err() {
            return;
        }
        if start == self.quiet_hours.start_eet && end == self.quiet_hours.end_eet {
            return;
        }
        self.quiet_hours.start_eet = start;
        self.quiet_hours.end_eet = end;
        if let Some(engine) = &self.engine {
            let _ = engine.store.update_quiet_hours(&self.quiet_hours);
        }
        if let Some(h) = &self.auto_apply_handle {
            h.notify_policy_changed();
        }
    }

    pub fn save_quiet_hours(&mut self) {
        let start = self.quiet_start_input.text.trim().to_string();
        let end = self.quiet_end_input.text.trim().to_string();
        if let Err(err) = validate_hhmm_pair(&start, &end) {
            self.push_toast(err.to_string(), None);
            return;
        }
        self.quiet_hours.start_eet = start;
        self.quiet_hours.end_eet = end;
        if let Some(engine) = &self.engine {
            let _ = engine.store.update_quiet_hours(&self.quiet_hours);
        }
        if let Some(h) = &self.auto_apply_handle {
            h.notify_policy_changed();
        }
        self.push_toast(
            format!(
                "Quiet Hours saved ({}–{} Cairo time)",
                self.quiet_hours.start_eet, self.quiet_hours.end_eet
            ),
            None,
        );
    }

    // --- Settings -> Maintenance Data management actions (#28, #95) ---

    pub fn set_cleanup_cutoff_days(&mut self, days: u32) {
        let Ok(validated) = validate_cleanup_cutoff_days(days) else {
            self.cleanup_cutoff_error =
                Some("Cleanup window must be between 1 and 3650 days.".to_string());
            return;
        };
        self.cleanup_cutoff_days = validated;
        self.cleanup_cutoff_input = TextEdit::new(validated.to_string());
        self.cleanup_cutoff_error = None;
        if let Some(eng) = &self.engine {
            let _ = eng.store.set_cleanup_cutoff_days(validated);
        }
    }

    pub fn auto_save_cleanup_cutoff_input(&mut self) {
        let Ok(days) = self.cleanup_cutoff_input.text.trim().parse::<u32>() else {
            return;
        };
        let Ok(validated) = validate_cleanup_cutoff_days(days) else {
            return;
        };
        if validated == self.cleanup_cutoff_days {
            self.cleanup_cutoff_error = None;
            return;
        }
        self.cleanup_cutoff_days = validated;
        self.cleanup_cutoff_error = None;
        if let Some(eng) = &self.engine {
            let _ = eng.store.set_cleanup_cutoff_days(validated);
        }
    }

    pub fn save_cleanup_cutoff_input(&mut self) {
        let parsed = self.cleanup_cutoff_input.text.trim().parse::<u32>();
        match parsed {
            Ok(days) => match validate_cleanup_cutoff_days(days) {
                Ok(validated) => {
                    self.set_cleanup_cutoff_days(validated);
                    self.push_toast(format!("Cleanup window set to {validated} days"), None);
                }
                Err(err) => {
                    self.cleanup_cutoff_error = Some(err.clone());
                    self.push_toast(err, None);
                }
            },
            Err(_) => {
                let err =
                    "Cleanup window must be a whole number between 1 and 3650 days.".to_string();
                self.cleanup_cutoff_error = Some(err.clone());
                self.push_toast(err, None);
            }
        }
    }

    pub fn set_history_auto_prune_schedule(&mut self, schedule: HistoryAutoPruneSchedule) {
        if self.history_auto_prune_schedule == schedule {
            return;
        }
        self.history_auto_prune_schedule = schedule;
        if let Some(eng) = &self.engine {
            let _ = eng.store.set_history_auto_prune_schedule(schedule);
            eng.notify_local_config();
        }
        self.push_toast(
            format!("Auto-prune schedule: {}", schedule.display_name()),
            None,
        );
    }

    // --- Scheduled automatic backups, in-app restore, and startup recovery (#84) ---

    pub(crate) fn sync_backup_settings_from_store(
        &mut self,
        sync: &SyncState,
        db_path: &std::path::Path,
    ) {
        self.auto_backup_enabled = sync.auto_backup_enabled;
        self.backup_cadence = sync.backup_cadence;
        self.backup_retention_count = sync.backup_retention_count;
        if !self.backup_retention_input.focused && self.backup_retention_error.is_none() {
            self.backup_retention_input = TextEdit::new(sync.backup_retention_count.to_string());
        }
        self.backup_dir = sync.backup_dir.clone();
        self.effective_backup_dir_display =
            sync.effective_backup_dir(db_path).display().to_string();
        self.last_auto_backup_at = sync.last_auto_backup_at;
    }

    pub fn set_auto_backup_enabled(&mut self, enabled: bool) {
        if self.auto_backup_enabled == enabled {
            return;
        }
        self.auto_backup_enabled = enabled;
        if let Some(eng) = &self.engine {
            if let Err(err) = eng.store.set_auto_backup_enabled(enabled) {
                self.push_toast(format!("Failed to update backup setting: {err}"), None);
                return;
            }
            eng.notify_local_config();
        }
        self.push_toast(
            if enabled {
                "Automatic backups enabled"
            } else {
                "Automatic backups disabled"
            },
            None,
        );
    }

    pub fn set_backup_cadence(&mut self, cadence: BackupCadence) {
        if self.backup_cadence == cadence {
            return;
        }
        self.backup_cadence = cadence;
        if let Some(eng) = &self.engine {
            if let Err(err) = eng.store.set_backup_cadence(cadence) {
                self.push_toast(format!("Failed to update backup schedule: {err}"), None);
                return;
            }
            eng.notify_local_config();
        }
        self.push_toast(
            format!("Backup schedule set to {}", cadence.display_name()),
            None,
        );
    }

    pub fn auto_save_backup_retention_input(&mut self) {
        let Ok(n) = self.backup_retention_input.text.trim().parse::<u32>() else {
            return;
        };
        let Ok(count) = validate_backup_retention_count(n) else {
            return;
        };
        if count == self.backup_retention_count {
            self.backup_retention_error = None;
            return;
        }
        self.backup_retention_count = count;
        self.backup_retention_error = None;
        if let Some(eng) = &self.engine {
            if eng.store.set_backup_retention_count(count).is_err() {
                return;
            }
            eng.notify_local_config();
        }
    }

    pub fn save_backup_retention_input(&mut self) {
        let parsed = self.backup_retention_input.text.trim().parse::<u32>();
        let count = match parsed
            .map_err(|_| ())
            .and_then(|n| validate_backup_retention_count(n).map_err(|_| ()))
        {
            Ok(n) => n,
            Err(()) => {
                let err = "Backup retention count must be between 1 and 100 snapshots.".to_string();
                self.backup_retention_error = Some(err.clone());
                self.push_toast(err, None);
                return;
            }
        };
        self.backup_retention_count = count;
        self.backup_retention_input = TextEdit::new(count.to_string());
        self.backup_retention_error = None;
        if let Some(eng) = &self.engine {
            if let Err(err) = eng.store.set_backup_retention_count(count) {
                self.push_toast(format!("Failed to save backup retention: {err}"), None);
                return;
            }
            eng.notify_local_config();
        }
        self.push_toast(format!("Backup retention set to {count} snapshots"), None);
    }

    pub fn request_choose_backup_dir(&mut self) {
        let Some(engine) = self.engine.clone() else {
            self.push_toast("Backup directory requires a local database.", None);
            return;
        };
        let dialog = Arc::clone(&self.file_dialog);
        let slot = Arc::clone(&self.storage_async_results);
        self.spawn_blocking_work("radar-backup-dir", move || {
            let picked = dialog.pick_folder("Choose automatic backup folder");
            slot.lock()
                .expect("storage async mutex")
                .push(StorageAsyncEvent::BackupDirPicked(picked));
            engine.notify_ui_domains(UiDirty::CONFIG);
        });
    }

    pub fn reset_backup_dir(&mut self) {
        self.backup_dir.clear();
        if let Some(eng) = &self.engine {
            if let Err(err) = eng.store.set_backup_dir("") {
                self.push_toast(format!("Failed to reset backup folder: {err}"), None);
                return;
            }
            self.effective_backup_dir_display = default_backup_dir_for_db(eng.store.db_path())
                .display()
                .to_string();
            eng.notify_local_config();
        } else {
            self.effective_backup_dir_display = "backups/ (next to desktop.db)".to_string();
        }
        self.push_toast("Backup folder reset to default", None);
    }

    pub fn request_run_auto_backup_now(&mut self) {
        if self.auto_backup_in_flight {
            return;
        }
        let Some(engine) = self.engine.clone() else {
            self.push_toast("Automatic backup requires a local database.", None);
            return;
        };
        let slot = Arc::clone(&self.storage_async_results);
        self.auto_backup_in_flight = true;
        self.spawn_blocking_work("radar-auto-backup-now", move || {
            let res = engine
                .store
                .create_auto_backup_at(Utc::now())
                .map_err(|e| e.to_string());
            slot.lock()
                .expect("storage async mutex")
                .push(StorageAsyncEvent::AutoBackupFinished(res));
            engine.notify_ui_domains(UiDirty::CONFIG);
        });
    }

    pub fn request_restore_backup(&mut self) {
        if self.restore_in_flight {
            return;
        }
        let Some(engine) = self.engine.clone() else {
            self.push_toast("Backup restore requires a local database.", None);
            return;
        };
        let dialog = Arc::clone(&self.file_dialog);
        let slot = Arc::clone(&self.storage_async_results);
        self.spawn_blocking_work("radar-restore-pick", move || {
            let picked =
                dialog.pick_open_file("Select Radar desktop backup", "SQLite database", "db");
            let ev = match picked {
                Ok(None) => StorageAsyncEvent::RestoreFileValidated(Ok(None)),
                Err(err) => StorageAsyncEvent::RestoreFileValidated(Err(err)),
                Ok(Some(path)) => match validate_desktop_backup(&path) {
                    Ok(info) => StorageAsyncEvent::RestoreFileValidated(Ok(Some(info))),
                    Err(err) => StorageAsyncEvent::RestoreFileValidated(Err(err.to_string())),
                },
            };
            slot.lock().expect("storage async mutex").push(ev);
            engine.notify_ui_domains(UiDirty::HEALTH);
        });
    }

    pub fn cancel_restore_backup(&mut self) {
        self.pending_restore_backup = None;
    }

    pub fn confirm_restore_backup_now(&mut self) {
        let Some(info) = self.pending_restore_backup.take() else {
            return;
        };
        if self.restore_in_flight {
            return;
        }
        let Some(engine) = self.engine.clone() else {
            self.push_toast("Backup restore requires a local database.", None);
            return;
        };
        let slot = Arc::clone(&self.storage_async_results);
        self.restore_in_flight = true;
        self.spawn_blocking_work("radar-restore-apply", move || {
            let res = engine
                .store
                .restore_from_backup(&info.path)
                .map_err(|e| e.to_string())
                .and_then(|restored| {
                    engine.reset_after_restore()?;
                    Ok(restored)
                });
            slot.lock()
                .expect("storage async mutex")
                .push(StorageAsyncEvent::RestoreFinished(res));
            engine.notify_ui_domains(UiDirty::ALL);
        });
    }

    fn finish_recovery_with_backup(&mut self, backup_path: std::path::PathBuf) {
        let Some(rec) = self.startup_recovery.as_mut() else {
            return;
        };
        if rec.busy {
            return;
        }
        rec.busy = true;
        rec.error_message = None;
        let db_path = rec.db_path.clone();
        let slot = Arc::clone(&self.storage_async_results);
        let complete_cb = self.recovery_complete_cb.clone();
        let wake_cb = self.recovery_ui_wake.clone();
        self.spawn_blocking_work("radar-recovery-restore", move || {
            let outcome = restore_backup_into_path(&backup_path, &db_path)
                .and_then(|_| DesktopStore::open(&db_path));
            match outcome {
                Ok(store) => {
                    let name = backup_path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| backup_path.display().to_string());
                    let msg =
                        format!("Database restored from {name}. Damaged files were preserved.");
                    if let Some(cb) = complete_cb {
                        cb(store, msg);
                    }
                }
                Err(err) => {
                    slot.lock()
                        .expect("storage async mutex")
                        .push(StorageAsyncEvent::RecoveryFailed(err.to_string()));
                    if let Some(wake) = wake_cb {
                        wake();
                    }
                }
            }
        });
    }

    pub fn trigger_recovery_restore_latest(&mut self) {
        let Some(path) = self
            .startup_recovery
            .as_ref()
            .and_then(|r| r.newest_auto_backup.as_ref())
            .map(|b| b.path.clone())
        else {
            return;
        };
        self.finish_recovery_with_backup(path);
    }

    pub fn trigger_recovery_pick_file(&mut self) {
        let Some(rec) = self.startup_recovery.as_mut() else {
            return;
        };
        if rec.busy {
            return;
        }
        rec.busy = true;
        rec.error_message = None;
        let db_path = rec.db_path.clone();
        let dialog = Arc::clone(&self.file_dialog);
        let slot = Arc::clone(&self.storage_async_results);
        let complete_cb = self.recovery_complete_cb.clone();
        let wake_cb = self.recovery_ui_wake.clone();
        self.spawn_blocking_work("radar-recovery-pick", move || {
            let picked =
                dialog.pick_open_file("Select Radar desktop backup", "SQLite database", "db");
            match picked {
                Ok(None) => {
                    // Clear busy flag by posting empty error cleared below? Use RecoveryFailed("")?
                    // Better: dedicated reset via empty message sentinel handled cleanly.
                    slot.lock()
                        .expect("storage async mutex")
                        .push(StorageAsyncEvent::RecoveryFailed(String::new()));
                    if let Some(wake) = wake_cb {
                        wake();
                    }
                }
                Err(err) => {
                    slot.lock()
                        .expect("storage async mutex")
                        .push(StorageAsyncEvent::RecoveryFailed(err));
                    if let Some(wake) = wake_cb {
                        wake();
                    }
                }
                Ok(Some(path)) => match restore_backup_into_path(&path, &db_path)
                    .and_then(|_| DesktopStore::open(&db_path))
                {
                    Ok(store) => {
                        let name = path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| path.display().to_string());
                        let msg =
                            format!("Database restored from {name}. Damaged files were preserved.");
                        if let Some(cb) = complete_cb {
                            cb(store, msg);
                        }
                    }
                    Err(err) => {
                        slot.lock()
                            .expect("storage async mutex")
                            .push(StorageAsyncEvent::RecoveryFailed(err.to_string()));
                        if let Some(wake) = wake_cb {
                            wake();
                        }
                    }
                },
            }
        });
    }

    pub fn trigger_recovery_start_fresh(&mut self) {
        let Some(rec) = self.startup_recovery.as_mut() else {
            return;
        };
        if rec.busy {
            return;
        }
        rec.busy = true;
        rec.error_message = None;
        let db_path = rec.db_path.clone();
        let slot = Arc::clone(&self.storage_async_results);
        let complete_cb = self.recovery_complete_cb.clone();
        let wake_cb = self.recovery_ui_wake.clone();
        self.spawn_blocking_work("radar-recovery-fresh", move || {
            match DesktopStore::open(&db_path) {
                Ok(store) => {
                    if let Some(cb) = complete_cb {
                        cb(
                            store,
                            "Started with a fresh database. Damaged files were preserved."
                                .to_string(),
                        );
                    }
                }
                Err(err) => {
                    slot.lock()
                        .expect("storage async mutex")
                        .push(StorageAsyncEvent::RecoveryFailed(err.to_string()));
                    if let Some(wake) = wake_cb {
                        wake();
                    }
                }
            }
        });
    }

    pub fn auto_save_tracked_event_retention_input(&mut self) {
        let Ok(d) = self
            .tracked_event_retention_input
            .text
            .trim()
            .parse::<u32>()
        else {
            return;
        };
        let Ok(days) = validate_tracked_event_retention_days(d) else {
            return;
        };
        if days == self.tracked_event_retention_days {
            self.tracked_event_retention_error = None;
            return;
        }
        self.tracked_event_retention_error = None;
        self.tracked_event_retention_days = days;
        self.synced_tracked_event_retention = days.to_string();
        if let Some(eng) = &self.engine {
            if eng.store.set_tracked_event_retention_days(days).is_err() {
                return;
            }
            if self.monitoring_mode == MonitoringMode::Radar
                && let Some(rt) = &self.tokio_handle
            {
                let eng_c = eng.clone();
                rt.spawn(async move {
                    let _ = eng_c.update_server_retention_days(days).await;
                });
            }
        }
    }

    pub fn save_tracked_event_retention_input(&mut self) {
        let parsed = self
            .tracked_event_retention_input
            .text
            .trim()
            .parse::<u32>();
        let days = match parsed
            .map_err(|_| ())
            .and_then(|d| validate_tracked_event_retention_days(d).map_err(|_| ()))
        {
            Ok(d) => d,
            Err(()) => {
                let err = "Tracked-event retention must be between 1 and 3650 days.".to_string();
                self.tracked_event_retention_error = Some(err.clone());
                self.push_toast(err, None);
                return;
            }
        };
        self.tracked_event_retention_error = None;
        self.tracked_event_retention_days = days;
        let s = days.to_string();
        self.tracked_event_retention_input = TextEdit::new(&s);
        self.synced_tracked_event_retention = s;
        if let Some(eng) = &self.engine {
            if let Err(err) = eng.store.set_tracked_event_retention_days(days) {
                self.push_toast(format!("Failed to save retention: {err}"), None);
                return;
            }
            if self.monitoring_mode == MonitoringMode::Radar
                && let Some(rt) = &self.tokio_handle
            {
                let eng_c = eng.clone();
                let slot = Arc::clone(&self.storage_async_results);
                rt.spawn(async move {
                    let server_result = eng_c
                        .update_server_retention_days(days)
                        .await
                        .map(|_| ())
                        .map_err(|e| e.to_string());
                    slot.lock().expect("storage async mutex").push(
                        StorageAsyncEvent::RetentionUpdated {
                            days,
                            server_result,
                        },
                    );
                    eng_c.notify_ui_domains(UiDirty::HEALTH);
                });
                return;
            }
        }
        self.push_toast(format!("Tracked-event retention set to {days} days"), None);
    }

    // --- Settings -> Appearance & desktop basics actions (#95) ---

    pub fn set_ui_zoom(&mut self, zoom: f32) {
        let Ok(validated) = validate_ui_zoom(zoom) else {
            self.ui_zoom_error = Some("UI zoom must be between 0.75 and 2.00.".to_string());
            return;
        };
        let rounded = (validated * 100.0).round() / 100.0;
        self.ui_zoom = rounded;
        self.ui_zoom_input = TextEdit::new(format!("{rounded:.2}"));
        self.ui_zoom_error = None;
        if let Some(eng) = &self.engine {
            let _ = eng.store.set_ui_zoom(rounded);
        }
    }

    pub fn auto_save_ui_zoom_input(&mut self) {
        let Ok(z) = self.ui_zoom_input.text.trim().parse::<f32>() else {
            return;
        };
        let Ok(validated) = validate_ui_zoom(z) else {
            return;
        };
        let rounded = (validated * 100.0).round() / 100.0;
        if (rounded - self.ui_zoom).abs() < 0.001 {
            self.ui_zoom_error = None;
            return;
        }
        self.ui_zoom = rounded;
        self.ui_zoom_error = None;
        if let Some(eng) = &self.engine {
            let _ = eng.store.set_ui_zoom(rounded);
        }
    }

    pub fn save_ui_zoom_input(&mut self) {
        let parsed = self.ui_zoom_input.text.trim().parse::<f32>();
        match parsed {
            Ok(z) => match validate_ui_zoom(z) {
                Ok(validated) => {
                    self.set_ui_zoom(validated);
                    self.push_toast(format!("UI zoom set to {:.2}×", self.ui_zoom), None);
                }
                Err(err) => {
                    self.ui_zoom_error = Some(err.clone());
                    self.push_toast(err, None);
                }
            },
            Err(_) => {
                let err = "UI zoom must be a number between 0.75 and 2.00.".to_string();
                self.ui_zoom_error = Some(err.clone());
                self.push_toast(err, None);
            }
        }
    }

    pub fn toggle_start_minimized(&mut self) {
        self.start_minimized = !self.start_minimized;
        if let Some(eng) = &self.engine {
            let _ = eng.store.set_start_minimized(self.start_minimized);
        }
        self.push_toast(
            if self.start_minimized {
                "Start minimized enabled (applies on next launch)"
            } else {
                "Start minimized disabled (applies on next launch)"
            },
            None,
        );
    }

    pub fn set_preferred_browser(&mut self, browser: impl Into<String>) {
        let trimmed = browser.into().trim().to_string();
        self.preferred_browser = trimmed.clone();
        self.preferred_browser_custom_input = TextEdit::new(&trimmed);
        self.synced_preferred_browser = trimmed.clone();
        if let Some(eng) = &self.engine {
            let _ = eng.store.set_preferred_browser(&trimmed);
        }
        if let Some(srv) = &self.bridge_server {
            srv.set_preferred_browser(&trimmed);
        }
        let msg = if trimmed.is_empty() {
            "Preferred browser set to Auto-detect".to_string()
        } else {
            format!("Preferred browser set to {trimmed}")
        };
        self.push_toast(msg, None);
    }

    pub fn auto_save_custom_preferred_browser(&mut self) {
        let val = self.preferred_browser_custom_input.text.trim().to_string();
        if val.is_empty() || val == self.preferred_browser {
            return;
        }
        self.preferred_browser = val.clone();
        if let Some(eng) = &self.engine {
            let _ = eng.store.set_preferred_browser(&val);
        }
    }

    pub fn save_custom_preferred_browser(&mut self) {
        let val = self.preferred_browser_custom_input.text.trim().to_string();
        self.set_preferred_browser(val);
    }

    pub fn toggle_inbox_auto_mark_read(&mut self) {
        self.inbox_auto_mark_read = !self.inbox_auto_mark_read;
        if let Some(eng) = &self.engine {
            let _ = eng
                .store
                .set_inbox_auto_mark_read(self.inbox_auto_mark_read);
        }
    }

    pub fn toggle_inbox_show_deferred_banner(&mut self) {
        self.inbox_show_deferred_banner = !self.inbox_show_deferred_banner;
        if let Some(eng) = &self.engine {
            let _ = eng
                .store
                .set_inbox_show_deferred_banner(self.inbox_show_deferred_banner);
        }
        if !self.inbox_show_deferred_banner {
            self.flush_pending_new_jobs();
        }
    }

    pub fn set_analytics_timezone(&mut self, tz: AnalyticsTimezone) {
        if self.analytics_timezone == tz {
            return;
        }
        self.analytics_timezone = tz;
        if let Some(eng) = &self.engine {
            let _ = eng.store.set_analytics_timezone(tz);
        }
        self.analytics.trend_hover = None;
        self.analytics.posting_hover = None;
        self.refresh_analytics();
    }

    pub fn request_export_settings(&mut self) {
        let Some(engine) = self.engine.clone() else {
            self.push_toast("Settings export requires a local database.", None);
            return;
        };
        let dialog = Arc::clone(&self.file_dialog);
        let slot = Arc::clone(&self.storage_async_results);
        let default_name = format!("radar-settings-{}.json", Utc::now().format("%Y-%m-%d"));
        self.spawn_blocking_work("radar-export-settings", move || {
            let picked =
                dialog.pick_save_file("Export Radar settings", &default_name, "JSON files", "json");
            let ev = match picked {
                Ok(None) => return,
                Err(err) => StorageAsyncEvent::ExportSettingsResult(Err(err)),
                Ok(Some(path)) => match engine.store.export_settings_json() {
                    Ok(json) => {
                        let write_res = std::fs::OpenOptions::new()
                            .write(true)
                            .create(true)
                            .truncate(true)
                            .open(&path)
                            .and_then(|mut f| {
                                use std::io::Write;
                                f.write_all(json.as_bytes())?;
                                f.sync_all()
                            });
                        match write_res {
                            Ok(()) => StorageAsyncEvent::ExportSettingsResult(Ok(path)),
                            Err(err) => StorageAsyncEvent::ExportSettingsResult(Err(format!(
                                "Failed to write settings file: {err}"
                            ))),
                        }
                    }
                    Err(err) => StorageAsyncEvent::ExportSettingsResult(Err(err.to_string())),
                },
            };
            slot.lock().expect("storage async mutex").push(ev);
            engine.notify_ui_domains(UiDirty::HEALTH);
        });
    }

    pub fn request_import_settings(&mut self) {
        let Some(engine) = self.engine.clone() else {
            self.push_toast("Settings import requires a local database.", None);
            return;
        };
        let dialog = Arc::clone(&self.file_dialog);
        let slot = Arc::clone(&self.storage_async_results);
        self.spawn_blocking_work("radar-import-settings", move || {
            let picked = dialog.pick_open_file("Import Radar settings", "JSON files", "json");
            let ev = match picked {
                Ok(None) => StorageAsyncEvent::ImportFileLoaded(Box::new(Ok(None))),
                Err(err) => StorageAsyncEvent::ImportFileLoaded(Box::new(Err(err))),
                Ok(Some(path)) => match std::fs::read(&path) {
                    Ok(bytes) => match parse_settings_import_json(&bytes) {
                        Ok(export) => match engine.store.preview_settings_import(&export) {
                            Ok(preview) => StorageAsyncEvent::ImportFileLoaded(Box::new(Ok(Some(
                                (export, preview),
                            )))),
                            Err(err) => {
                                StorageAsyncEvent::ImportFileLoaded(Box::new(Err(err.to_string())))
                            }
                        },
                        Err(err) => {
                            StorageAsyncEvent::ImportFileLoaded(Box::new(Err(err.to_string())))
                        }
                    },
                    Err(err) => StorageAsyncEvent::ImportFileLoaded(Box::new(Err(format!(
                        "Failed to read settings file: {err}"
                    )))),
                },
            };
            slot.lock().expect("storage async mutex").push(ev);
            engine.notify_ui_domains(UiDirty::HEALTH);
        });
    }

    pub fn cancel_import_settings(&mut self) {
        self.pending_settings_import = None;
    }

    pub fn confirm_import_settings_now(&mut self) {
        let Some((export, _)) = self.pending_settings_import.take() else {
            return;
        };
        let mode = self.import_settings_mode;
        let Some(engine) = self.engine.clone() else {
            self.push_toast("Settings import requires a local database.", None);
            return;
        };
        match engine.store.import_settings(&export, mode) {
            Ok(result) => {
                let (added, replaced, removed) = result.preview.counts_for_mode(mode);
                let _ = engine.set_monitoring_mode(export.monitoring_mode);
                engine.sync_tray_menu();
                let _ = engine.reload_moli_config();
                let proxy_creds = self.secrets.read_proxy_credentials().ok().flatten();
                let _ = engine.reload_proxy_config(proxy_creds);
                if let Ok(prefill_cfg) = engine.store.get_prefill_settings() {
                    self.sync_prefill_settings_from_store(prefill_cfg, true);
                }
                self.reload_from_store_immediate();
                let mode_label = match mode {
                    SettingsImportMode::Merge => "merged",
                    SettingsImportMode::Replace => "replaced",
                };
                self.push_toast(
                    format!(
                        "Settings {mode_label}: {added} added, {replaced} replaced, {removed} removed. Proposal sync state reset."
                    ),
                    None,
                );
            }
            Err(err) => {
                self.push_toast(format!("Settings import failed: {err}"), None);
            }
        }
    }

    pub fn request_export_desktop_backup(&mut self) {
        if self.desktop_backup_in_flight {
            return;
        }
        let Some(engine) = self.engine.clone() else {
            self.push_toast("Desktop backup requires a local database.", None);
            return;
        };
        let dialog = Arc::clone(&self.file_dialog);
        let slot = Arc::clone(&self.storage_async_results);
        let default_name = format!("radar-desktop-backup-{}.db", Utc::now().format("%Y-%m-%d"));
        self.desktop_backup_in_flight = true;
        self.spawn_blocking_work("radar-desktop-backup", move || {
            let picked = dialog.pick_save_file(
                "Export desktop backup",
                &default_name,
                "SQLite database",
                "db",
            );
            let ev = match picked {
                Ok(None) => {
                    StorageAsyncEvent::DesktopBackupFinished(Ok((std::path::PathBuf::new(), 0)))
                }
                Err(err) => StorageAsyncEvent::DesktopBackupFinished(Err(err)),
                Ok(Some(path)) => match engine.store.backup_to(&path) {
                    Ok(info) => {
                        StorageAsyncEvent::DesktopBackupFinished(Ok((info.path, info.size_bytes)))
                    }
                    Err(err) => StorageAsyncEvent::DesktopBackupFinished(Err(err.to_string())),
                },
            };
            slot.lock().expect("storage async mutex").push(ev);
            engine.notify_ui_domains(UiDirty::HEALTH);
        });
    }

    pub fn request_export_server_backup(&mut self) {
        if self.server_backup_in_flight {
            return;
        }
        if self.monitoring_mode != MonitoringMode::Radar {
            self.push_toast(
                "Server backup export is only available in Remote mode.",
                None,
            );
            return;
        }
        let (Some(engine), Some(handle)) = (self.engine.clone(), self.tokio_handle.clone()) else {
            self.push_toast("Server backup requires a live Remote connection.", None);
            return;
        };
        let dialog = Arc::clone(&self.file_dialog);
        let slot = Arc::clone(&self.storage_async_results);
        let default_name = format!("radar-server-backup-{}.db", Utc::now().format("%Y-%m-%d"));
        self.server_backup_in_flight = true;
        self.spawn_blocking_work("radar-server-backup", move || {
            let picked = dialog.pick_save_file(
                "Export server backup",
                &default_name,
                "SQLite database",
                "db",
            );
            match picked {
                Ok(None) => {
                    slot.lock().expect("storage async mutex").push(
                        StorageAsyncEvent::ServerBackupFinished(Ok((std::path::PathBuf::new(), 0))),
                    );
                    engine.notify_ui_domains(UiDirty::HEALTH);
                }
                Err(err) => {
                    slot.lock()
                        .expect("storage async mutex")
                        .push(StorageAsyncEvent::ServerBackupFinished(Err(err)));
                    engine.notify_ui_domains(UiDirty::HEALTH);
                }
                Ok(Some(path)) => {
                    let slot_inner = Arc::clone(&slot);
                    let eng_inner = engine.clone();
                    handle.spawn(async move {
                        let res = eng_inner
                            .export_server_backup_to(&path)
                            .await
                            .map(|bytes| (path, bytes));
                        slot_inner
                            .lock()
                            .expect("storage async mutex")
                            .push(StorageAsyncEvent::ServerBackupFinished(res));
                        eng_inner.notify_ui_domains(UiDirty::HEALTH);
                    });
                }
            }
        });
    }

    pub fn open_cleanup_history_dialog(&mut self) {
        let Some(engine) = self.engine.clone() else {
            self.push_toast("History cleanup requires a local database.", None);
            return;
        };
        match engine
            .store
            .preview_history_cleanup(self.cleanup_cutoff_days)
        {
            Ok(preview) => {
                self.auto_vacuum_mode = preview.auto_vacuum;
                self.pending_cleanup_preview = Some(preview);
            }
            Err(err) => {
                self.push_toast(format!("Could not preview cleanup: {err}"), None);
            }
        }
    }

    pub fn cancel_cleanup_history(&mut self) {
        self.pending_cleanup_preview = None;
    }

    pub fn confirm_cleanup_history_now(&mut self) {
        let Some(preview) = self.pending_cleanup_preview.take() else {
            return;
        };
        let Some(engine) = self.engine.clone() else {
            self.push_toast("History cleanup requires a local database.", None);
            return;
        };
        match engine.store.run_history_cleanup(preview.cutoff_days) {
            Ok(result) => {
                self.auto_vacuum_mode = result.auto_vacuum;
                self.reload_from_store_immediate();
                self.push_toast(
                    format!(
                        "Deleted {} old jobs ({} protected). {}",
                        result.deleted_count,
                        result.protected_count,
                        result.auto_vacuum.cleanup_space_note()
                    ),
                    None,
                );
            }
            Err(err) => {
                self.push_toast(format!("History cleanup failed: {err}"), None);
            }
        }
    }

    pub fn drain_storage_async_results(&mut self) -> bool {
        let events: Vec<StorageAsyncEvent> = self
            .storage_async_results
            .lock()
            .expect("storage async mutex")
            .drain(..)
            .collect();
        if events.is_empty() {
            return false;
        }
        for ev in events {
            match ev {
                StorageAsyncEvent::ExportSettingsResult(Ok(path)) => {
                    self.push_toast(format!("Settings exported to {}", path.display()), None);
                }
                StorageAsyncEvent::ExportSettingsResult(Err(err)) => {
                    self.push_toast(format!("Settings export failed: {err}"), None);
                }
                StorageAsyncEvent::ImportFileLoaded(res) => match *res {
                    Ok(Some((export, preview))) => {
                        self.import_settings_mode = SettingsImportMode::Merge;
                        self.pending_settings_import = Some((export, preview));
                    }
                    Ok(None) => {}
                    Err(err) => {
                        self.push_toast(format!("Settings import failed: {err}"), None);
                    }
                },
                StorageAsyncEvent::DesktopBackupFinished(Ok((path, _))) => {
                    self.desktop_backup_in_flight = false;
                    if !path.as_os_str().is_empty() {
                        self.push_toast(
                            format!("Desktop backup saved to {}", path.display()),
                            None,
                        );
                    }
                }
                StorageAsyncEvent::DesktopBackupFinished(Err(err)) => {
                    self.desktop_backup_in_flight = false;
                    self.push_toast(format!("Desktop backup failed: {err}"), None);
                }
                StorageAsyncEvent::ServerBackupFinished(Ok((path, _))) => {
                    self.server_backup_in_flight = false;
                    if !path.as_os_str().is_empty() {
                        self.push_toast(format!("Server backup saved to {}", path.display()), None);
                    }
                }
                StorageAsyncEvent::ServerBackupFinished(Err(err)) => {
                    self.server_backup_in_flight = false;
                    self.push_toast(err, None);
                }
                StorageAsyncEvent::AutoBackupFinished(Ok(info)) => {
                    self.auto_backup_in_flight = false;
                    if let Some(eng) = self.engine.clone()
                        && let Ok(sync) = eng.store.get_sync_state()
                    {
                        self.sync_backup_settings_from_store(&sync, eng.store.db_path());
                    }
                    self.push_toast(
                        format!("Automatic backup saved to {}", info.path.display()),
                        None,
                    );
                }
                StorageAsyncEvent::AutoBackupFinished(Err(err)) => {
                    self.auto_backup_in_flight = false;
                    self.push_toast(format!("Automatic backup failed: {err}"), None);
                }
                StorageAsyncEvent::BackupDirPicked(Ok(Some(path))) => {
                    let path_str = path.to_string_lossy().into_owned();
                    self.backup_dir = path_str.clone();
                    self.effective_backup_dir_display = path_str.clone();
                    if let Some(eng) = &self.engine {
                        if let Err(err) = eng.store.set_backup_dir(&path_str) {
                            self.push_toast(format!("Failed to save backup folder: {err}"), None);
                        } else {
                            eng.notify_local_config();
                            self.push_toast(format!("Backup folder set to {path_str}"), None);
                        }
                    }
                }
                StorageAsyncEvent::BackupDirPicked(Ok(None)) => {}
                StorageAsyncEvent::BackupDirPicked(Err(err)) => {
                    self.push_toast(format!("Could not choose backup folder: {err}"), None);
                }
                StorageAsyncEvent::RestoreFileValidated(Ok(Some(info))) => {
                    self.pending_restore_backup = Some(info);
                }
                StorageAsyncEvent::RestoreFileValidated(Ok(None)) => {}
                StorageAsyncEvent::RestoreFileValidated(Err(err)) => {
                    self.push_toast(format!("Invalid backup file: {err}"), None);
                }
                StorageAsyncEvent::RestoreFinished(Ok(res)) => {
                    self.restore_in_flight = false;
                    if let Some(eng) = self.engine.clone() {
                        let _ = eng.reload_moli_config();
                        let proxy_creds = self.secrets.read_proxy_credentials().ok().flatten();
                        let _ = eng.reload_proxy_config(proxy_creds);
                        if let Ok(prefill_cfg) = eng.store.get_prefill_settings() {
                            self.sync_prefill_settings_from_store(prefill_cfg, true);
                        }
                    }
                    self.reload_from_store_immediate();
                    let note = if let Some(ref safety) = res.safety_backup_path {
                        format!(
                            "Database restored (safety copy saved to {}). Sync cursors reset.",
                            safety.display()
                        )
                    } else {
                        "Database restored. Sync cursors reset.".to_string()
                    };
                    self.push_toast(note, None);
                }
                StorageAsyncEvent::RestoreFinished(Err(err)) => {
                    self.restore_in_flight = false;
                    self.push_toast(format!("Database restore failed: {err}"), None);
                }
                StorageAsyncEvent::RecoveryFailed(msg) => {
                    if let Some(rec) = self.startup_recovery.as_mut() {
                        rec.busy = false;
                        rec.error_message = (!msg.is_empty()).then_some(msg);
                    }
                }
                StorageAsyncEvent::AutostartUpdated(Ok(status)) => {
                    self.autostart_busy = false;
                    self.autostart_status = status;
                    self.push_autostart_status_toast(status);
                }
                StorageAsyncEvent::AutostartUpdated(Err(err)) => {
                    self.autostart_busy = false;
                    self.push_toast(format!("Failed to update launch at login: {err}"), None);
                }
                StorageAsyncEvent::RetentionUpdated {
                    days,
                    server_result: Ok(()),
                } => {
                    if let Some(snap) = self.server_health.as_mut() {
                        snap.config.tracked_event_retention_days = days;
                    }
                    self.push_toast(
                        format!("Tracked-event retention set to {days} days (local & server)"),
                        None,
                    );
                }
                StorageAsyncEvent::RetentionUpdated {
                    days,
                    server_result: Err(err),
                } => {
                    self.push_toast(
                        format!("Saved {days} days locally; server sync failed: {err}"),
                        None,
                    );
                }
                StorageAsyncEvent::TuningUpdated {
                    label,
                    clamped,
                    server_result: Ok(server_tuning),
                } => {
                    if let Some(snap) = self.server_health.as_mut() {
                        snap.config.tuning = server_tuning;
                    }
                    self.tuning.server = server_tuning;
                    if !self.tuning_inputs.any_server_input_focused() {
                        self.tuning_inputs.sync_server_discovery(&server_tuning);
                        self.tuning_inputs.sync_server_tracking(&server_tuning);
                    }
                    if clamped {
                        self.push_toast(
                            format!("{label} saved and synced (clamped to safe bounds)"),
                            None,
                        );
                    } else {
                        self.push_toast(format!("{label} saved and synced"), None);
                    }
                }
                StorageAsyncEvent::TuningUpdated {
                    label,
                    clamped,
                    server_result: Err(err),
                } => {
                    let prefix = if clamped {
                        format!("{label} saved locally (clamped);")
                    } else {
                        format!("{label} saved locally;")
                    };
                    self.push_toast(format!("{prefix} server sync failed: {err}"), None);
                }
            }
        }
        true
    }

    pub fn toggle_alerts_paused(&mut self) {
        self.alerts_paused = !self.alerts_paused;
        if let Some(eng) = &self.engine {
            let _ = eng.set_alerts_paused(self.alerts_paused);
        }
        self.push_toast(
            if self.alerts_paused {
                "Alerts muted"
            } else {
                "Alerts enabled"
            },
            None,
        );
    }

    /// Persists the current [`NotificationPreferences`] and updates the live sink (#94).
    pub fn persist_notification_preferences(&mut self) {
        if let Some(eng) = &self.engine
            && let Err(err) = eng.set_notification_preferences(&self.notification_prefs)
        {
            self.push_toast(format!("Failed to save notification settings: {err}"), None);
        }
    }

    /// Updates default job notification click action and persists live (#94).
    pub fn set_notification_click_action(&mut self, action: NotificationClickAction) {
        self.notification_prefs.default_click_action = action;
        self.persist_notification_preferences();
    }

    /// Persists the default action for the reading-pane **Apply** button (`Settings -> Scoring`).
    pub fn set_app_apply_action_now(&mut self, action: ApplyAction) {
        if let Some(engine) = &self.engine
            && let Err(err) = engine.store.set_app_apply_action(action)
        {
            self.push_toast(format!("Failed to save Apply button action: {err}"), None);
            return;
        }
        self.app_apply_action = action;
    }

    /// Persists whether clicking **Apply** in Radar attempts guarded auto-submit.
    pub fn set_app_apply_auto_submit_now(&mut self, enabled: bool) {
        if let Some(engine) = &self.engine
            && let Err(err) = engine.store.set_app_apply_auto_submit(enabled)
        {
            self.push_toast(
                format!("Failed to save Apply auto-submit setting: {err}"),
                None,
            );
            return;
        }
        self.app_apply_auto_submit = enabled;
    }

    /// Persists the default action for the job popup **Apply** button (`Settings -> Notifications`).
    pub fn set_notification_apply_action_now(&mut self, action: ApplyAction) {
        if let Some(engine) = &self.engine
            && let Err(err) = engine.store.set_notification_apply_action(action)
        {
            self.push_toast(
                format!("Failed to save popup Apply button action: {err}"),
                None,
            );
            return;
        }
        self.notification_apply_action = action;
    }

    /// Persists whether clicking a job popup's **Apply** button attempts guarded auto-submit.
    pub fn set_notification_apply_auto_submit_now(&mut self, enabled: bool) {
        if let Some(engine) = &self.engine
            && let Err(err) = engine.store.set_notification_apply_auto_submit(enabled)
        {
            self.push_toast(
                format!("Failed to save popup Apply auto-submit setting: {err}"),
                None,
            );
            return;
        }
        self.notification_apply_auto_submit = enabled;
    }

    /// Persists whether the reading-pane **Apply** button ignores Apply Rules overrides.
    pub fn set_app_apply_override_rules_now(&mut self, enabled: bool) {
        if let Some(engine) = &self.engine
            && let Err(err) = engine.store.set_app_apply_override_rules(enabled)
        {
            self.push_toast(
                format!("Failed to save Apply override setting: {err}"),
                None,
            );
            return;
        }
        self.app_apply_override_rules = enabled;
    }

    /// Persists whether the job popup **Apply** button ignores Apply Rules overrides.
    pub fn set_notification_apply_override_rules_now(&mut self, enabled: bool) {
        if let Some(engine) = &self.engine
            && let Err(err) = engine.store.set_notification_apply_override_rules(enabled)
        {
            self.push_toast(
                format!("Failed to save popup Apply override setting: {err}"),
                None,
            );
            return;
        }
        self.notification_apply_override_rules = enabled;
    }

    pub fn auto_save_notification_batch_threshold(&mut self) {
        let Ok(parsed) = self
            .notification_batch_threshold_input
            .text
            .trim()
            .parse::<u32>()
        else {
            return;
        };
        let Ok(threshold) = validate_notification_batch_threshold(parsed) else {
            return;
        };
        if threshold == self.notification_prefs.batch_summary_threshold {
            self.notification_batch_threshold_error = None;
            return;
        }
        self.notification_batch_threshold_error = None;
        self.notification_prefs.batch_summary_threshold = threshold;
        self.synced_notification_batch_threshold = threshold.to_string();
        self.persist_notification_preferences();
    }

    /// Validates and saves the notification batch summary threshold (`2..=50`) (#94).
    pub fn save_notification_batch_threshold(&mut self) {
        let raw = self.notification_batch_threshold_input.text.trim();
        let parsed = match raw.parse::<u32>() {
            Ok(v) => v,
            Err(_) => {
                let err = "Enter a whole number between 2 and 50.".to_string();
                self.notification_batch_threshold_error = Some(err.clone());
                self.push_toast(err, None);
                return;
            }
        };
        let threshold = match validate_notification_batch_threshold(parsed) {
            Ok(v) => v,
            Err(err) => {
                self.notification_batch_threshold_error = Some(err.clone());
                self.push_toast(err, None);
                return;
            }
        };
        self.notification_batch_threshold_error = None;
        self.notification_prefs.batch_summary_threshold = threshold;
        let t_str = threshold.to_string();
        self.notification_batch_threshold_input = TextEdit::new(&t_str);
        self.synced_notification_batch_threshold = t_str;
        self.persist_notification_preferences();
        self.push_toast(format!("Batch summary threshold saved ({threshold})"), None);
    }

    pub fn save_server_url(&mut self) {
        let raw = self.server_url_input.text.clone();
        let url = match validate_server_url(&raw) {
            Ok(valid) => valid,
            Err(err) => {
                self.server_url_error = Some(err.clone());
                self.push_toast(err, None);
                return;
            }
        };
        self.server_url_error = None;
        self.server_url_input = TextEdit::new(&url);
        self.synced_server_url = url.clone();
        self.synced_schedule_url = None;
        self.server_health = None;
        self.connection_state = ServerConnectionState::Connecting { url: url.clone() };
        if let Some(engine) = &self.engine {
            let (generation, validated_url) = match engine.set_server_url(&url) {
                Ok(pair) => pair,
                Err(err) => {
                    self.server_url_error = Some(err.clone());
                    self.connection_state = ServerConnectionState::Error {
                        url,
                        message: err.clone(),
                    };
                    self.push_toast(err, None);
                    return;
                }
            };
            if !engine.has_sse_subscriber()
                && let Some(rt) = &self.tokio_handle
            {
                let eng = engine.clone();
                rt.spawn(async move {
                    eng.connect_for_generation(generation, validated_url).await;
                });
            }
        }
    }

    pub fn retry_server_connect(&mut self) {
        self.server_url_error = None;
        let target = match &self.connection_state {
            ServerConnectionState::Error { url, .. } if !url.is_empty() => url.clone(),
            _ => self.server_url_input.text.clone(),
        };
        let url = match validate_server_url(&target) {
            Ok(valid) => valid,
            Err(err) => {
                self.server_url_error = Some(err.clone());
                self.push_toast(err, None);
                return;
            }
        };
        self.synced_schedule_url = None;
        self.server_health = None;
        self.connection_state = ServerConnectionState::Connecting { url: url.clone() };
        if let Some(engine) = &self.engine {
            match engine.set_server_url(&url) {
                Ok((generation, validated_url)) => {
                    if !engine.has_sse_subscriber()
                        && let Some(rt) = &self.tokio_handle
                    {
                        let eng = engine.clone();
                        rt.spawn(async move {
                            eng.connect_for_generation(generation, validated_url).await;
                        });
                    }
                }
                Err(err) => {
                    self.connection_state = ServerConnectionState::Error {
                        url,
                        message: err.clone(),
                    };
                    self.push_toast(err, None);
                }
            }
        }
    }

    pub fn auto_save_server_schedule(&mut self) {
        let start = self.server_start_input.text.trim().to_string();
        let end = self.server_end_input.text.trim().to_string();
        if validate_hhmm_pair(&start, &end).is_err() {
            return;
        }
        if start == self.last_synced_server_start && end == self.last_synced_server_end {
            return;
        }
        self.last_synced_server_start = start.clone();
        self.last_synced_server_end = end.clone();
        if let Some(snap) = self.server_health.as_mut() {
            snap.config.window_start_eet = start.clone();
            snap.config.window_end_eet = end.clone();
        }
        if let (Some(engine), Some(rt)) = (&self.engine, &self.tokio_handle) {
            let eng = engine.clone();
            rt.spawn(async move {
                let _ = eng.update_server_schedule(&start, &end).await;
            });
        }
    }

    pub fn save_server_schedule(&mut self) {
        let start = self.server_start_input.text.trim().to_string();
        let end = self.server_end_input.text.trim().to_string();
        if let Err(err) = validate_hhmm_pair(&start, &end) {
            self.push_toast(err.to_string(), None);
            return;
        }
        self.last_synced_server_start = start.clone();
        self.last_synced_server_end = end.clone();
        if let Some(snap) = self.server_health.as_mut() {
            snap.config.window_start_eet = start.clone();
            snap.config.window_end_eet = end.clone();
        }
        if let (Some(engine), Some(rt)) = (&self.engine, &self.tokio_handle) {
            let eng = engine.clone();
            let s = start.clone();
            let e = end.clone();
            rt.spawn(async move {
                let _ = eng.update_server_schedule(&s, &e).await;
            });
        }
        self.push_toast(
            format!("Scrape window updated ({start}–{end} Cairo time)"),
            None,
        );
    }

    pub fn set_monitoring_mode(&mut self, mode: MonitoringMode) {
        if self.monitoring_mode == mode {
            return;
        }
        self.monitoring_mode = mode;
        self.server_url_error = None;
        if let Some(engine) = &self.engine {
            if let Err(err) = engine.set_monitoring_mode(mode) {
                self.push_toast(format!("Failed to switch mode: {err}"), None);
                return;
            }
            if let Ok(scrapers) = engine.store.list_local_scraper_state(mode) {
                self.local_scrapers = scrapers;
            }
            self.connection_state = engine.connection_state();
            self.server_health = engine.cached_server_health();
        } else {
            // Headless preview mode: update mode-scoped local defaults cleanly.
            let default_enabled = mode == MonitoringMode::Local;
            self.local_scrapers = Platform::ALL
                .into_iter()
                .map(|platform| LocalScraperEntry {
                    mode,
                    platform,
                    enabled: default_enabled,
                    health: PlatformHealth::new(platform),
                })
                .collect();
        }
        self.push_toast(format!("Switched to {}", mode.display_name()), None);
    }

    pub fn toggle_local_pause(&mut self) {
        let next = !self.local_paused;
        self.local_paused = next;
        if let Some(engine) = &self.engine {
            let _ = engine.set_local_paused(next);
        }
        self.push_toast(
            if next {
                "Local scraping paused"
            } else {
                "Local scraping resumed"
            },
            None,
        );
    }

    pub fn synced_local_window(&self) -> (&str, &str) {
        (&self.synced_local_start, &self.synced_local_end)
    }

    pub fn auto_save_local_window(&mut self) {
        let start = self.local_start_input.text.trim().to_string();
        let end = self.local_end_input.text.trim().to_string();
        if validate_hhmm_pair(&start, &end).is_err() {
            return;
        }
        if start == self.synced_local_start && end == self.synced_local_end {
            return;
        }
        self.synced_local_start = start.clone();
        self.synced_local_end = end.clone();
        if let Some(engine) = &self.engine {
            let _ = engine.set_local_window(&start, &end);
        }
    }

    pub fn save_local_window(&mut self) {
        let start = self.local_start_input.text.trim().to_string();
        let end = self.local_end_input.text.trim().to_string();
        if let Err(err) = validate_hhmm_pair(&start, &end) {
            self.push_toast(err.to_string(), None);
            return;
        }
        self.synced_local_start = start.clone();
        self.synced_local_end = end.clone();
        if let Some(engine) = &self.engine {
            let _ = engine.set_local_window(&start, &end);
        }
        let desc = if start == end {
            "24 hours (Cairo time)".to_string()
        } else {
            format!("{start}–{end} Cairo time")
        };
        self.push_toast(format!("Local scrape window updated ({desc})"), None);
    }

    pub fn effective_moli_enabled(&self) -> bool {
        self.moli_env_overrides.enabled.unwrap_or(self.moli_enabled)
    }

    pub fn refresh_browser_fallback_status(&mut self) {
        if let Some(engine) = &self.engine
            && let Some(fb) = engine.browser_fallback()
        {
            self.browser_fallback_status = fb.status_with_overrides(&self.moli_env_overrides);
            return;
        }
        let raw_readiness = self
            .synced_moli_readiness_secs
            .parse::<u64>()
            .unwrap_or(DEFAULT_MOLI_READINESS_TIMEOUT_SECS);
        let raw_process = self
            .synced_moli_process_secs
            .parse::<u64>()
            .unwrap_or(DEFAULT_MOLI_PROCESS_TIMEOUT_SECS);
        let (readiness_secs, process_secs) = clamp_moli_timeouts(raw_readiness, raw_process);
        let cfg = BrowserFallbackConfig {
            enabled: self.moli_enabled,
            moli_path: std::path::PathBuf::from(normalize_moli_path(&self.synced_moli_path)),
            readiness_timeout: std::time::Duration::from_secs(readiness_secs),
            process_timeout: std::time::Duration::from_secs(process_secs),
        };
        self.browser_fallback_status =
            BrowserFallback::status_for_config(&cfg, &self.moli_env_overrides);
    }

    pub fn toggle_moli_enabled(&mut self) {
        if self.moli_env_overrides.enabled.is_some() {
            self.push_toast("RADAR_BROWSER_FALLBACK overrides this toggle.", None);
            return;
        }
        let next = !self.moli_enabled;
        let (readiness_secs, process_secs) = clamp_moli_timeouts(
            self.synced_moli_readiness_secs
                .parse::<u64>()
                .unwrap_or(DEFAULT_MOLI_READINESS_TIMEOUT_SECS),
            self.synced_moli_process_secs
                .parse::<u64>()
                .unwrap_or(DEFAULT_MOLI_PROCESS_TIMEOUT_SECS),
        );
        if let Some(engine) = &self.engine
            && let Err(err) = engine.apply_moli_settings(
                next,
                &self.synced_moli_path,
                readiness_secs,
                process_secs,
            )
        {
            self.push_toast(format!("Failed to update moli setting: {err}"), None);
            return;
        }
        self.moli_enabled = next;
        self.refresh_browser_fallback_status();
        self.push_toast(
            if next {
                "Headless browser fallback enabled"
            } else {
                "Headless browser fallback disabled"
            },
            None,
        );
    }

    pub fn auto_save_moli_settings(&mut self) {
        let Ok(readiness_secs) = self.moli_readiness_timeout_input.text.trim().parse::<u64>()
        else {
            return;
        };
        let Ok(process_secs) = self.moli_process_timeout_input.text.trim().parse::<u64>() else {
            return;
        };
        if validate_moli_timeouts(readiness_secs, process_secs).is_err() {
            return;
        }
        let path_to_persist = if self.moli_env_overrides.moli_path.is_some() {
            self.synced_moli_path.clone()
        } else {
            normalize_moli_path(&self.moli_path_input.text)
        };
        let r_str = readiness_secs.to_string();
        let p_str = process_secs.to_string();
        if path_to_persist == self.synced_moli_path
            && r_str == self.synced_moli_readiness_secs
            && p_str == self.synced_moli_process_secs
        {
            self.moli_timeout_error = None;
            return;
        }
        self.moli_timeout_error = None;
        if let Some(engine) = &self.engine
            && engine
                .apply_moli_settings(
                    self.moli_enabled,
                    &path_to_persist,
                    readiness_secs,
                    process_secs,
                )
                .is_err()
        {
            return;
        }
        self.synced_moli_path = path_to_persist;
        self.synced_moli_readiness_secs = r_str;
        self.synced_moli_process_secs = p_str;
        self.refresh_browser_fallback_status();
    }

    pub fn save_moli_settings(&mut self) {
        let readiness_secs = match self.moli_readiness_timeout_input.text.trim().parse::<u64>() {
            Ok(v) => v,
            Err(_) => {
                let msg = "Readiness timeout must be a whole number of seconds.".to_string();
                self.moli_timeout_error = Some(msg.clone());
                self.push_toast(msg, None);
                return;
            }
        };
        let process_secs = match self.moli_process_timeout_input.text.trim().parse::<u64>() {
            Ok(v) => v,
            Err(_) => {
                let msg = "Process timeout must be a whole number of seconds.".to_string();
                self.moli_timeout_error = Some(msg.clone());
                self.push_toast(msg, None);
                return;
            }
        };
        if let Err(err) = validate_moli_timeouts(readiness_secs, process_secs) {
            self.moli_timeout_error = Some(err.clone());
            self.push_toast(err, None);
            return;
        }
        self.moli_timeout_error = None;

        let path_to_persist = if self.moli_env_overrides.moli_path.is_some() {
            self.synced_moli_path.clone()
        } else {
            normalize_moli_path(&self.moli_path_input.text)
        };
        if let Some(engine) = &self.engine
            && let Err(err) = engine.apply_moli_settings(
                self.moli_enabled,
                &path_to_persist,
                readiness_secs,
                process_secs,
            )
        {
            self.push_toast(format!("Failed to save moli settings: {err}"), None);
            return;
        }

        self.synced_moli_path = path_to_persist.clone();
        if let Some(env_path) = &self.moli_env_overrides.moli_path {
            self.moli_path_input = TextEdit::new(env_path.to_string_lossy().into_owned());
        } else {
            self.moli_path_input = TextEdit::new(&path_to_persist);
        }
        let r_str = readiness_secs.to_string();
        let p_str = process_secs.to_string();
        self.synced_moli_readiness_secs = r_str.clone();
        self.synced_moli_process_secs = p_str.clone();
        self.moli_readiness_timeout_input = TextEdit::new(&r_str);
        self.moli_process_timeout_input = TextEdit::new(&p_str);
        self.refresh_browser_fallback_status();
        self.push_toast("Headless browser fallback settings saved", None);
    }

    pub fn copy_moli_install_command(&mut self) {
        let cmd = if cfg!(windows) {
            MOLI_INSTALL_CMD_WINDOWS
        } else {
            MOLI_INSTALL_CMD_UNIX
        };
        match self.clipboard.copy_text(cmd) {
            Ok(()) => self.push_toast("Copied moli install command", None),
            Err(err) => self.push_toast(format!("Failed to copy command: {err}"), None),
        }
    }

    /// Recomputes the credential-free proxy status summary shown in Settings -> Server (#83).
    pub fn refresh_proxy_status(&mut self) {
        let trimmed_url = self.proxy_url_input.text.trim();
        let active_url = if !trimmed_url.is_empty() {
            Some(strip_proxy_credentials(trimmed_url))
        } else if !self.synced_proxy_url.is_empty() {
            Some(self.synced_proxy_url.clone())
        } else {
            None
        };
        if self.proxy_mode == ProxyMode::Custom && active_url.is_none() {
            self.proxy_status_summary =
                "Enter an HTTP, HTTPS, or SOCKS5 proxy URL and click Save".to_string();
            return;
        }
        let cfg = ProxyConfig {
            mode: self.proxy_mode,
            custom_url: active_url,
            custom_credentials: self
                .proxy_credentials_configured
                .then(|| ProxyCredentials::new("configured", "configured")),
            no_proxy: None,
        };
        self.proxy_status_summary = match cfg.resolve() {
            Ok(resolved) => resolved.safe_summary(),
            Err(err) => err,
        };
    }

    pub fn set_proxy_mode(&mut self, mode: ProxyMode) {
        self.proxy_mode = mode;
        self.proxy_url_error = None;
        if mode == ProxyMode::Custom && self.proxy_url_input.text.trim().is_empty() {
            self.refresh_proxy_status();
            return;
        }
        self.apply_proxy_settings_now(mode);
    }

    pub fn auto_save_proxy_url(&mut self) {
        if self.proxy_mode != ProxyMode::Custom {
            return;
        }
        let raw_url = self.proxy_url_input.text.trim();
        if raw_url.is_empty() {
            return;
        }
        let Ok(normalized_url) = validate_proxy_url(raw_url) else {
            return;
        };
        if normalized_url == self.synced_proxy_url {
            self.proxy_url_error = None;
            return;
        }
        let creds = self.secrets.read_proxy_credentials().ok().flatten();
        if let Some(engine) = &self.engine {
            match engine.apply_proxy_settings(ProxyMode::Custom, &normalized_url, creds) {
                Ok(resolved) => {
                    self.proxy_status_summary = resolved.safe_summary();
                }
                Err(_) => return,
            }
        } else {
            self.synced_proxy_url = normalized_url.clone();
            self.refresh_proxy_status();
        }
        self.proxy_url_error = None;
        self.synced_proxy_url = normalized_url;
    }

    pub fn save_proxy_settings(&mut self) {
        self.apply_proxy_settings_now(self.proxy_mode);
    }

    fn apply_proxy_settings_now(&mut self, mode: ProxyMode) {
        let raw_url = self.proxy_url_input.text.trim().to_string();
        let normalized_url = if raw_url.is_empty() {
            if mode == ProxyMode::Custom {
                let msg = "Custom proxy URL is required when Custom mode is enabled.".to_string();
                self.proxy_url_error = Some(msg.clone());
                self.push_toast(msg, None);
                return;
            }
            String::new()
        } else {
            match validate_proxy_url(&raw_url) {
                Ok(valid) => valid,
                Err(err) => {
                    self.proxy_url_error = Some(err.clone());
                    self.push_toast(err, None);
                    return;
                }
            }
        };
        self.proxy_url_error = None;

        let creds = self.secrets.read_proxy_credentials().ok().flatten();
        if let Some(engine) = &self.engine {
            match engine.apply_proxy_settings(mode, &normalized_url, creds) {
                Ok(resolved) => {
                    self.proxy_status_summary = resolved.safe_summary();
                }
                Err(err) => {
                    self.proxy_url_error = Some(err.clone());
                    self.push_toast(format!("Failed to apply proxy settings: {err}"), None);
                    return;
                }
            }
        } else {
            self.synced_proxy_url = normalized_url.clone();
            self.refresh_proxy_status();
        }

        self.synced_proxy_url = normalized_url.clone();
        self.proxy_url_input = TextEdit::new(&normalized_url);
        self.proxy_mode = mode;
        let toast = match mode {
            ProxyMode::Direct => "Proxy mode set to Direct",
            ProxyMode::System => "Proxy mode set to System",
            ProxyMode::Custom => "Custom proxy settings saved",
        };
        self.push_toast(toast, None);
    }

    pub fn save_proxy_credentials(&mut self) {
        let username = self.proxy_username_input.text.trim().to_string();
        let password = self.proxy_password_input.text.clone();
        if username.is_empty() && password.is_empty() {
            self.push_toast("Enter a proxy username or password first", None);
            return;
        }
        if username.contains(['\0', '\r', '\n']) || password.contains(['\0', '\r', '\n']) {
            self.push_toast("Proxy credentials cannot contain control characters", None);
            return;
        }
        let creds = ProxyCredentials::new(username, password);
        match self.secrets.store_proxy_credentials(&creds) {
            Ok(()) => {
                self.proxy_credentials_configured = true;
                self.proxy_username_input = TextEdit::new("");
                self.proxy_password_input = TextEdit::new("").secure();
                if self.proxy_mode == ProxyMode::Custom
                    && !self.synced_proxy_url.is_empty()
                    && let Some(engine) = &self.engine
                {
                    let _ = engine.reload_proxy_config(Some(creds));
                }
                self.refresh_proxy_status();
                self.push_toast("Proxy credentials saved to system keyring", None);
            }
            Err(err) => self.push_toast(format!("Failed to save proxy credentials: {err}"), None),
        }
    }

    pub fn delete_proxy_credentials(&mut self) {
        let _ = self.secrets.delete_proxy_credentials();
        self.proxy_credentials_configured = false;
        self.proxy_username_input = TextEdit::new("");
        self.proxy_password_input = TextEdit::new("").secure();
        if self.proxy_mode == ProxyMode::Custom
            && !self.synced_proxy_url.is_empty()
            && let Some(engine) = &self.engine
        {
            let _ = engine.reload_proxy_config(None);
        }
        self.refresh_proxy_status();
        self.push_toast("Proxy credentials removed from system keyring", None);
    }

    pub fn toggle_server_pause(&mut self) {
        let next = !self
            .server_health
            .as_ref()
            .is_some_and(|h| h.config.global_paused);
        if let Some(snap) = self.server_health.as_mut() {
            snap.config.global_paused = next;
        }
        if let (Some(engine), Some(rt)) = (&self.engine, &self.tokio_handle) {
            let eng = engine.clone();
            rt.spawn(async move {
                let _ = eng.set_server_paused(next).await;
            });
        }
        self.push_toast(
            if next {
                "Server scraping paused"
            } else {
                "Server scraping resumed"
            },
            None,
        );
    }

    /// Applies the awaited result of a system tray remote server pause/resume request.
    /// Updates `server_health.config.global_paused` and shows a confirmation toast only on `Ok`;
    /// on `Err`, preserves existing UI state and reports the failure via toast.
    pub fn apply_tray_server_pause_result(
        &mut self,
        requested_paused: bool,
        result: Result<bool, &str>,
    ) {
        match result {
            Ok(paused) => {
                if let Some(snap) = self.server_health.as_mut() {
                    snap.config.global_paused = paused;
                }
                self.push_toast(
                    if paused {
                        "Server scraping paused from tray"
                    } else {
                        "Server scraping resumed from tray"
                    },
                    None,
                );
            }
            Err(err) => {
                let action = if requested_paused { "pause" } else { "resume" };
                self.push_toast(format!("Failed to {action} server scraping: {err}"), None);
            }
        }
    }

    pub fn is_platform_enabled(&self, platform: Platform) -> bool {
        self.platform_preferences
            .iter()
            .find(|p| p.platform == platform)
            .is_none_or(|p| p.enabled)
    }

    pub fn platform_listing_source(&self, platform: Platform) -> ListingSourceMode {
        if !platform.supports_rss() {
            return ListingSourceMode::HtmlOnly;
        }
        self.platform_preferences
            .iter()
            .find(|p| p.platform == platform)
            .map(|p| p.listing_source_mode.normalized_for(platform))
            .unwrap_or(ListingSourceMode::HtmlOnly)
    }

    pub fn set_platform_listing_source(&mut self, platform: Platform, mode: ListingSourceMode) {
        if !platform.supports_rss() {
            return;
        }
        let normalized = mode.normalized_for(platform);
        if self.platform_listing_source(platform) == normalized {
            return;
        }
        if let Some(pref) = self
            .platform_preferences
            .iter_mut()
            .find(|p| p.platform == platform)
        {
            pref.listing_source_mode = normalized;
        } else {
            self.platform_preferences.push(PlatformPreference {
                platform,
                enabled: true,
                alerts_muted: false,
                listing_source_mode: normalized,
                auto_submit_enabled: false,
                auto_apply_on_arrival_enabled: false,
            });
        }
        if let (Some(engine), Some(rt)) = (&self.engine, &self.tokio_handle) {
            let eng = engine.clone();
            rt.spawn(async move {
                let _ = eng.set_platform_listing_source(platform, normalized).await;
            });
        }
        self.push_toast(
            format!(
                "{} listing source: {}",
                platform.display_name(),
                normalized.display_name()
            ),
            None,
        );
    }

    pub fn is_platform_alerts_muted(&self, platform: Platform) -> bool {
        self.platform_preferences
            .iter()
            .find(|p| p.platform == platform)
            .is_some_and(|p| p.alerts_muted)
    }

    pub fn muted_enabled_platforms_count(&self) -> usize {
        Platform::ALL
            .into_iter()
            .filter(|&p| self.is_platform_enabled(p) && self.is_platform_alerts_muted(p))
            .count()
    }

    pub fn toggle_platform_alerts_muted(&mut self, platform: Platform) {
        let next_muted = !self.is_platform_alerts_muted(platform);
        if let Some(pref) = self
            .platform_preferences
            .iter_mut()
            .find(|p| p.platform == platform)
        {
            pref.alerts_muted = next_muted;
        } else {
            self.platform_preferences.push(PlatformPreference {
                platform,
                enabled: true,
                alerts_muted: next_muted,
                listing_source_mode: ListingSourceMode::HtmlOnly,
                auto_submit_enabled: false,
                auto_apply_on_arrival_enabled: false,
            });
        }
        if let Some(eng) = &self.engine {
            let _ = eng.set_platform_alerts_muted(platform, next_muted);
        }
        self.push_toast(
            format!(
                "{} alerts {}",
                platform.display_name(),
                if next_muted { "muted" } else { "unmuted" }
            ),
            None,
        );
    }

    pub fn toggle_platform_enabled(&mut self, platform: Platform) {
        let next = !self.is_platform_enabled(platform);
        if let Some(pref) = self
            .platform_preferences
            .iter_mut()
            .find(|p| p.platform == platform)
        {
            pref.enabled = next;
        } else {
            self.platform_preferences.push(PlatformPreference {
                platform,
                enabled: next,
                alerts_muted: false,
                listing_source_mode: ListingSourceMode::HtmlOnly,
                auto_submit_enabled: false,
                auto_apply_on_arrival_enabled: false,
            });
        }
        if let (Some(engine), Some(rt)) = (&self.engine, &self.tokio_handle) {
            let eng = engine.clone();
            rt.spawn(async move {
                let _ = eng.set_platform_enabled(platform, next).await;
            });
        }
        self.push_toast(
            format!(
                "{} {}",
                platform.display_name(),
                if next { "enabled" } else { "disabled" }
            ),
            None,
        );
    }

    pub fn is_platform_auto_submit_enabled(&self, platform: Platform) -> bool {
        if !platform.supports_auto_submit() {
            return false;
        }
        self.platform_preferences
            .iter()
            .find(|p| p.platform == platform)
            .is_some_and(|p| p.auto_submit_enabled)
    }

    pub fn toggle_platform_auto_submit_enabled(&mut self, platform: Platform) {
        if !platform.supports_auto_submit() {
            self.push_toast(
                format!(
                    "{} auto-submit is unavailable until live selectors are verified (#48).",
                    platform.display_name()
                ),
                None,
            );
            return;
        }
        let next = !self.is_platform_auto_submit_enabled(platform);
        if let Some(engine) = &self.engine
            && let Err(err) = engine
                .store
                .set_platform_auto_submit_enabled(platform, next)
        {
            self.push_toast(format!("Failed to update auto-submit setting: {err}"), None);
            return;
        }
        if let Some(pref) = self
            .platform_preferences
            .iter_mut()
            .find(|p| p.platform == platform)
        {
            pref.auto_submit_enabled = next;
        } else {
            self.platform_preferences.push(PlatformPreference {
                platform,
                enabled: true,
                alerts_muted: false,
                listing_source_mode: ListingSourceMode::HtmlOnly,
                auto_submit_enabled: next,
                auto_apply_on_arrival_enabled: false,
            });
        }
        self.push_toast(
            format!(
                "{} auto-submit {}",
                platform.display_name(),
                if next { "enabled" } else { "disabled" }
            ),
            None,
        );
    }

    pub fn is_platform_auto_apply_on_arrival_enabled(&self, platform: Platform) -> bool {
        if !platform.supports_auto_submit() {
            return false;
        }
        self.platform_preferences
            .iter()
            .find(|p| p.platform == platform)
            .is_some_and(|p| p.auto_apply_on_arrival_enabled)
    }

    pub fn toggle_platform_auto_apply_on_arrival_enabled(&mut self, platform: Platform) {
        if !platform.supports_auto_submit() {
            self.push_toast(
                format!(
                    "{} auto-apply on arrival is unavailable until live selectors are verified (#48).",
                    platform.display_name()
                ),
                None,
            );
            return;
        }
        let next = !self.is_platform_auto_apply_on_arrival_enabled(platform);
        if let Some(engine) = &self.engine
            && let Err(err) = engine
                .store
                .set_platform_auto_apply_on_arrival_enabled(platform, next)
        {
            self.push_toast(
                format!("Failed to update auto-apply on arrival setting: {err}"),
                None,
            );
            return;
        }
        if let Some(pref) = self
            .platform_preferences
            .iter_mut()
            .find(|p| p.platform == platform)
        {
            pref.auto_apply_on_arrival_enabled = next;
        } else {
            self.platform_preferences.push(PlatformPreference {
                platform,
                enabled: true,
                alerts_muted: false,
                listing_source_mode: ListingSourceMode::HtmlOnly,
                auto_submit_enabled: false,
                auto_apply_on_arrival_enabled: next,
            });
        }
        if let Some(h) = &self.auto_apply_handle {
            h.notify_policy_changed();
        }
        self.push_toast(
            format!(
                "{} auto-apply on arrival {}",
                platform.display_name(),
                if next { "enabled" } else { "disabled" }
            ),
            None,
        );
    }

    pub fn toggle_local_scraper(&mut self, platform: Platform) {
        if !self.is_platform_enabled(platform) {
            return;
        }
        let mode = self.monitoring_mode;
        let next = self
            .local_scrapers
            .iter()
            .find(|e| e.platform == platform)
            .map(|e| !e.enabled)
            .unwrap_or(true);
        if let Some(entry) = self
            .local_scrapers
            .iter_mut()
            .find(|e| e.platform == platform)
        {
            entry.enabled = next;
        }
        if let (Some(engine), Some(rt)) = (&self.engine, &self.tokio_handle) {
            let eng = engine.clone();
            rt.spawn(async move {
                let _ = eng.set_platform_local_scraper(mode, platform, next).await;
                if next {
                    let _ = eng.poll_local_scraper_once(mode, platform).await;
                }
            });
        }
        let msg = if mode == MonitoringMode::Local {
            if next {
                format!("{} enabled locally", platform.display_name())
            } else {
                format!("{} paused locally", platform.display_name())
            }
        } else if next {
            format!("{} switched to local IP", platform.display_name())
        } else {
            format!("{} restored to server", platform.display_name())
        };
        self.push_toast(msg, None);
    }

    // --- Analytics page actions (#17) ---

    /// Opens the Analytics page and triggers a fresh query over the full local archive.
    pub fn open_analytics(&mut self) {
        self.auto_save_settings_on_leave();
        if self.is_filter_draft_dirty() {
            self.open_unsaved_dialog(
                UnsavedEditorKind::FilterProfile,
                PendingAction::SwitchSidebarView(SidebarView::Analytics),
            );
            return;
        }
        if !self.flush_active_note() || !self.flush_active_proposal_note() {
            return;
        }
        self.sidebar_view = SidebarView::Analytics;
        self.cmd_palette_open = false;
        self.filter_menu_id = None;
        self.refresh_analytics();
    }

    /// Removes any disabled or deleted profile IDs from the Analytics selection (#17).
    pub fn sanitize_analytics_profile_selection(&mut self) -> bool {
        let before = self.analytics.profile_ids.len();
        self.analytics
            .profile_ids
            .retain(|&id| self.profiles.iter().any(|p| p.id == id && p.enabled));
        self.analytics.profile_ids.len() != before
    }

    pub fn set_analytics_tab(&mut self, tab: AnalyticsTab) {
        self.analytics.tab = tab;
    }

    pub fn set_analytics_breakdown_dimension(&mut self, dim: BreakdownDimension) {
        self.analytics.breakdown_dimension = dim;
    }

    fn clear_analytics_hovers(&mut self) {
        self.analytics.trend_hover = None;
        self.analytics.budget_hover = None;
        self.analytics.posting_hover = None;
        self.analytics.category_hover = None;
        self.analytics.skill_hover = None;
        self.analytics.speed_hover = None;
        self.analytics.avg_offer_hover = None;
    }

    pub fn toggle_analytics_filter_menu(&mut self) {
        self.analytics.filter_menu_open = !self.analytics.filter_menu_open;
        if !self.analytics.filter_menu_open {
            self.analytics.profiles_dropdown_open = false;
        }
    }

    pub fn toggle_analytics_profiles_dropdown(&mut self) {
        self.analytics.profiles_dropdown_open = !self.analytics.profiles_dropdown_open;
    }

    pub fn analytics_active_filter_count(&self) -> usize {
        usize::from(self.analytics.time_range != AnalyticsTimeRange::Days30)
            + self.analytics.platforms.len()
            + usize::from(self.analytics.scope == AnalyticsScope::Matched)
            + self.analytics.profile_ids.len()
    }

    pub fn clear_analytics_filters(&mut self) {
        self.analytics.time_range = AnalyticsTimeRange::Days30;
        if let Some(eng) = &self.engine {
            let _ = eng
                .store
                .set_analytics_time_range(AnalyticsTimeRange::Days30);
        }
        self.analytics.scope = AnalyticsScope::All;
        self.analytics.platforms.clear();
        self.analytics.profile_ids.clear();
        self.analytics.profiles_search = TextEdit::new("");
        self.analytics.profiles_dropdown_open = false;
        self.clear_analytics_hovers();
        self.refresh_analytics();
    }

    pub fn clear_analytics_profiles(&mut self) {
        if self.analytics.profile_ids.is_empty() {
            return;
        }
        self.analytics.profile_ids.clear();
        self.analytics.trend_hover = None;
        self.refresh_analytics();
    }

    pub fn set_analytics_time_range(&mut self, range: AnalyticsTimeRange) {
        if self.analytics.time_range == range {
            return;
        }
        self.analytics.time_range = range;
        if let Some(eng) = &self.engine {
            let _ = eng.store.set_analytics_time_range(range);
        }
        self.clear_analytics_hovers();
        self.refresh_analytics();
    }

    pub fn set_analytics_scope(&mut self, scope: AnalyticsScope) {
        if self.analytics.scope == scope {
            return;
        }
        self.analytics.scope = scope;
        self.analytics.trend_hover = None;
        self.refresh_analytics();
    }

    pub fn toggle_analytics_profile(&mut self, profile_id: i64) {
        if let Some(pos) = self
            .analytics
            .profile_ids
            .iter()
            .position(|&id| id == profile_id)
        {
            self.analytics.profile_ids.remove(pos);
        } else if self
            .profiles
            .iter()
            .any(|p| p.id == profile_id && p.enabled)
        {
            self.analytics.profile_ids.push(profile_id);
        } else {
            return;
        }
        self.analytics.trend_hover = None;
        self.refresh_analytics();
    }

    pub fn toggle_analytics_platform(&mut self, platform: Platform) {
        if let Some(pos) = self.analytics.platforms.iter().position(|&p| p == platform) {
            self.analytics.platforms.remove(pos);
        } else {
            self.analytics.platforms.push(platform);
        }
        self.clear_analytics_hovers();
        self.refresh_analytics();
    }

    pub fn set_analytics_trend_mode(&mut self, mode: TrendMode) {
        self.analytics.trend_mode = mode;
        self.analytics.trend_hover = None;
    }

    pub fn set_analytics_posting_time_mode(&mut self, mode: PostingTimeMode) {
        self.analytics.posting_time_mode = mode;
        self.analytics.posting_hover = None;
    }

    pub fn sort_analytics_profiles(&mut self, col: &str, dir: SortDir) {
        self.analytics.profile_table_state.set_sort(col, dir);
        sort_profile_pipeline_rows(&mut self.analytics.sorted_profiles, col, dir);
    }

    /// Runs the Analytics aggregate query off the UI thread (when a live `DesktopEngine` is
    /// attached) using a monotonic generation ID so stale results are discarded.
    /// In headless preview mode (no engine), runs the identical SQLite query in memory.
    pub fn refresh_analytics(&mut self) {
        self.sanitize_analytics_profile_selection();
        self.analytics.generation_id = self.analytics.generation_id.wrapping_add(1);
        let gen_id = self.analytics.generation_id;
        let query = AnalyticsQuery {
            range: self.analytics.time_range,
            scope: self.analytics.scope,
            profile_ids: self.analytics.profile_ids.clone(),
            platforms: self.analytics.platforms.clone(),
            timezone: self.analytics_timezone,
            now_utc: Utc::now(),
        };

        if let Some(engine) = self.engine.clone() {
            self.analytics.loading = true;
            self.analytics.error = None;
            let slot = Arc::clone(&self.analytics.async_result);
            self.spawn_blocking_work("radar-analytics", move || {
                let res = engine
                    .store
                    .query_analytics(&query)
                    .map_err(|err| err.to_string());
                *slot.lock().expect("analytics result mutex") = Some((gen_id, res));
                engine.notify_ui_domains(UiDirty::HEALTH);
            });
        } else {
            self.analytics.loading = false;
            let flat_events: Vec<TrackedEvent> = self
                .tracked_events
                .values()
                .flat_map(|v| v.iter().cloned())
                .collect();
            let flat_decisions: Vec<ApplyDecisionRecord> =
                self.apply_decisions.values().cloned().collect();
            let flat_sync_states: Vec<ProposalSyncState> =
                self.proposal_sync_states.values().cloned().collect();
            let extra = AnalyticsExtraInputs {
                proposals: &self.sent_applications,
                drafts: &self.all_drafts,
                tracked_events: &flat_events,
                apply_decisions: &flat_decisions,
                apply_policy: Some(&self.apply_policy),
                prompt_templates: &self.prompt_templates,
                default_templates: &self.default_templates,
                personas: &self.personas,
                sync_states: &flat_sync_states,
            };
            match build_analytics_report_in_memory(&self.jobs, &self.profiles, Some(&extra), &query)
            {
                Ok(report) => {
                    self.analytics.error = None;
                    self.analytics.report = Some(report);
                    self.analytics.sync_table_rows();
                }
                Err(err) => {
                    self.analytics.error = Some(err.to_string());
                }
            }
        }
    }

    /// Drains a completed background Analytics result, discarding it if a newer request
    /// has already advanced `analytics.generation_id`.
    pub fn drain_analytics_async_result(&mut self) -> bool {
        let completed = self
            .analytics
            .async_result
            .lock()
            .expect("analytics result mutex")
            .take();
        let Some((gen_id, res)) = completed else {
            return false;
        };
        if gen_id != self.analytics.generation_id {
            return false;
        }
        self.analytics.loading = false;
        match res {
            Ok(report) => {
                // Keep profile selection synchronized if DB disabled/deleted it mid-flight.
                self.analytics.profile_ids = report.query.profile_ids.clone();
                self.analytics.error = None;
                self.analytics.report = Some(report);
                self.analytics.sync_table_rows();
            }
            Err(err) => {
                self.analytics.error = Some(err);
            }
        }
        true
    }

    /// Populates realistic multi-day archive data for Analytics snapshot scenes.
    pub fn seed_analytics_demo_data(&mut self) {
        self.seed_demo_data();
        let now = Utc::now();
        // Add one disabled profile so the table demonstrates bottom-pinned Disabled rows.
        self.profiles.push(FilterProfile {
            id: 3,
            name: "Legacy WordPress".to_string(),
            enabled: false,
            platforms: vec![Platform::Mostaql],
            categories: Vec::new(),
            allow_missing_category: true,
            project_type_filter: ProjectTypeFilter::All,
            include_keywords: vec!["wordpress".into()],
            include_mode: KeywordMode::Any,
            exclude_keywords: Vec::new(),
            tags: Vec::new(),
            min_budget: None,
            max_budget: None,
            allow_missing_budget: true,
            max_offers: None,
        });

        type DemoSeedRow = (
            i64,
            Platform,
            &'static str,
            Option<(f64, f64, &'static str)>,
            Option<&'static str>,
            &'static str,
            &'static [&'static str],
            bool,
            bool,
            bool,
            bool,
            &'static [i64],
        );
        let extra: &[DemoSeedRow] = &[
            (
                10,
                Platform::Mostaql,
                "2026-01",
                Some((250.0, 500.0, "USD")),
                None,
                "برمجة، تطوير المواقع والتطبيقات",
                &["Rust", "SQLite", "Backend"],
                true,
                true,
                false,
                false,
                &[1],
            ),
            (
                11,
                Platform::Mostaql,
                "2026-02",
                Some((1000.0, 2500.0, "USD")),
                None,
                "برمجة، تطوير المواقع والتطبيقات",
                &["rust", "TypeScript", "API"],
                true,
                false,
                true,
                true,
                &[1],
            ),
            (
                12,
                Platform::Mostaql,
                "2026-03",
                Some((100.0, 250.0, "USD")),
                None,
                "ذكاء اصطناعي وتعلم الآلة",
                &["Python", "LLM", "RAG"],
                true,
                true,
                false,
                false,
                &[2],
            ),
            (
                13,
                Platform::Mostaql,
                "2026-04",
                Some((50.0, 100.0, "USD")),
                None,
                "تصميم، فيديو وصوتيات",
                &["UI/UX", "Figma"],
                false,
                false,
                false,
                false,
                &[],
            ),
            (
                14,
                Platform::Mostaql,
                "2026-05",
                None,
                Some("500 EUR"),
                "برمجة، تطوير المواقع والتطبيقات",
                &["Backend", "Docker"],
                false,
                false,
                false,
                false,
                &[],
            ),
            (
                15,
                Platform::Khamsat,
                "2026-06",
                None,
                None,
                "community_requests",
                &[],
                true,
                true,
                false,
                false,
                &[2],
            ),
            (
                16,
                Platform::Khamsat,
                "2026-07",
                None,
                None,
                "community_requests",
                &[],
                false,
                false,
                false,
                false,
                &[],
            ),
            (
                17,
                Platform::Khamsat,
                "2026-08",
                None,
                None,
                "برمجة",
                &[],
                true,
                true,
                true,
                false,
                &[1, 2],
            ),
            (
                18,
                Platform::Nafezly,
                "2026-09",
                Some((400.0, 800.0, "USD")),
                None,
                "برمجة، تطوير المواقع والتطبيقات",
                &["React", "TypeScript", "SQL"],
                true,
                true,
                false,
                true,
                &[1, 2],
            ),
            (
                19,
                Platform::Nafezly,
                "2026-10",
                Some((150.0, 300.0, "USD")),
                None,
                "تطوير التطبيقات",
                &["Flutter", "REST API"],
                false,
                false,
                false,
                false,
                &[],
            ),
            (
                20,
                Platform::Nafezly,
                "2026-11",
                Some((2600.0, 4000.0, "USD")),
                None,
                "برمجة، تطوير المواقع والتطبيقات",
                &["Rust", "PostgreSQL", "Docker"],
                true,
                true,
                true,
                true,
                &[1, 2],
            ),
            (
                21,
                Platform::Kafiil,
                "2026-12",
                Some((60.0, 90.0, "USD")),
                None,
                "تطوير الويب",
                &["PHP", "Laravel"],
                false,
                false,
                false,
                false,
                &[],
            ),
            (
                22,
                Platform::Kafiil,
                "2026-13",
                Some((200.0, 400.0, "USD")),
                None,
                "قواعد البيانات",
                &["sql", "PostgreSQL", "تحليل بيانات"],
                true,
                false,
                false,
                false,
                &[2],
            ),
            (
                23,
                Platform::Kafiil,
                "2026-14",
                None,
                None,
                "خدمات عامة",
                &[],
                false,
                false,
                false,
                false,
                &[],
            ),
            (
                24,
                Platform::Mostaql,
                "2026-15",
                Some((750.0, 1250.0, "USD")),
                None,
                "ذكاء اصطناعي وتعلم الآلة",
                &["Python", "تحليل البيانات", "SQL"],
                true,
                true,
                false,
                false,
                &[2],
            ),
            (
                25,
                Platform::Mostaql,
                "2026-16",
                Some((20.0, 40.0, "USD")),
                None,
                "كتابة ومحتوى",
                &["Copywriting"],
                false,
                false,
                false,
                true,
                &[],
            ),
        ];

        for (
            idx,
            &(
                id,
                platform,
                ext_id,
                budget,
                budget_raw,
                cat,
                skills,
                matched,
                read,
                bookmarked,
                applied,
                profs,
            ),
        ) in extra.iter().enumerate()
        {
            let days_ago = (idx as i64 * 2) % 27;
            let hours_ago = (idx as i64 * 5) % 22;
            let ts = now - Duration::days(days_ago) - Duration::hours(hours_ago);
            let (bmin, bmax, cur) = match budget {
                Some((lo, hi, c)) => (Some(lo), Some(hi), Some(c.to_string())),
                None if budget_raw.is_some() => (None, None, Some("EUR".to_string())),
                None => (None, None, None),
            };
            self.jobs.push(DesktopJob {
                id,
                server_seq_id: Some(100 + id),
                source: JobSource::Server,
                job: ScrapedJob {
                    platform,
                    external_id: ext_id.to_string(),
                    title: format!("Sample job #{id}"),
                    description: "Sample analytics seed job".to_string(),
                    url: format!("https://example.com/{id}"),
                    budget_min: bmin,
                    budget_max: bmax,
                    currency: cur,
                    budget_raw: budget_raw.map(ToOwned::to_owned),
                    category: Some(cat.to_string()),
                    skills: skills.iter().map(|s| (*s).to_string()).collect(),
                    offers_count: Some((idx % 12) as u32 + 1),
                    offers_count_is_lower_bound: false,
                    project_type: Some(ProjectType::Fixed),
                    renew_every: None,
                    renew_raw: None,
                    duration_raw: None,
                    duration_days: None,
                    project_status: None,
                    client_metrics_json: None,
                    attachments_json: None,
                    last_activity_at: None,
                    agreed_price: None,
                    agreed_duration_days: None,
                    views_count: None,
                    work_started_at: None,
                    completed_at: None,
                    category_id: None,
                    posted_at: Some(ts),
                    posted_raw: None,
                    scraped_at: ts,
                },
                is_read: read,
                is_bookmarked: bookmarked,
                is_applied: applied,
                is_hidden: idx == 3, // include soft-hidden job to reflect real totals
                is_matched: matched,
                matched_profile_ids: profs.to_vec(),
                notification_state: NotificationState::NotMatched,
                detail_status: DetailFetchStatus::Ready,
                detail_fetched_at: Some(ts),
                detail_last_attempt_at: None,
                detail_error: None,
                notes: None,
            });
        }

        // Enrich analytics demo jobs with platform-scoped bid comparison metadata.
        for j in &mut self.jobs {
            match j.job.platform {
                Platform::Mostaql => {
                    let m = radar_core::ClientMetrics {
                        ongoing_communications: radar_core::MetricValue::Value((j.id as u32) % 5),
                        avg_offer_amount: radar_core::MetricValue::Value(
                            180.0 + ((j.id as f64 * 75.0) % 620.0),
                        ),
                        ..radar_core::ClientMetrics::default()
                    };
                    j.job.client_metrics_json = m.to_json_if_non_empty();
                }
                Platform::Kafiil => {
                    let m = radar_core::ClientMetrics {
                        avg_offer_amount: radar_core::MetricValue::Value(
                            90.0 + ((j.id as f64 * 55.0) % 340.0),
                        ),
                        ..radar_core::ClientMetrics::default()
                    };
                    j.job.client_metrics_json = m.to_json_if_non_empty();
                    j.job.agreed_price = Some(120.0 + ((j.id as f64 * 80.0) % 360.0));
                    j.job.agreed_duration_days = Some(3 + ((j.id as u32 * 4) % 18));
                }
                _ => {}
            }
        }

        // Ensure demo proposal #1 has submitted_at >= job #3 posted_at for realistic response speed.
        if let Some(j3_posted) = self
            .jobs
            .iter()
            .find(|j| j.id == 3)
            .and_then(|j| j.job.posted_at)
            && let Some(p1) = self.sent_applications.iter_mut().find(|p| p.id == 1)
        {
            p1.submitted_at = Some(j3_posted + Duration::minutes(12));
        }

        // Seed realistic outcomes across all 6 buckets, platforms, response speeds, and drafts.
        self.sent_applications.extend([
            ProposalRecord {
                id: 101,
                job_id: Some(10),
                platform: Platform::Mostaql,
                external_job_id: Some("2026-01".into()),
                external_bid_id: Some("9101".into()),
                source: ProposalOrigin::Extension,
                project_title: "Rust Backend Sync Service".into(),
                project_url: "https://mostaql.com/project/2026-01".into(),
                status: ProposalStatus::Completed,
                raw_status: Some("مكتمل".into()),
                bid_amount: Some(420.0),
                currency: Some("USD".into()),
                duration_days: Some(8),
                body: Some("Detailed Rust + SQLite delivery plan.".into()),
                notes: None,
                submitted_at: Some(
                    self.jobs
                        .iter()
                        .find(|j| j.id == 10)
                        .and_then(|j| j.job.posted_at)
                        .unwrap_or(now - Duration::days(3))
                        + Duration::minutes(25),
                ),
                last_seen_at: Some(now - Duration::hours(2)),
                is_hidden: false,
                is_pinned: false,
                language: Some("en".into()),
                skills: vec!["Rust".into(), "SQLite".into()],
                category: Some("برمجة، تطوير المواقع والتطبيقات".into()),
                outcome: Some(ProposalOutcome::Won),
                created_at: now - Duration::days(3),
                updated_at: now - Duration::hours(2),
            },
            ProposalRecord {
                id: 102,
                job_id: Some(11),
                platform: Platform::Mostaql,
                external_job_id: Some("2026-02".into()),
                external_bid_id: Some("9102".into()),
                source: ProposalOrigin::Extension,
                project_title: "High-Throughput API Migration".into(),
                project_url: "https://mostaql.com/project/2026-02".into(),
                status: ProposalStatus::Excluded,
                raw_status: Some("مستبعد".into()),
                bid_amount: Some(1450.0),
                currency: Some("USD".into()),
                duration_days: Some(18),
                body: Some("Architecture migration outline.".into()),
                notes: None,
                submitted_at: Some(
                    self.jobs
                        .iter()
                        .find(|j| j.id == 11)
                        .and_then(|j| j.job.posted_at)
                        .unwrap_or(now - Duration::days(5))
                        + Duration::hours(8),
                ),
                last_seen_at: Some(now - Duration::hours(6)),
                is_hidden: false,
                is_pinned: false,
                language: Some("en".into()),
                skills: vec!["Rust".into(), "API".into()],
                category: Some("برمجة، تطوير المواقع والتطبيقات".into()),
                outcome: Some(ProposalOutcome::Lost),
                created_at: now - Duration::days(5),
                updated_at: now - Duration::hours(6),
            },
            ProposalRecord {
                id: 103,
                job_id: Some(12),
                platform: Platform::Mostaql,
                external_job_id: Some("2026-03".into()),
                external_bid_id: Some("9103".into()),
                source: ProposalOrigin::Extension,
                project_title: "RAG Knowledge Assistant".into(),
                project_url: "https://mostaql.com/project/2026-03".into(),
                status: ProposalStatus::Closed,
                raw_status: Some("مغلق".into()),
                bid_amount: Some(190.0),
                currency: Some("USD".into()),
                duration_days: Some(5),
                body: Some("Python RAG pipeline proposal.".into()),
                notes: None,
                submitted_at: Some(
                    self.jobs
                        .iter()
                        .find(|j| j.id == 12)
                        .and_then(|j| j.job.posted_at)
                        .unwrap_or(now - Duration::days(7))
                        + Duration::hours(3),
                ),
                last_seen_at: Some(now - Duration::days(1)),
                is_hidden: false,
                is_pinned: false,
                language: Some("ar".into()),
                skills: vec!["Python".into(), "LLM".into()],
                category: Some("ذكاء اصطناعي وتعلم الآلة".into()),
                outcome: None,
                created_at: now - Duration::days(7),
                updated_at: now - Duration::days(1),
            },
            ProposalRecord {
                id: 104,
                job_id: Some(17),
                platform: Platform::Khamsat,
                external_job_id: Some("2026-08".into()),
                external_bid_id: Some("9104".into()),
                source: ProposalOrigin::Manual,
                project_title: "تطوير سكربت أتمتة".into(),
                project_url: "https://khamsat.com/requests/2026-08".into(),
                status: ProposalStatus::Withdrawn,
                raw_status: Some("منسحب".into()),
                bid_amount: Some(75.0),
                currency: Some("USD".into()),
                duration_days: Some(3),
                body: Some("عرض سريع لتنفيذ السكربت.".into()),
                notes: None,
                submitted_at: Some(
                    self.jobs
                        .iter()
                        .find(|j| j.id == 17)
                        .and_then(|j| j.job.posted_at)
                        .unwrap_or(now - Duration::days(8))
                        + Duration::hours(14),
                ),
                last_seen_at: Some(now - Duration::days(2)),
                is_hidden: false,
                is_pinned: false,
                language: Some("ar".into()),
                skills: vec![],
                category: Some("برمجة".into()),
                outcome: Some(ProposalOutcome::Withdrawn),
                created_at: now - Duration::days(8),
                updated_at: now - Duration::days(2),
            },
            ProposalRecord {
                id: 105,
                job_id: Some(22),
                platform: Platform::Kafiil,
                external_job_id: Some("2026-13".into()),
                external_bid_id: Some("9105".into()),
                source: ProposalOrigin::Extension,
                project_title: "PostgreSQL Reporting Queries".into(),
                project_url: "https://kafiil.com/project/2026-13".into(),
                status: ProposalStatus::Pending,
                raw_status: Some("بانتظار".into()),
                bid_amount: Some(290.0),
                currency: Some("USD".into()),
                duration_days: Some(6),
                body: Some("Indexing and SQL optimization plan.".into()),
                notes: None,
                submitted_at: Some(
                    self.jobs
                        .iter()
                        .find(|j| j.id == 22)
                        .and_then(|j| j.job.posted_at)
                        .unwrap_or(now - Duration::days(4))
                        + Duration::minutes(42),
                ),
                last_seen_at: Some(now - Duration::hours(1)),
                is_hidden: false,
                is_pinned: false,
                language: Some("en".into()),
                skills: vec!["SQL".into(), "PostgreSQL".into()],
                category: Some("قواعد البيانات".into()),
                outcome: None,
                created_at: now - Duration::days(4),
                updated_at: now - Duration::hours(1),
            },
            ProposalRecord {
                id: 106,
                job_id: Some(20),
                platform: Platform::Nafezly,
                external_job_id: Some("2026-11".into()),
                external_bid_id: Some("9106".into()),
                source: ProposalOrigin::Extension,
                project_title: "Dockerized Rust Service".into(),
                project_url: "https://nafezly.com/project/2026-11".into(),
                status: ProposalStatus::Cancelled,
                raw_status: Some("ملغي".into()),
                bid_amount: Some(980.0),
                currency: Some("USD".into()),
                duration_days: Some(14),
                body: Some("End-to-end Rust deployment proposal.".into()),
                notes: None,
                submitted_at: Some(
                    self.jobs
                        .iter()
                        .find(|j| j.id == 20)
                        .and_then(|j| j.job.posted_at)
                        .unwrap_or(now - Duration::days(9))
                        + Duration::days(2),
                ),
                last_seen_at: Some(now - Duration::days(3)),
                is_hidden: false,
                is_pinned: false,
                language: Some("en".into()),
                skills: vec!["Rust".into(), "Docker".into()],
                category: Some("برمجة، تطوير المواقع والتطبيقات".into()),
                outcome: None,
                created_at: now - Duration::days(9),
                updated_at: now - Duration::days(3),
            },
        ]);

        self.all_drafts.extend([
            ProposalDraft {
                id: 101,
                job_id: Some(10),
                platform: Platform::Mostaql,
                external_job_id: Some("2026-01".into()),
                system_prompt_id: Some(1),
                template_id: None,
                prompt_template_id: Some(1),
                draft_text: "Prefilled Rust backend proposal.".into(),
                model_name: Some(DEFAULT_GEMINI_MODEL_ID.into()),
                execution_mode: Some(ExecutionMode::DirectApi),
                provider: Some("gemini".into()),
                prompt_snapshot: None,
                suggested_bid: Some(420.0),
                suggested_days: Some(8),
                currency: Some("USD".into()),
                request_id: None,
                error_reason: None,
                expires_at: None,
                user_edited: false,
                style_example_ids: vec![],
                linter_flags: vec![],
                persona_id: Some("22222222-2222-4222-8222-222222222222".into()),
                persona_name: Some("Rust and Extensions".into()),
                status: DraftStatus::Prefilled,
                created_at: now - Duration::days(3),
                updated_at: now - Duration::days(3),
            },
            ProposalDraft {
                id: 102,
                job_id: Some(11),
                platform: Platform::Mostaql,
                external_job_id: Some("2026-02".into()),
                system_prompt_id: Some(1),
                template_id: None,
                prompt_template_id: Some(2),
                draft_text: "Concise API migration bid.".into(),
                model_name: Some(DEFAULT_GEMINI_MODEL_ID.into()),
                execution_mode: Some(ExecutionMode::WebBridge),
                provider: Some("claude".into()),
                prompt_snapshot: None,
                suggested_bid: Some(1450.0),
                suggested_days: Some(18),
                currency: Some("USD".into()),
                request_id: None,
                error_reason: None,
                expires_at: None,
                user_edited: false,
                style_example_ids: vec![],
                linter_flags: vec![],
                persona_id: Some("22222222-2222-4222-8222-222222222222".into()),
                persona_name: Some("Rust and Extensions".into()),
                status: DraftStatus::Prefilled,
                created_at: now - Duration::days(5),
                updated_at: now - Duration::days(5),
            },
            ProposalDraft {
                id: 103,
                job_id: Some(12),
                platform: Platform::Mostaql,
                external_job_id: Some("2026-03".into()),
                system_prompt_id: Some(1),
                template_id: None,
                prompt_template_id: Some(3),
                draft_text: "Failed RAG draft attempt.".into(),
                model_name: Some(DEFAULT_GEMINI_MODEL_ID.into()),
                execution_mode: Some(ExecutionMode::DirectApi),
                provider: Some("gemini".into()),
                prompt_snapshot: None,
                suggested_bid: None,
                suggested_days: None,
                currency: Some("USD".into()),
                request_id: None,
                error_reason: Some("timeout".into()),
                expires_at: None,
                user_edited: false,
                style_example_ids: vec![],
                linter_flags: vec![],
                persona_id: Some("11111111-1111-4111-8111-111111111111".into()),
                persona_name: Some("Default".into()),
                status: DraftStatus::Failed,
                created_at: now - Duration::days(7),
                updated_at: now - Duration::days(7),
            },
            ProposalDraft {
                id: 104,
                job_id: Some(22),
                platform: Platform::Kafiil,
                external_job_id: Some("2026-13".into()),
                system_prompt_id: Some(1),
                template_id: None,
                prompt_template_id: Some(1),
                draft_text: "Kafiil SQL tuning proposal.".into(),
                model_name: Some(DEFAULT_GEMINI_MODEL_ID.into()),
                execution_mode: Some(ExecutionMode::Prefill),
                provider: Some("gemini".into()),
                prompt_snapshot: None,
                suggested_bid: Some(290.0),
                suggested_days: Some(6),
                currency: Some("USD".into()),
                request_id: None,
                error_reason: None,
                expires_at: None,
                user_edited: false,
                style_example_ids: vec![],
                linter_flags: vec![],
                persona_id: Some("11111111-1111-4111-8111-111111111111".into()),
                persona_name: Some("Default".into()),
                status: DraftStatus::Prefilled,
                created_at: now - Duration::days(4),
                updated_at: now - Duration::days(4),
            },
        ]);

        for (jid, score, tier, decision) in [
            (
                10,
                88,
                ScoreTier::High,
                radar_core::ApplyDecisionKind::Apply,
            ),
            (
                11,
                72,
                ScoreTier::Mid,
                radar_core::ApplyDecisionKind::Review,
            ),
            (
                12,
                84,
                ScoreTier::High,
                radar_core::ApplyDecisionKind::Apply,
            ),
            (22, 58, ScoreTier::Low, radar_core::ApplyDecisionKind::Skip),
            (
                20,
                90,
                ScoreTier::High,
                radar_core::ApplyDecisionKind::Apply,
            ),
        ] {
            self.apply_decisions.insert(
                jid,
                ApplyDecisionRecord {
                    id: jid,
                    job_id: jid,
                    rules_version: 1,
                    profile_version: 1,
                    stage1_passed: true,
                    gate_failures: Vec::new(),
                    score: Some(score),
                    sub_scores: None,
                    score_tier: Some(tier),
                    decision,
                    rationale: None,
                    top_reasons: Vec::new(),
                    risk_flags: Vec::new(),
                    suggested_bid: None,
                    suggested_days: None,
                    model_name: None,
                    job_content_hash: None,
                    thinking_level: None,
                    llm_refined: false,
                    baseline_score: Some(score),
                    baseline_sub_scores: None,
                    baseline_score_tier: Some(tier),
                    baseline_decision: Some(decision),
                    refinement_mode: None,
                    evaluated_at: now - Duration::days(2),
                },
            );
        }

        self.proposal_sync_states.insert(
            Platform::Kafiil,
            ProposalSyncState {
                platform: Platform::Kafiil,
                auth_status: ProposalSyncAuthStatus::Ok,
                last_attempted_at: Some(now - Duration::minutes(20)),
                last_synced_at: Some(now - Duration::minutes(20)),
                last_error: None,
                available_bids: Some(7),
                active_projects_count: Some(0),
                total_bids_count: Some(3),
                waiting_bids_count: Some(1),
                max_bids_limit: Some(10),
                active_projects_is_manual: false,
                quota_fetched_at: Some(now - Duration::minutes(20)),
                quota_warning: None,
            },
        );

        let demo_comms_events = self
            .tracked_events
            .entry("mostaql:2026-01".to_string())
            .or_default();
        for days_ago in [6_i64, 4, 2, 1] {
            demo_comms_events.push(TrackedEvent {
                event_seq_id: 100 + days_ago,
                platform: Platform::Mostaql,
                external_id: "2026-01".into(),
                event_kind: if days_ago == 1 {
                    radar_core::TrackedEventKind::StatusChanged
                } else {
                    radar_core::TrackedEventKind::CommsIncreased
                },
                changed_fields: Vec::new(),
                is_high_signal: true,
                snapshot: TrackedSnapshot {
                    offers_count: Some(6 + (6 - days_ago) as u32),
                    ongoing_communications: Some(1 + (6 - days_ago) as u32),
                    ..Default::default()
                },
                recorded_at: now - Duration::days(days_ago),
                job_title: Some("Rust Backend Sync Service".into()),
            });
        }

        self.open_analytics();
    }

    /// Returns the active `PlatformHealth` record for `plat` and whether local scraping owns it.
    /// Single source of truth shared by the sidebar, Sources tab, notice strip, and health report.
    pub fn platform_health_record(&self, plat: Platform) -> (Option<&PlatformHealth>, bool) {
        let local_entry = self.local_scrapers.iter().find(|e| e.platform == plat);
        let local_on = local_entry.is_some_and(|e| e.enabled);
        let health = if self.monitoring_mode == MonitoringMode::Local || local_on {
            local_entry.map(|e| &e.health)
        } else {
            self.server_health
                .as_ref()
                .and_then(|snap| snap.platforms.iter().find(|h| h.platform == plat))
        };
        (health, local_on)
    }

    /// Resolves the effective `HealthStatus` for `plat` across all monitoring modes.
    /// Single source of truth replacing duplicate logic in `ui/mod.rs` and `ui/settings.rs`.
    pub fn platform_effective_health(&self, plat: Platform) -> HealthStatus {
        if !self.is_platform_enabled(plat) {
            return HealthStatus::Disabled;
        }
        let (health, local_on) = self.platform_health_record(plat);
        match self.monitoring_mode {
            MonitoringMode::Local => {
                if !local_on {
                    HealthStatus::Disabled
                } else if self.local_paused {
                    HealthStatus::Idle
                } else {
                    health.map(|h| h.status).unwrap_or(HealthStatus::Idle)
                }
            }
            MonitoringMode::Radar => {
                if !local_on
                    && matches!(
                        self.connection_state,
                        ServerConnectionState::Connected { .. }
                    )
                    && self
                        .server_health
                        .as_ref()
                        .is_some_and(|snap| !snap.config.is_platform_enabled(plat))
                {
                    return HealthStatus::Disabled;
                }
                health.map(|h| h.status).unwrap_or(HealthStatus::Idle)
            }
        }
    }

    /// Returns unacknowledged coverage warnings, optionally scoped to the active platform filter.
    pub fn unacknowledged_coverage_warnings(
        &self,
        platform_filter: Option<Platform>,
    ) -> Vec<CoverageWarning> {
        Platform::ALL
            .into_iter()
            .filter(|p| platform_filter.is_none_or(|f| f == *p))
            .filter(|p| self.is_platform_enabled(*p))
            .filter_map(|p| {
                self.platform_health_record(p)
                    .0
                    .and_then(|h| h.unacknowledged_coverage_warning())
                    .cloned()
            })
            .collect()
    }

    /// Dismisses the active coverage warning for `platform` immediately in UI state and persists
    /// the acknowledgement to SQLite / `radar-server`.
    pub fn dismiss_coverage_warning(&mut self, platform: Platform) {
        let (_, local_on) = self.platform_health_record(platform);
        if self.monitoring_mode == MonitoringMode::Local || local_on {
            if let Some(entry) = self
                .local_scrapers
                .iter_mut()
                .find(|e| e.platform == platform)
                && let Some(w) = entry.health.coverage_warning.as_mut()
            {
                w.acknowledged = true;
            }
        } else if let Some(snap) = self.server_health.as_mut()
            && let Some(h) = snap.platforms.iter_mut().find(|h| h.platform == platform)
            && let Some(w) = h.coverage_warning.as_mut()
        {
            w.acknowledged = true;
        }
        if let (Some(engine), Some(rt)) = (&self.engine, &self.tokio_handle) {
            let eng = engine.clone();
            rt.spawn(async move {
                let _ = eng.acknowledge_coverage_gap(platform).await;
            });
        }
        self.push_toast(
            format!("{} coverage warning dismissed", platform.display_name()),
            None,
        );
    }

    /// Builds an allowlisted, sanitized health report JSON and copies it via `ClipboardPort`.
    pub fn copy_health_report(&mut self) {
        let platforms: Vec<PlatformHealth> = Platform::ALL
            .into_iter()
            .map(|p| {
                self.platform_health_record(p)
                    .0
                    .cloned()
                    .unwrap_or_else(|| PlatformHealth::new(p))
            })
            .collect();
        match render_sanitized_health_report_json(
            env!("CARGO_PKG_VERSION"),
            self.monitoring_mode,
            Utc::now(),
            &platforms,
        ) {
            Ok(json) => match self.clipboard.copy_text(&json) {
                Ok(()) => self.push_toast("Sanitized health report copied", None),
                Err(err) => self.push_toast(format!("Copy failed: {err}"), None),
            },
            Err(err) => self.push_toast(format!("Health report failed: {err}"), None),
        }
    }
}

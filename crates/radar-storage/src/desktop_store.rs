use crate::proposal_store::table_exists;
use crate::scoring_store::get_apply_policy_conn;
use crate::search::{
    Fts5TableSpec, append_fts5_search_predicates, build_search_text_norm, parse_search_query,
};
use crate::{
    StorageError, ensure_column, ensure_generated_column, fmt_dt, map_sqlite_err,
    open_wal_connection,
};
use chrono::Utc;
use radar_core::{
    AnalyticsTimeRange, AnalyticsTimezone, ApplyAction, BackupCadence, BrowserFallbackConfig,
    CompiledProfile, CoverageWarning, DEFAULT_BACKUP_RETENTION_COUNT, DEFAULT_CLEANUP_CUTOFF_DAYS,
    DEFAULT_HIGH_SCORE_THRESHOLD, DEFAULT_MID_SCORE_THRESHOLD, DEFAULT_MOLI_PATH,
    DEFAULT_MOLI_PROCESS_TIMEOUT_SECS, DEFAULT_MOLI_READINESS_TIMEOUT_SECS,
    DEFAULT_NOTIFICATION_BATCH_THRESHOLD, DEFAULT_TRACKED_EVENT_RETENTION_DAYS, DEFAULT_UI_ZOOM,
    DesktopJob, DetailFetchMeta, DetailFetchStatus, FilterProfile, HealthStatus,
    HistoryAutoPruneSchedule, JobCategory, JobDetailData, JobSource, KeywordMode,
    ListingSourceMode, LocalScraperEntry, MonitoringMode, NotificationClickAction,
    NotificationPreferences, NotificationState, Platform, PlatformHealth, ProjectStatus,
    ProjectType, ProjectTypeFilter, ProxyConfig, ProxyCredentials, ProxyMode, QuietHoursConfig,
    RenewalPeriod, ScrapedJob, ServerJob, ThemeMode, TuningSettings, UpdateChannel,
    clamp_backup_retention_count, clamp_cleanup_cutoff_days, clamp_moli_timeouts,
    clamp_notification_batch_threshold, clamp_tracked_event_retention_days, clamp_ui_zoom,
    evaluate_compiled_profiles, format_utc_secs, merge_detail_non_destructive, normalize_moli_path,
    strip_proxy_credentials, truncate_utc_secs, validate_backup_retention_count,
    validate_cleanup_cutoff_days, validate_moli_timeouts, validate_notification_batch_threshold,
    validate_proxy_url, validate_tracked_event_retention_days, validate_ui_zoom,
    validate_update_server_url,
};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Normalizes a private job or proposal note by trimming outer whitespace and mapping
/// empty/whitespace-only strings to `None` (SQL `NULL`) while preserving internal newlines (#30).
pub fn normalize_note(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Merges a proposal note into a job note:
/// - Both empty -> `None`.
/// - One non-empty -> that normalized note.
/// - Both non-empty -> keep `job_note` unchanged when equal or already containing
///   `proposal_note`; otherwise append `"\n\n---\n" || proposal_note`.
pub fn merge_linked_note(job_note: Option<&str>, proposal_note: Option<&str>) -> Option<String> {
    let j = job_note.and_then(normalize_note);
    let p = proposal_note.and_then(normalize_note);
    match (j, p) {
        (None, None) => None,
        (None, Some(pn)) => Some(pn),
        (Some(jn), None) => Some(jn),
        (Some(jn), Some(pn)) => {
            if jn == pn || jn.contains(&pn) {
                Some(jn)
            } else {
                Some(format!("{jn}\n\n---\n{pn}"))
            }
        }
    }
}

/// Desktop-owned per-platform preferences, kept separate from Local IP fallback and server config.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlatformPreference {
    pub platform: Platform,
    pub enabled: bool,
    pub alerts_muted: bool,
    pub listing_source_mode: ListingSourceMode,
    pub auto_submit_enabled: bool,
    pub auto_apply_on_arrival_enabled: bool,
}

/// Outcome of inserting or non-destructively merging a `ServerJob` during Remote catch-up (#99).
#[derive(Debug, Clone, PartialEq)]
pub enum CatchUpJobOutcome {
    /// Brand-new job row inserted into desktop SQLite.
    Inserted(DesktopJob),
    /// Existing local job row updated with non-empty Stage 2 detail fields or server metadata
    /// without downgrading an existing `DetailFetchStatus::Ready` row.
    Merged(DesktopJob),
    /// Existing local job row already had equivalent or richer details; only `sync_state`
    /// cursor advancement (in `radar` mode) was required.
    Unchanged(DesktopJob),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExistingDetailPolicy {
    /// Remote catch-up: never downgrade a local `DetailFetchStatus::Ready` row and never
    /// overwrite already-populated Ready Stage 2 fields with non-Ready payloads.
    NeverDowngradeReady,
    /// Explicit server refresh (`POST /refresh-detail` or live `ServerEvent::Job`): preserve
    /// local `Ready` against `Failed`/`Unsupported` while still honoring explicit `Deferred`
    /// server responses without clobbering a non-empty description.
    PreserveReadyExceptDeferred,
}

/// Persistent synchronization and monitoring-mode metadata on the desktop client.
#[derive(Debug, Clone, PartialEq)]
pub struct SyncState {
    pub server_base_url: String,
    pub monitoring_mode: MonitoringMode,
    pub local_paused: bool,
    pub local_window_start_eet: String,
    pub local_window_end_eet: String,
    pub last_synced_seq_id: i64,
    pub last_event_seq_id: i64,
    pub alerts_paused: bool,
    pub sidebar_collapsed: bool,
    pub theme_mode: ThemeMode,
    pub moli_enabled: bool,
    pub moli_path: String,
    pub moli_readiness_timeout_secs: u64,
    pub moli_process_timeout_secs: u64,
    pub proxy_mode: ProxyMode,
    pub proxy_custom_url: String,
    pub tracked_alerts_enabled: bool,
    pub health_warnings_enabled: bool,
    pub coverage_gap_os_alerts: bool,
    pub notification_sound_enabled: bool,
    pub tray_unread_badge_enabled: bool,
    pub notification_batch_threshold: u32,
    pub notification_click_action: NotificationClickAction,
    pub mute_low_quality_alerts: bool,
    pub ui_zoom: f32,
    pub start_minimized: bool,
    pub preferred_browser: String,
    pub inbox_auto_mark_read: bool,
    pub inbox_show_deferred_banner: bool,
    pub analytics_timezone: AnalyticsTimezone,
    pub analytics_time_range: AnalyticsTimeRange,
    pub cleanup_cutoff_days: u32,
    pub history_auto_prune_schedule: HistoryAutoPruneSchedule,
    pub last_history_prune_at: Option<chrono::DateTime<Utc>>,
    pub tracked_event_retention_days: u32,
    pub auto_backup_enabled: bool,
    pub backup_cadence: BackupCadence,
    pub backup_retention_count: u32,
    pub backup_dir: String,
    pub last_auto_backup_at: Option<chrono::DateTime<Utc>>,
    pub update_channel: UpdateChannel,
    pub update_auto_check: bool,
    pub update_server_url: String,
    pub tuning: TuningSettings,
    pub default_apply_action: ApplyAction,
    pub app_apply_action: ApplyAction,
    pub notification_apply_action: ApplyAction,
    pub app_apply_auto_submit: bool,
    pub notification_apply_auto_submit: bool,
    pub app_apply_override_rules: bool,
    pub notification_apply_override_rules: bool,
}

impl SyncState {
    /// Resolves the effective automatic backup directory (`backup_dir` when set, else `backups/`
    /// beside `db_path`, #84).
    pub fn effective_backup_dir(&self, db_path: &Path) -> PathBuf {
        let trimmed = self.backup_dir.trim();
        if trimmed.is_empty() {
            crate::data_management::default_backup_dir_for_db(db_path)
        } else {
            PathBuf::from(trimmed)
        }
    }

    /// Builds a normalized [`NotificationPreferences`] snapshot from persisted `sync_state` columns.
    pub fn notification_preferences(&self) -> NotificationPreferences {
        NotificationPreferences {
            tracked_alerts_enabled: self.tracked_alerts_enabled,
            health_warnings_enabled: self.health_warnings_enabled,
            coverage_gap_os_alerts: self.coverage_gap_os_alerts,
            sound_enabled: self.notification_sound_enabled,
            tray_unread_badge_enabled: self.tray_unread_badge_enabled,
            batch_summary_threshold: clamp_notification_batch_threshold(
                self.notification_batch_threshold,
            ),
            default_click_action: self.notification_click_action,
            mute_low_quality_alerts: self.mute_low_quality_alerts,
        }
    }

    /// Builds a normalized [`BrowserFallbackConfig`] from persisted `sync_state` columns.
    pub fn browser_fallback_config(&self) -> BrowserFallbackConfig {
        let (readiness_secs, process_secs) = clamp_moli_timeouts(
            self.moli_readiness_timeout_secs,
            self.moli_process_timeout_secs,
        );
        BrowserFallbackConfig {
            enabled: self.moli_enabled,
            moli_path: PathBuf::from(normalize_moli_path(&self.moli_path)),
            readiness_timeout: Duration::from_secs(readiness_secs),
            process_timeout: Duration::from_secs(process_secs),
        }
    }

    /// Builds a [`ProxyConfig`] combining persisted mode/URL with in-memory `SecretStore`
    /// credentials (never stored in SQLite, #83).
    pub fn proxy_config(&self, credentials: Option<ProxyCredentials>) -> ProxyConfig {
        let custom_url = {
            let trimmed = self.proxy_custom_url.trim();
            (!trimmed.is_empty()).then(|| strip_proxy_credentials(trimmed))
        };
        ProxyConfig {
            mode: self.proxy_mode,
            custom_url,
            custom_credentials: credentials,
            no_proxy: None,
        }
    }
}

/// Inbox query filter used by the desktop UI and tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum JobListFilter {
    #[default]
    Inbox,
    Unread,
    Bookmarked,
    Proposals,
    /// All non-hidden jobs (matched and unmatched).
    AllVisible,
    /// Every stored row including soft-hidden jobs (dry-run & storage checks).
    All,
}

/// Quality tier filter pushed into SQL for Inbox list and filtered tab-count queries (#148).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum JobQualityFilter {
    #[default]
    All,
    High,
    Mid,
    Low,
}

impl JobQualityFilter {
    fn as_tier_str(self) -> Option<&'static str> {
        match self {
            JobQualityFilter::All => None,
            JobQualityFilter::High => Some("high"),
            JobQualityFilter::Mid => Some("mid"),
            JobQualityFilter::Low => Some("low"),
        }
    }
}

/// Sort order pushed into SQL for Inbox list queries (#148).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum JobSortOrder {
    #[default]
    Newest,
    QualityHighFirst,
    QualityLowFirst,
}

/// Tracked watch filter pushed into SQL for Inbox/Tracked queries (#148).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobTrackedFilter {
    /// Active watches (`is_tracked = 1 AND tracking_state != 'stopped'`).
    ActiveOnly {
        with_changes_only: bool,
        unread_only: bool,
    },
    /// Stopped watches (`NOT (is_tracked = 1 AND tracking_state != 'stopped')`).
    StoppedOnly {
        with_changes_only: bool,
        unread_only: bool,
    },
}

/// Opaque row-value keyset cursor for contiguous, duplicate-free pagination (#148).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobPageCursor {
    /// Keyset seek tuple for `ORDER BY sort_ts DESC, id DESC`.
    Newest { sort_ts: String, id: i64 },
    /// Keyset seek tuple for quality-sorted pages (`tier_rank`, `score_key`, `sort_ts`, `id`).
    Quality {
        tier_rank: i64,
        score_key: i64,
        sort_ts: String,
        id: i64,
    },
}

/// Controls whether list rows omit large description/JSON blobs (`ListSummary`) or load full columns (`Full`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum JobRowProjection {
    /// Omits `description`, `client_metrics_json`, `attachments_json`, `skills_json`, and detail-only columns (#148).
    #[default]
    ListSummary,
    /// Loads every `DesktopJob` column (for detail hydration, dry-run, and full-row storage queries).
    Full,
}

/// Structured SQL query for bounded, keyset-paginated job listing and filtered tab counting (#148).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JobListQuery {
    pub filter: JobListFilter,
    /// Empty = all platforms; non-empty = `platform IN (...)`.
    pub platforms: Vec<Platform>,
    /// Optional single sidebar Filter Profile ID (`matched_profile_ids_json` contains this ID).
    pub profile_id: Option<i64>,
    pub project_type: ProjectTypeFilter,
    pub quality_tier: JobQualityFilter,
    pub sort_order: JobSortOrder,
    pub has_note_only: bool,
    pub not_applied_only: bool,
    pub tracked_filter: Option<JobTrackedFilter>,
    /// Optional raw search query (FTS5 trigram + escaped LIKE).
    pub search_query: Option<String>,
    /// Column projection (`ListSummary` omits large description/JSON blobs).
    pub projection: JobRowProjection,
    /// Optional `(high_score_threshold, mid_score_threshold)` overriding stored `apply_policies`.
    pub quality_thresholds: Option<(u8, u8)>,
}

impl JobListQuery {
    /// Returns `true` when any temporary view filter, platform/profile filter, or non-empty search
    /// narrows the Inbox below its base scope.
    pub fn has_inbox_view_filters(&self) -> bool {
        !self.platforms.is_empty()
            || self.profile_id.is_some()
            || self.project_type != ProjectTypeFilter::All
            || self.quality_tier != JobQualityFilter::All
            || self.has_note_only
            || self.tracked_filter.is_some()
            || self
                .search_query
                .as_deref()
                .is_some_and(|s| !parse_search_query(s).is_empty())
    }
}

/// Single bounded page of jobs returned by keyset pagination (#148).
#[derive(Debug, Clone, PartialEq)]
pub struct JobPage {
    pub items: Vec<DesktopJob>,
    pub next_cursor: Option<JobPageCursor>,
    pub has_more: bool,
}

/// Unfiltered base sidebar and Inbox counts computed in one covering-index SQL aggregate (#148).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InboxCounts {
    /// Total jobs in the active Inbox base scope (`is_hidden = 0` [+ `is_matched = 1` when active profiles exist]).
    pub inbox: u32,
    /// Unread jobs in the active Inbox base scope (directly drives sidebar Inbox badge, tray badge, and unfiltered Unread tab pill).
    pub unread: u32,
    /// Visible bookmarked jobs (`is_hidden = 0 AND is_bookmarked = 1`).
    pub bookmarked: u32,
    /// Visible jobs with a non-empty private note (`is_hidden = 0 AND has_note = 1`).
    pub job_notes: u32,
}

/// `(inbox, unread)` counts for the Inbox tab pills, optionally narrowed by temporary view filters or search (#148).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InboxTabCounts {
    pub inbox: u32,
    pub unread: u32,
}

/// Shared SQL base-scope predicate reused across tab counts, `list_jobs`, search, and future bulk updates (#148).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InboxBaseScope {
    /// `0` enabled filter profiles: `is_hidden = 0`.
    AllVisible,
    /// `>0` enabled filter profiles: `is_hidden = 0 AND is_matched = 1`.
    MatchedVisible,
}

impl InboxBaseScope {
    pub(crate) fn resolve(conn: &Connection) -> Result<Self, StorageError> {
        if has_active_filter_profiles_conn(conn)? {
            Ok(Self::MatchedVisible)
        } else {
            Ok(Self::AllVisible)
        }
    }

    pub(crate) fn push_sql(self, prefix: &str, clauses: &mut Vec<String>) {
        clauses.push(format!("{prefix}is_hidden = 0"));
        if matches!(self, Self::MatchedVisible) {
            clauses.push(format!("{prefix}is_matched = 1"));
        }
    }
}

const JOBS_FTS_SPEC: Fts5TableSpec<'static> = Fts5TableSpec {
    table_prefix: "j.",
    rowid_col: "id",
    norm_col: "search_text_norm",
    platform_col: "platform",
    fts_table: "jobs_fts",
};

const FTS_BACKFILL_BATCH_SIZE: usize = 200;

/// Latest desktop SQLite `PRAGMA user_version`. Keep in sync with the highest migration in
/// `DesktopStore::init_connection` so existing databases always run newly added migrations.
pub const CURRENT_DESKTOP_SCHEMA_VERSION: i64 = 44;

/// Local desktop SQLite (WAL mode) repository mirroring synced/fallback jobs,
/// filter profiles, quiet hours, local fallback config, and v2 drafting tables:
/// `proposals`, `prompt_templates`, `system_prompts`, `drafts`, and `ai_settings`.
#[derive(Clone)]
pub struct DesktopStore {
    pub(crate) conn: Arc<Mutex<Connection>>,
    pub(crate) path: PathBuf,
}

impl Drop for DesktopStore {
    fn drop(&mut self) {
        if Arc::strong_count(&self.conn) == 1
            && let Ok(conn) = self.conn.lock()
        {
            let _ = conn.execute_batch("PRAGMA optimize;");
        }
    }
}

impl DesktopStore {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StorageError> {
        let path_buf = path.as_ref().to_path_buf();
        let conn = open_wal_connection(&path_buf)?;
        let conn = Self::init_connection(conn, &path_buf)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            path: path_buf,
        })
    }

    pub fn db_path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn init_connection(
        mut conn: Connection,
        path: &Path,
    ) -> Result<Connection, StorageError> {
        // Detect corrupt B-tree/index pages early before reading user_version or running
        // migrations (#84). SQLITE_NOTADB / SQLITE_CORRUPT errors on open are already mapped
        // to `StorageError::DatabaseCorrupt` in `open_wal_connection`.
        let quick_check: String = conn
            .query_row("PRAGMA quick_check(1);", [], |r| r.get(0))
            .map_err(|e| map_sqlite_err(path, e))?;
        if !quick_check.trim().eq_ignore_ascii_case("ok") {
            return Err(StorageError::DatabaseCorrupt {
                path: path.to_path_buf(),
                reason: format!("PRAGMA quick_check(1) returned: {quick_check}"),
            });
        }

        // Fast path for already-migrated databases: 1 PRAGMA check + O(1) partial-indexed
        // timestamp guard instead of re-running 6 CREATE TABLEs, 3 PRAGMA table_infos,
        // 6 INSERT OR IGNOREs, and migration version checks on every startup.
        let current_ver: i64 = conn
            .query_row("PRAGMA user_version;", [], |r| r.get(0))
            .map_err(|e| map_sqlite_err(path, e))?;
        if current_ver >= CURRENT_DESKTOP_SCHEMA_VERSION {
            crate::analytics::normalize_job_timestamps(&mut conn)?;
            conn.execute_batch("PRAGMA optimize=0x10002;")
                .map_err(|e| map_sqlite_err(path, e))?;
            return Ok(conn);
        }

        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS jobs (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                server_seq_id INTEGER,
                source TEXT NOT NULL,
                platform TEXT NOT NULL,
                external_id TEXT NOT NULL,
                title TEXT NOT NULL,
                description TEXT NOT NULL,
                url TEXT NOT NULL,
                budget_min REAL,
                budget_max REAL,
                currency TEXT,
                category TEXT,
                skills_json TEXT NOT NULL,
                offers_count INTEGER,
                posted_at TEXT,
                posted_raw TEXT,
                scraped_at TEXT NOT NULL,
                is_read INTEGER NOT NULL DEFAULT 0,
                is_bookmarked INTEGER NOT NULL DEFAULT 0,
                is_applied INTEGER NOT NULL DEFAULT 0,
                is_hidden INTEGER NOT NULL DEFAULT 0,
                is_matched INTEGER NOT NULL DEFAULT 0,
                matched_profile_ids_json TEXT NOT NULL DEFAULT '[]',
                notification_state TEXT NOT NULL DEFAULT 'not_matched',
                search_text_norm TEXT NOT NULL DEFAULT '',
                notes TEXT,
                UNIQUE(platform, external_id)
            );
            CREATE INDEX IF NOT EXISTS idx_desktop_jobs_seq
                ON jobs(server_seq_id);

            CREATE TABLE IF NOT EXISTS sync_state (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                server_base_url TEXT NOT NULL DEFAULT 'http://100.64.0.1:8787',
                last_synced_seq_id INTEGER NOT NULL DEFAULT 0,
                alerts_paused INTEGER NOT NULL DEFAULT 0,
                sidebar_collapsed INTEGER NOT NULL DEFAULT 0,
                theme_mode TEXT NOT NULL DEFAULT 'auto'
            );

            CREATE TABLE IF NOT EXISTS filter_profiles (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                name TEXT NOT NULL,
                enabled INTEGER NOT NULL DEFAULT 1,
                platforms_json TEXT NOT NULL,
                categories_json TEXT NOT NULL DEFAULT '[]',
                allow_missing_category INTEGER NOT NULL DEFAULT 0,
                include_keywords_json TEXT NOT NULL,
                include_mode TEXT NOT NULL DEFAULT 'any',
                exclude_keywords_json TEXT NOT NULL,
                tags_json TEXT NOT NULL,
                min_budget REAL,
                max_budget REAL,
                allow_missing_budget INTEGER NOT NULL DEFAULT 1,
                max_offers INTEGER
            );

            CREATE TABLE IF NOT EXISTS quiet_hours_config (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                enabled INTEGER NOT NULL DEFAULT 1,
                start_eet TEXT NOT NULL DEFAULT '23:00',
                end_eet TEXT NOT NULL DEFAULT '07:00'
            );

            -- Global per-platform preferences (survive MonitoringMode switches)
            CREATE TABLE IF NOT EXISTS platform_preferences (
                platform TEXT PRIMARY KEY,
                enabled INTEGER NOT NULL DEFAULT 1,
                alerts_muted INTEGER NOT NULL DEFAULT 0
            );

            -- Mode-scoped local scraping state & health telemetry (#15, #27)
            CREATE TABLE IF NOT EXISTS local_scraper_state (
                mode TEXT NOT NULL,
                platform TEXT NOT NULL,
                local_ip INTEGER NOT NULL DEFAULT 0,
                status TEXT NOT NULL DEFAULT 'idle',
                last_check_at TEXT,
                last_success_at TEXT,
                last_new_job_at TEXT,
                last_http_status INTEGER,
                consecutive_http_failures INTEGER NOT NULL DEFAULT 0,
                consecutive_zero_parses INTEGER NOT NULL DEFAULT 0,
                backoff_until TEXT,
                last_etag TEXT,
                last_modified TEXT,
                last_error TEXT,
                total_inserted INTEGER NOT NULL DEFAULT 0,
                coverage_warning_json TEXT,
                last_listing_ids_json TEXT,
                PRIMARY KEY (mode, platform)
            );

            -- Reserved v2 tables (`past_proposals` replaced by `proposals`)
            CREATE TABLE IF NOT EXISTS default_templates (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                name TEXT NOT NULL UNIQUE,
                category TEXT,
                body TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS system_prompts (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                name TEXT NOT NULL UNIQUE,
                prompt_text TEXT NOT NULL,
                is_default INTEGER NOT NULL DEFAULT 0,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS drafts (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                job_id INTEGER REFERENCES jobs(id) ON DELETE SET NULL,
                platform TEXT NOT NULL,
                external_job_id TEXT,
                system_prompt_id INTEGER REFERENCES system_prompts(id) ON DELETE SET NULL,
                template_id INTEGER REFERENCES default_templates(id) ON DELETE SET NULL,
                draft_text TEXT NOT NULL,
                model_name TEXT,
                status TEXT NOT NULL DEFAULT 'draft',
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );",
        )?;

        let job_cols = {
            let mut stmt = conn.prepare("PRAGMA table_info(jobs)")?;
            stmt.query_map([], |r| r.get::<_, String>(1))?
                .collect::<Result<Vec<_>, _>>()?
        };
        let has_is_read = job_cols.iter().any(|name| name == "is_read");
        let has_legacy_triage = job_cols.iter().any(|name| name == "triage_status");
        if !has_is_read {
            conn.execute_batch(
                "ALTER TABLE jobs ADD COLUMN is_read INTEGER NOT NULL DEFAULT 0;
                 ALTER TABLE jobs ADD COLUMN is_bookmarked INTEGER NOT NULL DEFAULT 0;
                 ALTER TABLE jobs ADD COLUMN is_applied INTEGER NOT NULL DEFAULT 0;
                 ALTER TABLE jobs ADD COLUMN is_hidden INTEGER NOT NULL DEFAULT 0;",
            )?;
            if has_legacy_triage {
                conn.execute_batch(
                    "UPDATE jobs SET
                        is_read = CASE WHEN triage_status = 'unread' THEN 0 ELSE 1 END,
                        is_bookmarked = CASE WHEN triage_status = 'saved' THEN 1 ELSE 0 END,
                        is_applied = CASE WHEN triage_status = 'applied' THEN 1 ELSE 0 END,
                        is_hidden = CASE WHEN triage_status = 'dismissed' THEN 1 ELSE 0 END;",
                )?;
            }
        }
        conn.execute_batch("DROP INDEX IF EXISTS idx_desktop_jobs_flags;")?;

        let sync_cols = {
            let mut stmt = conn.prepare("PRAGMA table_info(sync_state)")?;
            stmt.query_map([], |r| r.get::<_, String>(1))?
                .collect::<Result<Vec<_>, _>>()?
        };
        if !sync_cols.iter().any(|name| name == "sidebar_collapsed") {
            conn.execute(
                "ALTER TABLE sync_state ADD COLUMN sidebar_collapsed INTEGER NOT NULL DEFAULT 0",
                [],
            )?;
        }
        if !sync_cols.iter().any(|name| name == "theme_mode") {
            conn.execute(
                "ALTER TABLE sync_state ADD COLUMN theme_mode TEXT NOT NULL DEFAULT 'auto'",
                [],
            )?;
        }

        let filter_cols = {
            let mut stmt = conn.prepare("PRAGMA table_info(filter_profiles)")?;
            stmt.query_map([], |r| r.get::<_, String>(1))?
                .collect::<Result<Vec<_>, _>>()?
        };
        if !filter_cols.iter().any(|name| name == "categories_json") {
            conn.execute(
                "ALTER TABLE filter_profiles ADD COLUMN categories_json TEXT NOT NULL DEFAULT '[]'",
                [],
            )?;
        }
        if !filter_cols
            .iter()
            .any(|name| name == "allow_missing_category")
        {
            conn.execute(
                "ALTER TABLE filter_profiles ADD COLUMN allow_missing_category INTEGER NOT NULL DEFAULT 0",
                [],
            )?;
        }

        conn.execute(
            "INSERT OR IGNORE INTO sync_state (id, server_base_url, last_synced_seq_id, alerts_paused, sidebar_collapsed, theme_mode)
             VALUES (1, 'http://100.64.0.1:8787', 0, 0, 0, 'auto')",
            [],
        )?;
        conn.execute(
            "INSERT OR IGNORE INTO quiet_hours_config (id, enabled, start_eet, end_eet)
             VALUES (1, 1, '23:00', '07:00')",
            [],
        )?;
        for platform in Platform::ALL {
            // Seed desktop-owned enabled flags strictly to 1 without reading server_config.
            conn.execute(
                "INSERT OR IGNORE INTO platform_preferences (platform, enabled, alerts_muted)
                 VALUES (?1, 1, 0)",
                params![platform.as_str()],
            )?;
        }

        crate::proposal_store::migrate_proposals_and_ai(&mut conn)?;
        migrate_v3_to_v4(&mut conn)?;
        migrate_v4_to_v5(&mut conn)?;
        migrate_v5_to_v6(&mut conn)?;
        migrate_v6_to_v7(&mut conn)?;
        migrate_v7_to_v8(&mut conn)?;
        crate::tracking_store::migrate_desktop_tracking_v8_to_v9(&mut conn)?;
        migrate_v9_to_v10(&mut conn)?;
        crate::prefill_store::migrate_v10_to_v11(&mut conn)?;
        crate::prefill_store::migrate_v11_to_v12(&mut conn)?;
        crate::prefill_store::migrate_v12_to_v13(&mut conn)?;
        crate::proposal_store::migrate_v13_to_v14(&mut conn)?;
        crate::proposal_store::migrate_v14_to_v15(&mut conn)?;
        crate::persona_store::migrate_v15_to_v16(&mut conn)?;
        crate::scoring_store::migrate_v16_to_v17(&mut conn)?;
        crate::proposal_store::migrate_v17_to_v18(&mut conn)?;
        migrate_v18_to_v19(&mut conn)?;
        migrate_v19_to_v20(&mut conn)?;
        crate::proposal_store::migrate_v20_to_v21(&mut conn)?;
        migrate_v21_to_v22(&mut conn)?;
        crate::scoring_store::migrate_v22_to_v23(&mut conn)?;
        crate::tracking_store::migrate_desktop_tracking_v23_to_v24(&mut conn)?;
        migrate_v24_to_v25(&mut conn)?;
        migrate_v25_to_v26(&mut conn)?;
        crate::scoring_store::migrate_v26_to_v27(&mut conn)?;
        migrate_v27_to_v28(&mut conn)?;
        crate::prefill_store::migrate_v28_to_v30(&mut conn)?;
        migrate_v30_to_v31(&mut conn)?;
        migrate_v31_to_v32(&mut conn)?;
        crate::proposal_store::migrate_v32_to_v33(&mut conn)?;
        migrate_v33_to_v34(&mut conn)?;
        migrate_v34_to_v35(&mut conn)?;
        migrate_v35_to_v36(&mut conn)?;
        migrate_v36_to_v37(&mut conn)?;
        migrate_v37_to_v38(&mut conn)?;
        crate::scoring_store::migrate_v38_to_v39(&mut conn)?;
        crate::apply_rules_store::migrate_v39_to_v40(&mut conn)?;
        crate::apply_rules_store::migrate_v40_to_v41(&mut conn)?;
        crate::apply_rules_store::migrate_v41_to_v42(&mut conn)?;
        crate::scoring_store::migrate_v42_to_v43(&mut conn)?;
        crate::apply_rules_store::migrate_v43_to_v44(&mut conn)?;
        crate::analytics::normalize_job_timestamps(&mut conn)?;
        conn.execute_batch("PRAGMA optimize=0x10002;")
            .map_err(|e| map_sqlite_err(path, e))?;

        Ok(conn)
    }

    pub fn journal_mode(&self) -> Result<String, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let mode: String = conn.query_row("PRAGMA journal_mode;", [], |r| r.get(0))?;
        Ok(mode)
    }

    pub fn table_names(&self) -> Result<Vec<String>, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
        )?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        let mut names = Vec::new();
        for row in rows {
            names.push(row?);
        }
        Ok(names)
    }

    pub fn has_job(&self, platform: Platform, external_id: &str) -> Result<bool, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let mut stmt = conn.prepare_cached(
            "SELECT 1 FROM jobs WHERE platform = ?1 AND external_id = ?2 LIMIT 1",
        )?;
        let found: Option<i64> = stmt
            .query_row(params![platform.as_str(), external_id], |r| r.get(0))
            .optional()?;
        Ok(found.is_some())
    }

    /// Inserts an unseen incoming job and advances `last_synced_seq_id` when `server_seq_id` is present.
    /// Returns `Ok(Some(DesktopJob))` if inserted, or `Ok(None)` if duplicate `(platform, external_id)`
    /// (still advancing `last_synced_seq_id` so overlap from SSE reconnect is not re-fetched).
    #[allow(clippy::too_many_arguments)]
    pub fn insert_incoming_job(
        &self,
        job: &ScrapedJob,
        source: JobSource,
        server_seq_id: Option<i64>,
        matched_profile_ids: &[i64],
        notification_state: NotificationState,
    ) -> Result<Option<DesktopJob>, StorageError> {
        let status = if job.description.trim().is_empty() {
            DetailFetchStatus::Failed
        } else {
            DetailFetchStatus::Ready
        };
        let meta = DetailFetchMeta {
            status,
            fetched_at: (status == DetailFetchStatus::Ready).then_some(job.scraped_at),
            last_attempt_at: None,
            error: None,
        };
        self.insert_incoming_job_with_detail(
            job,
            source,
            server_seq_id,
            matched_profile_ids,
            notification_state,
            &meta,
        )
    }

    /// Inserts an unseen incoming job along with explicit Stage 2 detail-fetch metadata (#29).
    #[allow(clippy::too_many_arguments)]
    pub fn insert_incoming_job_with_detail(
        &self,
        job: &ScrapedJob,
        source: JobSource,
        server_seq_id: Option<i64>,
        matched_profile_ids: &[i64],
        notification_state: NotificationState,
        detail: &DetailFetchMeta,
    ) -> Result<Option<DesktopJob>, StorageError> {
        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let tx = conn.transaction()?;

        if let Some(seq_id) = server_seq_id {
            tx.prepare_cached(
                "UPDATE sync_state
                 SET last_synced_seq_id = MAX(last_synced_seq_id, ?1)
                 WHERE id = 1 AND monitoring_mode = 'radar'",
            )?
            .execute(params![seq_id])?;
        }

        let skills_json = serde_json::to_string(&job.skills)?;
        let matched_json = serde_json::to_string(matched_profile_ids)?;
        let is_matched = !matched_profile_ids.is_empty();
        let search_text_norm = build_search_text_norm(&job.title, &job.description, &job.skills);

        let posted_at = job.posted_at.map(truncate_utc_secs);
        let scraped_at = truncate_utc_secs(job.scraped_at);
        let detail_fetched_at = detail.fetched_at.map(truncate_utc_secs);
        let detail_last_attempt_at = detail.last_attempt_at.map(truncate_utc_secs);

        let changed = tx
            .prepare_cached(
                "INSERT OR IGNORE INTO jobs (
                    server_seq_id, source, platform, external_id, title, description, url,
                    budget_min, budget_max, currency, budget_raw, category, skills_json,
                    offers_count, project_type, renew_every, renew_raw,
                    duration_raw, duration_days, project_status, client_metrics_json,
                    posted_at, posted_raw, scraped_at,
                    is_read, is_bookmarked, is_applied, is_hidden,
                    is_matched, matched_profile_ids_json, notification_state, search_text_norm,
                    detail_status, detail_fetched_at, detail_last_attempt_at, detail_error,
                    attachments_json, last_activity_at, offers_count_is_lower_bound,
                    agreed_price, agreed_duration_days, views_count,
                    work_started_at, completed_at, category_id
                 ) VALUES (
                    ?1, ?2, ?3, ?4, ?5, ?6, ?7,
                    ?8, ?9, ?10, ?11, ?12, ?13,
                    ?14, ?15, ?16, ?17,
                    ?18, ?19, ?20, ?21,
                    ?22, ?23, ?24,
                    0, 0, 0, 0,
                    ?25, ?26, ?27, ?28,
                    ?29, ?30, ?31, ?32,
                    ?33, ?34, ?35,
                    ?36, ?37, ?38,
                    ?39, ?40, ?41
                 )",
            )?
            .execute(params![
                server_seq_id,
                source.as_str(),
                job.platform.as_str(),
                &job.external_id,
                &job.title,
                &job.description,
                &job.url,
                job.budget_min,
                job.budget_max,
                &job.currency,
                &job.budget_raw,
                &job.category,
                skills_json,
                job.offers_count.map(i64::from),
                job.project_type.map(ProjectType::as_str),
                job.renew_every.map(RenewalPeriod::as_str),
                &job.renew_raw,
                &job.duration_raw,
                job.duration_days.map(i64::from),
                job.project_status.map(ProjectStatus::as_str),
                &job.client_metrics_json,
                fmt_dt(posted_at),
                &job.posted_raw,
                format_utc_secs(scraped_at),
                is_matched as i64,
                matched_json,
                notification_state.as_str(),
                search_text_norm,
                detail.status.as_str(),
                fmt_dt(detail_fetched_at),
                fmt_dt(detail_last_attempt_at),
                &detail.error,
                &job.attachments_json,
                fmt_dt(job.last_activity_at.map(truncate_utc_secs)),
                job.offers_count_is_lower_bound as i64,
                job.agreed_price,
                job.agreed_duration_days.map(i64::from),
                job.views_count.map(i64::from),
                fmt_dt(job.work_started_at.map(truncate_utc_secs)),
                fmt_dt(job.completed_at.map(truncate_utc_secs)),
                job.category_id.map(i64::from),
            ])?;

        if changed == 0 {
            tx.commit()?;
            return Ok(None);
        }

        let id = tx.last_insert_rowid();
        let (is_applied, notes) = crate::proposal_store::auto_link_proposals_for_new_job(
            &tx,
            id,
            job.platform,
            &job.external_id,
        )?;
        tx.commit()?;

        let mut persisted_job = job.clone();
        persisted_job.posted_at = posted_at;
        persisted_job.scraped_at = scraped_at;

        Ok(Some(DesktopJob {
            id,
            server_seq_id,
            source,
            job: persisted_job,
            is_read: false,
            is_bookmarked: false,
            is_applied,
            is_hidden: false,
            is_matched,
            matched_profile_ids: matched_profile_ids.to_vec(),
            notification_state,
            detail_status: detail.status,
            detail_fetched_at,
            detail_last_attempt_at,
            detail_error: detail.error.clone(),
            notes,
        }))
    }

    /// Applies non-destructive Stage 2 detail merge rules, updates `detail_*` tracking columns,
    /// and recomputes `search_text_norm` inside the same transaction so `jobs_fts` stays in sync
    /// automatically (#29, #25). Never touches triage flags or notes.
    pub fn update_job_detail(
        &self,
        platform: Platform,
        external_id: &str,
        incoming: Option<&JobDetailData>,
        meta: &DetailFetchMeta,
    ) -> Result<Option<DesktopJob>, StorageError> {
        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let tx = conn.transaction()?;
        let updated = update_job_detail_conn(&tx, platform, external_id, incoming, meta)?;
        tx.commit()?;
        Ok(updated)
    }

    /// Upserts a `ServerJob` (from `ServerEvent::Job` or `POST /refresh-detail`) into desktop
    /// SQLite without overwriting triage flags, match state, or active note edits (#29, #30/#35).
    /// Always advances `sync_state.last_synced_seq_id` in `radar` mode even when the job already
    /// exists locally (#99). Returns `(job, was_inserted)`.
    pub fn upsert_server_job(
        &self,
        sj: &ServerJob,
        source: JobSource,
        matched_profile_ids: &[i64],
        notification_state: NotificationState,
    ) -> Result<(DesktopJob, bool), StorageError> {
        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let tx = conn.transaction()?;

        // Advance cursor even when the job already exists locally (e.g. Local mode or Local IP
        // fallback), strictly frozen outside `radar` mode (#99).
        tx.prepare_cached(
            "UPDATE sync_state
             SET last_synced_seq_id = MAX(last_synced_seq_id, ?1)
             WHERE id = 1 AND monitoring_mode = 'radar'",
        )?
        .execute(params![sj.seq_id])?;

        if let Some(existing) = get_desktop_job_conn(&tx, sj.job.platform, &sj.job.external_id)? {
            let (merged, _changed) = merge_existing_server_job_conn(
                &tx,
                existing,
                sj,
                ExistingDetailPolicy::PreserveReadyExceptDeferred,
            )?;
            tx.commit()?;
            return Ok((merged, false));
        }

        let inserted =
            insert_new_server_job_conn(&tx, sj, source, matched_profile_ids, notification_state)?;
        tx.commit()?;
        Ok((inserted, true))
    }

    /// Inserts an unseen `ServerJob` or non-destructively merges Stage 2 detail fields onto an
    /// existing local job during Remote catch-up without downgrading an existing local
    /// `DetailFetchStatus::Ready` row and without overwriting triage flags, match state,
    /// notification state, or notes (#99). Advances `sync_state.last_synced_seq_id` in `radar`
    /// mode even when the job already exists locally.
    pub fn upsert_catch_up_server_job(
        &self,
        sj: &ServerJob,
        source: JobSource,
        matched_profile_ids: &[i64],
        notification_state: NotificationState,
    ) -> Result<CatchUpJobOutcome, StorageError> {
        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let tx = conn.transaction()?;

        // Freeze `last_synced_seq_id` outside `radar` mode.
        tx.prepare_cached(
            "UPDATE sync_state
             SET last_synced_seq_id = MAX(last_synced_seq_id, ?1)
             WHERE id = 1 AND monitoring_mode = 'radar'",
        )?
        .execute(params![sj.seq_id])?;

        if let Some(existing) = get_desktop_job_conn(&tx, sj.job.platform, &sj.job.external_id)? {
            let (merged, changed) = merge_existing_server_job_conn(
                &tx,
                existing,
                sj,
                ExistingDetailPolicy::NeverDowngradeReady,
            )?;
            tx.commit()?;
            return Ok(if changed {
                CatchUpJobOutcome::Merged(merged)
            } else {
                CatchUpJobOutcome::Unchanged(merged)
            });
        }

        let inserted =
            insert_new_server_job_conn(&tx, sj, source, matched_profile_ids, notification_state)?;
        tx.commit()?;
        Ok(CatchUpJobOutcome::Inserted(inserted))
    }

    /// Single mandated `DesktopStore` write helper that recomputes `search_text_norm` whenever
    /// `title`, `description`, or `skills` changes so `jobs_fts` stays in sync via triggers
    /// (#25 / #29).
    pub fn update_job_searchable_text(
        &self,
        job_id: i64,
        title: &str,
        description: &str,
        skills: &[String],
    ) -> Result<bool, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        update_job_searchable_text_conn(&conn, job_id, title, description, skills)
    }

    pub fn list_jobs(
        &self,
        filter: JobListFilter,
        platform_filter: Option<Platform>,
        limit: usize,
    ) -> Result<Vec<DesktopJob>, StorageError> {
        let query = JobListQuery {
            filter,
            platforms: platform_filter.into_iter().collect(),
            projection: JobRowProjection::Full,
            ..JobListQuery::default()
        };
        Ok(self.list_jobs_page(&query, None, limit)?.items)
    }

    /// Searches the full local desktop archive using external-content FTS5 trigram matching
    /// for 3+ character tokens and escaped `LIKE` filtering for 1-2 character tokens.
    /// Empty normalized queries omit search predicates and return normal view ordering.
    pub fn search_jobs(
        &self,
        filter: JobListFilter,
        platform_filter: Option<Platform>,
        query: &str,
        limit: usize,
    ) -> Result<Vec<DesktopJob>, StorageError> {
        let list_query = JobListQuery {
            filter,
            platforms: platform_filter.into_iter().collect(),
            search_query: Some(query.to_string()),
            projection: JobRowProjection::Full,
            ..JobListQuery::default()
        };
        Ok(self.list_jobs_page(&list_query, None, limit)?.items)
    }

    /// Queries one bounded page of jobs using row-value keyset seeking (`(sort_ts, id) < (?, ?)`),
    /// pushing Inbox/Unread/Bookmarked/Tracked/project-type/quality/search filters into SQL (#148).
    pub fn list_jobs_page(
        &self,
        query: &JobListQuery,
        cursor: Option<&JobPageCursor>,
        limit: usize,
    ) -> Result<JobPage, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        list_jobs_page_conn(&conn, query, cursor, limit)
    }

    /// Returns `EXPLAIN QUERY PLAN` detail lines for the exact SQL executed by `inbox_counts()`.
    pub fn explain_inbox_counts_plan(&self) -> Result<Vec<String>, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let scope = InboxBaseScope::resolve(&conn)?;
        explain_plan_conn(&conn, inbox_counts_sql(scope), &[])
    }

    /// Returns `EXPLAIN QUERY PLAN` detail lines for the exact SQL executed by `list_jobs_page()`.
    pub fn explain_list_jobs_page_plan(
        &self,
        query: &JobListQuery,
        cursor: Option<&JobPageCursor>,
        limit: usize,
    ) -> Result<Vec<String>, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let (sql, bind_params) = build_job_page_sql(&conn, query, cursor, limit)?;
        explain_plan_conn(&conn, &sql, &bind_params)
    }

    /// Returns all non-hidden jobs that have a non-empty private note, ordered newest first,
    /// using the partial index `idx_jobs_visible_notes_sort` (#148).
    pub fn list_jobs_with_notes(&self) -> Result<Vec<DesktopJob>, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let mut stmt = conn.prepare_cached(&format!(
            "SELECT {FULL_JOB_SELECT_COLS}
             FROM jobs j
             WHERE j.is_hidden = 0 AND j.has_note = 1
             ORDER BY j.sort_ts DESC, j.id DESC"
        ))?;
        let rows = stmt.query_map([], row_to_desktop_job)?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(StorageError::from)
    }

    /// Batch-loads full `DesktopJob` records by primary key IDs (e.g. linked draft titles).
    pub fn get_jobs_by_ids(&self, ids: &[i64]) -> Result<BTreeMap<i64, DesktopJob>, StorageError> {
        if ids.is_empty() {
            return Ok(BTreeMap::new());
        }
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let placeholders = std::iter::repeat_n("?", ids.len())
            .collect::<Vec<_>>()
            .join(", ");
        let sql =
            format!("SELECT {FULL_JOB_SELECT_COLS} FROM jobs j WHERE j.id IN ({placeholders})");
        let mut stmt = conn.prepare(&sql)?;
        let params_vec: Vec<rusqlite::types::Value> = ids
            .iter()
            .copied()
            .map(rusqlite::types::Value::Integer)
            .collect();
        let rows = stmt.query_map(rusqlite::params_from_iter(params_vec), row_to_desktop_job)?;
        let mut map = BTreeMap::new();
        for row in rows {
            let job = row?;
            map.insert(job.id, job);
        }
        Ok(map)
    }

    pub fn get_job_by_composite_key(
        &self,
        platform: Platform,
        external_id: &str,
    ) -> Result<Option<DesktopJob>, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        get_desktop_job_conn(&conn, platform, external_id)
    }

    pub fn get_job_by_id(&self, job_id: i64) -> Result<Option<DesktopJob>, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        get_desktop_job_by_id_conn(&conn, job_id)
    }

    /// Saves a normalized private note on a desktop job (`jobs.notes`), returning the stored
    /// `Option<String>` (`None` when cleared/whitespace-only so history cleanup never protects
    /// cleared notes). Never updates `search_text_norm` or `jobs_fts` (#30).
    pub fn set_job_note(&self, job_id: i64, raw: &str) -> Result<Option<String>, StorageError> {
        let normalized = normalize_note(raw);
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let changed = conn.execute(
            "UPDATE jobs SET notes = ?1 WHERE id = ?2",
            params![normalized, job_id],
        )?;
        if changed == 0 {
            return Err(StorageError::NotFound(format!(
                "job {job_id} not found for note update"
            )));
        }
        Ok(normalized)
    }

    pub fn all_jobs_for_dry_run(&self) -> Result<Vec<ScrapedJob>, StorageError> {
        let jobs = self.list_jobs(JobListFilter::AllVisible, None, 2000)?;
        Ok(jobs.into_iter().map(|d| d.job).collect())
    }

    pub fn set_job_read(&self, job_id: i64, read: bool) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE jobs SET is_read = ?1 WHERE id = ?2",
            params![read as i64, job_id],
        )?;
        Ok(())
    }

    pub fn set_job_bookmarked(&self, job_id: i64, bookmarked: bool) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE jobs SET is_bookmarked = ?1 WHERE id = ?2",
            params![bookmarked as i64, job_id],
        )?;
        Ok(())
    }

    pub fn set_job_applied(&self, job_id: i64, applied: bool) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE jobs SET is_applied = ?1 WHERE id = ?2",
            params![applied as i64, job_id],
        )?;
        Ok(())
    }

    pub fn set_job_hidden(&self, job_id: i64, hidden: bool) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE jobs SET is_hidden = ?1 WHERE id = ?2",
            params![hidden as i64, job_id],
        )?;
        Ok(())
    }

    /// Updates `notification_state` for a single job row without touching `is_read`,
    /// `is_matched`, or user triage flags.
    pub fn set_notification_state(
        &self,
        job_id: i64,
        state: NotificationState,
    ) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE jobs SET notification_state = ?1 WHERE id = ?2",
            params![state.as_str(), job_id],
        )?;
        Ok(())
    }

    /// Updates `notification_state` for a batch of job rows atomically without touching
    /// `is_read`, `is_matched`, or user triage flags.
    pub fn set_notification_state_batch(
        &self,
        job_ids: &[i64],
        state: NotificationState,
    ) -> Result<usize, StorageError> {
        if job_ids.is_empty() {
            return Ok(0);
        }
        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let tx = conn.transaction()?;
        let mut updated = 0usize;
        {
            let mut stmt = tx.prepare("UPDATE jobs SET notification_state = ?1 WHERE id = ?2")?;
            let state_str = state.as_str();
            for id in job_ids {
                updated += stmt.execute(params![state_str, id])?;
            }
        }
        tx.commit()?;
        Ok(updated)
    }

    /// Returns `true` when at least one enabled Filter Profile exists locally.
    pub fn has_active_filter_profiles(&self) -> Result<bool, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        has_active_filter_profiles_conn(&conn)
    }

    /// Fetches filter profiles, sync state, and quiet hours under a single DB lock for job ingestion.
    pub fn get_ingestion_context(
        &self,
    ) -> Result<(Vec<FilterProfile>, SyncState, QuietHoursConfig), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let profiles = list_filter_profiles_conn(&conn)?;
        let sync = get_sync_state_conn(&conn)?;
        let quiet = get_quiet_hours_conn(&conn)?;
        Ok((profiles, sync, quiet))
    }

    /// Computes base Inbox, Unread, Bookmarked, and Note counts in one covering-index aggregate
    /// query using `COUNT(*) FILTER (WHERE ...)` (#148).
    pub fn inbox_counts(&self) -> Result<InboxCounts, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        inbox_counts_conn(&conn)
    }

    /// Computes `(inbox, unread)` counts for the Inbox tab pills, applying any temporary view
    /// filters / platform / profile / search predicates in SQL while leaving the base sidebar
    /// badge independent (#148).
    pub fn count_inbox_tabs(&self, query: &JobListQuery) -> Result<InboxTabCounts, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        if !query.has_inbox_view_filters() {
            let base = inbox_counts_conn(&conn)?;
            return Ok(InboxTabCounts {
                inbox: base.inbox,
                unread: base.unread,
            });
        }
        let mut scoped = query.clone();
        scoped.filter = JobListFilter::Inbox;
        let (where_sql, bind_params) = build_job_where_clauses(&conn, &scoped)?;
        let sql = format!(
            "SELECT COUNT(*), COUNT(*) FILTER (WHERE j.is_read = 0)
             FROM jobs j
             {where_sql}"
        );
        let mut stmt = conn.prepare_cached(&sql)?;
        stmt.query_row(rusqlite::params_from_iter(bind_params), |r| {
            Ok(InboxTabCounts {
                inbox: u32::try_from(r.get::<_, i64>(0)?.max(0)).unwrap_or(u32::MAX),
                unread: u32::try_from(r.get::<_, i64>(1)?.max(0)).unwrap_or(u32::MAX),
            })
        })
        .map_err(StorageError::from)
    }

    /// Unfiltered Inbox unread count bound directly to `inbox_counts().unread` (#148).
    pub fn unread_inbox_count(&self) -> Result<u32, StorageError> {
        Ok(self.inbox_counts()?.unread)
    }

    pub fn get_sync_state(&self) -> Result<SyncState, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        get_sync_state_conn(&conn)
    }

    pub fn set_theme_mode(&self, mode: ThemeMode) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE sync_state SET theme_mode = ?1 WHERE id = 1",
            params![mode.as_str()],
        )?;
        Ok(())
    }

    pub fn set_server_base_url(&self, url: &str) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE sync_state SET server_base_url = ?1 WHERE id = 1",
            params![url.trim_end_matches('/')],
        )?;
        Ok(())
    }

    pub fn set_monitoring_mode(&self, mode: MonitoringMode) -> Result<(), StorageError> {
        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let tx = conn.transaction()?;
        tx.execute(
            "UPDATE sync_state SET monitoring_mode = ?1 WHERE id = 1",
            params![mode.as_str()],
        )?;
        // Reset zero-overlap baselines on every mode switch (#27).
        tx.execute(
            "UPDATE local_scraper_state SET last_listing_ids_json = NULL",
            [],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn set_local_paused(&self, paused: bool) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE sync_state SET local_paused = ?1 WHERE id = 1",
            params![paused as i64],
        )?;
        Ok(())
    }

    pub fn set_local_window(
        &self,
        window_start_eet: &str,
        window_end_eet: &str,
    ) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE sync_state SET local_window_start_eet = ?1, local_window_end_eet = ?2 WHERE id = 1",
            params![window_start_eet, window_end_eet],
        )?;
        Ok(())
    }

    pub fn set_moli_settings(
        &self,
        enabled: bool,
        moli_path: &str,
        readiness_timeout_secs: u64,
        process_timeout_secs: u64,
    ) -> Result<(), StorageError> {
        validate_moli_timeouts(readiness_timeout_secs, process_timeout_secs)
            .map_err(StorageError::Validation)?;
        let normalized_path = normalize_moli_path(moli_path);
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE sync_state
             SET moli_enabled = ?1,
                 moli_path = ?2,
                 moli_readiness_timeout_secs = ?3,
                 moli_process_timeout_secs = ?4
             WHERE id = 1",
            params![
                enabled as i64,
                normalized_path,
                readiness_timeout_secs as i64,
                process_timeout_secs as i64,
            ],
        )?;
        Ok(())
    }

    /// Persists outbound proxy mode and credential-free custom proxy URL on `sync_state` (#83).
    ///
    /// Rejects embedded credentials in `custom_url` so proxy auth lives exclusively in `SecretStore`.
    pub fn set_proxy_settings(
        &self,
        mode: ProxyMode,
        custom_url: &str,
    ) -> Result<String, StorageError> {
        let trimmed = custom_url.trim();
        let normalized = if trimmed.is_empty() {
            if mode == ProxyMode::Custom {
                return Err(StorageError::Validation(
                    "Custom proxy URL is required when Custom mode is enabled.".to_string(),
                ));
            }
            String::new()
        } else {
            validate_proxy_url(trimmed).map_err(StorageError::Validation)?
        };
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE sync_state
             SET proxy_mode = ?1,
                 proxy_custom_url = ?2
             WHERE id = 1",
            params![mode.as_str(), normalized],
        )?;
        Ok(normalized)
    }

    pub fn set_alerts_paused(&self, paused: bool) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE sync_state SET alerts_paused = ?1 WHERE id = 1",
            params![paused as i64],
        )?;
        Ok(())
    }

    /// Persists granular notification delivery and presentation preferences on `sync_state` (#94).
    pub fn set_notification_preferences(
        &self,
        prefs: &NotificationPreferences,
    ) -> Result<(), StorageError> {
        let threshold = validate_notification_batch_threshold(prefs.batch_summary_threshold)
            .map_err(StorageError::Validation)?;
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE sync_state
             SET tracked_alerts_enabled = ?1,
                 health_warnings_enabled = ?2,
                 coverage_gap_os_alerts = ?3,
                 notification_sound_enabled = ?4,
                 tray_unread_badge_enabled = ?5,
                 notification_batch_threshold = ?6,
                 notification_click_action = ?7,
                 mute_low_quality_alerts = ?8
             WHERE id = 1",
            params![
                prefs.tracked_alerts_enabled as i64,
                prefs.health_warnings_enabled as i64,
                prefs.coverage_gap_os_alerts as i64,
                prefs.sound_enabled as i64,
                prefs.tray_unread_badge_enabled as i64,
                i64::from(threshold),
                prefs.default_click_action.as_str(),
                prefs.mute_low_quality_alerts as i64,
            ],
        )?;
        Ok(())
    }

    pub fn set_sidebar_collapsed(&self, collapsed: bool) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE sync_state SET sidebar_collapsed = ?1 WHERE id = 1",
            params![collapsed as i64],
        )?;
        Ok(())
    }

    pub fn set_ui_zoom(&self, zoom: f32) -> Result<f32, StorageError> {
        let validated = validate_ui_zoom(zoom).map_err(StorageError::Validation)?;
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE sync_state SET ui_zoom = ?1 WHERE id = 1",
            params![f64::from(validated)],
        )?;
        Ok(validated)
    }

    pub fn set_start_minimized(&self, enabled: bool) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE sync_state SET start_minimized = ?1 WHERE id = 1",
            params![enabled as i64],
        )?;
        Ok(())
    }

    pub fn set_preferred_browser(&self, browser: &str) -> Result<String, StorageError> {
        let trimmed = browser.trim().to_string();
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE sync_state SET preferred_browser = ?1 WHERE id = 1",
            params![trimmed],
        )?;
        Ok(trimmed)
    }

    pub fn set_inbox_auto_mark_read(&self, enabled: bool) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE sync_state SET inbox_auto_mark_read = ?1 WHERE id = 1",
            params![enabled as i64],
        )?;
        Ok(())
    }

    pub fn set_inbox_show_deferred_banner(&self, enabled: bool) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE sync_state SET inbox_show_deferred_banner = ?1 WHERE id = 1",
            params![enabled as i64],
        )?;
        Ok(())
    }

    pub fn set_analytics_timezone(&self, tz: AnalyticsTimezone) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE sync_state SET analytics_timezone = ?1 WHERE id = 1",
            params![tz.as_str()],
        )?;
        Ok(())
    }

    pub fn set_analytics_time_range(&self, range: AnalyticsTimeRange) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE sync_state SET analytics_time_range = ?1 WHERE id = 1",
            params![range.as_str()],
        )?;
        Ok(())
    }

    pub fn set_cleanup_cutoff_days(&self, days: u32) -> Result<u32, StorageError> {
        let validated = validate_cleanup_cutoff_days(days).map_err(StorageError::Validation)?;
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE sync_state SET cleanup_cutoff_days = ?1 WHERE id = 1",
            params![i64::from(validated)],
        )?;
        Ok(validated)
    }

    pub fn set_history_auto_prune_schedule(
        &self,
        schedule: HistoryAutoPruneSchedule,
    ) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE sync_state SET history_auto_prune_schedule = ?1 WHERE id = 1",
            params![schedule.as_str()],
        )?;
        Ok(())
    }

    pub fn set_last_history_prune_at(&self, at: chrono::DateTime<Utc>) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE sync_state SET last_history_prune_at = ?1 WHERE id = 1",
            params![format_utc_secs(truncate_utc_secs(at))],
        )?;
        Ok(())
    }

    pub fn set_tracked_event_retention_days(&self, days: u32) -> Result<u32, StorageError> {
        let validated =
            validate_tracked_event_retention_days(days).map_err(StorageError::Validation)?;
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE sync_state SET tracked_event_retention_days = ?1 WHERE id = 1",
            params![i64::from(validated)],
        )?;
        Ok(validated)
    }

    /// Reads and clamps persisted Advanced tuning settings from `sync_state.tuning_json` (#96).
    pub fn get_tuning(&self) -> Result<TuningSettings, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        Ok(get_desktop_tuning_conn(&conn))
    }

    /// Clamps and persists Advanced tuning settings into `sync_state.tuning_json` (#96).
    pub fn set_tuning(&self, tuning: &TuningSettings) -> Result<TuningSettings, StorageError> {
        let clamped = tuning.clamped();
        let json = serde_json::to_string(&clamped)?;
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE sync_state SET tuning_json = ?1 WHERE id = 1",
            params![json],
        )?;
        Ok(clamped)
    }

    pub fn set_auto_backup_enabled(&self, enabled: bool) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE sync_state SET auto_backup_enabled = ?1 WHERE id = 1",
            params![enabled as i64],
        )?;
        Ok(())
    }

    pub fn set_backup_cadence(&self, cadence: BackupCadence) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE sync_state SET backup_cadence = ?1 WHERE id = 1",
            params![cadence.as_str()],
        )?;
        Ok(())
    }

    pub fn set_backup_retention_count(&self, count: u32) -> Result<u32, StorageError> {
        let validated = validate_backup_retention_count(count).map_err(StorageError::Validation)?;
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE sync_state SET backup_retention_count = ?1 WHERE id = 1",
            params![i64::from(validated)],
        )?;
        Ok(validated)
    }

    pub fn set_backup_dir(&self, dir: &str) -> Result<String, StorageError> {
        let trimmed = dir.trim().to_string();
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE sync_state SET backup_dir = ?1 WHERE id = 1",
            params![trimmed],
        )?;
        Ok(trimmed)
    }

    pub fn set_last_auto_backup_at(&self, at: chrono::DateTime<Utc>) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE sync_state SET last_auto_backup_at = ?1 WHERE id = 1",
            params![format_utc_secs(truncate_utc_secs(at))],
        )?;
        Ok(())
    }

    pub fn set_update_channel(&self, channel: UpdateChannel) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE sync_state SET update_channel = ?1 WHERE id = 1",
            params![channel.as_str()],
        )?;
        Ok(())
    }

    pub fn set_update_auto_check(&self, enabled: bool) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE sync_state SET update_auto_check = ?1 WHERE id = 1",
            params![enabled as i64],
        )?;
        Ok(())
    }

    pub fn set_update_server_url(&self, raw_url: &str) -> Result<String, StorageError> {
        let normalized = validate_update_server_url(raw_url).map_err(StorageError::Validation)?;
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE sync_state SET update_server_url = ?1 WHERE id = 1",
            params![normalized],
        )?;
        Ok(normalized)
    }

    pub fn get_default_apply_action(&self) -> Result<ApplyAction, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let raw: String = conn.query_row(
            "SELECT default_apply_action FROM sync_state WHERE id = 1",
            [],
            |r| r.get(0),
        )?;
        Ok(ApplyAction::from_str(&raw).unwrap_or(ApplyAction::PrefillTemplate))
    }

    pub fn set_default_apply_action(&self, action: ApplyAction) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE sync_state SET default_apply_action = ?1 WHERE id = 1",
            params![action.as_str()],
        )?;
        Ok(())
    }

    pub fn get_app_apply_action(&self) -> Result<ApplyAction, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let raw: String = conn.query_row(
            "SELECT app_apply_action FROM sync_state WHERE id = 1",
            [],
            |r| r.get(0),
        )?;
        Ok(ApplyAction::from_str(&raw).unwrap_or(ApplyAction::PrefillTemplate))
    }

    pub fn set_app_apply_action(&self, action: ApplyAction) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE sync_state SET app_apply_action = ?1 WHERE id = 1",
            params![action.as_str()],
        )?;
        Ok(())
    }

    pub fn get_notification_apply_action(&self) -> Result<ApplyAction, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let raw: String = conn.query_row(
            "SELECT notification_apply_action FROM sync_state WHERE id = 1",
            [],
            |r| r.get(0),
        )?;
        Ok(ApplyAction::from_str(&raw).unwrap_or(ApplyAction::PrefillTemplate))
    }

    pub fn set_notification_apply_action(&self, action: ApplyAction) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE sync_state SET notification_apply_action = ?1 WHERE id = 1",
            params![action.as_str()],
        )?;
        Ok(())
    }

    pub fn get_app_apply_auto_submit(&self) -> Result<bool, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let raw: i64 = conn.query_row(
            "SELECT app_apply_auto_submit FROM sync_state WHERE id = 1",
            [],
            |r| r.get(0),
        )?;
        Ok(raw != 0)
    }

    pub fn set_app_apply_auto_submit(&self, enabled: bool) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE sync_state SET app_apply_auto_submit = ?1 WHERE id = 1",
            params![enabled as i64],
        )?;
        Ok(())
    }

    pub fn get_notification_apply_auto_submit(&self) -> Result<bool, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let raw: i64 = conn.query_row(
            "SELECT notification_apply_auto_submit FROM sync_state WHERE id = 1",
            [],
            |r| r.get(0),
        )?;
        Ok(raw != 0)
    }

    pub fn set_notification_apply_auto_submit(&self, enabled: bool) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE sync_state SET notification_apply_auto_submit = ?1 WHERE id = 1",
            params![enabled as i64],
        )?;
        Ok(())
    }

    pub fn get_app_apply_override_rules(&self) -> Result<bool, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let raw: i64 = conn.query_row(
            "SELECT app_apply_override_rules FROM sync_state WHERE id = 1",
            [],
            |r| r.get(0),
        )?;
        Ok(raw != 0)
    }

    pub fn set_app_apply_override_rules(&self, enabled: bool) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE sync_state SET app_apply_override_rules = ?1 WHERE id = 1",
            params![enabled as i64],
        )?;
        Ok(())
    }

    pub fn get_notification_apply_override_rules(&self) -> Result<bool, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let raw: i64 = conn.query_row(
            "SELECT notification_apply_override_rules FROM sync_state WHERE id = 1",
            [],
            |r| r.get(0),
        )?;
        Ok(raw != 0)
    }

    pub fn set_notification_apply_override_rules(&self, enabled: bool) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE sync_state SET notification_apply_override_rules = ?1 WHERE id = 1",
            params![enabled as i64],
        )?;
        Ok(())
    }

    /// Flushes WAL pages into the main database file (`PRAGMA wal_checkpoint(TRUNCATE)`) and
    /// releases the on-disk SQLite file handle by replacing the guarded connection with an
    /// in-memory connection (#107). Call strictly during shutdown right before spawning an
    /// out-of-process `--apply-update` supervisor handoff.
    pub fn checkpoint_and_close(&self) -> Result<(), StorageError> {
        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let _ = conn.execute_batch("PRAGMA optimize;");
        let checkpoint_res = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
        let placeholder = Connection::open_in_memory()?;
        let old_conn = std::mem::replace(&mut *conn, placeholder);
        drop(old_conn);
        checkpoint_res?;
        Ok(())
    }

    /// Resets remote sync cursors to `0` (used after restoring a backup so catch-up replays
    /// silently and deduplicates by `(platform, external_id)`, #84).
    pub fn reset_sync_cursors(&self) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE sync_state SET last_synced_seq_id = 0, last_event_seq_id = 0 WHERE id = 1",
            [],
        )?;
        Ok(())
    }

    /// Advances `last_synced_seq_id` monotonically without inserting a job row
    /// (used when dropping incoming jobs for disabled platforms).
    /// Frozen outside `MonitoringMode::Radar`.
    pub fn advance_last_synced_seq_id(&self, seq_id: i64) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE sync_state
             SET last_synced_seq_id = MAX(last_synced_seq_id, ?1)
             WHERE id = 1 AND monitoring_mode = 'radar'",
            params![seq_id],
        )?;
        Ok(())
    }

    /// Advances `last_event_seq_id` monotonically.
    /// Frozen outside `MonitoringMode::Radar`.
    pub fn advance_last_event_seq_id(&self, seq_id: i64) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE sync_state
             SET last_event_seq_id = MAX(last_event_seq_id, ?1)
             WHERE id = 1 AND monitoring_mode = 'radar'",
            params![seq_id],
        )?;
        Ok(())
    }

    /// Lists desktop-owned preferences for all four platforms in canonical order.
    pub fn list_platform_preferences(&self) -> Result<Vec<PlatformPreference>, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let mut stmt = conn.prepare_cached(
            "SELECT platform, enabled, alerts_muted, listing_source_mode, auto_submit_enabled, auto_apply_on_arrival_enabled FROM platform_preferences",
        )?;
        let stored = stmt
            .query_map([], |r| {
                let raw: String = r.get(0)?;
                let platform = Platform::from_str(&raw).map_err(|err| {
                    rusqlite::Error::FromSqlConversionFailure(
                        0,
                        rusqlite::types::Type::Text,
                        Box::new(std::io::Error::new(std::io::ErrorKind::InvalidData, err)),
                    )
                })?;
                let mode_raw: String = r.get(3)?;
                let listing_source_mode = ListingSourceMode::from_str(&mode_raw)
                    .unwrap_or(ListingSourceMode::HtmlOnly)
                    .normalized_for(platform);
                let auto_submit_enabled =
                    platform.supports_auto_submit() && r.get::<_, i64>(4)? != 0;
                let auto_apply_on_arrival_enabled =
                    platform.supports_auto_submit() && r.get::<_, i64>(5)? != 0;
                Ok(PlatformPreference {
                    platform,
                    enabled: r.get::<_, i64>(1)? != 0,
                    alerts_muted: r.get::<_, i64>(2)? != 0,
                    listing_source_mode,
                    auto_submit_enabled,
                    auto_apply_on_arrival_enabled,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let mut out = Vec::with_capacity(Platform::ALL.len());
        for platform in Platform::ALL {
            if let Some(pref) = stored.iter().find(|p| p.platform == platform).copied() {
                out.push(pref);
            } else {
                out.push(PlatformPreference {
                    platform,
                    enabled: true,
                    alerts_muted: false,
                    listing_source_mode: ListingSourceMode::HtmlOnly,
                    auto_submit_enabled: false,
                    auto_apply_on_arrival_enabled: false,
                });
            }
        }
        Ok(out)
    }

    /// Returns whether background arrival auto-apply is enabled for `platform` (always `false` on Khamsat until `#48`).
    pub fn is_platform_auto_apply_on_arrival_enabled(
        &self,
        platform: Platform,
    ) -> Result<bool, StorageError> {
        if !platform.supports_auto_submit() {
            return Ok(false);
        }
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let mut stmt = conn.prepare_cached(
            "SELECT auto_apply_on_arrival_enabled FROM platform_preferences WHERE platform = ?1",
        )?;
        let val: Option<i64> = stmt
            .query_row(params![platform.as_str()], |r| r.get(0))
            .optional()?;
        Ok(val.is_some_and(|v| v != 0))
    }

    /// Persists the per-platform arrival auto-apply toggle (`#167`).
    /// Rejects enabling Khamsat until `#48` verifies live selectors.
    pub fn set_platform_auto_apply_on_arrival_enabled(
        &self,
        platform: Platform,
        enabled: bool,
    ) -> Result<(), StorageError> {
        if enabled && !platform.supports_auto_submit() {
            return Err(StorageError::Validation(format!(
                "{} auto-apply is unavailable until live selectors are verified (#48).",
                platform.display_name()
            )));
        }
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "INSERT INTO platform_preferences (platform, enabled, alerts_muted, auto_apply_on_arrival_enabled)
             VALUES (?1, 1, 0, ?2)
             ON CONFLICT(platform) DO UPDATE SET auto_apply_on_arrival_enabled = excluded.auto_apply_on_arrival_enabled",
            params![platform.as_str(), enabled as i64],
        )?;
        Ok(())
    }

    /// Returns whether guarded auto-submit is enabled for `platform` (always `false` on Khamsat until `#48`).
    pub fn is_platform_auto_submit_enabled(
        &self,
        platform: Platform,
    ) -> Result<bool, StorageError> {
        if !platform.supports_auto_submit() {
            return Ok(false);
        }
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let mut stmt = conn.prepare_cached(
            "SELECT auto_submit_enabled FROM platform_preferences WHERE platform = ?1",
        )?;
        let val: Option<i64> = stmt
            .query_row(params![platform.as_str()], |r| r.get(0))
            .optional()?;
        Ok(val.is_some_and(|v| v != 0))
    }

    /// Persists the per-platform guarded auto-submit toggle (`#166`).
    /// Rejects enabling Khamsat until `#48` verifies live selectors.
    pub fn set_platform_auto_submit_enabled(
        &self,
        platform: Platform,
        enabled: bool,
    ) -> Result<(), StorageError> {
        if enabled && !platform.supports_auto_submit() {
            return Err(StorageError::Validation(format!(
                "{} auto-submit is unavailable until live selectors are verified (#48).",
                platform.display_name()
            )));
        }
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "INSERT INTO platform_preferences (platform, enabled, alerts_muted, auto_submit_enabled)
             VALUES (?1, 1, 0, ?2)
             ON CONFLICT(platform) DO UPDATE SET auto_submit_enabled = excluded.auto_submit_enabled",
            params![platform.as_str(), enabled as i64],
        )?;
        Ok(())
    }

    /// Returns the persisted Stage 1 listing source mode for `platform` (#82).
    pub fn get_platform_listing_source(
        &self,
        platform: Platform,
    ) -> Result<ListingSourceMode, StorageError> {
        if !platform.supports_rss() {
            return Ok(ListingSourceMode::HtmlOnly);
        }
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let mut stmt = conn.prepare_cached(
            "SELECT listing_source_mode FROM platform_preferences WHERE platform = ?1",
        )?;
        let val: Option<String> = stmt
            .query_row(params![platform.as_str()], |r| r.get(0))
            .optional()?;
        Ok(val
            .as_deref()
            .and_then(|s| ListingSourceMode::from_str(s).ok())
            .unwrap_or(ListingSourceMode::HtmlOnly)
            .normalized_for(platform))
    }

    /// Persists the Stage 1 listing source mode for `platform` without modifying `enabled`,
    /// `alerts_muted`, or local scraper telemetry (#82).
    pub fn set_platform_listing_source(
        &self,
        platform: Platform,
        mode: ListingSourceMode,
    ) -> Result<(), StorageError> {
        let normalized = mode.normalized_for(platform);
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "INSERT INTO platform_preferences (platform, enabled, alerts_muted, listing_source_mode)
             VALUES (?1, 1, 0, ?2)
             ON CONFLICT(platform) DO UPDATE SET listing_source_mode = excluded.listing_source_mode",
            params![platform.as_str(), normalized.as_str()],
        )?;
        Ok(())
    }

    /// Returns whether `platform` is enabled on desktop (defaults to `true` if row is absent).
    pub fn is_platform_enabled(&self, platform: Platform) -> Result<bool, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let mut stmt =
            conn.prepare_cached("SELECT enabled FROM platform_preferences WHERE platform = ?1")?;
        let val: Option<i64> = stmt
            .query_row(params![platform.as_str()], |r| r.get(0))
            .optional()?;
        Ok(val.is_none_or(|v| v != 0))
    }

    /// Persists the desktop-owned `enabled` flag for `platform` without modifying Local IP,
    /// `alerts_muted`, `jobs`, or `filter_profiles`.
    pub fn set_platform_enabled(
        &self,
        platform: Platform,
        enabled: bool,
    ) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "INSERT INTO platform_preferences (platform, enabled, alerts_muted)
             VALUES (?1, ?2, 0)
             ON CONFLICT(platform) DO UPDATE SET enabled = excluded.enabled",
            params![platform.as_str(), enabled as i64],
        )?;
        Ok(())
    }

    /// Returns whether desktop job alerts for `platform` are muted (defaults to `false` if absent).
    pub fn is_platform_alerts_muted(&self, platform: Platform) -> Result<bool, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let mut stmt = conn
            .prepare_cached("SELECT alerts_muted FROM platform_preferences WHERE platform = ?1")?;
        let val: Option<i64> = stmt
            .query_row(params![platform.as_str()], |r| r.get(0))
            .optional()?;
        Ok(val.is_some_and(|v| v != 0))
    }

    /// Persists the desktop-owned `alerts_muted` flag for `platform` without modifying `enabled`,
    /// local scraper state, `jobs`, or `filter_profiles`.
    pub fn set_platform_alerts_muted(
        &self,
        platform: Platform,
        muted: bool,
    ) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "INSERT INTO platform_preferences (platform, enabled, alerts_muted)
             VALUES (?1, 1, ?2)
             ON CONFLICT(platform) DO UPDATE SET alerts_muted = excluded.alerts_muted",
            params![platform.as_str(), muted as i64],
        )?;
        Ok(())
    }

    /// Returns all platforms whose desktop job alerts are currently muted, in canonical order.
    pub fn muted_alert_platforms(&self) -> Result<Vec<Platform>, StorageError> {
        let prefs = self.list_platform_preferences()?;
        Ok(prefs
            .into_iter()
            .filter(|p| p.alerts_muted)
            .map(|p| p.platform)
            .collect())
    }

    pub fn list_filter_profiles(&self) -> Result<Vec<FilterProfile>, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        list_filter_profiles_conn(&conn)
    }

    pub fn create_filter_profile(&self, p: &FilterProfile) -> Result<FilterProfile, StorageError> {
        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO filter_profiles (
                name, enabled, platforms_json, categories_json, allow_missing_category,
                project_type_filter, include_keywords_json, include_mode, exclude_keywords_json,
                tags_json, min_budget, max_budget, allow_missing_budget, max_offers
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![
                p.name,
                p.enabled as i64,
                serde_json::to_string(&p.platforms)?,
                serde_json::to_string(&p.categories)?,
                p.allow_missing_category as i64,
                p.project_type_filter.as_str(),
                serde_json::to_string(&p.include_keywords)?,
                p.include_mode.as_str(),
                serde_json::to_string(&p.exclude_keywords)?,
                serde_json::to_string(&p.tags)?,
                p.min_budget,
                p.max_budget,
                p.allow_missing_budget as i64,
                p.max_offers.map(i64::from),
            ],
        )?;
        let mut saved = p.clone();
        saved.id = tx.last_insert_rowid();
        reevaluate_all_jobs_conn(&tx)?;
        tx.commit()?;
        Ok(saved)
    }

    pub fn update_filter_profile(&self, p: &FilterProfile) -> Result<(), StorageError> {
        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let tx = conn.transaction()?;
        tx.execute(
            "UPDATE filter_profiles SET
                name = ?1, enabled = ?2, platforms_json = ?3, categories_json = ?4,
                allow_missing_category = ?5, project_type_filter = ?6,
                include_keywords_json = ?7, include_mode = ?8, exclude_keywords_json = ?9,
                tags_json = ?10, min_budget = ?11, max_budget = ?12,
                allow_missing_budget = ?13, max_offers = ?14
             WHERE id = ?15",
            params![
                p.name,
                p.enabled as i64,
                serde_json::to_string(&p.platforms)?,
                serde_json::to_string(&p.categories)?,
                p.allow_missing_category as i64,
                p.project_type_filter.as_str(),
                serde_json::to_string(&p.include_keywords)?,
                p.include_mode.as_str(),
                serde_json::to_string(&p.exclude_keywords)?,
                serde_json::to_string(&p.tags)?,
                p.min_budget,
                p.max_budget,
                p.allow_missing_budget as i64,
                p.max_offers.map(i64::from),
                p.id,
            ],
        )?;
        reevaluate_all_jobs_conn(&tx)?;
        tx.commit()?;
        Ok(())
    }

    pub fn delete_filter_profile(&self, id: i64) -> Result<(), StorageError> {
        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM filter_profiles WHERE id = ?1", params![id])?;
        reevaluate_all_jobs_conn(&tx)?;
        tx.commit()?;
        Ok(())
    }

    pub fn get_quiet_hours(&self) -> Result<QuietHoursConfig, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        get_quiet_hours_conn(&conn)
    }

    pub fn update_quiet_hours(&self, cfg: &QuietHoursConfig) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE quiet_hours_config SET enabled = ?1, start_eet = ?2, end_eet = ?3 WHERE id = 1",
            params![cfg.enabled as i64, cfg.start_eet, cfg.end_eet],
        )?;
        Ok(())
    }

    pub fn get_local_scraper_health(
        &self,
        mode: MonitoringMode,
        platform: Platform,
    ) -> Result<PlatformHealth, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let mut stmt = conn.prepare_cached(
            "SELECT mode, platform, local_ip, status, last_check_at, last_success_at,
                    last_new_job_at, last_http_status, consecutive_http_failures,
                    consecutive_zero_parses, backoff_until, last_etag, last_modified,
                    last_error, total_inserted, coverage_warning_json, last_listing_ids_json,
                    last_rss_etag, last_rss_modified, rss_fallback_active
             FROM local_scraper_state
             WHERE mode = ?1 AND platform = ?2",
        )?;
        let entry = stmt
            .query_row(
                params![mode.as_str(), platform.as_str()],
                row_to_local_scraper,
            )
            .optional()?;
        Ok(entry
            .map(|e| e.health)
            .unwrap_or_else(|| PlatformHealth::new(platform)))
    }

    pub fn list_local_scraper_state(
        &self,
        mode: MonitoringMode,
    ) -> Result<Vec<LocalScraperEntry>, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let mut stmt = conn.prepare_cached(
            "SELECT mode, platform, local_ip, status, last_check_at, last_success_at,
                    last_new_job_at, last_http_status, consecutive_http_failures,
                    consecutive_zero_parses, backoff_until, last_etag, last_modified,
                    last_error, total_inserted, coverage_warning_json, last_listing_ids_json,
                    last_rss_etag, last_rss_modified, rss_fallback_active
             FROM local_scraper_state
             WHERE mode = ?1",
        )?;
        let stored = stmt
            .query_map(params![mode.as_str()], row_to_local_scraper)?
            .collect::<Result<Vec<_>, _>>()?;
        let default_enabled = mode == MonitoringMode::Local;
        let mut out = Vec::with_capacity(Platform::ALL.len());
        for platform in Platform::ALL {
            if let Some(entry) = stored.iter().find(|e| e.platform == platform).cloned() {
                out.push(entry);
            } else {
                out.push(LocalScraperEntry {
                    mode,
                    platform,
                    enabled: default_enabled,
                    health: PlatformHealth::new(platform),
                });
            }
        }
        Ok(out)
    }

    pub fn set_local_scraper_enabled(
        &self,
        mode: MonitoringMode,
        platform: Platform,
        enabled: bool,
    ) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "INSERT INTO local_scraper_state (mode, platform, local_ip, status)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(mode, platform) DO UPDATE SET local_ip = excluded.local_ip",
            params![
                mode.as_str(),
                platform.as_str(),
                enabled as i64,
                HealthStatus::Idle.as_str(),
            ],
        )?;
        Ok(())
    }

    pub fn save_local_scraper_health(
        &self,
        mode: MonitoringMode,
        h: &PlatformHealth,
    ) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let coverage_warning_json = h
            .coverage_warning
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        let last_listing_ids_json = if h.last_listing_ids.is_empty() {
            None
        } else {
            Some(serde_json::to_string(&h.last_listing_ids)?)
        };
        conn.execute(
            "UPDATE local_scraper_state SET
                status = ?1, last_check_at = ?2, last_success_at = ?3,
                last_new_job_at = ?4, last_http_status = ?5,
                consecutive_http_failures = ?6, consecutive_zero_parses = ?7,
                backoff_until = ?8, last_etag = ?9, last_modified = ?10,
                last_error = ?11, total_inserted = ?12,
                coverage_warning_json = ?13, last_listing_ids_json = ?14,
                last_rss_etag = ?15, last_rss_modified = ?16, rss_fallback_active = ?17
             WHERE mode = ?18 AND platform = ?19",
            params![
                h.status.as_str(),
                fmt_dt(h.last_check_at),
                fmt_dt(h.last_success_at),
                fmt_dt(h.last_new_job_at),
                h.last_http_status.map(i64::from),
                i64::from(h.consecutive_http_failures),
                i64::from(h.consecutive_zero_parses),
                fmt_dt(h.backoff_until),
                h.last_etag,
                h.last_modified,
                h.last_error,
                h.total_inserted as i64,
                coverage_warning_json,
                last_listing_ids_json,
                h.last_rss_etag,
                h.last_rss_modified,
                h.rss_fallback_active as i64,
                mode.as_str(),
                h.platform.as_str(),
            ],
        )?;
        Ok(())
    }

    /// Persists dismissal of any active coverage warning in `local_scraper_state` (#27).
    pub fn acknowledge_local_coverage_gap(
        &self,
        mode: MonitoringMode,
        platform: Platform,
    ) -> Result<Option<PlatformHealth>, StorageError> {
        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let tx = conn.transaction()?;
        let row: Option<LocalScraperEntry> = tx
            .query_row(
                "SELECT mode, platform, local_ip, status, last_check_at, last_success_at,
                        last_new_job_at, last_http_status, consecutive_http_failures,
                        consecutive_zero_parses, backoff_until, last_etag, last_modified,
                        last_error, total_inserted, coverage_warning_json, last_listing_ids_json,
                        last_rss_etag, last_rss_modified, rss_fallback_active
                 FROM local_scraper_state
                 WHERE mode = ?1 AND platform = ?2",
                params![mode.as_str(), platform.as_str()],
                row_to_local_scraper,
            )
            .optional()?;
        let Some(mut entry) = row else {
            return Ok(None);
        };
        if let Some(warning) = entry.health.coverage_warning.as_mut() {
            warning.acknowledged = true;
            let json = serde_json::to_string(warning)?;
            tx.execute(
                "UPDATE local_scraper_state SET coverage_warning_json = ?1
                 WHERE mode = ?2 AND platform = ?3",
                params![json, mode.as_str(), platform.as_str()],
            )?;
        }
        tx.commit()?;
        Ok(Some(entry.health))
    }

    /// Returns stored job counts per platform for a given `JobSource`.
    pub fn count_jobs_by_source(
        &self,
        source: JobSource,
    ) -> Result<BTreeMap<Platform, u64>, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let mut stmt = conn.prepare_cached(
            "SELECT platform, COUNT(*) FROM jobs WHERE source = ?1 GROUP BY platform",
        )?;
        let rows = stmt.query_map(params![source.as_str()], |r| {
            let p_str: String = r.get(0)?;
            let count: i64 = r.get(1)?;
            Ok((p_str, count.max(0) as u64))
        })?;
        let mut map = BTreeMap::new();
        for row in rows {
            let (p_str, count) = row?;
            if let Ok(plat) = Platform::from_str(&p_str) {
                map.insert(plat, count);
            }
        }
        Ok(map)
    }
}

/// Additive transactional migration `v3 -> v4` (#15):
/// - Adds `monitoring_mode`, `local_paused`, `local_window_start_eet`,
///   `local_window_end_eet`, and `last_event_seq_id` to `sync_state`.
/// - Splits legacy `local_fallback_config` into global `platform_preferences` and mode-scoped
///   `local_scraper_state`, copying existing rows under `mode = 'radar'` and seeding `local` with
///   `local_ip = 1` for all four platforms.
/// - Drops superseded `local_fallback_config`.
fn migrate_v3_to_v4(conn: &mut Connection) -> Result<(), StorageError> {
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version >= 4 {
        return Ok(());
    }

    let tx = conn.transaction()?;
    for (col, sql) in [
        (
            "monitoring_mode",
            "ALTER TABLE sync_state ADD COLUMN monitoring_mode TEXT NOT NULL DEFAULT 'radar'",
        ),
        (
            "local_paused",
            "ALTER TABLE sync_state ADD COLUMN local_paused INTEGER NOT NULL DEFAULT 0",
        ),
        (
            "local_window_start_eet",
            "ALTER TABLE sync_state ADD COLUMN local_window_start_eet TEXT NOT NULL DEFAULT '00:00'",
        ),
        (
            "local_window_end_eet",
            "ALTER TABLE sync_state ADD COLUMN local_window_end_eet TEXT NOT NULL DEFAULT '00:00'",
        ),
        (
            "last_event_seq_id",
            "ALTER TABLE sync_state ADD COLUMN last_event_seq_id INTEGER NOT NULL DEFAULT 0",
        ),
    ] {
        ensure_column(&tx, "sync_state", col, sql)?;
    }

    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS platform_preferences (
            platform TEXT PRIMARY KEY,
            enabled INTEGER NOT NULL DEFAULT 1,
            alerts_muted INTEGER NOT NULL DEFAULT 0
        );
        CREATE TABLE IF NOT EXISTS local_scraper_state (
            mode TEXT NOT NULL,
            platform TEXT NOT NULL,
            local_ip INTEGER NOT NULL DEFAULT 0,
            status TEXT NOT NULL DEFAULT 'idle',
            last_check_at TEXT,
            last_success_at TEXT,
            last_new_job_at TEXT,
            last_http_status INTEGER,
            consecutive_http_failures INTEGER NOT NULL DEFAULT 0,
            consecutive_zero_parses INTEGER NOT NULL DEFAULT 0,
            backoff_until TEXT,
            last_etag TEXT,
            last_modified TEXT,
            last_error TEXT,
            total_inserted INTEGER NOT NULL DEFAULT 0,
            coverage_warning_json TEXT,
            last_listing_ids_json TEXT,
            PRIMARY KEY (mode, platform)
        );",
    )?;

    if table_exists(&tx, "local_fallback_config")? {
        tx.execute(
            "INSERT OR IGNORE INTO local_scraper_state (
                mode, platform, local_ip, status, last_check_at, last_success_at,
                last_http_status, consecutive_http_failures, consecutive_zero_parses,
                backoff_until, last_etag, last_modified, last_error, total_inserted
             )
             SELECT
                'radar', platform, enabled, status, last_check_at, last_success_at,
                last_http_status, consecutive_http_failures, consecutive_zero_parses,
                backoff_until, last_etag, last_modified, last_error, total_inserted
             FROM local_fallback_config",
            [],
        )?;
        tx.execute("DROP TABLE local_fallback_config", [])?;
    }

    for platform in Platform::ALL {
        tx.execute(
            "INSERT OR IGNORE INTO platform_preferences (platform, enabled, alerts_muted)
             VALUES (?1, 1, 0)",
            params![platform.as_str()],
        )?;
        for (mode, default_local_ip) in [
            (MonitoringMode::Radar, 0_i64),
            (MonitoringMode::Local, 1_i64),
        ] {
            tx.execute(
                "INSERT OR IGNORE INTO local_scraper_state (mode, platform, local_ip, status)
                 VALUES (?1, ?2, ?3, ?4)",
                params![
                    mode.as_str(),
                    platform.as_str(),
                    default_local_ip,
                    HealthStatus::Idle.as_str(),
                ],
            )?;
        }
    }

    tx.pragma_update(None, "user_version", 4_i64)?;
    tx.commit()?;
    Ok(())
}

/// Additive transactional migration `v4 -> v5` (#24, #18 Part 1):
/// - Adds `budget_raw`, `project_type`, `renew_every`, `renew_raw`, `duration_raw`,
///   `duration_days`, `project_status`, and `client_metrics_json` to `jobs`.
/// - Adds `project_type_filter` (default `'all'`) to `filter_profiles`.
/// - Creates `idx_desktop_jobs_effective_posted_platform` on `COALESCE(posted_at, scraped_at), platform`.
fn migrate_v4_to_v5(conn: &mut Connection) -> Result<(), StorageError> {
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version >= 5 {
        return Ok(());
    }

    let tx = conn.transaction()?;
    for (col, sql) in [
        ("budget_raw", "ALTER TABLE jobs ADD COLUMN budget_raw TEXT"),
        (
            "project_type",
            "ALTER TABLE jobs ADD COLUMN project_type TEXT",
        ),
        (
            "renew_every",
            "ALTER TABLE jobs ADD COLUMN renew_every TEXT",
        ),
        ("renew_raw", "ALTER TABLE jobs ADD COLUMN renew_raw TEXT"),
        (
            "duration_raw",
            "ALTER TABLE jobs ADD COLUMN duration_raw TEXT",
        ),
        (
            "duration_days",
            "ALTER TABLE jobs ADD COLUMN duration_days INTEGER",
        ),
        (
            "project_status",
            "ALTER TABLE jobs ADD COLUMN project_status TEXT",
        ),
        (
            "client_metrics_json",
            "ALTER TABLE jobs ADD COLUMN client_metrics_json TEXT",
        ),
    ] {
        ensure_column(&tx, "jobs", col, sql)?;
    }

    ensure_column(
        &tx,
        "filter_profiles",
        "project_type_filter",
        "ALTER TABLE filter_profiles ADD COLUMN project_type_filter TEXT NOT NULL DEFAULT 'all'",
    )?;

    tx.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_desktop_jobs_effective_posted_platform
            ON jobs(COALESCE(posted_at, scraped_at), platform);",
    )?;

    tx.pragma_update(None, "user_version", 5_i64)?;
    tx.commit()?;
    Ok(())
}

/// Additive migration `v5 -> v6` (#25):
/// - Adds `jobs.search_text_norm` when missing.
/// - Creates external-content FTS5 trigram virtual table `jobs_fts` backed by `jobs.search_text_norm`.
/// - Drops triggers before backfilling (safe for interrupted/resumed migrations), backfills
///   existing rows in bounded batched transactions, rebuilds `jobs_fts`, installs
///   `AFTER INSERT`, `AFTER UPDATE OF search_text_norm`, and `AFTER DELETE` triggers, and
///   advances `user_version` to `6`.
fn migrate_v5_to_v6(conn: &mut Connection) -> Result<(), StorageError> {
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version >= 6 {
        return Ok(());
    }

    {
        let tx = conn.transaction()?;
        ensure_column(
            &tx,
            "jobs",
            "search_text_norm",
            "ALTER TABLE jobs ADD COLUMN search_text_norm TEXT NOT NULL DEFAULT ''",
        )?;
        tx.execute_batch(
            "DROP TRIGGER IF EXISTS jobs_fts_ai;
             DROP TRIGGER IF EXISTS jobs_fts_au;
             DROP TRIGGER IF EXISTS jobs_fts_ad;
             CREATE VIRTUAL TABLE IF NOT EXISTS jobs_fts USING fts5(
                 search_text_norm,
                 content='jobs',
                 content_rowid='id',
                 tokenize='trigram'
             );",
        )?;
        tx.commit()?;
    }

    // Backfill `search_text_norm` in bounded batched transactions using an `id` cursor so
    // rows that legitimately normalize to empty string are visited once.
    let mut last_id = 0_i64;
    loop {
        let batch: Vec<(i64, String, String, String)> = {
            let mut stmt = conn.prepare_cached(
                "SELECT id, title, description, skills_json
                 FROM jobs
                 WHERE id > ?1
                 ORDER BY id ASC
                 LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![last_id, FTS_BACKFILL_BATCH_SIZE as i64], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        if batch.is_empty() {
            break;
        }
        last_id = batch.last().expect("non-empty batch").0;

        let tx = conn.transaction()?;
        {
            let mut update_stmt =
                tx.prepare_cached("UPDATE jobs SET search_text_norm = ?1 WHERE id = ?2")?;
            for (id, title, description, skills_json) in &batch {
                let skills: Vec<String> = serde_json::from_str(skills_json).unwrap_or_default();
                let norm = build_search_text_norm(title, description, &skills);
                update_stmt.execute(params![norm, id])?;
            }
        }
        tx.commit()?;
    }

    let tx = conn.transaction()?;
    tx.execute("INSERT INTO jobs_fts(jobs_fts) VALUES('rebuild')", [])?;
    tx.execute_batch(
        "CREATE TRIGGER jobs_fts_ai AFTER INSERT ON jobs BEGIN
            INSERT INTO jobs_fts(rowid, search_text_norm) VALUES (new.id, new.search_text_norm);
        END;
        CREATE TRIGGER jobs_fts_ad AFTER DELETE ON jobs BEGIN
            INSERT INTO jobs_fts(jobs_fts, rowid, search_text_norm)
            VALUES ('delete', old.id, old.search_text_norm);
        END;
        CREATE TRIGGER jobs_fts_au AFTER UPDATE OF search_text_norm ON jobs BEGIN
            INSERT INTO jobs_fts(jobs_fts, rowid, search_text_norm)
            VALUES ('delete', old.id, old.search_text_norm);
            INSERT INTO jobs_fts(rowid, search_text_norm) VALUES (new.id, new.search_text_norm);
        END;",
    )?;
    tx.pragma_update(None, "user_version", 6_i64)?;
    tx.commit()?;
    Ok(())
}

/// Additive transactional migration `v6 -> v7` (#29).
/// Adds `detail_status`, `detail_fetched_at`, `detail_last_attempt_at`, and `detail_error`
/// to `jobs`, backfilling non-empty descriptions as `'ready'` and empty/uncertain rows as
/// `'failed'` without setting `detail_last_attempt_at` (so manual retry is never blocked).
fn migrate_v6_to_v7(conn: &mut Connection) -> Result<(), StorageError> {
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version >= 7 {
        return Ok(());
    }

    let tx = conn.transaction()?;
    for (col, sql) in [
        (
            "detail_status",
            "ALTER TABLE jobs ADD COLUMN detail_status TEXT NOT NULL DEFAULT 'ready'",
        ),
        (
            "detail_fetched_at",
            "ALTER TABLE jobs ADD COLUMN detail_fetched_at TEXT",
        ),
        (
            "detail_last_attempt_at",
            "ALTER TABLE jobs ADD COLUMN detail_last_attempt_at TEXT",
        ),
        (
            "detail_error",
            "ALTER TABLE jobs ADD COLUMN detail_error TEXT",
        ),
    ] {
        ensure_column(&tx, "jobs", col, sql)?;
    }
    tx.execute(
        "UPDATE jobs
         SET detail_status = CASE
             WHEN TRIM(COALESCE(description, '')) <> '' THEN 'ready'
             ELSE 'failed'
         END",
        [],
    )?;
    tx.pragma_update(None, "user_version", 7_i64)?;
    tx.commit()?;
    Ok(())
}

/// Additive transactional migration `v7 -> v8` (#27).
/// Ensures `last_new_job_at`, `coverage_warning_json`, and `last_listing_ids_json` exist on
/// `local_scraper_state` for any database created before those columns were added.
fn migrate_v7_to_v8(conn: &mut Connection) -> Result<(), StorageError> {
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version >= 8 {
        return Ok(());
    }
    let tx = conn.transaction()?;
    for (col, sql) in [
        (
            "last_new_job_at",
            "ALTER TABLE local_scraper_state ADD COLUMN last_new_job_at TEXT",
        ),
        (
            "coverage_warning_json",
            "ALTER TABLE local_scraper_state ADD COLUMN coverage_warning_json TEXT",
        ),
        (
            "last_listing_ids_json",
            "ALTER TABLE local_scraper_state ADD COLUMN last_listing_ids_json TEXT",
        ),
    ] {
        ensure_column(&tx, "local_scraper_state", col, sql)?;
    }
    tx.pragma_update(None, "user_version", 8_i64)?;
    tx.commit()?;
    Ok(())
}

/// Additive transactional migration `v9 -> v10` (#30):
/// - Adds nullable `jobs.notes TEXT` on desktop SQLite (never on `ServerStore` or `jobs_fts`).
/// - Reconciles any pre-existing linked `proposals` rows with non-null `proposals.notes` into
///   `jobs.notes` using `merge_linked_note` and clears `proposals.notes = NULL`.
fn migrate_v9_to_v10(conn: &mut Connection) -> Result<(), StorageError> {
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version >= 10 {
        return Ok(());
    }
    let tx = conn.transaction()?;
    ensure_column(
        &tx,
        "jobs",
        "notes",
        "ALTER TABLE jobs ADD COLUMN notes TEXT",
    )?;

    // Normalize any legacy linked proposal notes into jobs.notes atomically.
    if table_exists(&tx, "proposals")? {
        let pending: Vec<(i64, i64, Option<String>)> = {
            let mut stmt = tx.prepare(
                "SELECT p.id, p.job_id, p.notes
                 FROM proposals p
                 JOIN jobs j ON j.id = p.job_id
                 WHERE p.job_id IS NOT NULL AND p.notes IS NOT NULL
                 ORDER BY p.id ASC",
            )?;
            stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<Result<Vec<_>, _>>()?
        };
        for (pid, jid, p_notes) in pending {
            let cur_job_note: Option<String> =
                tx.query_row("SELECT notes FROM jobs WHERE id = ?1", params![jid], |r| {
                    r.get(0)
                })?;
            let merged = merge_linked_note(cur_job_note.as_deref(), p_notes.as_deref());
            if merged != cur_job_note {
                tx.execute(
                    "UPDATE jobs SET notes = ?1 WHERE id = ?2",
                    params![merged, jid],
                )?;
            }
            tx.execute(
                "UPDATE proposals SET notes = NULL WHERE id = ?1",
                params![pid],
            )?;
        }
    }

    tx.pragma_update(None, "user_version", 10_i64)?;
    tx.commit()?;
    Ok(())
}

/// Drops the removed remote-hub monitoring mode column and rows from existing v4–v18 databases.
fn migrate_v18_to_v19(conn: &mut Connection) -> Result<(), StorageError> {
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version >= 19 {
        return Ok(());
    }

    let tx = conn.transaction()?;
    let legacy_col = "signalr_server_url";
    let legacy_mode = "signalr";
    let has_legacy_col: bool = {
        let mut stmt = tx.prepare("PRAGMA table_info(sync_state)")?;
        let cols: Vec<String> = stmt
            .query_map([], |r| r.get::<_, String>(1))?
            .collect::<Result<_, _>>()?;
        cols.iter().any(|c| c == legacy_col)
    };
    if has_legacy_col {
        tx.execute(
            &format!("ALTER TABLE sync_state DROP COLUMN {legacy_col}"),
            [],
        )?;
    }
    tx.execute(
        "UPDATE sync_state SET monitoring_mode = 'radar' WHERE monitoring_mode = ?1",
        params![legacy_mode],
    )?;
    tx.execute(
        "DELETE FROM local_scraper_state WHERE mode = ?1",
        params![legacy_mode],
    )?;
    tx.execute(
        "UPDATE jobs SET source = 'server' WHERE source = ?1",
        params![legacy_mode],
    )?;
    tx.pragma_update(None, "user_version", 19_i64)?;
    tx.commit()?;
    Ok(())
}

/// Adds missing foreign-key, cleanup, list-order, and partial non-canonical timestamp indexes.
fn migrate_v19_to_v20(conn: &mut Connection) -> Result<(), StorageError> {
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version >= 20 {
        return Ok(());
    }

    let tx = conn.transaction()?;
    if table_exists(&tx, "proposals")? {
        tx.execute(
            "CREATE INDEX IF NOT EXISTS idx_proposals_job_id ON proposals(job_id)",
            [],
        )?;
    }
    if table_exists(&tx, "drafts")? {
        tx.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_drafts_job_id ON drafts(job_id);
             CREATE INDEX IF NOT EXISTS idx_drafts_platform_status_updated
                 ON drafts(platform, status, updated_at);",
        )?;
    }
    tx.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_jobs_scraped_at ON jobs(scraped_at);
         CREATE INDEX IF NOT EXISTS idx_jobs_noncanonical_ts ON jobs(id)
             WHERE (posted_at IS NOT NULL AND posted_at NOT LIKE '____-__-__T__:__:__Z')
                OR scraped_at NOT LIKE '____-__-__T__:__:__Z';",
    )?;
    tx.pragma_update(None, "user_version", 20_i64)?;
    tx.commit()?;
    Ok(())
}

/// Additive transactional migration `v21 -> v22` (#85).
/// Adds `attachments_json`, `last_activity_at`, `offers_count_is_lower_bound`, and Kafiil deal
/// metadata columns (`agreed_price`, `agreed_duration_days`, `views_count`, `work_started_at`,
/// `completed_at`, `category_id`) to `jobs`.
fn migrate_v21_to_v22(conn: &mut Connection) -> Result<(), StorageError> {
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version >= 22 {
        return Ok(());
    }
    let tx = conn.transaction()?;
    for (col, sql) in [
        (
            "attachments_json",
            "ALTER TABLE jobs ADD COLUMN attachments_json TEXT",
        ),
        (
            "last_activity_at",
            "ALTER TABLE jobs ADD COLUMN last_activity_at TEXT",
        ),
        (
            "offers_count_is_lower_bound",
            "ALTER TABLE jobs ADD COLUMN offers_count_is_lower_bound INTEGER NOT NULL DEFAULT 0",
        ),
        (
            "agreed_price",
            "ALTER TABLE jobs ADD COLUMN agreed_price REAL",
        ),
        (
            "agreed_duration_days",
            "ALTER TABLE jobs ADD COLUMN agreed_duration_days INTEGER",
        ),
        (
            "views_count",
            "ALTER TABLE jobs ADD COLUMN views_count INTEGER",
        ),
        (
            "work_started_at",
            "ALTER TABLE jobs ADD COLUMN work_started_at TEXT",
        ),
        (
            "completed_at",
            "ALTER TABLE jobs ADD COLUMN completed_at TEXT",
        ),
        (
            "category_id",
            "ALTER TABLE jobs ADD COLUMN category_id INTEGER",
        ),
    ] {
        ensure_column(&tx, "jobs", col, sql)?;
    }
    tx.pragma_update(None, "user_version", 22_i64)?;
    tx.commit()?;
    Ok(())
}

/// Additive transactional migration `v24 -> v25` (#78).
/// Persists configurable headless `moli` fallback settings on `sync_state`.
fn migrate_v24_to_v25(conn: &mut Connection) -> Result<(), StorageError> {
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version >= 25 {
        return Ok(());
    }
    let tx = conn.transaction()?;
    for (col, sql) in [
        (
            "moli_enabled",
            "ALTER TABLE sync_state ADD COLUMN moli_enabled INTEGER NOT NULL DEFAULT 1",
        ),
        (
            "moli_path",
            "ALTER TABLE sync_state ADD COLUMN moli_path TEXT NOT NULL DEFAULT 'moli'",
        ),
        (
            "moli_readiness_timeout_secs",
            "ALTER TABLE sync_state ADD COLUMN moli_readiness_timeout_secs INTEGER NOT NULL DEFAULT 30",
        ),
        (
            "moli_process_timeout_secs",
            "ALTER TABLE sync_state ADD COLUMN moli_process_timeout_secs INTEGER NOT NULL DEFAULT 40",
        ),
    ] {
        ensure_column(&tx, "sync_state", col, sql)?;
    }
    tx.pragma_update(None, "user_version", 25_i64)?;
    tx.commit()?;
    Ok(())
}

/// Additive transactional migration `v25 -> v26` (#83).
/// Persists outbound proxy mode and credential-free custom proxy URL on `sync_state`.
/// Proxy authentication credentials are never stored in SQLite (they live in `SecretStore`).
fn migrate_v25_to_v26(conn: &mut Connection) -> Result<(), StorageError> {
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version >= 26 {
        return Ok(());
    }
    let tx = conn.transaction()?;
    for (col, sql) in [
        (
            "proxy_mode",
            "ALTER TABLE sync_state ADD COLUMN proxy_mode TEXT NOT NULL DEFAULT 'direct'",
        ),
        (
            "proxy_custom_url",
            "ALTER TABLE sync_state ADD COLUMN proxy_custom_url TEXT NOT NULL DEFAULT ''",
        ),
    ] {
        ensure_column(&tx, "sync_state", col, sql)?;
    }
    tx.pragma_update(None, "user_version", 26_i64)?;
    tx.commit()?;
    Ok(())
}

/// Additive transactional migration `v27 -> v28` (#94).
/// Persists granular notification preferences on `sync_state` and proposal auto-sync
/// settings on `ai_settings`.
fn migrate_v27_to_v28(conn: &mut Connection) -> Result<(), StorageError> {
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version >= 28 {
        return Ok(());
    }
    let tx = conn.transaction()?;
    for (table, col, sql) in [
        (
            "sync_state",
            "tracked_alerts_enabled",
            "ALTER TABLE sync_state ADD COLUMN tracked_alerts_enabled INTEGER NOT NULL DEFAULT 1",
        ),
        (
            "sync_state",
            "health_warnings_enabled",
            "ALTER TABLE sync_state ADD COLUMN health_warnings_enabled INTEGER NOT NULL DEFAULT 1",
        ),
        (
            "sync_state",
            "coverage_gap_os_alerts",
            "ALTER TABLE sync_state ADD COLUMN coverage_gap_os_alerts INTEGER NOT NULL DEFAULT 0",
        ),
        (
            "sync_state",
            "notification_sound_enabled",
            "ALTER TABLE sync_state ADD COLUMN notification_sound_enabled INTEGER NOT NULL DEFAULT 1",
        ),
        (
            "sync_state",
            "tray_unread_badge_enabled",
            "ALTER TABLE sync_state ADD COLUMN tray_unread_badge_enabled INTEGER NOT NULL DEFAULT 1",
        ),
        (
            "sync_state",
            "notification_batch_threshold",
            "ALTER TABLE sync_state ADD COLUMN notification_batch_threshold INTEGER NOT NULL DEFAULT 4",
        ),
        (
            "sync_state",
            "notification_click_action",
            "ALTER TABLE sync_state ADD COLUMN notification_click_action TEXT NOT NULL DEFAULT 'open_window'",
        ),
        (
            "ai_settings",
            "proposal_auto_sync_enabled",
            "ALTER TABLE ai_settings ADD COLUMN proposal_auto_sync_enabled INTEGER NOT NULL DEFAULT 1",
        ),
        (
            "ai_settings",
            "proposal_auto_sync_interval_mins",
            "ALTER TABLE ai_settings ADD COLUMN proposal_auto_sync_interval_mins INTEGER NOT NULL DEFAULT 15",
        ),
        (
            "ai_settings",
            "proposal_post_prefill_delay_secs",
            "ALTER TABLE ai_settings ADD COLUMN proposal_post_prefill_delay_secs INTEGER NOT NULL DEFAULT 90",
        ),
    ] {
        if table_exists(&tx, table)? {
            ensure_column(&tx, table, col, sql)?;
        }
    }
    tx.pragma_update(None, "user_version", 28_i64)?;
    tx.commit()?;
    Ok(())
}

/// Additive transactional migration `v30 -> v31` (#64).
/// Adds `mute_low_quality_alerts` on `sync_state` (default `0`).
fn migrate_v30_to_v31(conn: &mut Connection) -> Result<(), StorageError> {
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version >= 31 {
        return Ok(());
    }
    let tx = conn.transaction()?;
    ensure_column(
        &tx,
        "sync_state",
        "mute_low_quality_alerts",
        "ALTER TABLE sync_state ADD COLUMN mute_low_quality_alerts INTEGER NOT NULL DEFAULT 0",
    )?;
    tx.pragma_update(None, "user_version", 31_i64)?;
    tx.commit()?;
    Ok(())
}

/// Additive transactional migration `v31 -> v32` (#95).
/// Adds missing Inbox, Analytics, retention, Composer, and desktop basics preferences.
fn migrate_v31_to_v32(conn: &mut Connection) -> Result<(), StorageError> {
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version >= 32 {
        return Ok(());
    }
    let tx = conn.transaction()?;
    for (table, col, sql) in [
        (
            "sync_state",
            "ui_zoom",
            "ALTER TABLE sync_state ADD COLUMN ui_zoom REAL NOT NULL DEFAULT 1.25",
        ),
        (
            "sync_state",
            "start_minimized",
            "ALTER TABLE sync_state ADD COLUMN start_minimized INTEGER NOT NULL DEFAULT 0",
        ),
        (
            "sync_state",
            "preferred_browser",
            "ALTER TABLE sync_state ADD COLUMN preferred_browser TEXT NOT NULL DEFAULT ''",
        ),
        (
            "sync_state",
            "inbox_auto_mark_read",
            "ALTER TABLE sync_state ADD COLUMN inbox_auto_mark_read INTEGER NOT NULL DEFAULT 1",
        ),
        (
            "sync_state",
            "inbox_show_deferred_banner",
            "ALTER TABLE sync_state ADD COLUMN inbox_show_deferred_banner INTEGER NOT NULL DEFAULT 1",
        ),
        (
            "sync_state",
            "analytics_timezone",
            "ALTER TABLE sync_state ADD COLUMN analytics_timezone TEXT NOT NULL DEFAULT 'utc_plus_2'",
        ),
        (
            "sync_state",
            "analytics_time_range",
            "ALTER TABLE sync_state ADD COLUMN analytics_time_range TEXT NOT NULL DEFAULT '30d'",
        ),
        (
            "sync_state",
            "cleanup_cutoff_days",
            "ALTER TABLE sync_state ADD COLUMN cleanup_cutoff_days INTEGER NOT NULL DEFAULT 90",
        ),
        (
            "sync_state",
            "history_auto_prune_schedule",
            "ALTER TABLE sync_state ADD COLUMN history_auto_prune_schedule TEXT NOT NULL DEFAULT 'off'",
        ),
        (
            "sync_state",
            "last_history_prune_at",
            "ALTER TABLE sync_state ADD COLUMN last_history_prune_at TEXT",
        ),
        (
            "sync_state",
            "tracked_event_retention_days",
            "ALTER TABLE sync_state ADD COLUMN tracked_event_retention_days INTEGER NOT NULL DEFAULT 90",
        ),
        (
            "ai_settings",
            "default_include_style_examples",
            "ALTER TABLE ai_settings ADD COLUMN default_include_style_examples INTEGER NOT NULL DEFAULT 0",
        ),
        (
            "ai_settings",
            "close_cold_launched_tab",
            "ALTER TABLE ai_settings ADD COLUMN close_cold_launched_tab INTEGER NOT NULL DEFAULT 1",
        ),
    ] {
        if table_exists(&tx, table)? {
            ensure_column(&tx, table, col, sql)?;
        }
    }
    tx.pragma_update(None, "user_version", 32_i64)?;
    tx.commit()?;
    Ok(())
}

/// Additive v33 -> v34 migration adding scheduled automatic desktop backup settings (#84).
fn migrate_v33_to_v34(conn: &mut Connection) -> Result<(), StorageError> {
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version >= 34 {
        return Ok(());
    }
    let tx = conn.transaction()?;
    if table_exists(&tx, "sync_state")? {
        for (col, sql) in [
            (
                "auto_backup_enabled",
                "ALTER TABLE sync_state ADD COLUMN auto_backup_enabled INTEGER NOT NULL DEFAULT 1",
            ),
            (
                "backup_cadence",
                "ALTER TABLE sync_state ADD COLUMN backup_cadence TEXT NOT NULL DEFAULT 'daily'",
            ),
            (
                "backup_retention_count",
                "ALTER TABLE sync_state ADD COLUMN backup_retention_count INTEGER NOT NULL DEFAULT 7",
            ),
            (
                "backup_dir",
                "ALTER TABLE sync_state ADD COLUMN backup_dir TEXT NOT NULL DEFAULT ''",
            ),
            (
                "last_auto_backup_at",
                "ALTER TABLE sync_state ADD COLUMN last_auto_backup_at TEXT",
            ),
        ] {
            ensure_column(&tx, "sync_state", col, sql)?;
        }
    }
    tx.pragma_update(None, "user_version", 34_i64)?;
    tx.commit()?;
    Ok(())
}

/// Additive v34 -> v35 migration adding desktop self-updater preferences (#107).
fn migrate_v34_to_v35(conn: &mut Connection) -> Result<(), StorageError> {
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version >= 35 {
        return Ok(());
    }
    let tx = conn.transaction()?;
    if table_exists(&tx, "sync_state")? {
        for (col, sql) in [
            (
                "update_channel",
                "ALTER TABLE sync_state ADD COLUMN update_channel TEXT NOT NULL DEFAULT 'stable'",
            ),
            (
                "update_auto_check",
                "ALTER TABLE sync_state ADD COLUMN update_auto_check INTEGER NOT NULL DEFAULT 1",
            ),
            (
                "update_server_url",
                "ALTER TABLE sync_state ADD COLUMN update_server_url TEXT NOT NULL DEFAULT ''",
            ),
        ] {
            ensure_column(&tx, "sync_state", col, sql)?;
        }
    }
    tx.pragma_update(None, "user_version", 35_i64)?;
    tx.commit()?;
    Ok(())
}

/// Additive v35 -> v36 migration adding collapsible Advanced tuning JSON column (#96).
fn migrate_v35_to_v36(conn: &mut Connection) -> Result<(), StorageError> {
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version >= 36 {
        return Ok(());
    }
    let tx = conn.transaction()?;
    if table_exists(&tx, "sync_state")? {
        ensure_column(
            &tx,
            "sync_state",
            "tuning_json",
            "ALTER TABLE sync_state ADD COLUMN tuning_json TEXT NOT NULL DEFAULT '{}'",
        )?;
    }
    tx.pragma_update(None, "user_version", 36_i64)?;
    tx.commit()?;
    Ok(())
}

/// Additive v36 -> v37 migration adding per-platform listing source mode and separate RSS
/// conditional GET headers plus fallback-active flag (#82).
fn migrate_v36_to_v37(conn: &mut Connection) -> Result<(), StorageError> {
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version >= 37 {
        return Ok(());
    }
    let tx = conn.transaction()?;
    if table_exists(&tx, "platform_preferences")? {
        ensure_column(
            &tx,
            "platform_preferences",
            "listing_source_mode",
            "ALTER TABLE platform_preferences ADD COLUMN listing_source_mode TEXT NOT NULL DEFAULT 'html_only'",
        )?;
    }
    if table_exists(&tx, "local_scraper_state")? {
        for (col, sql) in [
            (
                "last_rss_etag",
                "ALTER TABLE local_scraper_state ADD COLUMN last_rss_etag TEXT",
            ),
            (
                "last_rss_modified",
                "ALTER TABLE local_scraper_state ADD COLUMN last_rss_modified TEXT",
            ),
            (
                "rss_fallback_active",
                "ALTER TABLE local_scraper_state ADD COLUMN rss_fallback_active INTEGER NOT NULL DEFAULT 0",
            ),
        ] {
            ensure_column(&tx, "local_scraper_state", col, sql)?;
        }
    }
    tx.pragma_update(None, "user_version", 37_i64)?;
    tx.commit()?;
    Ok(())
}

/// Additive v37 -> v38 migration (#148):
/// - Adds virtual generated columns `jobs.sort_ts` (`COALESCE(posted_at, scraped_at)`) and
///   `jobs.has_note` (`CASE WHEN notes IS NOT NULL AND TRIM(notes) != '' THEN 1 ELSE 0 END`).
/// - Drops legacy/superseded `idx_desktop_jobs_triage`, `idx_desktop_jobs_flags_id`, and
///   `idx_jobs_visible_posted`.
/// - Creates covering/partial indexes for Inbox/Unread/Bookmarked/Notes counts and keyset-paginated
///   sorting (`idx_jobs_visible_counts`, `idx_jobs_visible_sort`, `idx_jobs_visible_matched_sort`,
///   `idx_jobs_visible_unread_sort`, `idx_jobs_visible_matched_unread_sort`,
///   `idx_jobs_visible_bookmarked_sort`, `idx_jobs_visible_notes_sort`).
fn migrate_v37_to_v38(conn: &mut Connection) -> Result<(), StorageError> {
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version >= 38 {
        return Ok(());
    }
    let tx = conn.transaction()?;
    ensure_generated_column(
        &tx,
        "jobs",
        "sort_ts",
        "ALTER TABLE jobs ADD COLUMN sort_ts TEXT GENERATED ALWAYS AS (COALESCE(posted_at, scraped_at)) VIRTUAL",
    )?;
    ensure_generated_column(
        &tx,
        "jobs",
        "has_note",
        "ALTER TABLE jobs ADD COLUMN has_note INTEGER GENERATED ALWAYS AS (CASE WHEN notes IS NOT NULL AND TRIM(notes) != '' THEN 1 ELSE 0 END) VIRTUAL",
    )?;
    tx.execute_batch(
        "DROP INDEX IF EXISTS idx_desktop_jobs_triage;
         DROP INDEX IF EXISTS idx_desktop_jobs_flags_id;
         DROP INDEX IF EXISTS idx_jobs_visible_posted;

         CREATE INDEX IF NOT EXISTS idx_jobs_visible_counts
             ON jobs(is_matched, is_read, is_bookmarked, has_note)
             WHERE is_hidden = 0;
         CREATE INDEX IF NOT EXISTS idx_jobs_visible_sort
             ON jobs(sort_ts DESC, id DESC)
             WHERE is_hidden = 0;
         CREATE INDEX IF NOT EXISTS idx_jobs_visible_matched_sort
             ON jobs(sort_ts DESC, id DESC)
             WHERE is_hidden = 0 AND is_matched = 1;
         CREATE INDEX IF NOT EXISTS idx_jobs_visible_unread_sort
             ON jobs(sort_ts DESC, id DESC)
             WHERE is_hidden = 0 AND is_read = 0;
         CREATE INDEX IF NOT EXISTS idx_jobs_visible_matched_unread_sort
             ON jobs(sort_ts DESC, id DESC)
             WHERE is_hidden = 0 AND is_matched = 1 AND is_read = 0;
         CREATE INDEX IF NOT EXISTS idx_jobs_visible_bookmarked_sort
             ON jobs(sort_ts DESC, id DESC)
             WHERE is_hidden = 0 AND is_bookmarked = 1;
         CREATE INDEX IF NOT EXISTS idx_jobs_visible_notes_sort
             ON jobs(sort_ts DESC, id DESC)
             WHERE is_hidden = 0 AND has_note = 1;",
    )?;
    tx.pragma_update(None, "user_version", 38_i64)?;
    tx.commit()?;
    Ok(())
}

fn update_job_searchable_text_conn(
    conn: &Connection,
    job_id: i64,
    title: &str,
    description: &str,
    skills: &[String],
) -> Result<bool, StorageError> {
    let skills_json = serde_json::to_string(skills)?;
    let search_text_norm = build_search_text_norm(title, description, skills);
    let changed = conn.execute(
        "UPDATE jobs SET title = ?1, description = ?2, skills_json = ?3, search_text_norm = ?4 WHERE id = ?5",
        params![title, description, skills_json, search_text_norm, job_id],
    )?;
    Ok(changed > 0)
}

const FULL_JOB_SELECT_COLS: &str =
    "j.id, j.server_seq_id, j.source, j.platform, j.external_id, j.title, j.description, j.url,
                j.budget_min, j.budget_max, j.currency, j.budget_raw, j.category, j.skills_json,
                j.offers_count, j.project_type, j.renew_every, j.renew_raw,
                j.duration_raw, j.duration_days, j.project_status, j.client_metrics_json,
                j.posted_at, j.posted_raw, j.scraped_at,
                j.is_read, j.is_bookmarked, j.is_applied, j.is_hidden,
                j.is_matched, j.matched_profile_ids_json, j.notification_state,
                j.detail_status, j.detail_fetched_at, j.detail_last_attempt_at, j.detail_error,
                j.notes,
                j.attachments_json, j.last_activity_at, j.offers_count_is_lower_bound,
                j.agreed_price, j.agreed_duration_days, j.views_count,
                j.work_started_at, j.completed_at, j.category_id";

/// Lightweight list projection omitting `description`, `client_metrics_json`, `attachments_json`,
/// `skills_json`, and detail-only columns (#148).
const SUMMARY_JOB_SELECT_COLS: &str =
    "j.id, j.server_seq_id, j.source, j.platform, j.external_id, j.title, j.url,
                j.budget_min, j.budget_max, j.currency, j.budget_raw, j.category,
                j.offers_count, j.project_type, j.renew_every, j.renew_raw,
                j.duration_raw, j.duration_days, j.project_status,
                j.posted_at, j.posted_raw, j.scraped_at,
                j.is_read, j.is_bookmarked, j.is_applied, j.is_hidden,
                j.is_matched, j.matched_profile_ids_json, j.notification_state,
                j.detail_status, j.detail_fetched_at, j.detail_last_attempt_at, j.detail_error,
                j.notes, j.offers_count_is_lower_bound";

const FULL_JOB_COL_COUNT: usize = 46;
const SUMMARY_JOB_COL_COUNT: usize = 35;

fn inbox_counts_sql(scope: InboxBaseScope) -> &'static str {
    match scope {
        InboxBaseScope::AllVisible => {
            "SELECT
                COUNT(*),
                COUNT(*) FILTER (WHERE is_read = 0),
                COUNT(*) FILTER (WHERE is_bookmarked = 1),
                COUNT(*) FILTER (WHERE has_note = 1)
             FROM jobs
             WHERE is_hidden = 0"
        }
        InboxBaseScope::MatchedVisible => {
            "SELECT
                COUNT(*) FILTER (WHERE is_matched = 1),
                COUNT(*) FILTER (WHERE is_matched = 1 AND is_read = 0),
                COUNT(*) FILTER (WHERE is_bookmarked = 1),
                COUNT(*) FILTER (WHERE has_note = 1)
             FROM jobs
             WHERE is_hidden = 0"
        }
    }
}

fn inbox_counts_conn(conn: &Connection) -> Result<InboxCounts, StorageError> {
    let scope = InboxBaseScope::resolve(conn)?;
    let mut stmt = conn.prepare_cached(inbox_counts_sql(scope))?;
    stmt.query_row([], |r| {
        Ok(InboxCounts {
            inbox: u32::try_from(r.get::<_, i64>(0)?.max(0)).unwrap_or(u32::MAX),
            unread: u32::try_from(r.get::<_, i64>(1)?.max(0)).unwrap_or(u32::MAX),
            bookmarked: u32::try_from(r.get::<_, i64>(2)?.max(0)).unwrap_or(u32::MAX),
            job_notes: u32::try_from(r.get::<_, i64>(3)?.max(0)).unwrap_or(u32::MAX),
        })
    })
    .map_err(StorageError::from)
}

fn explain_plan_conn(
    conn: &Connection,
    sql: &str,
    bind_params: &[rusqlite::types::Value],
) -> Result<Vec<String>, StorageError> {
    let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
    let rows = stmt.query_map(
        rusqlite::params_from_iter(bind_params.iter().cloned()),
        |r| r.get::<_, String>(3),
    )?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(StorageError::from)
}

fn resolve_quality_thresholds(conn: &Connection, query: &JobListQuery) -> (i64, i64) {
    if let Some((hi, mid)) = query.quality_thresholds {
        return (i64::from(hi), i64::from(mid));
    }
    match get_apply_policy_conn(conn) {
        Ok(pol) => (
            i64::from(pol.high_score_threshold),
            i64::from(pol.mid_score_threshold),
        ),
        Err(_) => (
            i64::from(DEFAULT_HIGH_SCORE_THRESHOLD),
            i64::from(DEFAULT_MID_SCORE_THRESHOLD),
        ),
    }
}

/// Correlated scalar subquery matching `ApplyDecisionRecord::effective_tier(&ApplyPolicy)` on the
/// latest `apply_decisions` row per job (indexed by `idx_apply_decisions_job_latest`).
fn latest_quality_tier_subquery_sql(high_thr: i64, mid_thr: i64) -> String {
    format!(
        "(SELECT COALESCE(
            d.score_tier,
            CASE
                WHEN d.score >= {high_thr} THEN 'high'
                WHEN d.score >= {mid_thr} THEN 'mid'
                WHEN d.score IS NOT NULL THEN 'low'
                WHEN d.llm_refined != 0 THEN CASE d.decision
                    WHEN 'apply' THEN 'high'
                    WHEN 'review' THEN 'mid'
                    ELSE 'low'
                END
            END
          )
          FROM apply_decisions d
          WHERE d.job_id = j.id
          ORDER BY d.evaluated_at DESC, d.id DESC
          LIMIT 1)"
    )
}

const LATEST_QUALITY_SCORE_SUBQUERY_SQL: &str = "(SELECT d.score
          FROM apply_decisions d
          WHERE d.job_id = j.id
          ORDER BY d.evaluated_at DESC, d.id DESC
          LIMIT 1)";

fn build_job_where_clauses(
    conn: &Connection,
    query: &JobListQuery,
) -> Result<(String, Vec<rusqlite::types::Value>), StorageError> {
    let mut clauses: Vec<String> = Vec::new();
    let mut bind_params: Vec<rusqlite::types::Value> = Vec::new();

    match query.filter {
        JobListFilter::Inbox => {
            InboxBaseScope::resolve(conn)?.push_sql("j.", &mut clauses);
        }
        JobListFilter::Unread => {
            InboxBaseScope::resolve(conn)?.push_sql("j.", &mut clauses);
            clauses.push("j.is_read = 0".to_string());
        }
        JobListFilter::Bookmarked => {
            clauses.push("j.is_hidden = 0".to_string());
            clauses.push("j.is_bookmarked = 1".to_string());
        }
        JobListFilter::Proposals => {
            clauses.push("j.is_hidden = 0".to_string());
            clauses.push("j.is_applied = 1".to_string());
        }
        JobListFilter::AllVisible => {
            clauses.push("j.is_hidden = 0".to_string());
        }
        JobListFilter::All => {}
    }

    if query.platforms.len() == 1 {
        clauses.push("j.platform = ?".to_string());
        bind_params.push(rusqlite::types::Value::Text(
            query.platforms[0].as_str().to_string(),
        ));
    } else if query.platforms.len() > 1 {
        let placeholders = std::iter::repeat_n("?", query.platforms.len())
            .collect::<Vec<_>>()
            .join(", ");
        clauses.push(format!("j.platform IN ({placeholders})"));
        for p in &query.platforms {
            bind_params.push(rusqlite::types::Value::Text(p.as_str().to_string()));
        }
    }

    if let Some(pid) = query.profile_id {
        clauses.push(
            "EXISTS (SELECT 1 FROM json_each(j.matched_profile_ids_json) WHERE value = ?)"
                .to_string(),
        );
        bind_params.push(rusqlite::types::Value::Integer(pid));
    }

    match query.project_type {
        ProjectTypeFilter::All => {}
        ProjectTypeFilter::Fixed => {
            clauses.push("j.project_type = 'fixed'".to_string());
        }
        ProjectTypeFilter::Recurring => {
            clauses.push("j.project_type = 'recurring'".to_string());
        }
    }

    if let Some(tier_str) = query.quality_tier.as_tier_str() {
        let (high_thr, mid_thr) = resolve_quality_thresholds(conn, query);
        clauses.push(format!(
            "{} = ?",
            latest_quality_tier_subquery_sql(high_thr, mid_thr)
        ));
        bind_params.push(rusqlite::types::Value::Text(tier_str.to_string()));
    }

    if query.has_note_only {
        clauses.push("j.has_note = 1".to_string());
    }

    if query.not_applied_only {
        clauses.push("j.is_applied = 0".to_string());
    }

    if let Some(tracked) = query.tracked_filter {
        let (state_cond, with_changes_only, unread_only) = match tracked {
            JobTrackedFilter::ActiveOnly {
                with_changes_only,
                unread_only,
            } => (
                "t.is_tracked = 1 AND t.tracking_state != 'stopped'",
                with_changes_only,
                unread_only,
            ),
            JobTrackedFilter::StoppedOnly {
                with_changes_only,
                unread_only,
            } => (
                "NOT (t.is_tracked = 1 AND t.tracking_state != 'stopped')",
                with_changes_only,
                unread_only,
            ),
        };
        let mut t_conds = vec![
            "t.platform = j.platform".to_string(),
            "t.external_id = j.external_id".to_string(),
            state_cond.to_string(),
        ];
        if unread_only {
            t_conds.push("t.has_unread_high_signal != 0".to_string());
        }
        if with_changes_only {
            t_conds.push(
                "EXISTS (SELECT 1 FROM tracked_events te WHERE te.platform = j.platform AND te.external_id = j.external_id AND te.changed_fields_json != '[]')"
                    .to_string(),
            );
        }
        clauses.push(format!(
            "EXISTS (SELECT 1 FROM tracked_jobs t WHERE {})",
            t_conds.join(" AND ")
        ));
    }

    if let Some(raw_search) = query.search_query.as_deref() {
        let parsed = parse_search_query(raw_search);
        if !parsed.is_empty() {
            append_fts5_search_predicates(JOBS_FTS_SPEC, &parsed, &mut clauses, &mut bind_params);
        }
    }

    let where_sql = if clauses.is_empty() {
        String::new()
    } else {
        format!("WHERE {}", clauses.join(" AND "))
    };
    Ok((where_sql, bind_params))
}

fn build_job_page_sql(
    conn: &Connection,
    query: &JobListQuery,
    cursor: Option<&JobPageCursor>,
    limit: usize,
) -> Result<(String, Vec<rusqlite::types::Value>), StorageError> {
    let page_size = limit.clamp(1, 2000);
    let fetch_limit = (page_size + 1) as i64;
    let select_cols = match query.projection {
        JobRowProjection::ListSummary => SUMMARY_JOB_SELECT_COLS,
        JobRowProjection::Full => FULL_JOB_SELECT_COLS,
    };

    let (base_where, mut bind_params) = build_job_where_clauses(conn, query)?;

    match query.sort_order {
        JobSortOrder::Newest => {
            let where_sql = if let Some(JobPageCursor::Newest { sort_ts, id }) = cursor {
                bind_params.push(rusqlite::types::Value::Text(sort_ts.clone()));
                bind_params.push(rusqlite::types::Value::Integer(*id));
                if base_where.is_empty() {
                    "WHERE (j.sort_ts, j.id) < (?, ?)".to_string()
                } else {
                    format!("{base_where} AND (j.sort_ts, j.id) < (?, ?)")
                }
            } else {
                base_where
            };
            bind_params.push(rusqlite::types::Value::Integer(fetch_limit));
            let sql = format!(
                "SELECT {select_cols}, j.sort_ts
                 FROM jobs j
                 {where_sql}
                 ORDER BY j.sort_ts DESC, j.id DESC
                 LIMIT ?"
            );
            Ok((sql, bind_params))
        }
        JobSortOrder::QualityHighFirst | JobSortOrder::QualityLowFirst => {
            let high_first = query.sort_order == JobSortOrder::QualityHighFirst;
            let (high_thr, mid_thr) = resolve_quality_thresholds(conn, query);
            let tier_expr = latest_quality_tier_subquery_sql(high_thr, mid_thr);
            let (rank_expr, score_expr, order_sql) = if high_first {
                (
                    format!(
                        "CASE {tier_expr} WHEN 'high' THEN 3 WHEN 'mid' THEN 2 WHEN 'low' THEN 1 ELSE 0 END"
                    ),
                    format!("COALESCE({LATEST_QUALITY_SCORE_SUBQUERY_SQL}, -1)"),
                    "tier_rank DESC, score_key DESC, sort_ts DESC, id DESC",
                )
            } else {
                (
                    format!(
                        "CASE {tier_expr} WHEN 'low' THEN 1 WHEN 'mid' THEN 2 WHEN 'high' THEN 3 ELSE 99 END"
                    ),
                    format!("COALESCE({LATEST_QUALITY_SCORE_SUBQUERY_SQL}, 999)"),
                    "tier_rank ASC, score_key ASC, sort_ts DESC, id DESC",
                )
            };

            let outer_where = if let Some(JobPageCursor::Quality {
                tier_rank,
                score_key,
                sort_ts,
                id,
            }) = cursor
            {
                if high_first {
                    bind_params.push(rusqlite::types::Value::Integer(*tier_rank));
                    bind_params.push(rusqlite::types::Value::Integer(*score_key));
                    bind_params.push(rusqlite::types::Value::Text(sort_ts.clone()));
                    bind_params.push(rusqlite::types::Value::Integer(*id));
                    "WHERE (tier_rank, score_key, sort_ts, id) < (?, ?, ?, ?)"
                } else {
                    bind_params.push(rusqlite::types::Value::Integer(*tier_rank));
                    bind_params.push(rusqlite::types::Value::Integer(*tier_rank));
                    bind_params.push(rusqlite::types::Value::Integer(*score_key));
                    bind_params.push(rusqlite::types::Value::Integer(*score_key));
                    bind_params.push(rusqlite::types::Value::Text(sort_ts.clone()));
                    bind_params.push(rusqlite::types::Value::Integer(*id));
                    "WHERE (tier_rank > ? OR (tier_rank = ? AND (score_key > ? OR (score_key = ? AND (sort_ts, id) < (?, ?)))))"
                }
            } else {
                ""
            };
            bind_params.push(rusqlite::types::Value::Integer(fetch_limit));

            let sql = format!(
                "WITH scored AS (
                     SELECT {select_cols}, j.sort_ts,
                            {rank_expr} AS tier_rank,
                            {score_expr} AS score_key
                     FROM jobs j
                     {base_where}
                 )
                 SELECT *
                 FROM scored
                 {outer_where}
                 ORDER BY {order_sql}
                 LIMIT ?"
            );
            Ok((sql, bind_params))
        }
    }
}

fn list_jobs_page_conn(
    conn: &Connection,
    query: &JobListQuery,
    cursor: Option<&JobPageCursor>,
    limit: usize,
) -> Result<JobPage, StorageError> {
    let page_size = limit.clamp(1, 2000);
    let (sql, bind_params) = build_job_page_sql(conn, query, cursor, page_size)?;
    let base_col_count = match query.projection {
        JobRowProjection::ListSummary => SUMMARY_JOB_COL_COUNT,
        JobRowProjection::Full => FULL_JOB_COL_COUNT,
    };
    let is_quality_sort = query.sort_order != JobSortOrder::Newest;

    let mut stmt = conn.prepare_cached(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(bind_params), |r| {
        let job = match query.projection {
            JobRowProjection::ListSummary => row_to_desktop_job_summary(r)?,
            JobRowProjection::Full => row_to_desktop_job(r)?,
        };
        let sort_ts: String = r.get(base_col_count)?;
        let row_cursor = if is_quality_sort {
            let tier_rank: i64 = r.get(base_col_count + 1)?;
            let score_key: i64 = r.get(base_col_count + 2)?;
            JobPageCursor::Quality {
                tier_rank,
                score_key,
                sort_ts,
                id: job.id,
            }
        } else {
            JobPageCursor::Newest {
                sort_ts,
                id: job.id,
            }
        };
        Ok((job, row_cursor))
    })?;

    let mut items = Vec::with_capacity(page_size);
    let mut last_cursor: Option<JobPageCursor> = None;
    let mut has_more = false;
    for row in rows {
        let (job, row_cursor) = row?;
        if items.len() == page_size {
            has_more = true;
            break;
        }
        last_cursor = Some(row_cursor);
        items.push(job);
    }

    Ok(JobPage {
        items,
        next_cursor: has_more.then_some(last_cursor).flatten(),
        has_more,
    })
}

fn get_desktop_job_by_id_conn(
    conn: &Connection,
    job_id: i64,
) -> Result<Option<DesktopJob>, StorageError> {
    let sql = format!("SELECT {FULL_JOB_SELECT_COLS} FROM jobs j WHERE j.id = ?1");
    conn.prepare_cached(&sql)?
        .query_row(params![job_id], row_to_desktop_job)
        .optional()
        .map_err(StorageError::from)
}

fn get_desktop_job_conn(
    conn: &Connection,
    platform: Platform,
    external_id: &str,
) -> Result<Option<DesktopJob>, StorageError> {
    let sql = format!(
        "SELECT {FULL_JOB_SELECT_COLS} FROM jobs j WHERE j.platform = ?1 AND j.external_id = ?2"
    );
    conn.prepare_cached(&sql)?
        .query_row(params![platform.as_str(), external_id], row_to_desktop_job)
        .optional()
        .map_err(StorageError::from)
}
pub(crate) fn get_desktop_tuning_conn(conn: &Connection) -> TuningSettings {
    let raw: Result<String, _> =
        conn.query_row("SELECT tuning_json FROM sync_state WHERE id = 1", [], |r| {
            r.get(0)
        });
    raw.map(|s| TuningSettings::from_json_clamped(&s))
        .unwrap_or_default()
}

pub(crate) fn get_sync_state_conn(conn: &Connection) -> Result<SyncState, StorageError> {
    let mut stmt = conn.prepare_cached(
        "SELECT server_base_url, monitoring_mode, local_paused,
                local_window_start_eet, local_window_end_eet,
                last_synced_seq_id, last_event_seq_id, alerts_paused, sidebar_collapsed, theme_mode,
                moli_enabled, moli_path, moli_readiness_timeout_secs, moli_process_timeout_secs,
                proxy_mode, proxy_custom_url,
                tracked_alerts_enabled, health_warnings_enabled, coverage_gap_os_alerts,
                notification_sound_enabled, tray_unread_badge_enabled,
                notification_batch_threshold, notification_click_action,
                mute_low_quality_alerts,
                ui_zoom, start_minimized, preferred_browser,
                inbox_auto_mark_read, inbox_show_deferred_banner,
                analytics_timezone, analytics_time_range,
                cleanup_cutoff_days, history_auto_prune_schedule,
                last_history_prune_at, tracked_event_retention_days,
                auto_backup_enabled, backup_cadence, backup_retention_count,
                backup_dir, last_auto_backup_at,
                update_channel, update_auto_check, update_server_url, tuning_json,
                default_apply_action, app_apply_action, notification_apply_action,
                app_apply_auto_submit, notification_apply_auto_submit,
                app_apply_override_rules, notification_apply_override_rules
         FROM sync_state WHERE id = 1",
    )?;
    stmt.query_row([], |r| {
        let mode_raw = crate::col_str(r, 1)?;
        let theme_raw = crate::col_str(r, 9)?;
        let moli_path_raw: String = r.get(11)?;
        let readiness_raw: i64 = r.get(12)?;
        let process_raw: i64 = r.get(13)?;
        let proxy_mode_raw = crate::col_str(r, 14)?;
        let proxy_url_raw: String = r.get(15)?;
        let batch_threshold_raw: i64 = r.get(21)?;
        let click_action_raw = crate::col_str(r, 22)?;
        let ui_zoom_raw: f64 = r.get(24)?;
        let preferred_browser_raw: String = r.get(26)?;
        let analytics_tz_raw = crate::col_str(r, 29)?;
        let analytics_range_raw = crate::col_str(r, 30)?;
        let cleanup_days_raw: i64 = r.get(31)?;
        let prune_sched_raw = crate::col_str(r, 32)?;
        let last_prune_at = crate::col_dt(r, 33)?;
        let retention_days_raw: i64 = r.get(34)?;
        let auto_backup_enabled = r.get::<_, i64>(35)? != 0;
        let backup_cadence_raw = crate::col_str(r, 36)?;
        let backup_retention_raw: i64 = r.get(37)?;
        let backup_dir_raw: String = r.get(38)?;
        let last_auto_backup_at = crate::col_dt(r, 39)?;
        let update_channel_raw = crate::col_str(r, 40)?;
        let update_auto_check = r.get::<_, i64>(41)? != 0;
        let update_server_url_raw: String = r.get(42)?;
        let tuning_json: String = r.get(43)?;
        let default_apply_action_raw = crate::col_str(r, 44)?;
        let app_apply_action_raw = crate::col_str(r, 45)?;
        let notification_apply_action_raw = crate::col_str(r, 46)?;
        let app_apply_auto_submit = r.get::<_, i64>(47)? != 0;
        let notification_apply_auto_submit = r.get::<_, i64>(48)? != 0;
        let app_apply_override_rules = r.get::<_, i64>(49)? != 0;
        let notification_apply_override_rules = r.get::<_, i64>(50)? != 0;
        let tuning = TuningSettings::from_json_clamped(&tuning_json);
        let (readiness_secs, process_secs) = clamp_moli_timeouts(
            u64::try_from(readiness_raw).unwrap_or(DEFAULT_MOLI_READINESS_TIMEOUT_SECS),
            u64::try_from(process_raw).unwrap_or(DEFAULT_MOLI_PROCESS_TIMEOUT_SECS),
        );
        let notification_batch_threshold = clamp_notification_batch_threshold(
            u32::try_from(batch_threshold_raw).unwrap_or(DEFAULT_NOTIFICATION_BATCH_THRESHOLD),
        );
        let cleanup_cutoff_days = clamp_cleanup_cutoff_days(
            u32::try_from(cleanup_days_raw).unwrap_or(DEFAULT_CLEANUP_CUTOFF_DAYS),
        );
        let tracked_event_retention_days = clamp_tracked_event_retention_days(
            u32::try_from(retention_days_raw).unwrap_or(DEFAULT_TRACKED_EVENT_RETENTION_DAYS),
        );
        let backup_retention_count = clamp_backup_retention_count(
            u32::try_from(backup_retention_raw).unwrap_or(DEFAULT_BACKUP_RETENTION_COUNT),
        );
        Ok(SyncState {
            server_base_url: r.get(0)?,
            monitoring_mode: MonitoringMode::from_str(mode_raw).unwrap_or(MonitoringMode::Radar),
            local_paused: r.get::<_, i64>(2)? != 0,
            local_window_start_eet: r.get(3)?,
            local_window_end_eet: r.get(4)?,
            last_synced_seq_id: r.get(5)?,
            last_event_seq_id: r.get(6)?,
            alerts_paused: r.get::<_, i64>(7)? != 0,
            sidebar_collapsed: r.get::<_, i64>(8)? != 0,
            theme_mode: ThemeMode::from_str(theme_raw).unwrap_or(ThemeMode::Auto),
            moli_enabled: r.get::<_, i64>(10)? != 0,
            moli_path: if moli_path_raw.trim().is_empty() {
                DEFAULT_MOLI_PATH.to_string()
            } else {
                moli_path_raw
            },
            moli_readiness_timeout_secs: readiness_secs,
            moli_process_timeout_secs: process_secs,
            proxy_mode: ProxyMode::from_str(proxy_mode_raw).unwrap_or(ProxyMode::Direct),
            proxy_custom_url: if proxy_url_raw.trim().is_empty() {
                String::new()
            } else {
                strip_proxy_credentials(&proxy_url_raw)
            },
            tracked_alerts_enabled: r.get::<_, i64>(16)? != 0,
            health_warnings_enabled: r.get::<_, i64>(17)? != 0,
            coverage_gap_os_alerts: r.get::<_, i64>(18)? != 0,
            notification_sound_enabled: r.get::<_, i64>(19)? != 0,
            tray_unread_badge_enabled: r.get::<_, i64>(20)? != 0,
            notification_batch_threshold,
            notification_click_action: NotificationClickAction::from_str(click_action_raw)
                .unwrap_or(NotificationClickAction::OpenWindow),
            mute_low_quality_alerts: r.get::<_, i64>(23)? != 0,
            ui_zoom: if ui_zoom_raw.is_finite() {
                clamp_ui_zoom(ui_zoom_raw as f32)
            } else {
                DEFAULT_UI_ZOOM
            },
            start_minimized: r.get::<_, i64>(25)? != 0,
            preferred_browser: preferred_browser_raw.trim().to_string(),
            inbox_auto_mark_read: r.get::<_, i64>(27)? != 0,
            inbox_show_deferred_banner: r.get::<_, i64>(28)? != 0,
            analytics_timezone: AnalyticsTimezone::from_str(analytics_tz_raw)
                .unwrap_or(AnalyticsTimezone::UtcPlus2),
            analytics_time_range: AnalyticsTimeRange::from_str(analytics_range_raw)
                .unwrap_or(AnalyticsTimeRange::Days30),
            cleanup_cutoff_days,
            history_auto_prune_schedule: HistoryAutoPruneSchedule::from_str(prune_sched_raw)
                .unwrap_or(HistoryAutoPruneSchedule::Off),
            last_history_prune_at: last_prune_at,
            tracked_event_retention_days,
            auto_backup_enabled,
            backup_cadence: BackupCadence::from_str(backup_cadence_raw)
                .unwrap_or(BackupCadence::Daily),
            backup_retention_count,
            backup_dir: backup_dir_raw.trim().to_string(),
            last_auto_backup_at,
            update_channel: UpdateChannel::from_str(update_channel_raw)
                .unwrap_or(UpdateChannel::Stable),
            update_auto_check,
            update_server_url: update_server_url_raw.trim().to_string(),
            tuning,
            default_apply_action: ApplyAction::from_str(default_apply_action_raw)
                .unwrap_or(ApplyAction::PrefillTemplate),
            app_apply_action: ApplyAction::from_str(app_apply_action_raw)
                .unwrap_or(ApplyAction::PrefillTemplate),
            notification_apply_action: ApplyAction::from_str(notification_apply_action_raw)
                .unwrap_or(ApplyAction::PrefillTemplate),
            app_apply_auto_submit,
            notification_apply_auto_submit,
            app_apply_override_rules,
            notification_apply_override_rules,
        })
    })
    .map_err(StorageError::from)
}

pub(crate) fn get_quiet_hours_conn(conn: &Connection) -> Result<QuietHoursConfig, StorageError> {
    let mut stmt = conn.prepare_cached(
        "SELECT enabled, start_eet, end_eet FROM quiet_hours_config WHERE id = 1",
    )?;
    stmt.query_row([], |r| {
        Ok(QuietHoursConfig {
            enabled: r.get::<_, i64>(0)? != 0,
            start_eet: r.get(1)?,
            end_eet: r.get(2)?,
        })
    })
    .map_err(StorageError::from)
}

pub(crate) fn list_filter_profiles_conn(
    conn: &Connection,
) -> Result<Vec<FilterProfile>, StorageError> {
    let mut stmt = conn.prepare_cached(
        "SELECT id, name, enabled, platforms_json, categories_json, allow_missing_category,
                project_type_filter, include_keywords_json, include_mode, exclude_keywords_json,
                tags_json, min_budget, max_budget, allow_missing_budget, max_offers
         FROM filter_profiles ORDER BY id ASC",
    )?;
    let rows = stmt.query_map([], row_to_filter_profile)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

fn build_server_job_detail_for_existing(
    existing: &DesktopJob,
    sj: &ServerJob,
    keep_ready: bool,
) -> JobDetailData {
    let only_if_missing_str = |cur: &Option<String>, inc: &Option<String>| {
        if cur.as_deref().is_some_and(|s| !s.trim().is_empty()) {
            None
        } else {
            inc.clone()
        }
    };

    if keep_ready {
        return JobDetailData {
            description: (existing.job.description.trim().is_empty()
                && !sj.job.description.trim().is_empty())
            .then(|| sj.job.description.clone()),
            budget_min: existing
                .job
                .budget_min
                .is_none()
                .then_some(sj.job.budget_min)
                .flatten(),
            budget_max: existing
                .job
                .budget_max
                .is_none()
                .then_some(sj.job.budget_max)
                .flatten(),
            currency: only_if_missing_str(&existing.job.currency, &sj.job.currency),
            budget_raw: only_if_missing_str(&existing.job.budget_raw, &sj.job.budget_raw),
            category: only_if_missing_str(&existing.job.category, &sj.job.category),
            skills: sj.job.skills.clone(),
            offers_count: existing
                .job
                .offers_count
                .is_none()
                .then_some(sj.job.offers_count)
                .flatten(),
            offers_count_is_lower_bound: existing.job.offers_count.is_none()
                && sj.job.offers_count_is_lower_bound,
            project_type: existing
                .job
                .project_type
                .is_none()
                .then_some(sj.job.project_type)
                .flatten(),
            renew_every: existing
                .job
                .renew_every
                .is_none()
                .then_some(sj.job.renew_every)
                .flatten(),
            renew_raw: only_if_missing_str(&existing.job.renew_raw, &sj.job.renew_raw),
            duration_raw: only_if_missing_str(&existing.job.duration_raw, &sj.job.duration_raw),
            duration_days: existing
                .job
                .duration_days
                .is_none()
                .then_some(sj.job.duration_days)
                .flatten(),
            project_status: existing
                .job
                .project_status
                .is_none()
                .then_some(sj.job.project_status)
                .flatten(),
            client_metrics_json: only_if_missing_str(
                &existing.job.client_metrics_json,
                &sj.job.client_metrics_json,
            ),
            attachments_json: only_if_missing_str(
                &existing.job.attachments_json,
                &sj.job.attachments_json,
            ),
            last_activity_at: existing
                .job
                .last_activity_at
                .is_none()
                .then_some(sj.job.last_activity_at)
                .flatten(),
            agreed_price: existing
                .job
                .agreed_price
                .is_none()
                .then_some(sj.job.agreed_price)
                .flatten(),
            agreed_duration_days: existing
                .job
                .agreed_duration_days
                .is_none()
                .then_some(sj.job.agreed_duration_days)
                .flatten(),
            views_count: existing
                .job
                .views_count
                .is_none()
                .then_some(sj.job.views_count)
                .flatten(),
            work_started_at: existing
                .job
                .work_started_at
                .is_none()
                .then_some(sj.job.work_started_at)
                .flatten(),
            completed_at: existing
                .job
                .completed_at
                .is_none()
                .then_some(sj.job.completed_at)
                .flatten(),
            category_id: existing
                .job
                .category_id
                .is_none()
                .then_some(sj.job.category_id)
                .flatten(),
            posted_at: existing
                .job
                .posted_at
                .is_none()
                .then_some(sj.job.posted_at)
                .flatten(),
            posted_raw: only_if_missing_str(&existing.job.posted_raw, &sj.job.posted_raw),
        };
    }

    // Never overwrite a non-empty cached description with a non-Ready (Stage 1 excerpt) payload.
    let description = (!sj.job.description.trim().is_empty()
        && (sj.detail_status == DetailFetchStatus::Ready
            || existing.job.description.trim().is_empty()))
    .then(|| sj.job.description.clone());

    JobDetailData {
        description,
        budget_min: sj.job.budget_min,
        budget_max: sj.job.budget_max,
        currency: sj.job.currency.clone(),
        budget_raw: sj.job.budget_raw.clone(),
        category: sj.job.category.clone(),
        skills: sj.job.skills.clone(),
        offers_count: sj.job.offers_count,
        offers_count_is_lower_bound: sj.job.offers_count_is_lower_bound,
        project_type: sj.job.project_type,
        renew_every: sj.job.renew_every,
        renew_raw: sj.job.renew_raw.clone(),
        duration_raw: sj.job.duration_raw.clone(),
        duration_days: sj.job.duration_days,
        project_status: sj.job.project_status,
        client_metrics_json: sj.job.client_metrics_json.clone(),
        attachments_json: sj.job.attachments_json.clone(),
        last_activity_at: sj.job.last_activity_at,
        agreed_price: sj.job.agreed_price,
        agreed_duration_days: sj.job.agreed_duration_days,
        views_count: sj.job.views_count,
        work_started_at: sj.job.work_started_at,
        completed_at: sj.job.completed_at,
        category_id: sj.job.category_id,
        posted_at: sj.job.posted_at,
        posted_raw: sj.job.posted_raw.clone(),
    }
}

fn merge_existing_server_job_conn(
    tx: &Connection,
    mut existing: DesktopJob,
    sj: &ServerJob,
    policy: ExistingDetailPolicy,
) -> Result<(DesktopJob, bool), StorageError> {
    let keep_ready = existing.detail_status == DetailFetchStatus::Ready
        && sj.detail_status != DetailFetchStatus::Ready
        && match policy {
            ExistingDetailPolicy::NeverDowngradeReady => true,
            ExistingDetailPolicy::PreserveReadyExceptDeferred => {
                sj.detail_status != DetailFetchStatus::Deferred
            }
        };

    let prev_job = existing.job.clone();
    let prev_server_seq_id = existing.server_seq_id;
    let prev_detail_status = existing.detail_status;
    let prev_detail_fetched_at = existing.detail_fetched_at;
    let prev_detail_last_attempt_at = existing.detail_last_attempt_at;
    let prev_detail_error = existing.detail_error.clone();

    let incoming = build_server_job_detail_for_existing(&existing, sj, keep_ready);
    merge_detail_non_destructive(&mut existing.job, incoming);

    let detail_status = if keep_ready {
        DetailFetchStatus::Ready
    } else {
        sj.detail_status
    };
    let detail_fetched_at = if sj.detail_status == DetailFetchStatus::Ready {
        match (
            existing.detail_fetched_at,
            sj.detail_fetched_at.map(truncate_utc_secs),
        ) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => b.or(a),
        }
    } else {
        existing.detail_fetched_at
    };
    let detail_last_attempt_at = if keep_ready {
        existing.detail_last_attempt_at
    } else {
        match (
            existing.detail_last_attempt_at,
            sj.detail_last_attempt_at.map(truncate_utc_secs),
        ) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        }
    };
    let detail_error = if detail_status == DetailFetchStatus::Ready {
        None
    } else {
        sj.detail_error
            .clone()
            .or_else(|| existing.detail_error.clone())
    };
    let server_seq_id = existing.server_seq_id.or(Some(sj.seq_id));

    let changed = existing.job != prev_job
        || server_seq_id != prev_server_seq_id
        || detail_status != prev_detail_status
        || detail_fetched_at != prev_detail_fetched_at
        || detail_last_attempt_at != prev_detail_last_attempt_at
        || detail_error != prev_detail_error;

    if changed {
        let skills_json = serde_json::to_string(&existing.job.skills)?;
        let search_text_norm = build_search_text_norm(
            &existing.job.title,
            &existing.job.description,
            &existing.job.skills,
        );

        // Note: explicitly omit `is_read`, `is_bookmarked`, `is_applied`, `is_hidden`,
        // `is_matched`, `matched_profile_ids_json`, `notification_state`, and `notes`
        // so server syncs and refreshes never clobber user state (#29, #30/#35, #99).
        tx.prepare_cached(
            "UPDATE jobs SET
                server_seq_id = ?1,
                description = ?2, budget_min = ?3, budget_max = ?4, currency = ?5,
                budget_raw = ?6, category = ?7, skills_json = ?8, offers_count = ?9,
                project_type = ?10, renew_every = ?11, renew_raw = ?12,
                duration_raw = ?13, duration_days = ?14, project_status = ?15,
                client_metrics_json = ?16, posted_at = ?17, posted_raw = ?18,
                search_text_norm = ?19,
                detail_status = ?20, detail_fetched_at = ?21,
                detail_last_attempt_at = ?22, detail_error = ?23,
                attachments_json = ?24, last_activity_at = ?25,
                offers_count_is_lower_bound = ?26,
                agreed_price = ?27, agreed_duration_days = ?28, views_count = ?29,
                work_started_at = ?30, completed_at = ?31, category_id = ?32
             WHERE id = ?33",
        )?
        .execute(params![
            server_seq_id,
            existing.job.description,
            existing.job.budget_min,
            existing.job.budget_max,
            existing.job.currency,
            existing.job.budget_raw,
            existing.job.category,
            skills_json,
            existing.job.offers_count.map(i64::from),
            existing.job.project_type.map(ProjectType::as_str),
            existing.job.renew_every.map(RenewalPeriod::as_str),
            existing.job.renew_raw,
            existing.job.duration_raw,
            existing.job.duration_days.map(i64::from),
            existing.job.project_status.map(ProjectStatus::as_str),
            existing.job.client_metrics_json,
            fmt_dt(existing.job.posted_at),
            existing.job.posted_raw,
            search_text_norm,
            detail_status.as_str(),
            fmt_dt(detail_fetched_at),
            fmt_dt(detail_last_attempt_at),
            detail_error,
            existing.job.attachments_json,
            fmt_dt(existing.job.last_activity_at.map(truncate_utc_secs)),
            existing.job.offers_count_is_lower_bound as i64,
            existing.job.agreed_price,
            existing.job.agreed_duration_days.map(i64::from),
            existing.job.views_count.map(i64::from),
            fmt_dt(existing.job.work_started_at.map(truncate_utc_secs)),
            fmt_dt(existing.job.completed_at.map(truncate_utc_secs)),
            existing.job.category_id.map(i64::from),
            existing.id,
        ])?;
    }

    existing.server_seq_id = server_seq_id;
    existing.detail_status = detail_status;
    existing.detail_fetched_at = detail_fetched_at;
    existing.detail_last_attempt_at = detail_last_attempt_at;
    existing.detail_error = detail_error;
    Ok((existing, changed))
}

fn insert_new_server_job_conn(
    tx: &Connection,
    sj: &ServerJob,
    source: JobSource,
    matched_profile_ids: &[i64],
    notification_state: NotificationState,
) -> Result<DesktopJob, StorageError> {
    let skills_json = serde_json::to_string(&sj.job.skills)?;
    let matched_json = serde_json::to_string(matched_profile_ids)?;
    let is_matched = !matched_profile_ids.is_empty();
    let search_text_norm =
        build_search_text_norm(&sj.job.title, &sj.job.description, &sj.job.skills);
    let mut persisted_job = sj.job.clone();
    persisted_job.posted_at = sj.job.posted_at.map(truncate_utc_secs);
    persisted_job.scraped_at = truncate_utc_secs(sj.job.scraped_at);
    persisted_job.last_activity_at = sj.job.last_activity_at.map(truncate_utc_secs);
    persisted_job.work_started_at = sj.job.work_started_at.map(truncate_utc_secs);
    persisted_job.completed_at = sj.job.completed_at.map(truncate_utc_secs);
    let detail_fetched_at = sj.detail_fetched_at.map(truncate_utc_secs);
    let detail_last_attempt_at = sj.detail_last_attempt_at.map(truncate_utc_secs);

    tx.prepare_cached(
        "INSERT INTO jobs (
            server_seq_id, source, platform, external_id, title, description, url,
            budget_min, budget_max, currency, budget_raw, category, skills_json,
            offers_count, project_type, renew_every, renew_raw,
            duration_raw, duration_days, project_status, client_metrics_json,
            posted_at, posted_raw, scraped_at,
            is_read, is_bookmarked, is_applied, is_hidden,
            is_matched, matched_profile_ids_json, notification_state, search_text_norm,
            detail_status, detail_fetched_at, detail_last_attempt_at, detail_error,
            attachments_json, last_activity_at, offers_count_is_lower_bound,
            agreed_price, agreed_duration_days, views_count,
            work_started_at, completed_at, category_id
         ) VALUES (
            ?1, ?2, ?3, ?4, ?5, ?6, ?7,
            ?8, ?9, ?10, ?11, ?12, ?13,
            ?14, ?15, ?16, ?17,
            ?18, ?19, ?20, ?21,
            ?22, ?23, ?24,
            0, 0, 0, 0,
            ?25, ?26, ?27, ?28,
            ?29, ?30, ?31, ?32,
            ?33, ?34, ?35,
            ?36, ?37, ?38,
            ?39, ?40, ?41
         )",
    )?
    .execute(params![
        sj.seq_id,
        source.as_str(),
        persisted_job.platform.as_str(),
        persisted_job.external_id,
        persisted_job.title,
        persisted_job.description,
        persisted_job.url,
        persisted_job.budget_min,
        persisted_job.budget_max,
        persisted_job.currency,
        persisted_job.budget_raw,
        persisted_job.category,
        skills_json,
        persisted_job.offers_count.map(i64::from),
        persisted_job.project_type.map(ProjectType::as_str),
        persisted_job.renew_every.map(RenewalPeriod::as_str),
        persisted_job.renew_raw,
        persisted_job.duration_raw,
        persisted_job.duration_days.map(i64::from),
        persisted_job.project_status.map(ProjectStatus::as_str),
        persisted_job.client_metrics_json,
        fmt_dt(persisted_job.posted_at),
        persisted_job.posted_raw,
        format_utc_secs(persisted_job.scraped_at),
        is_matched as i64,
        matched_json,
        notification_state.as_str(),
        search_text_norm,
        sj.detail_status.as_str(),
        fmt_dt(detail_fetched_at),
        fmt_dt(detail_last_attempt_at),
        sj.detail_error,
        persisted_job.attachments_json,
        fmt_dt(persisted_job.last_activity_at),
        persisted_job.offers_count_is_lower_bound as i64,
        persisted_job.agreed_price,
        persisted_job.agreed_duration_days.map(i64::from),
        persisted_job.views_count.map(i64::from),
        fmt_dt(persisted_job.work_started_at),
        fmt_dt(persisted_job.completed_at),
        persisted_job.category_id.map(i64::from),
    ])?;
    let id = tx.last_insert_rowid();
    let (is_applied, notes) = crate::proposal_store::auto_link_proposals_for_new_job(
        tx,
        id,
        persisted_job.platform,
        &persisted_job.external_id,
    )?;

    Ok(DesktopJob {
        id,
        server_seq_id: Some(sj.seq_id),
        source,
        job: persisted_job,
        is_read: false,
        is_bookmarked: false,
        is_applied,
        is_hidden: false,
        is_matched,
        matched_profile_ids: matched_profile_ids.to_vec(),
        notification_state,
        detail_status: sj.detail_status,
        detail_fetched_at,
        detail_last_attempt_at,
        detail_error: sj.detail_error.clone(),
        notes,
    })
}

pub(crate) fn update_job_detail_conn(
    tx: &Connection,
    platform: Platform,
    external_id: &str,
    incoming: Option<&JobDetailData>,
    meta: &DetailFetchMeta,
) -> Result<Option<DesktopJob>, StorageError> {
    let Some(mut current) = get_desktop_job_conn(tx, platform, external_id)? else {
        return Ok(None);
    };

    if let Some(detail) = incoming {
        merge_detail_non_destructive(&mut current.job, detail.clone());
    }
    let detail_fetched_at = if meta.status == DetailFetchStatus::Ready {
        meta.fetched_at.map(truncate_utc_secs)
    } else {
        current.detail_fetched_at
    };
    let detail_last_attempt_at = meta
        .last_attempt_at
        .map(truncate_utc_secs)
        .or(current.detail_last_attempt_at);
    let detail_error = if meta.status == DetailFetchStatus::Ready {
        None
    } else {
        meta.error.clone()
    };
    let skills_json = serde_json::to_string(&current.job.skills)?;
    let search_text_norm = build_search_text_norm(
        &current.job.title,
        &current.job.description,
        &current.job.skills,
    );

    tx.execute(
        "UPDATE jobs SET
            description = ?1, budget_min = ?2, budget_max = ?3, currency = ?4,
            budget_raw = ?5, category = ?6, skills_json = ?7, offers_count = ?8,
            project_type = ?9, renew_every = ?10, renew_raw = ?11,
            duration_raw = ?12, duration_days = ?13, project_status = ?14,
            client_metrics_json = ?15, posted_at = ?16, posted_raw = ?17,
            search_text_norm = ?18,
            detail_status = ?19, detail_fetched_at = ?20,
            detail_last_attempt_at = ?21, detail_error = ?22,
            attachments_json = ?23, last_activity_at = ?24,
            offers_count_is_lower_bound = ?25,
            agreed_price = ?26, agreed_duration_days = ?27, views_count = ?28,
            work_started_at = ?29, completed_at = ?30, category_id = ?31
         WHERE id = ?32",
        params![
            current.job.description,
            current.job.budget_min,
            current.job.budget_max,
            current.job.currency,
            current.job.budget_raw,
            current.job.category,
            skills_json,
            current.job.offers_count.map(i64::from),
            current.job.project_type.map(ProjectType::as_str),
            current.job.renew_every.map(RenewalPeriod::as_str),
            current.job.renew_raw,
            current.job.duration_raw,
            current.job.duration_days.map(i64::from),
            current.job.project_status.map(ProjectStatus::as_str),
            current.job.client_metrics_json,
            fmt_dt(current.job.posted_at),
            current.job.posted_raw,
            search_text_norm,
            meta.status.as_str(),
            fmt_dt(detail_fetched_at),
            fmt_dt(detail_last_attempt_at),
            detail_error,
            current.job.attachments_json,
            fmt_dt(current.job.last_activity_at.map(truncate_utc_secs)),
            current.job.offers_count_is_lower_bound as i64,
            current.job.agreed_price,
            current.job.agreed_duration_days.map(i64::from),
            current.job.views_count.map(i64::from),
            fmt_dt(current.job.work_started_at.map(truncate_utc_secs)),
            fmt_dt(current.job.completed_at.map(truncate_utc_secs)),
            current.job.category_id.map(i64::from),
            current.id,
        ],
    )?;

    current.detail_status = meta.status;
    current.detail_fetched_at = detail_fetched_at;
    current.detail_last_attempt_at = detail_last_attempt_at;
    current.detail_error = detail_error;
    Ok(Some(current))
}

fn has_active_filter_profiles_conn(conn: &Connection) -> Result<bool, StorageError> {
    let mut stmt =
        conn.prepare_cached("SELECT EXISTS(SELECT 1 FROM filter_profiles WHERE enabled = 1)")?;
    let exists: i64 = stmt.query_row([], |r| r.get(0))?;
    Ok(exists != 0)
}

pub(crate) fn reevaluate_all_jobs_conn(conn: &Connection) -> Result<usize, StorageError> {
    let compiled_profiles: Vec<CompiledProfile> = {
        let mut stmt = conn.prepare_cached(
            "SELECT id, name, enabled, platforms_json, categories_json, allow_missing_category,
                    project_type_filter, include_keywords_json, include_mode, exclude_keywords_json,
                    tags_json, min_budget, max_budget, allow_missing_budget, max_offers
             FROM filter_profiles WHERE enabled = 1 ORDER BY id ASC",
        )?;
        stmt.query_map([], row_to_filter_profile)?
            .map(|res| res.map(|p| CompiledProfile::compile(&p)))
            .collect::<Result<Vec<_>, _>>()?
    };

    // Collect only changed `(id, is_matched, matched_ids)` diffs while streaming rows so
    // full historical descriptions are never held simultaneously in RAM.
    let mut pending_updates: Vec<(i64, bool, Vec<i64>)> = Vec::new();
    {
        let mut stmt = conn.prepare_cached(
            "SELECT id, platform, title, description, budget_min, budget_max, currency, budget_raw,
                    category, skills_json, offers_count, project_type, is_matched,
                    matched_profile_ids_json, offers_count_is_lower_bound
             FROM jobs",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let id: i64 = r.get(0)?;
            let platform_str: String = r.get(1)?;
            let skills_json: String = r.get(9)?;
            let offers: Option<i64> = r.get(10)?;
            let project_type_raw: Option<String> = r.get(11)?;
            let was_matched = r.get::<_, i64>(12)? != 0;
            let matched_json: String = r.get(13)?;
            let offers_lower_bound: i64 = r.get(14)?;
            let prev_ids: Vec<i64> = serde_json::from_str(&matched_json).unwrap_or_default();

            let job = ScrapedJob {
                platform: Platform::from_str(&platform_str).unwrap_or(Platform::Mostaql),
                external_id: String::new(),
                title: r.get(2)?,
                description: r.get(3)?,
                url: String::new(),
                budget_min: r.get(4)?,
                budget_max: r.get(5)?,
                currency: r.get(6)?,
                budget_raw: r.get(7)?,
                category: r.get(8)?,
                skills: serde_json::from_str(&skills_json).unwrap_or_default(),
                offers_count: offers.and_then(|n| u32::try_from(n).ok()),
                offers_count_is_lower_bound: offers_lower_bound != 0,
                project_type: project_type_raw.and_then(|s| ProjectType::from_str(&s).ok()),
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
                posted_at: None,
                posted_raw: None,
                scraped_at: Utc::now(),
            };
            let matched_ids = evaluate_compiled_profiles(&job, &compiled_profiles);
            let is_matched = !matched_ids.is_empty();
            if is_matched != was_matched || matched_ids != prev_ids {
                pending_updates.push((id, is_matched, matched_ids));
            }
        }
    }

    if pending_updates.is_empty() {
        return Ok(0);
    }

    let mut update_stmt = conn.prepare_cached(
        "UPDATE jobs SET is_matched = ?1, matched_profile_ids_json = ?2 WHERE id = ?3",
    )?;
    for (id, is_matched, matched_ids) in &pending_updates {
        let matched_json = serde_json::to_string(matched_ids)?;
        update_stmt.execute(params![*is_matched as i64, matched_json, id])?;
    }
    Ok(pending_updates.len())
}

/// Maps a lightweight `SUMMARY_JOB_SELECT_COLS` row without touching `description`,
/// `client_metrics_json`, `attachments_json`, `skills_json`, or detail-only columns (#148).
fn row_to_desktop_job_summary(r: &rusqlite::Row<'_>) -> rusqlite::Result<DesktopJob> {
    let source_str = crate::col_str(r, 2)?;
    let platform_str = crate::col_str(r, 3)?;
    let offers: Option<i64> = r.get(12)?;
    let project_type_raw = crate::col_opt_str(r, 13)?;
    let renew_every_raw = crate::col_opt_str(r, 14)?;
    let duration_days_raw: Option<i64> = r.get(17)?;
    let project_status_raw = crate::col_opt_str(r, 18)?;
    let scraped_at = crate::col_dt(r, 21)?.unwrap_or_else(Utc::now);
    let is_read: i64 = r.get(22)?;
    let is_bookmarked: i64 = r.get(23)?;
    let is_applied: i64 = r.get(24)?;
    let is_hidden: i64 = r.get(25)?;
    let is_matched: i64 = r.get(26)?;
    let matched_json = crate::col_str(r, 27)?;
    let notif_str = crate::col_str(r, 28)?;
    let detail_status_raw = crate::col_opt_str(r, 29)?;
    let offers_lower_bound: i64 = r.get(34)?;
    let detail_status = detail_status_raw
        .and_then(|s| DetailFetchStatus::from_str(s).ok())
        .unwrap_or(DetailFetchStatus::Ready);

    Ok(DesktopJob {
        id: r.get(0)?,
        server_seq_id: r.get(1)?,
        source: JobSource::from_str(source_str).unwrap_or(JobSource::Server),
        job: ScrapedJob {
            platform: Platform::from_str(platform_str).unwrap_or(Platform::Mostaql),
            external_id: r.get(4)?,
            title: r.get(5)?,
            description: String::new(),
            url: r.get(6)?,
            budget_min: r.get(7)?,
            budget_max: r.get(8)?,
            currency: r.get(9)?,
            budget_raw: r.get(10)?,
            category: r.get(11)?,
            skills: Vec::new(),
            offers_count: offers.and_then(|n| u32::try_from(n).ok()),
            offers_count_is_lower_bound: offers_lower_bound != 0,
            project_type: project_type_raw.and_then(|s| ProjectType::from_str(s).ok()),
            renew_every: renew_every_raw.and_then(|s| RenewalPeriod::from_str(s).ok()),
            renew_raw: r.get(15)?,
            duration_raw: r.get(16)?,
            duration_days: duration_days_raw.and_then(|n| u32::try_from(n).ok()),
            project_status: project_status_raw.and_then(|s| ProjectStatus::from_str(s).ok()),
            client_metrics_json: None,
            attachments_json: None,
            last_activity_at: None,
            agreed_price: None,
            agreed_duration_days: None,
            views_count: None,
            work_started_at: None,
            completed_at: None,
            category_id: None,
            posted_at: crate::col_dt(r, 19)?,
            posted_raw: r.get(20)?,
            scraped_at,
        },
        is_read: is_read != 0,
        is_bookmarked: is_bookmarked != 0,
        is_applied: is_applied != 0,
        is_hidden: is_hidden != 0,
        is_matched: is_matched != 0,
        matched_profile_ids: serde_json::from_str(matched_json).unwrap_or_default(),
        notification_state: NotificationState::from_str(notif_str)
            .unwrap_or(NotificationState::NotMatched),
        detail_status,
        detail_fetched_at: crate::col_dt(r, 30)?,
        detail_last_attempt_at: crate::col_dt(r, 31)?,
        detail_error: r.get(32)?,
        notes: r.get(33)?,
    })
}

fn row_to_desktop_job(r: &rusqlite::Row<'_>) -> rusqlite::Result<DesktopJob> {
    let source_str = crate::col_str(r, 2)?;
    let platform_str = crate::col_str(r, 3)?;
    let skills_json = crate::col_str(r, 13)?;
    let offers: Option<i64> = r.get(14)?;
    let project_type_raw = crate::col_opt_str(r, 15)?;
    let renew_every_raw = crate::col_opt_str(r, 16)?;
    let duration_days_raw: Option<i64> = r.get(19)?;
    let project_status_raw = crate::col_opt_str(r, 20)?;
    let scraped_at = crate::col_dt(r, 24)?.unwrap_or_else(Utc::now);
    let is_read: i64 = r.get(25)?;
    let is_bookmarked: i64 = r.get(26)?;
    let is_applied: i64 = r.get(27)?;
    let is_hidden: i64 = r.get(28)?;
    let is_matched: i64 = r.get(29)?;
    let matched_json = crate::col_str(r, 30)?;
    let notif_str = crate::col_str(r, 31)?;
    let description: String = r.get(6)?;
    let detail_status_raw = crate::col_opt_str(r, 32)?;
    let offers_lower_bound: i64 = r.get(39)?;
    let agreed_duration_raw: Option<i64> = r.get(41)?;
    let views_count_raw: Option<i64> = r.get(42)?;
    let category_id_raw: Option<i64> = r.get(45)?;
    let detail_status = detail_status_raw
        .and_then(|s| DetailFetchStatus::from_str(s).ok())
        .unwrap_or(if description.trim().is_empty() {
            DetailFetchStatus::Failed
        } else {
            DetailFetchStatus::Ready
        });

    Ok(DesktopJob {
        id: r.get(0)?,
        server_seq_id: r.get(1)?,
        source: JobSource::from_str(source_str).unwrap_or(JobSource::Server),
        job: ScrapedJob {
            platform: Platform::from_str(platform_str).unwrap_or(Platform::Mostaql),
            external_id: r.get(4)?,
            title: r.get(5)?,
            description,
            url: r.get(7)?,
            budget_min: r.get(8)?,
            budget_max: r.get(9)?,
            currency: r.get(10)?,
            budget_raw: r.get(11)?,
            category: r.get(12)?,
            skills: serde_json::from_str(skills_json).unwrap_or_default(),
            offers_count: offers.and_then(|n| u32::try_from(n).ok()),
            offers_count_is_lower_bound: offers_lower_bound != 0,
            project_type: project_type_raw.and_then(|s| ProjectType::from_str(s).ok()),
            renew_every: renew_every_raw.and_then(|s| RenewalPeriod::from_str(s).ok()),
            renew_raw: r.get(17)?,
            duration_raw: r.get(18)?,
            duration_days: duration_days_raw.and_then(|n| u32::try_from(n).ok()),
            project_status: project_status_raw.and_then(|s| ProjectStatus::from_str(s).ok()),
            client_metrics_json: r.get(21)?,
            attachments_json: r.get(37)?,
            last_activity_at: crate::col_dt(r, 38)?,
            agreed_price: r.get(40)?,
            agreed_duration_days: agreed_duration_raw.and_then(|n| u32::try_from(n).ok()),
            views_count: views_count_raw.and_then(|n| u32::try_from(n).ok()),
            work_started_at: crate::col_dt(r, 43)?,
            completed_at: crate::col_dt(r, 44)?,
            category_id: category_id_raw.and_then(|n| u32::try_from(n).ok()),
            posted_at: crate::col_dt(r, 22)?,
            posted_raw: r.get(23)?,
            scraped_at,
        },
        is_read: is_read != 0,
        is_bookmarked: is_bookmarked != 0,
        is_applied: is_applied != 0,
        is_hidden: is_hidden != 0,
        is_matched: is_matched != 0,
        matched_profile_ids: serde_json::from_str(matched_json).unwrap_or_default(),
        notification_state: NotificationState::from_str(notif_str)
            .unwrap_or(NotificationState::NotMatched),
        detail_status,
        detail_fetched_at: crate::col_dt(r, 33)?,
        detail_last_attempt_at: crate::col_dt(r, 34)?,
        detail_error: r.get(35)?,
        notes: r.get(36)?,
    })
}

fn parse_categories_json(raw: &str) -> Vec<JobCategory> {
    let Ok(keys) = serde_json::from_str::<Vec<String>>(raw) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(keys.len());
    for key in keys {
        if let Ok(cat) = JobCategory::from_str(&key)
            && !out.contains(&cat)
        {
            out.push(cat);
        }
    }
    out
}

fn row_to_filter_profile(r: &rusqlite::Row<'_>) -> rusqlite::Result<FilterProfile> {
    let platforms_json = crate::col_str(r, 3)?;
    let categories_json = crate::col_str(r, 4)?;
    let allow_missing_category: i64 = r.get(5)?;
    let project_type_raw = crate::col_str(r, 6)?;
    let include_json = crate::col_str(r, 7)?;
    let mode_str = crate::col_str(r, 8)?;
    let exclude_json = crate::col_str(r, 9)?;
    let tags_json = crate::col_str(r, 10)?;
    let max_offers: Option<i64> = r.get(14)?;

    Ok(FilterProfile {
        id: r.get(0)?,
        name: r.get(1)?,
        enabled: r.get::<_, i64>(2)? != 0,
        platforms: serde_json::from_str(platforms_json).unwrap_or_default(),
        categories: parse_categories_json(categories_json),
        allow_missing_category: allow_missing_category != 0,
        project_type_filter: ProjectTypeFilter::from_str(project_type_raw)
            .unwrap_or(ProjectTypeFilter::All),
        include_keywords: serde_json::from_str(include_json).unwrap_or_default(),
        include_mode: KeywordMode::from_str(mode_str).unwrap_or(KeywordMode::Any),
        exclude_keywords: serde_json::from_str(exclude_json).unwrap_or_default(),
        tags: serde_json::from_str(tags_json).unwrap_or_default(),
        min_budget: r.get(11)?,
        max_budget: r.get(12)?,
        allow_missing_budget: r.get::<_, i64>(13)? != 0,
        max_offers: max_offers.and_then(|n| u32::try_from(n).ok()),
    })
}

fn row_to_local_scraper(r: &rusqlite::Row<'_>) -> rusqlite::Result<LocalScraperEntry> {
    let mode_str = crate::col_str(r, 0)?;
    let platform_str = crate::col_str(r, 1)?;
    let local_ip: i64 = r.get(2)?;
    let status_str = crate::col_str(r, 3)?;
    let http_status: Option<i64> = r.get(7)?;
    let failures: i64 = r.get(8)?;
    let zeros: i64 = r.get(9)?;
    let inserted: i64 = r.get(14)?;
    let warning_json = crate::col_opt_str(r, 15)?;
    let listing_ids_json = crate::col_opt_str(r, 16)?;

    let mode = MonitoringMode::from_str(mode_str).unwrap_or(MonitoringMode::Radar);
    let platform = Platform::from_str(platform_str).unwrap_or(Platform::Mostaql);
    Ok(LocalScraperEntry {
        mode,
        platform,
        enabled: local_ip != 0,
        health: PlatformHealth {
            platform,
            status: HealthStatus::from_str(status_str).unwrap_or(HealthStatus::Idle),
            last_check_at: crate::col_dt(r, 4)?,
            last_success_at: crate::col_dt(r, 5)?,
            last_new_job_at: crate::col_dt(r, 6)?,
            last_http_status: http_status.and_then(|s| u16::try_from(s).ok()),
            consecutive_http_failures: u32::try_from(failures.max(0)).unwrap_or(0),
            consecutive_zero_parses: u32::try_from(zeros.max(0)).unwrap_or(0),
            backoff_until: crate::col_dt(r, 10)?,
            last_etag: r.get(11)?,
            last_modified: r.get(12)?,
            last_rss_etag: r.get(17)?,
            last_rss_modified: r.get(18)?,
            rss_fallback_active: r.get::<_, i64>(19)? != 0,
            last_error: r.get(13)?,
            total_inserted: inserted.max(0) as u64,
            coverage_warning: warning_json
                .and_then(|s| serde_json::from_str::<CoverageWarning>(s).ok()),
            last_listing_ids: listing_ids_json
                .and_then(|s| serde_json::from_str::<Vec<String>>(s).ok())
                .unwrap_or_default(),
        },
    })
}

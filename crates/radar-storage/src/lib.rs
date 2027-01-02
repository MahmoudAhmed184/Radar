pub mod analytics;
pub mod analytics_applications;
mod apply_rules_store;
mod automation_audit;
pub mod client_history;
pub mod data_management;
pub mod desktop_store;
mod persona_store;
mod prefill_store;
mod proposal_store;
mod scoring_store;
pub mod search;
pub mod server_store;
mod tracking_store;

pub use analytics::{
    AnalyticsKpi, AnalyticsQuery, AnalyticsReport, AnalyticsScope, AnalyticsTimeRange,
    AnalyticsTimezone, BUDGET_BUCKET_LABELS, BudgetBucket, BudgetDistribution, BudgetStats,
    CategoryCount, PlatformShareRow, PostingTimeMode, PostingTimePatterns, ProfilePipelineRow,
    SkillCount, TimeGranularity, TrendBucket, TrendMode, analytics_tz_offset,
    build_analytics_report_in_memory, format_hm_in_tz, local_components_in_tz, truncate_axis_label,
};
pub use analytics_applications::{
    AnalyticsExtraInputs, ApplicationsAnalyticsKpi, ApplicationsAnalyticsReport,
    AvgOfferComparison, BidValueTotals, BreakdownDimension, DailyCommsActivity, DraftFunnelCounts,
    DurationStats, KafiilAgreedMetrics, LabeledCount, MostaqlCommsActivity, OutcomeBreakdownRow,
    OutcomeBreakdowns, PlatformOfferStats, ProposalResultBucket, QuotaEfficiencyRow,
    ResponseSpeedSummary, ResultCountRow,
};
pub use automation_audit::{AutomationAuditSummary, AutomationAuditWindow};
pub use client_history::{
    ClientHistoryCandidateJob, ClientHistoryItem, ClientHistoryProposalInput, ClientHistorySummary,
    PriorBidSummary, PriorHireState, compute_client_history, compute_client_history_in_memory,
    extract_client_id_from_metrics_json, normalize_client_id, normalize_title_for_repost,
    title_repost_similarity,
};
pub use data_management::{
    AUTO_BACKUP_PREFIX, AUTO_BACKUP_SUFFIX, BACKUP_TEMP_PREFIX, BACKUP_TEMP_SUFFIX,
    PRE_RESTORE_BACKUP_PREFIX, available_disk_bytes, default_backup_dir_for_db,
    ensure_free_space_for_backup, find_newest_verified_auto_backup, list_auto_backups,
    parse_settings_import_json, prune_auto_backups, quarantine_database_files,
    restore_backup_into_path, sweep_stale_auto_backup_temps, sweep_stale_backup_temps,
    validate_desktop_backup,
};
pub use desktop_store::{
    CURRENT_DESKTOP_SCHEMA_VERSION, CatchUpJobOutcome, DesktopStore, InboxCounts, InboxTabCounts,
    JobListFilter, JobListQuery, JobPage, JobPageCursor, JobQualityFilter, JobRowProjection,
    JobSortOrder, JobTrackedFilter, PlatformPreference, SyncState, merge_linked_note,
    normalize_note,
};
pub use persona_store::PersonaError;
pub use prefill_store::{QueuePrefillDraftParams, QueuePrefillResult};
pub use scoring_store::DraftSaveOutcome;
pub use search::{
    Fts5TableSpec, ParsedSearchQuery, append_fts5_search_predicates, build_search_text_norm,
    escape_fts5_literal, escape_like_literal, parse_search_query,
};
pub use server_store::ServerStore;

use rusqlite::Connection;
use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("IO error creating database directory: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    TrackCapExceeded(String),
    #[error(
        "tracking cursor expired (pruned_through_seq={pruned_through_seq}, latest_seq_id={latest_seq_id})"
    )]
    CursorExpired {
        pruned_through_seq: i64,
        latest_seq_id: i64,
    },
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Validation(String),
    #[error(transparent)]
    Persona(#[from] PersonaError),
    #[error("{0}")]
    SettingsImport(String),
    #[error("backup destination already exists: {}", .0.display())]
    BackupExists(PathBuf),
    #[error(
        "insufficient disk space for backup (available {available_bytes} bytes, need at least {required_bytes} bytes)"
    )]
    InsufficientDiskSpace {
        available_bytes: u64,
        required_bytes: u64,
    },
    #[error("could not check available disk space: {0}")]
    DiskSpaceCheck(String),
    #[error("database appears corrupted ({path}): {reason}")]
    DatabaseCorrupt { path: PathBuf, reason: String },
}

/// Returns `true` when `err` represents SQLite file/page corruption (`SQLITE_NOTADB` or `SQLITE_CORRUPT`).
pub fn is_sqlite_corruption_error(err: &rusqlite::Error) -> bool {
    matches!(
        err,
        rusqlite::Error::SqliteFailure(ffi, _)
            if matches!(
                ffi.code,
                rusqlite::ErrorCode::NotADatabase | rusqlite::ErrorCode::DatabaseCorrupt
            )
    )
}

pub(crate) fn map_sqlite_err(path: &Path, err: rusqlite::Error) -> StorageError {
    if is_sqlite_corruption_error(&err) {
        StorageError::DatabaseCorrupt {
            path: path.to_path_buf(),
            reason: err.to_string(),
        }
    } else {
        StorageError::Sqlite(err)
    }
}

pub(crate) fn open_wal_connection(path: &Path) -> Result<Connection, StorageError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    // Reject non-SQLite files before invoking `sqlite3_open` so SQLite cannot unlink existing
    // `-wal` / `-shm` sidecar files before `quarantine_database_files` preserves them (#84).
    if let Ok(meta) = std::fs::metadata(path)
        && meta.is_file()
        && meta.len() > 0
    {
        use std::io::Read;
        let mut header = [0_u8; 16];
        let mut file = std::fs::File::open(path)?;
        let read = file.read(&mut header)?;
        if read < 16 || &header != b"SQLite format 3\0" {
            return Err(StorageError::DatabaseCorrupt {
                path: path.to_path_buf(),
                reason: "SQLITE_NOTADB: file is not a database".to_string(),
            });
        }
    }
    let conn = Connection::open(path).map_err(|e| map_sqlite_err(path, e))?;
    // Configure `auto_vacuum = INCREMENTAL` strictly on brand-new SQLite databases
    // before any tables or pages are written. Existing `NONE` databases are left intact
    // to avoid a blocking full rewrite (#28).
    let page_count: i64 = conn
        .query_row("PRAGMA page_count;", [], |r| r.get(0))
        .map_err(|e| map_sqlite_err(path, e))?;
    if page_count == 0 {
        conn.execute_batch("PRAGMA auto_vacuum = INCREMENTAL;")
            .map_err(|e| map_sqlite_err(path, e))?;
    }
    // SQLite official PRAGMA docs: WAL + NORMAL durability, bounded ~2 MiB page cache,
    // and in-memory temp tables/sorts.
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA foreign_keys = ON;
         PRAGMA busy_timeout = 5000;
         PRAGMA temp_store = MEMORY;
         PRAGMA cache_size = -2000;",
    )
    .map_err(|e| map_sqlite_err(path, e))?;
    conn.set_prepared_statement_cache_capacity(96);
    Ok(conn)
}

#[inline]
pub(crate) fn col_str<'a>(r: &'a rusqlite::Row<'_>, idx: usize) -> rusqlite::Result<&'a str> {
    r.get_ref(idx)?.as_str().map_err(rusqlite::Error::from)
}

#[inline]
pub(crate) fn col_opt_str<'a>(
    r: &'a rusqlite::Row<'_>,
    idx: usize,
) -> rusqlite::Result<Option<&'a str>> {
    r.get_ref(idx)?
        .as_str_or_null()
        .map_err(rusqlite::Error::from)
}

#[inline]
pub(crate) fn parse_dt_ref(raw: Option<&str>) -> Option<chrono::DateTime<chrono::Utc>> {
    raw.and_then(|s| {
        chrono::DateTime::parse_from_rfc3339(s)
            .ok()
            .map(|dt| dt.with_timezone(&chrono::Utc))
    })
}

#[inline]
pub(crate) fn col_dt(
    r: &rusqlite::Row<'_>,
    idx: usize,
) -> rusqlite::Result<Option<chrono::DateTime<chrono::Utc>>> {
    Ok(parse_dt_ref(col_opt_str(r, idx)?))
}

pub(crate) fn parse_dt(raw: Option<String>) -> Option<chrono::DateTime<chrono::Utc>> {
    parse_dt_ref(raw.as_deref())
}

pub(crate) fn fmt_dt(dt: Option<chrono::DateTime<chrono::Utc>>) -> Option<String> {
    dt.map(radar_core::format_utc_secs)
}

pub(crate) fn ensure_column(
    conn: &Connection,
    table: &str,
    col: &str,
    alter_sql: &str,
) -> Result<bool, StorageError> {
    use rusqlite::Result as SqlResult;
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let cols = stmt
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<SqlResult<Vec<_>>>()?;
    if !cols.iter().any(|c| c == col) {
        conn.execute(alter_sql, [])?;
        return Ok(true);
    }
    Ok(false)
}

/// Ensures a virtual/stored generated column exists on `table` using `PRAGMA table_xinfo`
/// (since `PRAGMA table_info` omits generated columns).
pub(crate) fn ensure_generated_column(
    conn: &Connection,
    table: &str,
    col: &str,
    alter_sql: &str,
) -> Result<(), StorageError> {
    use rusqlite::Result as SqlResult;
    let mut stmt = conn.prepare(&format!("PRAGMA table_xinfo({table})"))?;
    let cols = stmt
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<SqlResult<Vec<_>>>()?;
    if !cols.iter().any(|c| c == col) {
        conn.execute(alter_sql, [])?;
    }
    Ok(())
}

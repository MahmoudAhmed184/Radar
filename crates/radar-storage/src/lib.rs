pub mod desktop_store;
mod proposal_store;
pub mod search;
pub mod server_store;

pub use desktop_store::{DesktopStore, JobListFilter, PlatformPreference, SyncState};
pub use search::{
    Fts5TableSpec, ParsedSearchQuery, append_fts5_search_predicates, build_search_text_norm,
    escape_fts5_literal, escape_like_literal, parse_search_query,
};
pub use server_store::ServerStore;

use rusqlite::Connection;
use std::path::Path;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("IO error creating database directory: {0}")]
    Io(#[from] std::io::Error),
}

pub(crate) fn open_wal_connection(path: &Path) -> Result<Connection, StorageError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    let conn = Connection::open(path)?;
    // SQLite official PRAGMA docs: WAL + NORMAL durability, bounded ~2 MiB page cache,
    // and in-memory temp tables/sorts.
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA foreign_keys = ON;
         PRAGMA busy_timeout = 5000;
         PRAGMA temp_store = MEMORY;
         PRAGMA cache_size = -2000;",
    )?;
    conn.set_prepared_statement_cache_capacity(32);
    Ok(conn)
}

pub(crate) fn parse_dt(raw: Option<String>) -> Option<chrono::DateTime<chrono::Utc>> {
    raw.and_then(|s| {
        chrono::DateTime::parse_from_rfc3339(&s)
            .ok()
            .map(|dt| dt.with_timezone(&chrono::Utc))
    })
}

pub(crate) fn fmt_dt(dt: Option<chrono::DateTime<chrono::Utc>>) -> Option<String> {
    dt.map(radar_core::format_utc_secs)
}

pub(crate) fn ensure_column(
    conn: &Connection,
    table: &str,
    col: &str,
    alter_sql: &str,
) -> Result<(), StorageError> {
    use rusqlite::Result as SqlResult;
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let cols = stmt
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<SqlResult<Vec<_>>>()?;
    if !cols.iter().any(|c| c == col) {
        conn.execute(alter_sql, [])?;
    }
    Ok(())
}

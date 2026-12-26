use crate::{StorageError, ensure_column};
use rusqlite::Connection;

/// Additive transactional migration `v17 -> v18`:
/// - Creates the `ai_settings.gemini_base_url` column for custom Gemini-compatible endpoints.
/// - Preserves the historical `ai_standing_consent` table for v18 DB compatibility.
pub(crate) fn migrate_v17_to_v18(conn: &mut Connection) -> Result<(), StorageError> {
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version >= 18 {
        return Ok(());
    }
    let tx = conn.transaction()?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS ai_standing_consent (
             id INTEGER PRIMARY KEY CHECK (id = 1),
             enabled INTEGER NOT NULL DEFAULT 0 CHECK (enabled IN (0, 1)),
             provider TEXT NOT NULL DEFAULT '',
             model TEXT NOT NULL DEFAULT '',
             key_revision INTEGER NOT NULL DEFAULT 0,
             base_url TEXT,
             accepted_at TEXT
         );
         INSERT OR IGNORE INTO ai_standing_consent (
             id, enabled, provider, model, key_revision, base_url, accepted_at
         ) VALUES (1, 0, '', '', 0, NULL, NULL);",
    )?;
    if crate::proposal_store::table_exists(&tx, "ai_settings")? {
        ensure_column(
            &tx,
            "ai_settings",
            "gemini_base_url",
            "ALTER TABLE ai_settings ADD COLUMN gemini_base_url TEXT",
        )?;
    }
    tx.pragma_update(None, "user_version", 18_i64)?;
    tx.commit()?;
    Ok(())
}

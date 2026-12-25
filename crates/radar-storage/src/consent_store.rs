use crate::proposal_store::{get_ai_settings_conn, update_ai_settings_conn};
use crate::{DesktopStore, StorageError, ensure_column, parse_dt};
use chrono::{DateTime, Utc};
use radar_core::{
    AiSettings, AiStandingConsent, format_utc_secs, is_standing_consent_valid,
    normalize_custom_base_url, standing_consent_base_url, standing_consent_model,
    standing_consent_provider_id, truncate_utc_secs,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

/// Additive transactional migration `v17 -> v18` for `#33`:
/// - Local-only singleton table `ai_standing_consent` (defaults to `enabled = 0`, excluded from
///   `#28` `SettingsExport`, forced off on any settings import).
/// - Optional nullable `ai_settings.gemini_base_url` column for custom Gemini-compatible endpoints.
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

pub(crate) fn get_ai_standing_consent_conn(
    conn: &Connection,
) -> Result<AiStandingConsent, StorageError> {
    let found = conn
        .query_row(
            "SELECT enabled, provider, model, key_revision, base_url, accepted_at
             FROM ai_standing_consent WHERE id = 1",
            [],
            |r| {
                let enabled = r.get::<_, i64>(0)? != 0;
                let provider: String = r.get(1)?;
                let model: String = r.get(2)?;
                let key_rev_raw: i64 = r.get(3)?;
                let base_url: Option<String> = r.get(4)?;
                let accepted_raw: Option<String> = r.get(5)?;
                Ok(AiStandingConsent {
                    enabled,
                    provider,
                    model,
                    key_revision: u64::try_from(key_rev_raw.max(0)).unwrap_or(0),
                    base_url: normalize_custom_base_url(base_url.as_deref()),
                    accepted_at: parse_dt(accepted_raw),
                })
            },
        )
        .optional()?;
    Ok(found.unwrap_or_default())
}

pub(crate) fn clear_ai_standing_consent_conn(
    conn: &Connection,
) -> Result<AiStandingConsent, StorageError> {
    conn.execute(
        "INSERT INTO ai_standing_consent (
             id, enabled, provider, model, key_revision, base_url, accepted_at
         ) VALUES (1, 0, '', '', 0, NULL, NULL)
         ON CONFLICT(id) DO UPDATE SET
             enabled = 0,
             provider = '',
             model = '',
             key_revision = 0,
             base_url = NULL,
             accepted_at = NULL",
        [],
    )?;
    Ok(AiStandingConsent::cleared())
}

impl DesktopStore {
    /// Reads the local-only singleton `ai_standing_consent` row (`#33`).
    pub fn get_ai_standing_consent(&self) -> Result<AiStandingConsent, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        get_ai_standing_consent_conn(&conn)
    }

    /// Enables standing consent bound strictly to `(provider, model, key_revision, base_url)`.
    pub fn enable_ai_standing_consent(
        &self,
        provider: &str,
        model: &str,
        key_revision: u64,
        base_url: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<AiStandingConsent, StorageError> {
        let clean_provider = provider.trim();
        let clean_model = model.trim();
        if clean_provider.is_empty() || clean_model.is_empty() {
            return Err(StorageError::Validation(
                "Standing consent requires a non-empty provider and model.".to_string(),
            ));
        }
        let clean_base = normalize_custom_base_url(base_url);
        let accepted = truncate_utc_secs(now);
        let accepted_str = format_utc_secs(accepted);
        let rev_i64 = i64::try_from(key_revision).unwrap_or(i64::MAX);

        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "INSERT INTO ai_standing_consent (
                 id, enabled, provider, model, key_revision, base_url, accepted_at
             ) VALUES (1, 1, ?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(id) DO UPDATE SET
                 enabled = 1,
                 provider = excluded.provider,
                 model = excluded.model,
                 key_revision = excluded.key_revision,
                 base_url = excluded.base_url,
                 accepted_at = excluded.accepted_at",
            params![
                clean_provider,
                clean_model,
                rev_i64,
                clean_base,
                accepted_str
            ],
        )?;
        Ok(AiStandingConsent {
            enabled: true,
            provider: clean_provider.to_string(),
            model: clean_model.to_string(),
            key_revision,
            base_url: clean_base,
            accepted_at: Some(accepted),
        })
    }

    /// Immediately clears and disables local standing consent (`#33`).
    pub fn clear_ai_standing_consent(&self) -> Result<AiStandingConsent, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        clear_ai_standing_consent_conn(&conn)
    }

    /// Atomically saves `ai_settings` and clears `ai_standing_consent` inside the same write
    /// whenever active `(provider, model, base_url)` changes or no longer matches `active_key_revision`.
    /// Returns `true` if previously enabled standing consent was cleared.
    pub fn update_ai_settings_and_invalidate_consent(
        &self,
        next: &AiSettings,
        active_key_revision: u64,
    ) -> Result<bool, StorageError> {
        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let prev = get_ai_settings_conn(&tx)?;
        let consent = get_ai_standing_consent_conn(&tx)?;
        update_ai_settings_conn(&tx, next)?;

        let prev_tuple = (
            standing_consent_provider_id(&prev),
            standing_consent_model(&prev),
            standing_consent_base_url(&prev),
        );
        let next_provider = standing_consent_provider_id(next);
        let next_model = standing_consent_model(next);
        let next_base = standing_consent_base_url(next);
        let binding_changed =
            prev_tuple != (next_provider.clone(), next_model.clone(), next_base.clone());
        let still_valid = is_standing_consent_valid(
            &consent,
            &next_provider,
            &next_model,
            active_key_revision,
            next_base.as_deref(),
        );

        let cleared = if binding_changed || !still_valid {
            let was_enabled = consent.enabled;
            clear_ai_standing_consent_conn(&tx)?;
            was_enabled
        } else {
            false
        };
        tx.commit()?;
        Ok(cleared)
    }
}

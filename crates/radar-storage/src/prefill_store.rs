use crate::proposal_store::{row_to_draft, table_exists};
use crate::{DesktopStore, StorageError, ensure_column, parse_dt};
use chrono::{DateTime, Utc};
use radar_core::{
    DefaultTemplate, DeliveryEstimateConfidence, DesktopJob, DraftStatus, ExecutionMode,
    HistoricalDurationKind, HistoricalDurationSample, HistoricalDurationStats, JobOfferEstimate,
    MIN_HISTORICAL_DURATION_SAMPLES, MIN_OBSERVED_PRICE_SAMPLES, ObservedPlatformPriceSample,
    ObservedPlatformPriceStats, Platform, PrefillPricingConfig, ProposalDraft,
    ResolvedDefaultTemplate, ScrapedJob, TemplateMatchReason, compute_historical_duration_stats,
    compute_observed_platform_price_stats, format_utc_secs, job_category_lookup_keys,
    normalize_template_category, validate_default_template,
};
use rusqlite::{Connection, ErrorCode, OptionalExtension, TransactionBehavior, params};
use std::collections::{BTreeMap, HashSet};
use std::str::FromStr;

/// Parameters for atomically queueing a Prefill draft (`#19`).
#[derive(Debug, Clone)]
pub struct QueuePrefillDraftParams {
    pub job_id: i64,
    pub platform: Platform,
    pub external_job_id: String,
    pub template_id: Option<i64>,
    pub proposal_text: String,
    pub suggested_bid: Option<f64>,
    pub suggested_days: Option<u32>,
    pub currency: Option<String>,
    pub request_id: String,
    pub now: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub allow_overwrite_user_edited: bool,
    pub mark_job_read: bool,
}

/// Result of looking up the best existing proposal text for notification Prefill (`#16`).
#[derive(Debug, Clone, PartialEq)]
pub enum PrefillProposalLookup {
    Draft(Box<ProposalDraft>),
    Template(ResolvedDefaultTemplate),
    None,
}

impl PrefillProposalLookup {
    pub fn proposal_source(&self) -> &'static str {
        match self {
            PrefillProposalLookup::Draft(_) => "draft",
            PrefillProposalLookup::Template(_) => "template",
            PrefillProposalLookup::None => "none",
        }
    }

    pub fn proposal_text(&self) -> Option<&str> {
        match self {
            PrefillProposalLookup::Draft(d) => Some(d.draft_text.trim()),
            PrefillProposalLookup::Template(r) => Some(r.template.body.trim()),
            PrefillProposalLookup::None => None,
        }
    }
}

/// Outcome of attempting to atomically supersede/queue a Prefill draft.
#[derive(Debug, Clone)]
pub enum QueuePrefillResult {
    Queued(ProposalDraft),
    /// Existing active `queued` draft on this job has `user_edited = 1` and overwrite was not confirmed.
    BlockedByUserEdit(ProposalDraft),
}

/// Additive `v10 -> v11` migration for `#19` static Prefill `default_templates`
/// and defensive idempotency checks on `drafts` partial unique indexes.
pub(crate) fn migrate_v10_to_v11(conn: &mut Connection) -> Result<(), StorageError> {
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version >= 11 {
        return Ok(());
    }
    let tx = conn.transaction()?;

    ensure_column(
        &tx,
        "default_templates",
        "is_default",
        "ALTER TABLE default_templates ADD COLUMN is_default INTEGER NOT NULL DEFAULT 0",
    )?;
    ensure_column(
        &tx,
        "default_templates",
        "normalized_category",
        "ALTER TABLE default_templates ADD COLUMN normalized_category TEXT",
    )?;

    // Backfill `normalized_category` using `#22`'s comma-aware normalizer & `JobCategory` keys.
    // Convert empty/whitespace categories to SQL NULL. If legacy rows collapse to the same key,
    // keep the earliest row's normalized key and leave later duplicates NULL so the partial unique
    // index always succeeds cleanly without silent data loss.
    let existing_rows: Vec<(i64, Option<String>)> = {
        let mut stmt = tx.prepare("SELECT id, category FROM default_templates ORDER BY id ASC")?;
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<Vec<_>, _>>()?
    };
    let mut seen_norm = HashSet::new();
    for (id, cat) in existing_rows {
        let norm =
            normalize_template_category(cat.as_deref()).filter(|n| seen_norm.insert(n.clone()));
        tx.execute(
            "UPDATE default_templates SET normalized_category = ?1 WHERE id = ?2",
            params![norm, id],
        )?;
    }

    // Create partial unique indexes in separate statements after `ALTER TABLE`.
    tx.execute(
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_default_templates_single_default
            ON default_templates(is_default) WHERE is_default = 1",
        [],
    )?;
    tx.execute(
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_default_templates_normalized_category
            ON default_templates(normalized_category) WHERE normalized_category IS NOT NULL",
        [],
    )?;

    // Ensure `drafts` Prefill columns and partial unique indexes exist (idempotent with v1->v2).
    for (col, sql) in [
        (
            "request_id",
            "ALTER TABLE drafts ADD COLUMN request_id TEXT",
        ),
        (
            "suggested_bid",
            "ALTER TABLE drafts ADD COLUMN suggested_bid REAL",
        ),
        (
            "error_reason",
            "ALTER TABLE drafts ADD COLUMN error_reason TEXT",
        ),
        (
            "expires_at",
            "ALTER TABLE drafts ADD COLUMN expires_at TEXT",
        ),
        (
            "user_edited",
            "ALTER TABLE drafts ADD COLUMN user_edited INTEGER NOT NULL DEFAULT 0",
        ),
    ] {
        ensure_column(&tx, "drafts", col, sql)?;
    }
    tx.execute(
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_drafts_request_id
            ON drafts(request_id) WHERE request_id IS NOT NULL",
        [],
    )?;
    tx.execute(
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_drafts_queued_job
            ON drafts(job_id) WHERE status = 'queued' AND job_id IS NOT NULL",
        [],
    )?;

    tx.pragma_update(None, "user_version", 11_i64)?;
    tx.commit()?;
    Ok(())
}

/// Additive `v11 -> v12` migration creating the singleton `prefill_settings` table (`#32`).
pub(crate) fn migrate_v11_to_v12(conn: &mut Connection) -> Result<(), StorageError> {
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version >= 12 {
        return Ok(());
    }
    let tx = conn.transaction()?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS prefill_settings (
             id INTEGER PRIMARY KEY CHECK (id = 1),
             price_position_pct INTEGER NOT NULL DEFAULT 0,
             extra_days INTEGER NOT NULL DEFAULT 0
         );
         INSERT OR IGNORE INTO prefill_settings (id, price_position_pct, extra_days)
         VALUES (1, 0, 0);",
    )?;
    tx.pragma_update(None, "user_version", 12_i64)?;
    tx.commit()?;
    Ok(())
}

/// Additive `v12 -> v13` migration renaming `quick_apply_settings` -> `prefill_settings`
/// and updating stored `drafts.execution_mode = 'quick_apply'` -> `'prefill'`.
pub(crate) fn migrate_v12_to_v13(conn: &mut Connection) -> Result<(), StorageError> {
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version >= 13 {
        return Ok(());
    }
    let tx = conn.transaction()?;
    let has_old = table_exists(&tx, "quick_apply_settings")?;
    let has_new = table_exists(&tx, "prefill_settings")?;
    if has_old && !has_new {
        tx.execute_batch("ALTER TABLE quick_apply_settings RENAME TO prefill_settings;")?;
    } else {
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS prefill_settings (
                 id INTEGER PRIMARY KEY CHECK (id = 1),
                 price_position_pct INTEGER NOT NULL DEFAULT 0,
                 extra_days INTEGER NOT NULL DEFAULT 0
             );
             INSERT OR IGNORE INTO prefill_settings (id, price_position_pct, extra_days)
             VALUES (1, 0, 0);",
        )?;
        if has_old {
            tx.execute_batch(
                "UPDATE prefill_settings SET
                     price_position_pct = (SELECT price_position_pct FROM quick_apply_settings WHERE id = 1),
                     extra_days = (SELECT extra_days FROM quick_apply_settings WHERE id = 1)
                 WHERE id = 1 AND EXISTS (SELECT 1 FROM quick_apply_settings WHERE id = 1);
                 DROP TABLE quick_apply_settings;",
            )?;
        }
    }
    let has_execution_mode = {
        let mut stmt = tx.prepare("PRAGMA table_info(drafts)")?;
        let cols: Vec<String> = stmt
            .query_map([], |r| r.get::<_, String>(1))?
            .collect::<Result<Vec<_>, _>>()?;
        cols.iter().any(|c| c == "execution_mode")
    };
    if has_execution_mode {
        tx.execute(
            "UPDATE drafts SET execution_mode = 'prefill' WHERE execution_mode = 'quick_apply'",
            [],
        )?;
    }
    tx.pragma_update(None, "user_version", 13_i64)?;
    tx.commit()?;
    Ok(())
}

/// Additive `v28 -> v29` migration (`#62`):
/// - Adds `ai_settings.estimate_execution_mode` (default `'direct_api'`) so AI offer estimation
///   has its own independent backend setting.
/// - Creates `job_estimates` keyed by `job_id` (`ON DELETE CASCADE`) to persist on-demand AI
///   delivery-days and MENA USD budget estimates without overwriting scraped job columns.
pub(crate) fn migrate_v28_to_v29(conn: &mut Connection) -> Result<(), StorageError> {
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version >= 29 {
        return Ok(());
    }
    let tx = conn.transaction()?;
    if table_exists(&tx, "ai_settings")? {
        ensure_column(
            &tx,
            "ai_settings",
            "estimate_execution_mode",
            "ALTER TABLE ai_settings ADD COLUMN estimate_execution_mode TEXT NOT NULL DEFAULT 'gemini_decisions'",
        )?;
    }
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS job_estimates (
             job_id INTEGER PRIMARY KEY REFERENCES jobs(id) ON DELETE CASCADE,
             delivery_days INTEGER,
             bid_min_usd INTEGER,
             bid_max_usd INTEGER,
             rationale TEXT NOT NULL,
             confidence TEXT NOT NULL,
             estimated_at TEXT NOT NULL
         );",
    )?;
    tx.pragma_update(None, "user_version", 29_i64)?;
    tx.commit()?;
    Ok(())
}

/// Additive `v29 -> v30` migration (`#62`):
/// - Idempotently ensures `ai_settings.estimate_execution_mode` and `job_estimates` exist (reconciling
///   any database previously opened before the `CURRENT_DESKTOP_SCHEMA_VERSION` fast-path bump).
/// - Adds `job_estimates.confidence_score` (`INTEGER`, 0..=100) for calibrated/numeric confidence.
pub(crate) fn migrate_v29_to_v30(conn: &mut Connection) -> Result<(), StorageError> {
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version >= 30 {
        return Ok(());
    }
    let tx = conn.transaction()?;
    if table_exists(&tx, "ai_settings")? {
        ensure_column(
            &tx,
            "ai_settings",
            "estimate_execution_mode",
            "ALTER TABLE ai_settings ADD COLUMN estimate_execution_mode TEXT NOT NULL DEFAULT 'gemini_decisions'",
        )?;
    }
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS job_estimates (
             job_id INTEGER PRIMARY KEY REFERENCES jobs(id) ON DELETE CASCADE,
             delivery_days INTEGER,
             bid_min_usd INTEGER,
             bid_max_usd INTEGER,
             rationale TEXT NOT NULL,
             confidence TEXT NOT NULL,
             confidence_score INTEGER,
             estimated_at TEXT NOT NULL
         );",
    )?;
    ensure_column(
        &tx,
        "job_estimates",
        "confidence_score",
        "ALTER TABLE job_estimates ADD COLUMN confidence_score INTEGER",
    )?;
    tx.pragma_update(None, "user_version", 30_i64)?;
    tx.commit()?;
    Ok(())
}

pub(crate) fn get_prefill_settings_conn(
    conn: &Connection,
) -> Result<PrefillPricingConfig, StorageError> {
    let row: Option<(i64, i64)> = conn
        .query_row(
            "SELECT price_position_pct, extra_days FROM prefill_settings WHERE id = 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let (pct, extra) = row.unwrap_or((0, 0));
    Ok(PrefillPricingConfig {
        price_position_pct: pct.clamp(0, i64::from(radar_core::PRICE_POSITION_PCT_MAX)) as u8,
        extra_days: extra.clamp(0, i64::from(radar_core::EXTRA_DAYS_MAX)) as u16,
    })
}

pub(crate) fn set_prefill_settings_conn(
    conn: &Connection,
    cfg: PrefillPricingConfig,
) -> Result<PrefillPricingConfig, StorageError> {
    let clamped = cfg.clamped();
    conn.execute(
        "INSERT INTO prefill_settings (id, price_position_pct, extra_days)
         VALUES (1, ?1, ?2)
         ON CONFLICT(id) DO UPDATE SET price_position_pct = ?1, extra_days = ?2",
        params![
            i64::from(clamped.price_position_pct),
            i64::from(clamped.extra_days)
        ],
    )?;
    Ok(clamped)
}

fn map_template_sqlite_err(err: rusqlite::Error) -> StorageError {
    if let rusqlite::Error::SqliteFailure(sqlite_err, ref msg) = err
        && sqlite_err.code == ErrorCode::ConstraintViolation
    {
        let detail = msg.as_deref().unwrap_or("");
        if detail.contains("normalized_category") {
            return StorageError::Validation(
                "Another template is already assigned to this category.".to_string(),
            );
        }
        if detail.contains("default_templates.name") {
            return StorageError::Validation(
                "A template with this name already exists.".to_string(),
            );
        }
        if detail.contains("is_default") {
            return StorageError::Validation(
                "Only one template can be set as the global default.".to_string(),
            );
        }
    }
    StorageError::Sqlite(err)
}

fn row_to_default_template(r: &rusqlite::Row<'_>) -> rusqlite::Result<DefaultTemplate> {
    let updated_raw: String = r.get(6)?;
    Ok(DefaultTemplate {
        id: r.get(0)?,
        name: r.get(1)?,
        category: r.get(2)?,
        normalized_category: r.get(3)?,
        body: r.get(4)?,
        is_default: r.get::<_, i64>(5)? != 0,
        updated_at: parse_dt(Some(updated_raw)).unwrap_or_else(Utc::now),
    })
}

fn clean_optional_category(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

impl DesktopStore {
    // --- `#32` Singleton Prefill Pricing & Delivery Settings ---

    pub fn get_prefill_settings(&self) -> Result<PrefillPricingConfig, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        get_prefill_settings_conn(&conn)
    }

    pub fn set_prefill_settings(
        &self,
        cfg: PrefillPricingConfig,
    ) -> Result<PrefillPricingConfig, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        set_prefill_settings_conn(&conn, cfg)
    }

    // --- `#19` Static Prefill Templates (`default_templates`) CRUD ---

    pub fn list_default_templates(&self) -> Result<Vec<DefaultTemplate>, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT id, name, category, normalized_category, body, is_default, updated_at
             FROM default_templates
             ORDER BY is_default DESC, id ASC",
        )?;
        let rows = stmt.query_map([], row_to_default_template)?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(StorageError::from)
    }

    pub fn get_default_template(&self, id: i64) -> Result<Option<DefaultTemplate>, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.query_row(
            "SELECT id, name, category, normalized_category, body, is_default, updated_at
             FROM default_templates WHERE id = ?1",
            params![id],
            row_to_default_template,
        )
        .optional()
        .map_err(StorageError::from)
    }

    pub fn create_default_template(
        &self,
        name: &str,
        category: Option<&str>,
        body: &str,
        is_default: bool,
    ) -> Result<DefaultTemplate, StorageError> {
        let (clean_name, clean_body) =
            validate_default_template(name, body).map_err(StorageError::Validation)?;
        let clean_cat = clean_optional_category(category);
        let norm_cat = normalize_template_category(clean_cat.as_deref());
        let now = format_utc_secs(Utc::now());

        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let existing_count: i64 =
            tx.query_row("SELECT COUNT(*) FROM default_templates", [], |r| r.get(0))?;
        let effective_default = is_default || existing_count == 0;
        if effective_default {
            tx.execute(
                "UPDATE default_templates SET is_default = 0 WHERE is_default = 1",
                [],
            )?;
        }
        tx.execute(
            "INSERT INTO default_templates (name, category, normalized_category, body, is_default, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                clean_name,
                clean_cat,
                norm_cat,
                clean_body,
                effective_default as i64,
                now,
            ],
        )
        .map_err(map_template_sqlite_err)?;
        let id = tx.last_insert_rowid();
        tx.commit()?;

        Ok(DefaultTemplate {
            id,
            name: clean_name,
            category: clean_cat,
            normalized_category: norm_cat,
            body: clean_body,
            is_default: effective_default,
            updated_at: parse_dt(Some(now)).unwrap_or_else(Utc::now),
        })
    }

    pub fn update_default_template(
        &self,
        id: i64,
        name: &str,
        category: Option<&str>,
        body: &str,
        is_default: bool,
    ) -> Result<DefaultTemplate, StorageError> {
        let (clean_name, clean_body) =
            validate_default_template(name, body).map_err(StorageError::Validation)?;
        let clean_cat = clean_optional_category(category);
        let norm_cat = normalize_template_category(clean_cat.as_deref());
        let now = format_utc_secs(Utc::now());

        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if is_default {
            tx.execute(
                "UPDATE default_templates SET is_default = 0 WHERE is_default = 1 AND id != ?1",
                params![id],
            )?;
        }
        let changed = tx
            .execute(
                "UPDATE default_templates
                 SET name = ?1, category = ?2, normalized_category = ?3, body = ?4, is_default = ?5, updated_at = ?6
                 WHERE id = ?7",
                params![
                    clean_name,
                    clean_cat,
                    norm_cat,
                    clean_body,
                    is_default as i64,
                    now,
                    id,
                ],
            )
            .map_err(map_template_sqlite_err)?;
        if changed == 0 {
            return Err(StorageError::NotFound(format!("Template {id} not found")));
        }
        tx.commit()?;

        Ok(DefaultTemplate {
            id,
            name: clean_name,
            category: clean_cat,
            normalized_category: norm_cat,
            body: clean_body,
            is_default,
            updated_at: parse_dt(Some(now)).unwrap_or_else(Utc::now),
        })
    }

    pub fn set_default_template(&self, id: i64) -> Result<(), StorageError> {
        let now = format_utc_secs(Utc::now());
        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let exists: Option<i64> = tx
            .query_row(
                "SELECT id FROM default_templates WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .optional()?;
        if exists.is_none() {
            return Err(StorageError::NotFound(format!("Template {id} not found")));
        }
        tx.execute(
            "UPDATE default_templates SET is_default = 0 WHERE is_default = 1 AND id != ?1",
            params![id],
        )?;
        tx.execute(
            "UPDATE default_templates SET is_default = 1, updated_at = ?1 WHERE id = ?2",
            params![now, id],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Deletes a static template. Deleting the global default leaves zero defaults selected
    /// (never auto-promotes another template). Existing `drafts.template_id` rows become `NULL`
    /// via `ON DELETE SET NULL`.
    pub fn delete_default_template(&self, id: i64) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute("DELETE FROM default_templates WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// Resolves the best static template for a job (`#19`):
    /// 1. Exact match on `normalized_category` using `#22` canonical `JobCategory` / comma-aware norm.
    /// 2. Single global fallback where `is_default = 1`.
    /// 3. `None` if neither exists.
    pub fn resolve_default_template_for_job(
        &self,
        platform: Platform,
        raw_category: Option<&str>,
    ) -> Result<Option<ResolvedDefaultTemplate>, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        for key in job_category_lookup_keys(platform, raw_category) {
            if let Some(tpl) = conn
                .query_row(
                    "SELECT id, name, category, normalized_category, body, is_default, updated_at
                     FROM default_templates
                     WHERE normalized_category = ?1
                     LIMIT 1",
                    params![key],
                    row_to_default_template,
                )
                .optional()?
                .filter(|tpl| !tpl.body.trim().is_empty())
            {
                return Ok(Some(ResolvedDefaultTemplate {
                    template: tpl,
                    reason: TemplateMatchReason::CategoryMatch,
                }));
            }
        }
        let default_tpl = conn
            .query_row(
                "SELECT id, name, category, normalized_category, body, is_default, updated_at
                 FROM default_templates
                 WHERE is_default = 1
                 LIMIT 1",
                [],
                row_to_default_template,
            )
            .optional()?
            .filter(|tpl| !tpl.body.trim().is_empty());
        Ok(default_tpl.map(|template| ResolvedDefaultTemplate {
            template,
            reason: TemplateMatchReason::GlobalDefault,
        }))
    }

    /// Read-only proposal lookup for notification Prefill (`#16`):
    /// 1. Non-blank `drafts` matching `job_id` or `(job_id IS NULL AND platform AND external_job_id)`,
    ///    ordered strictly by status `queued` -> `final` -> `draft`, then `job_id` match before
    ///    `(platform, external_job_id)` match, then newest `updated_at DESC, id DESC`.
    /// 2. Falls back to `#19`'s static `default_templates` via `normalized_category` -> `is_default = 1`.
    /// 3. Returns `PrefillProposalLookup::None` when neither yields non-blank text.
    pub fn lookup_prefill_proposal(
        &self,
        job: &DesktopJob,
    ) -> Result<PrefillProposalLookup, StorageError> {
        let draft = {
            let conn = self.conn.lock().expect("desktop db mutex poisoned");
            // Filter blank text in Rust via `str::trim()` so tabs, newlines, CRs, and Unicode
            // whitespace are all treated as blank (SQLite's single-arg `trim()` strips only ' ').
            let mut stmt = conn.prepare(
                "SELECT id, job_id, platform, external_job_id, system_prompt_id, template_id,
                        prompt_template_id, draft_text, model_name, execution_mode, provider,
                        prompt_snapshot, suggested_bid, suggested_days, currency, request_id,
                        error_reason, expires_at, user_edited, style_example_ids_json,
                        linter_flags_json, persona_id, persona_name, status, created_at, updated_at
                 FROM drafts
                 WHERE (job_id = ?1 OR (job_id IS NULL AND platform = ?2 AND external_job_id = ?3))
                   AND status IN ('queued', 'final', 'draft')
                   AND trim(draft_text, char(9, 10, 11, 12, 13, 32)) != ''
                 ORDER BY
                     CASE status
                         WHEN 'queued' THEN 0
                         WHEN 'final' THEN 1
                         WHEN 'draft' THEN 2
                     END ASC,
                     CASE WHEN job_id = ?1 THEN 0 ELSE 1 END ASC,
                     updated_at DESC,
                     id DESC",
            )?;
            let mut rows = stmt.query_map(
                params![job.id, job.job.platform.as_str(), job.job.external_id],
                row_to_draft,
            )?;
            let mut matched = None;
            for row in rows.by_ref() {
                let d = row?;
                if !d.draft_text.trim().is_empty() {
                    matched = Some(d);
                    break;
                }
            }
            matched
        };
        if let Some(d) = draft {
            return Ok(PrefillProposalLookup::Draft(Box::new(d)));
        }
        if let Some(tpl) =
            self.resolve_default_template_for_job(job.job.platform, job.job.category.as_deref())?
        {
            return Ok(PrefillProposalLookup::Template(tpl));
        }
        Ok(PrefillProposalLookup::None)
    }

    // --- `#19` Prefill Draft Lifecycle ---

    /// Lazily transitions overdue `queued` drafts to `expired` using fixed whole-second UTC `Z`
    /// string comparison (`status = 'queued' AND expires_at IS NOT NULL AND expires_at < ?now`).
    pub fn expire_overdue_queued_drafts(&self, now: DateTime<Utc>) -> Result<usize, StorageError> {
        let now_str = format_utc_secs(now);
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let changed = conn.execute(
            "UPDATE drafts
             SET status = 'expired', updated_at = ?1
             WHERE status = 'queued' AND expires_at IS NOT NULL AND expires_at < ?1",
            params![now_str],
        )?;
        Ok(changed)
    }

    /// Atomically (`BEGIN IMMEDIATE`):
    /// 1. Expires overdue `queued` drafts.
    /// 2. Checks for an existing `queued` draft on `job_id`; refuses to supersede if `user_edited = 1`
    ///    and `!allow_overwrite_user_edited`.
    /// 3. Marks any remaining `queued` draft on `job_id` as `superseded`.
    /// 4. Inserts the new `queued` draft row with `execution_mode = 'prefill'`.
    /// 5. Marks `jobs.is_read = 1` when `mark_job_read` is true, leaving `jobs.is_applied` unchanged.
    pub fn queue_prefill_draft(
        &self,
        p: QueuePrefillDraftParams,
    ) -> Result<QueuePrefillResult, StorageError> {
        let now_str = format_utc_secs(p.now);
        let expires_str = format_utc_secs(p.expires_at);
        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

        tx.execute(
            "UPDATE drafts
             SET status = 'expired', updated_at = ?1
             WHERE status = 'queued' AND expires_at IS NOT NULL AND expires_at < ?1",
            params![now_str],
        )?;

        let existing: Option<ProposalDraft> = tx
            .query_row(
                "SELECT id, job_id, platform, external_job_id, system_prompt_id, template_id,
                        prompt_template_id, draft_text, model_name, execution_mode, provider,
                        prompt_snapshot, suggested_bid, suggested_days, currency, request_id,
                        error_reason, expires_at, user_edited, style_example_ids_json,
                        linter_flags_json, persona_id, persona_name, status, created_at, updated_at
                 FROM drafts
                 WHERE job_id = ?1 AND status = 'queued'
                 LIMIT 1",
                params![p.job_id],
                row_to_draft,
            )
            .optional()?;

        if let Some(prev) = existing {
            if prev.user_edited && !p.allow_overwrite_user_edited {
                return Ok(QueuePrefillResult::BlockedByUserEdit(prev));
            }
            tx.execute(
                "UPDATE drafts SET status = 'superseded', updated_at = ?1 WHERE id = ?2 AND status = 'queued'",
                params![now_str, prev.id],
            )?;
        }

        tx.execute(
            "INSERT INTO drafts (
                job_id, platform, external_job_id, system_prompt_id, template_id,
                prompt_template_id, draft_text, model_name, execution_mode, provider,
                prompt_snapshot, suggested_bid, suggested_days, currency, request_id,
                error_reason, expires_at, user_edited, style_example_ids_json,
                linter_flags_json, persona_id, persona_name, status, created_at, updated_at
             ) VALUES (
                ?1, ?2, ?3, NULL, ?4,
                NULL, ?5, NULL, ?6, 'extension',
                NULL, ?7, ?8, ?9, ?10,
                NULL, ?11, 0, '[]',
                '[]', NULL, NULL, 'queued', ?12, ?12
             )",
            params![
                p.job_id,
                p.platform.as_str(),
                p.external_job_id,
                p.template_id,
                p.proposal_text,
                ExecutionMode::Prefill.as_str(),
                p.suggested_bid,
                p.suggested_days.map(i64::from),
                p.currency,
                p.request_id,
                expires_str,
                now_str,
            ],
        )?;
        let id = tx.last_insert_rowid();

        if p.mark_job_read {
            tx.execute(
                "UPDATE jobs SET is_read = 1 WHERE id = ?1",
                params![p.job_id],
            )?;
        }

        let created = tx.query_row(
            "SELECT id, job_id, platform, external_job_id, system_prompt_id, template_id,
                    prompt_template_id, draft_text, model_name, execution_mode, provider,
                    prompt_snapshot, suggested_bid, suggested_days, currency, request_id,
                    error_reason, expires_at, user_edited, style_example_ids_json,
                    linter_flags_json, persona_id, persona_name, status, created_at, updated_at
             FROM drafts WHERE id = ?1",
            params![id],
            row_to_draft,
        )?;
        tx.commit()?;
        Ok(QueuePrefillResult::Queued(created))
    }

    /// Transitions a `queued` draft to a terminal Prefill outcome (`prefilled`, `failed`, or
    /// `expired`). Never overwrites already-terminal `superseded`, `expired`, `prefilled`, or
    /// `failed` rows. Returns `true` if a row was updated.
    pub fn apply_prefill_outcome(
        &self,
        request_id: &str,
        status: DraftStatus,
        error_reason: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<bool, StorageError> {
        if !matches!(
            status,
            DraftStatus::Prefilled | DraftStatus::Failed | DraftStatus::Expired
        ) {
            return Err(StorageError::Validation(format!(
                "Invalid Prefill terminal status: {}",
                status.as_str()
            )));
        }
        let now_str = format_utc_secs(now);
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let changed = conn.execute(
            "UPDATE drafts
             SET status = ?1, error_reason = ?2, updated_at = ?3
             WHERE request_id = ?4 AND status = 'queued'",
            params![status.as_str(), error_reason, now_str, request_id],
        )?;
        Ok(changed > 0)
    }

    // --- `#62` Historical Delivery-Duration Aggregation ---

    /// Collects deduplicated historical delivery-duration observations from:
    /// 1. Won `proposals` (`outcome = 'won'`, or `outcome IS NULL` with status `in_progress`/`completed`)
    ///    having a positive `duration_days`.
    /// 2. Completed Kafiil `jobs` having a positive parsed `agreed_duration_days` (`المدة المتفق عليها`)
    ///    not already represented by a won proposal row.
    pub fn list_historical_duration_samples(
        &self,
    ) -> Result<Vec<HistoricalDurationSample>, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let mut samples = Vec::new();
        let mut seen_job_ids: HashSet<i64> = HashSet::new();
        let mut seen_platform_ext: HashSet<(Platform, String)> = HashSet::new();

        fn resolve_usd_midpoint(
            min_v: Option<f64>,
            max_v: Option<f64>,
            currency: Option<&str>,
        ) -> Option<f64> {
            let cur = currency.map(str::trim).filter(|s| !s.is_empty())?;
            if !cur.eq_ignore_ascii_case("USD") {
                return None;
            }
            let lo = min_v.filter(|v| v.is_finite() && *v > 0.0);
            let hi = max_v.filter(|v| v.is_finite() && *v > 0.0);
            match (lo, hi) {
                (Some(a), Some(b)) if b >= a => Some((a + b) * 0.5),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                _ => None,
            }
        }

        if table_exists(&conn, "proposals")? {
            let mut stmt = conn.prepare(
                "SELECT p.job_id, p.platform, p.external_job_id, p.duration_days,
                        p.bid_amount, p.currency, p.category,
                        j.category, j.agreed_price, j.budget_min, j.budget_max, j.currency
                 FROM proposals p
                 LEFT JOIN jobs j ON j.id = p.job_id
                 WHERE p.duration_days IS NOT NULL AND p.duration_days > 0
                   AND (
                       p.outcome = 'won'
                       OR (p.outcome IS NULL AND p.status IN ('in_progress', 'completed'))
                   )",
            )?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                let job_id: Option<i64> = r.get(0)?;
                let plat_raw: String = r.get(1)?;
                let ext_job_id: Option<String> = r.get(2)?;
                let dur_raw: i64 = r.get(3)?;
                let bid_amount: Option<f64> = r.get(4)?;
                let prop_currency: Option<String> = r.get(5)?;
                let prop_category: Option<String> = r.get(6)?;
                let job_category: Option<String> = r.get(7)?;
                let job_agreed_price: Option<f64> = r.get(8)?;
                let job_budget_min: Option<f64> = r.get(9)?;
                let job_budget_max: Option<f64> = r.get(10)?;
                let job_currency: Option<String> = r.get(11)?;

                let Ok(platform) = Platform::from_str(&plat_raw) else {
                    continue;
                };
                let Ok(duration_days) = u32::try_from(dur_raw) else {
                    continue;
                };
                if duration_days == 0 {
                    continue;
                }

                if let Some(jid) = job_id {
                    seen_job_ids.insert(jid);
                }
                if let Some(ext) = ext_job_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    seen_platform_ext.insert((platform, ext.to_string()));
                }

                let category = prop_category
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .or_else(|| {
                        job_category
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToOwned::to_owned)
                    });

                let prop_cur_ok = match prop_currency
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    Some(c) => c.eq_ignore_ascii_case("USD"),
                    None => true,
                };
                let budget_usd = if prop_cur_ok {
                    bid_amount.filter(|v| v.is_finite() && *v > 0.0)
                } else {
                    None
                }
                .or_else(|| {
                    let jcur_ok = job_currency
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .is_none_or(|c| c.eq_ignore_ascii_case("USD"));
                    if jcur_ok {
                        job_agreed_price.filter(|v| v.is_finite() && *v > 0.0)
                    } else {
                        None
                    }
                })
                .or_else(|| {
                    resolve_usd_midpoint(job_budget_min, job_budget_max, job_currency.as_deref())
                });

                samples.push(HistoricalDurationSample {
                    platform,
                    category,
                    budget_usd,
                    duration_days,
                    kind: HistoricalDurationKind::WonProposal,
                });
            }
        }

        if table_exists(&conn, "jobs")? {
            let mut stmt = conn.prepare(
                "SELECT id, external_id, category, agreed_price, budget_min, budget_max,
                        currency, agreed_duration_days
                 FROM jobs
                 WHERE platform = 'kafiil'
                   AND project_status = 'completed'
                   AND agreed_duration_days IS NOT NULL
                   AND agreed_duration_days > 0",
            )?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                let job_id: i64 = r.get(0)?;
                let external_id: String = r.get(1)?;
                let category: Option<String> = r.get(2)?;
                let agreed_price: Option<f64> = r.get(3)?;
                let budget_min: Option<f64> = r.get(4)?;
                let budget_max: Option<f64> = r.get(5)?;
                let currency: Option<String> = r.get(6)?;
                let agreed_dur_raw: i64 = r.get(7)?;

                if seen_job_ids.contains(&job_id)
                    || seen_platform_ext
                        .contains(&(Platform::Kafiil, external_id.trim().to_string()))
                {
                    continue;
                }
                let Ok(duration_days) = u32::try_from(agreed_dur_raw) else {
                    continue;
                };
                if duration_days == 0 {
                    continue;
                }

                let cur_trimmed = currency.as_deref().map(str::trim).filter(|s| !s.is_empty());
                let cur_ok = cur_trimmed.is_none_or(|c| c.eq_ignore_ascii_case("USD"));
                let budget_usd = if cur_ok {
                    agreed_price.filter(|v| v.is_finite() && *v > 0.0)
                } else {
                    None
                }
                .or_else(|| resolve_usd_midpoint(budget_min, budget_max, currency.as_deref()));

                samples.push(HistoricalDurationSample {
                    platform: Platform::Kafiil,
                    category: category
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned),
                    budget_usd,
                    duration_days,
                    kind: HistoricalDurationKind::CompletedKafiilAgreed,
                });
            }
        }

        Ok(samples)
    }

    /// Computes historical median delivery duration for `job` from matching won proposals and
    /// completed Kafiil agreed durations in the same normalized category and USD budget band (`#62`).
    pub fn estimate_historical_duration_for_job(
        &self,
        job: &ScrapedJob,
    ) -> Result<Option<HistoricalDurationStats>, StorageError> {
        let samples = self.list_historical_duration_samples()?;
        Ok(compute_historical_duration_stats(
            job,
            &samples,
            MIN_HISTORICAL_DURATION_SAMPLES,
        ))
    }

    // --- `#62` Observed Local Platform Price Aggregation ---

    /// Collects local observed USD prices from scraped `jobs` (`agreed_price` or budget midpoint)
    /// and won `proposals` (`bid_amount`) to ground MENA price estimation in real marketplace data.
    pub fn list_observed_platform_price_samples(
        &self,
    ) -> Result<Vec<ObservedPlatformPriceSample>, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let mut samples = Vec::new();
        let mut seen_job_ids: HashSet<i64> = HashSet::new();

        if table_exists(&conn, "proposals")? {
            let mut stmt = conn.prepare(
                "SELECT p.job_id, p.platform, p.category, p.bid_amount, p.currency,
                        j.category, j.project_type
                 FROM proposals p
                 LEFT JOIN jobs j ON j.id = p.job_id
                 WHERE p.bid_amount IS NOT NULL AND p.bid_amount > 0
                   AND (
                       p.outcome = 'won'
                       OR (p.outcome IS NULL AND p.status IN ('in_progress', 'completed'))
                   )",
            )?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                let job_id: Option<i64> = r.get(0)?;
                let plat_raw: String = r.get(1)?;
                let prop_cat: Option<String> = r.get(2)?;
                let bid: f64 = r.get(3)?;
                let cur: Option<String> = r.get(4)?;
                let job_cat: Option<String> = r.get(5)?;
                let project_type_raw: Option<String> = r.get(6)?;

                let Ok(platform) = Platform::from_str(&plat_raw) else {
                    continue;
                };
                if !bid.is_finite() || bid <= 0.0 {
                    continue;
                }
                let cur_ok = cur
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .is_none_or(|c| c.eq_ignore_ascii_case("USD"));
                if !cur_ok {
                    continue;
                }
                if let Some(jid) = job_id {
                    seen_job_ids.insert(jid);
                }
                let category = prop_cat
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .or_else(|| {
                        job_cat
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToOwned::to_owned)
                    });
                samples.push(ObservedPlatformPriceSample {
                    platform,
                    category,
                    price_usd: bid,
                    is_recurring: project_type_raw
                        .as_deref()
                        .is_some_and(|t| t.eq_ignore_ascii_case("recurring")),
                });
            }
        }

        if table_exists(&conn, "jobs")? {
            let mut stmt = conn.prepare(
                "SELECT id, platform, category, agreed_price, budget_min, budget_max, currency, project_type
                 FROM jobs
                 WHERE (agreed_price IS NOT NULL OR budget_min IS NOT NULL OR budget_max IS NOT NULL)",
            )?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                let job_id: i64 = r.get(0)?;
                if seen_job_ids.contains(&job_id) {
                    continue;
                }
                let plat_raw: String = r.get(1)?;
                let category: Option<String> = r.get(2)?;
                let agreed_price: Option<f64> = r.get(3)?;
                let budget_min: Option<f64> = r.get(4)?;
                let budget_max: Option<f64> = r.get(5)?;
                let currency: Option<String> = r.get(6)?;
                let project_type_raw: Option<String> = r.get(7)?;

                let Ok(platform) = Platform::from_str(&plat_raw) else {
                    continue;
                };
                let cur_ok = currency
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .is_some_and(|c| c.eq_ignore_ascii_case("USD"));
                if !cur_ok {
                    continue;
                }
                let price_usd = agreed_price
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .or_else(|| {
                        let lo = budget_min.filter(|v| v.is_finite() && *v > 0.0);
                        let hi = budget_max.filter(|v| v.is_finite() && *v > 0.0);
                        match (lo, hi) {
                            (Some(a), Some(b)) if b >= a => Some((a + b) * 0.5),
                            (Some(a), None) => Some(a),
                            (None, Some(b)) => Some(b),
                            _ => None,
                        }
                    });
                let Some(price_usd) = price_usd else {
                    continue;
                };
                samples.push(ObservedPlatformPriceSample {
                    platform,
                    category: category
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned),
                    price_usd,
                    is_recurring: project_type_raw
                        .as_deref()
                        .is_some_and(|t| t.eq_ignore_ascii_case("recurring")),
                });
            }
        }

        Ok(samples)
    }

    /// Computes local observed USD price band (`p25`, `median`, `p75`) for `job` (`#62`).
    pub fn observe_platform_price_stats_for_job(
        &self,
        job: &ScrapedJob,
    ) -> Result<Option<ObservedPlatformPriceStats>, StorageError> {
        let samples = self.list_observed_platform_price_samples()?;
        Ok(compute_observed_platform_price_stats(
            job,
            &samples,
            MIN_OBSERVED_PRICE_SAMPLES,
        ))
    }

    // --- `#62` Persisted Per-Job AI Offer Estimates (`job_estimates`) ---

    pub fn upsert_job_estimate(
        &self,
        est: &JobOfferEstimate,
    ) -> Result<JobOfferEstimate, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let ts = format_utc_secs(est.estimated_at);
        conn.execute(
            "INSERT INTO job_estimates (
                job_id, delivery_days, bid_min_usd, bid_max_usd, rationale, confidence, confidence_score, estimated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(job_id) DO UPDATE SET
                delivery_days = excluded.delivery_days,
                bid_min_usd = excluded.bid_min_usd,
                bid_max_usd = excluded.bid_max_usd,
                rationale = excluded.rationale,
                confidence = excluded.confidence,
                confidence_score = excluded.confidence_score,
                estimated_at = excluded.estimated_at",
            params![
                est.job_id,
                est.delivery_days.map(i64::from),
                est.bid_min_usd,
                est.bid_max_usd,
                est.rationale,
                est.confidence.as_str(),
                est.confidence_score.map(i64::from),
                ts,
            ],
        )?;
        Ok(est.clone())
    }

    pub fn get_job_estimate(&self, job_id: i64) -> Result<Option<JobOfferEstimate>, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.query_row(
            "SELECT job_id, delivery_days, bid_min_usd, bid_max_usd, rationale, confidence, confidence_score, estimated_at
             FROM job_estimates WHERE job_id = ?1",
            params![job_id],
            row_to_job_estimate,
        )
        .optional()
        .map_err(StorageError::from)
    }

    pub fn list_job_estimates(&self) -> Result<BTreeMap<i64, JobOfferEstimate>, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT job_id, delivery_days, bid_min_usd, bid_max_usd, rationale, confidence, confidence_score, estimated_at
             FROM job_estimates",
        )?;
        let rows = stmt.query_map([], row_to_job_estimate)?;
        let mut out = BTreeMap::new();
        for row in rows {
            let est = row?;
            out.insert(est.job_id, est);
        }
        Ok(out)
    }

    pub fn delete_job_estimate(&self, job_id: i64) -> Result<bool, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let deleted = conn.execute(
            "DELETE FROM job_estimates WHERE job_id = ?1",
            params![job_id],
        )?;
        Ok(deleted > 0)
    }
}

fn row_to_job_estimate(r: &rusqlite::Row<'_>) -> rusqlite::Result<JobOfferEstimate> {
    let days_raw: Option<i64> = r.get(1)?;
    let conf_raw: String = r.get(5)?;
    let score_raw: Option<i64> = r.get(6)?;
    let est_at_raw: String = r.get(7)?;
    Ok(JobOfferEstimate {
        job_id: r.get(0)?,
        delivery_days: days_raw
            .and_then(|d| u32::try_from(d).ok())
            .filter(|d| *d > 0),
        bid_min_usd: r.get(2)?,
        bid_max_usd: r.get(3)?,
        rationale: r.get(4)?,
        confidence: DeliveryEstimateConfidence::from_str(&conf_raw)
            .unwrap_or(DeliveryEstimateConfidence::Medium),
        confidence_score: score_raw.and_then(|s| u8::try_from(s.clamp(0, 100)).ok()),
        estimated_at: parse_dt(Some(est_at_raw)).unwrap_or_else(Utc::now),
    })
}

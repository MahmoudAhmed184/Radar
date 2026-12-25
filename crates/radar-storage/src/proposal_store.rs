use crate::desktop_store::{merge_linked_note, normalize_note};
pub(crate) use crate::ensure_column;
use crate::search::{build_search_text_norm, parse_search_query};
use crate::{DesktopStore, StorageError, fmt_dt, parse_dt};
use chrono::{DateTime, Utc};
use radar_core::{
    AiSettings, BridgeTarget, DEFAULT_CLARIFYING_TEMPLATE_BODY, DEFAULT_CLARIFYING_TEMPLATE_NAME,
    DEFAULT_GEMINI_MODEL_ID, DEFAULT_SHORT_TEMPLATE_BODY, DEFAULT_SHORT_TEMPLATE_NAME,
    DEFAULT_SYSTEM_PROMPT_NAME, DEFAULT_SYSTEM_PROMPT_TEXT, DEFAULT_TEMPLATE_BODY,
    DEFAULT_TEMPLATE_NAME, DraftStatus, ExecutionMode, GEMINI_DEFAULT_MAX_OUTPUT_TOKENS,
    IngestResult, Platform, PromptTemplate, ProposalDraft, ProposalOrigin, ProposalOutcome,
    ProposalRecord, ProposalStatus, ProposalSyncAuthStatus, ProposalSyncOutcome,
    ProposalSyncPayload, ProposalSyncState, SystemPrompt, ThinkingLevel, format_utc_secs,
    truncate_utc_secs,
};
use rusqlite::{Connection, OptionalExtension, params};
use std::str::FromStr;

fn now_utc_str() -> String {
    radar_core::format_utc_secs(Utc::now())
}

fn fmt_dt_secs(dt: Option<DateTime<Utc>>) -> Option<String> {
    fmt_dt(dt)
}

pub(crate) fn table_exists(conn: &Connection, table: &str) -> Result<bool, StorageError> {
    let found: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1 LIMIT 1",
            params![table],
            |r| r.get(0),
        )
        .optional()?;
    Ok(found.is_some())
}

/// Runs additive `PRAGMA user_version` migrations for `#12`, `#13`, `#21`, and ADR 0001.
pub(crate) fn migrate_proposals_and_ai(conn: &mut Connection) -> Result<(), StorageError> {
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version < 2 {
        migrate_v1_to_v2(conn)?;
    }
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version < 3 {
        migrate_v2_to_v3(conn)?;
    }
    Ok(())
}

fn migrate_v2_to_v3(conn: &mut Connection) -> Result<(), StorageError> {
    let tx = conn.transaction()?;
    ensure_column(
        &tx,
        "ai_settings",
        "gemini_thinking_level",
        "ALTER TABLE ai_settings ADD COLUMN gemini_thinking_level TEXT NOT NULL DEFAULT 'low'",
    )?;
    ensure_column(
        &tx,
        "ai_settings",
        "gemini_temperature_enabled",
        "ALTER TABLE ai_settings ADD COLUMN gemini_temperature_enabled INTEGER NOT NULL DEFAULT 0",
    )?;
    ensure_column(
        &tx,
        "ai_settings",
        "gemini_max_tokens_enabled",
        "ALTER TABLE ai_settings ADD COLUMN gemini_max_tokens_enabled INTEGER NOT NULL DEFAULT 1",
    )?;
    // Upgrade untouched v2 defaults to December 2026 Gemini Helium defaults.
    tx.execute(
        "UPDATE ai_settings SET gemini_model_id = ?1 WHERE gemini_model_id = 'gemini-2.5-flash'",
        params![DEFAULT_GEMINI_MODEL_ID],
    )?;
    tx.execute(
        "UPDATE ai_settings SET gemini_max_output_tokens = ?1 WHERE gemini_max_output_tokens = 2048",
        params![i64::from(GEMINI_DEFAULT_MAX_OUTPUT_TOKENS)],
    )?;
    tx.pragma_update(None, "user_version", 3_i64)?;
    tx.commit()?;
    Ok(())
}

fn migrate_v1_to_v2(conn: &mut Connection) -> Result<(), StorageError> {
    let tx = conn.transaction()?;

    // 1. `#13` proposals table (+ `#12` style-example columns from ADR 0001 C4)
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS proposals (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            job_id INTEGER REFERENCES jobs(id) ON DELETE SET NULL,
            platform TEXT NOT NULL,
            external_job_id TEXT,
            external_bid_id TEXT,
            source TEXT NOT NULL DEFAULT 'manual',
            project_title TEXT NOT NULL,
            project_url TEXT NOT NULL,
            status TEXT NOT NULL DEFAULT 'pending',
            raw_status TEXT,
            bid_amount REAL,
            currency TEXT,
            duration_days INTEGER,
            body TEXT,
            notes TEXT,
            submitted_at TEXT,
            last_seen_at TEXT,
            is_hidden INTEGER NOT NULL DEFAULT 0,
            is_pinned INTEGER NOT NULL DEFAULT 0,
            language TEXT,
            skills_json TEXT NOT NULL DEFAULT '[]',
            category TEXT,
            outcome TEXT CHECK (outcome IS NULL OR outcome IN ('won', 'lost', 'withdrawn')),
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );
        CREATE UNIQUE INDEX IF NOT EXISTS idx_proposals_platform_bid
            ON proposals(platform, external_bid_id) WHERE external_bid_id IS NOT NULL;
        CREATE INDEX IF NOT EXISTS idx_proposals_platform_job
            ON proposals(platform, external_job_id);
        CREATE INDEX IF NOT EXISTS idx_proposals_platform_submitted
            ON proposals(platform, submitted_at DESC);
        CREATE INDEX IF NOT EXISTS idx_proposals_hidden_status
            ON proposals(is_hidden, status);

        CREATE TABLE IF NOT EXISTS proposal_sync_state (
            platform TEXT PRIMARY KEY,
            auth_status TEXT NOT NULL DEFAULT 'not_connected',
            last_attempted_at TEXT,
            last_synced_at TEXT,
            last_error TEXT,
            available_bids INTEGER,
            active_projects_count INTEGER,
            quota_fetched_at TEXT,
            quota_warning TEXT
        );",
    )?;

    for platform in Platform::ALL {
        tx.execute(
            "INSERT OR IGNORE INTO proposal_sync_state (platform, auth_status) VALUES (?1, 'not_connected')",
            params![platform.as_str()],
        )?;
    }

    // 2. Migrate any rows from legacy `past_proposals` into `proposals` and drop `past_proposals`.
    if table_exists(&tx, "past_proposals")? {
        let now = now_utc_str();
        tx.execute(
            "INSERT INTO proposals (
                platform, external_job_id, source, project_title, project_url,
                status, bid_amount, currency, body, outcome, created_at, updated_at
             )
             SELECT
                platform,
                external_job_id,
                'manual',
                title,
                '',
                CASE WHEN outcome = 'won' THEN 'completed'
                     WHEN outcome = 'withdrawn' THEN 'withdrawn'
                     ELSE 'unknown' END,
                bid_amount,
                currency,
                body,
                CASE WHEN outcome IN ('won', 'lost', 'withdrawn') THEN outcome ELSE NULL END,
                created_at,
                ?1
             FROM past_proposals",
            params![now],
        )?;
        tx.execute("DROP TABLE past_proposals", [])?;
    }

    // 3. Backfill any `jobs.is_applied = 1` rows that do not yet have a `proposals` row.
    let now = now_utc_str();
    tx.execute(
        "INSERT INTO proposals (
            job_id, platform, external_job_id, source, project_title, project_url,
            status, submitted_at, created_at, updated_at
         )
         SELECT
            j.id, j.platform, j.external_id, 'manual', j.title, j.url,
            'pending', COALESCE(j.posted_at, j.scraped_at), ?1, ?1
         FROM jobs j
         WHERE j.is_applied = 1
           AND NOT EXISTS (SELECT 1 FROM proposals p WHERE p.job_id = j.id)",
        params![now],
    )?;

    // 4. `#21` prompt_templates table (kept strictly separate from `#19` static `default_templates`).
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS prompt_templates (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            name TEXT NOT NULL,
            category TEXT,
            body TEXT NOT NULL,
            system_prompt_id INTEGER REFERENCES system_prompts(id) ON DELETE SET NULL,
            updated_at TEXT NOT NULL
        );
        CREATE UNIQUE INDEX IF NOT EXISTS idx_prompt_templates_name_nocase
            ON prompt_templates(name COLLATE NOCASE);",
    )?;

    // 5. `sync_state` prompt seeding gate & last used template pointer.
    ensure_column(
        &tx,
        "sync_state",
        "prompts_seeded",
        "ALTER TABLE sync_state ADD COLUMN prompts_seeded INTEGER NOT NULL DEFAULT 0",
    )?;
    ensure_column(
        &tx,
        "sync_state",
        "last_used_template_id",
        "ALTER TABLE sync_state ADD COLUMN last_used_template_id INTEGER REFERENCES prompt_templates(id) ON DELETE SET NULL",
    )?;

    // 6. Additive extensions on `drafts` matching ADR 0001 unified schema.
    for (col, sql) in [
        (
            "prompt_template_id",
            "ALTER TABLE drafts ADD COLUMN prompt_template_id INTEGER REFERENCES prompt_templates(id) ON DELETE SET NULL",
        ),
        (
            "execution_mode",
            "ALTER TABLE drafts ADD COLUMN execution_mode TEXT",
        ),
        ("provider", "ALTER TABLE drafts ADD COLUMN provider TEXT"),
        (
            "prompt_snapshot",
            "ALTER TABLE drafts ADD COLUMN prompt_snapshot TEXT",
        ),
        (
            "suggested_bid",
            "ALTER TABLE drafts ADD COLUMN suggested_bid REAL",
        ),
        (
            "suggested_days",
            "ALTER TABLE drafts ADD COLUMN suggested_days INTEGER",
        ),
        ("currency", "ALTER TABLE drafts ADD COLUMN currency TEXT"),
        (
            "request_id",
            "ALTER TABLE drafts ADD COLUMN request_id TEXT",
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
        (
            "past_proposal_ids_json",
            "ALTER TABLE drafts ADD COLUMN past_proposal_ids_json TEXT NOT NULL DEFAULT '[]'",
        ),
        (
            "linter_flags_json",
            "ALTER TABLE drafts ADD COLUMN linter_flags_json TEXT NOT NULL DEFAULT '[]'",
        ),
        (
            "persona_id",
            "ALTER TABLE drafts ADD COLUMN persona_id TEXT",
        ),
        (
            "persona_name",
            "ALTER TABLE drafts ADD COLUMN persona_name TEXT",
        ),
    ] {
        ensure_column(&tx, "drafts", col, sql)?;
    }
    tx.execute_batch(
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_drafts_request_id
            ON drafts(request_id) WHERE request_id IS NOT NULL;
         CREATE UNIQUE INDEX IF NOT EXISTS idx_drafts_queued_job
            ON drafts(job_id) WHERE status = 'queued' AND job_id IS NOT NULL;",
    )?;

    // 7. Singleton `ai_settings` table (zero secrets; keys live in SecretStore).
    tx.execute(
        "CREATE TABLE IF NOT EXISTS ai_settings (
            id INTEGER PRIMARY KEY CHECK (id = 1),
            default_execution_mode TEXT NOT NULL DEFAULT 'web_bridge',
            default_bridge_target TEXT NOT NULL DEFAULT 'claude',
            auto_click_generate INTEGER NOT NULL DEFAULT 1,
            gemini_model_id TEXT NOT NULL DEFAULT 'gemini-helium',
            gemini_thinking_level TEXT NOT NULL DEFAULT 'low',
            gemini_temperature REAL NOT NULL DEFAULT 0.4,
            gemini_temperature_enabled INTEGER NOT NULL DEFAULT 0,
            gemini_max_output_tokens INTEGER NOT NULL DEFAULT 8192,
            gemini_max_tokens_enabled INTEGER NOT NULL DEFAULT 1,
            gemini_privacy_confirmed INTEGER NOT NULL DEFAULT 0,
            bridge_enabled INTEGER NOT NULL DEFAULT 1,
            bridge_port INTEGER NOT NULL DEFAULT 8788,
            bridge_pinned_origin TEXT
        )",
        [],
    )?;
    tx.execute(
        "INSERT OR IGNORE INTO ai_settings (
            id, default_execution_mode, default_bridge_target, auto_click_generate,
            gemini_model_id, gemini_thinking_level, gemini_temperature, gemini_temperature_enabled,
            gemini_max_output_tokens, gemini_max_tokens_enabled, gemini_privacy_confirmed,
            bridge_enabled, bridge_port, bridge_pinned_origin
         ) VALUES (1, 'web_bridge', 'claude', 1, ?1, 'low', 0.4, 0, ?2, 1, 0, 1, 8788, NULL)",
        params![
            DEFAULT_GEMINI_MODEL_ID,
            i64::from(GEMINI_DEFAULT_MAX_OUTPUT_TOKENS)
        ],
    )?;

    // 8. One-time starter seeding gated strictly by `sync_state.prompts_seeded`.
    let seeded: i64 = tx.query_row(
        "SELECT prompts_seeded FROM sync_state WHERE id = 1",
        [],
        |r| r.get(0),
    )?;
    if seeded == 0 {
        seed_default_prompts_conn(&tx)?;
        tx.execute("UPDATE sync_state SET prompts_seeded = 1 WHERE id = 1", [])?;
    }

    tx.pragma_update(None, "user_version", 2_i64)?;
    tx.commit()?;
    Ok(())
}

fn is_unique_constraint(err: &rusqlite::Error) -> bool {
    matches!(
        err,
        rusqlite::Error::SqliteFailure(inner, _)
            if inner.extended_code.get() == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE
                || inner.code == rusqlite::ErrorCode::ConstraintViolation
    )
}

fn map_prompt_unique_err(err: rusqlite::Error, msg: &'static str) -> StorageError {
    if is_unique_constraint(&err) {
        StorageError::Validation(msg.to_string())
    } else {
        StorageError::Sqlite(err)
    }
}

/// Ensures `idx_system_prompts_name_nocase` and `idx_system_prompts_single_default` exist (#21).
pub(crate) fn migrate_v13_to_v14(conn: &mut Connection) -> Result<(), StorageError> {
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version >= 14 {
        return Ok(());
    }
    let tx = conn.transaction()?;
    // Guard against legacy multi-default rows before adding the partial unique index.
    let first_default: Option<i64> = tx
        .query_row(
            "SELECT id FROM system_prompts WHERE is_default = 1 ORDER BY id ASC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(keep_id) = first_default {
        tx.execute(
            "UPDATE system_prompts SET is_default = 0 WHERE is_default = 1 AND id != ?1",
            params![keep_id],
        )?;
    }
    tx.execute_batch(
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_system_prompts_single_default
             ON system_prompts(is_default) WHERE is_default = 1;
         CREATE UNIQUE INDEX IF NOT EXISTS idx_system_prompts_name_nocase
             ON system_prompts(name COLLATE NOCASE);",
    )?;
    tx.pragma_update(None, "user_version", 14_i64)?;
    tx.commit()?;
    Ok(())
}

/// Renames `drafts.past_proposal_ids_json` to `style_example_ids_json` and advances
/// `PRAGMA user_version` to 15 so storage naming matches `proposals` / style examples.
pub(crate) fn migrate_v14_to_v15(conn: &mut Connection) -> Result<(), StorageError> {
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version >= 15 {
        return Ok(());
    }
    let tx = conn.transaction()?;
    let mut stmt = tx.prepare("PRAGMA table_info(drafts)")?;
    let cols: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    drop(stmt);
    if cols.iter().any(|c| c == "past_proposal_ids_json")
        && !cols.iter().any(|c| c == "style_example_ids_json")
    {
        tx.execute_batch(
            "ALTER TABLE drafts RENAME COLUMN past_proposal_ids_json TO style_example_ids_json;",
        )?;
    }
    tx.pragma_update(None, "user_version", 15_i64)?;
    tx.commit()?;
    Ok(())
}

fn seed_default_prompts_conn(conn: &Connection) -> Result<usize, StorageError> {
    let now = now_utc_str();
    let mut inserted = 0usize;

    // Only set the starter system prompt as default if no default currently exists (#21).
    let has_default: bool = conn
        .query_row(
            "SELECT 1 FROM system_prompts WHERE is_default = 1 LIMIT 1",
            [],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
        .is_some();
    let sys_exists: bool = conn
        .query_row(
            "SELECT 1 FROM system_prompts WHERE name = ?1 COLLATE NOCASE LIMIT 1",
            params![DEFAULT_SYSTEM_PROMPT_NAME],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
        .is_some();
    if !sys_exists {
        inserted += conn.execute(
            "INSERT INTO system_prompts (name, prompt_text, is_default, updated_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![
                DEFAULT_SYSTEM_PROMPT_NAME,
                DEFAULT_SYSTEM_PROMPT_TEXT,
                i64::from(!has_default),
                now
            ],
        )?;
    }
    let sys_id: Option<i64> = conn
        .query_row(
            "SELECT id FROM system_prompts WHERE name = ?1 COLLATE NOCASE LIMIT 1",
            params![DEFAULT_SYSTEM_PROMPT_NAME],
            |r| r.get(0),
        )
        .optional()?;

    for (name, body) in [
        (DEFAULT_TEMPLATE_NAME, DEFAULT_TEMPLATE_BODY),
        (DEFAULT_SHORT_TEMPLATE_NAME, DEFAULT_SHORT_TEMPLATE_BODY),
        (
            DEFAULT_CLARIFYING_TEMPLATE_NAME,
            DEFAULT_CLARIFYING_TEMPLATE_BODY,
        ),
    ] {
        let tpl_exists: bool = conn
            .query_row(
                "SELECT 1 FROM prompt_templates WHERE name = ?1 COLLATE NOCASE LIMIT 1",
                params![name],
                |r| r.get::<_, i64>(0),
            )
            .optional()?
            .is_some();
        if !tpl_exists {
            inserted += conn.execute(
                "INSERT INTO prompt_templates (name, category, body, system_prompt_id, updated_at)
                 VALUES (?1, NULL, ?2, ?3, ?4)",
                params![name, body, sys_id, now],
            )?;
        }
    }
    Ok(inserted)
}

fn recompute_job_is_applied(conn: &Connection, job_id: i64) -> Result<(), StorageError> {
    conn.execute(
        "UPDATE jobs SET is_applied = EXISTS(SELECT 1 FROM proposals WHERE job_id = ?1) WHERE id = ?1",
        params![job_id],
    )?;
    Ok(())
}

/// Automatically links any unlinked proposals matching `(platform, external_id)` when a new job
/// row is inserted into `jobs` (server sync, local fallback, or SignalR). Merges any non-empty
/// `proposals.notes` into `jobs.notes` per ADR 0001 C11 and clears `proposals.notes = NULL`.
/// Returns `(is_applied, merged_job_notes)`.
pub(crate) fn auto_link_proposals_for_new_job(
    tx: &Connection,
    job_id: i64,
    platform: Platform,
    external_id: &str,
) -> Result<(bool, Option<String>), StorageError> {
    let ext_id = external_id.trim();
    if ext_id.is_empty() || !table_exists(tx, "proposals")? {
        return Ok((false, None));
    }
    let mut stmt = tx.prepare(
        "SELECT id, notes FROM proposals
         WHERE platform = ?1 AND external_job_id = ?2 AND job_id IS NULL
         ORDER BY id ASC",
    )?;
    let matches: Vec<(i64, Option<String>)> = stmt
        .query_map(params![platform.as_str(), ext_id], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    drop(stmt);

    let mut job_notes: Option<String> = tx
        .query_row(
            "SELECT notes FROM jobs WHERE id = ?1",
            params![job_id],
            |r| r.get(0),
        )
        .optional()?
        .flatten();

    if matches.is_empty() {
        let is_applied: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM proposals WHERE job_id = ?1)",
            params![job_id],
            |r| r.get::<_, i64>(0).map(|v| v != 0),
        )?;
        return Ok((is_applied, job_notes));
    }

    let orig_notes = job_notes.clone();
    let now = now_utc_str();
    for (pid, p_notes) in matches {
        job_notes = merge_linked_note(job_notes.as_deref(), p_notes.as_deref());
        tx.execute(
            "UPDATE proposals SET job_id = ?1, notes = NULL, updated_at = ?2 WHERE id = ?3",
            params![job_id, now, pid],
        )?;
    }
    if job_notes != orig_notes {
        tx.execute(
            "UPDATE jobs SET notes = ?1 WHERE id = ?2",
            params![job_notes, job_id],
        )?;
    }
    recompute_job_is_applied(tx, job_id)?;
    Ok((true, job_notes))
}

fn trim_non_empty(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

fn apply_quota_update(
    tx: &Connection,
    platform_str: &str,
    quota: Option<&radar_core::PlatformQuota>,
    quota_warning: Option<&str>,
) -> Result<(), StorageError> {
    if let Some(q) = quota {
        let fetched = format_utc_secs(truncate_utc_secs(q.fetched_at));
        tx.execute(
            "UPDATE proposal_sync_state
             SET available_bids = ?1,
                 quota_fetched_at = ?2,
                 active_projects_count = COALESCE(?3, active_projects_count),
                 quota_warning = NULL
             WHERE platform = ?4",
            params![
                i64::from(q.available_bids),
                fetched,
                q.active_projects_count.map(i64::from),
                platform_str,
            ],
        )?;
    } else if let Some(warning) = trim_non_empty(quota_warning) {
        tx.execute(
            "UPDATE proposal_sync_state SET quota_warning = ?1 WHERE platform = ?2",
            params![warning, platform_str],
        )?;
    }
    Ok(())
}

fn row_to_sync_state(r: &rusqlite::Row<'_>) -> rusqlite::Result<ProposalSyncState> {
    let platform_raw: String = r.get(0)?;
    let auth_raw: String = r.get(1)?;
    let avail: Option<i64> = r.get(5)?;
    let active: Option<i64> = r.get(6)?;
    Ok(ProposalSyncState {
        platform: Platform::from_str(&platform_raw).unwrap_or(Platform::Mostaql),
        auth_status: ProposalSyncAuthStatus::from_str(&auth_raw)
            .unwrap_or(ProposalSyncAuthStatus::NotConnected),
        last_attempted_at: parse_dt(r.get(2)?),
        last_synced_at: parse_dt(r.get(3)?),
        last_error: r.get(4)?,
        available_bids: avail.and_then(|v| u32::try_from(v).ok()),
        active_projects_count: active.and_then(|v| u32::try_from(v).ok()),
        quota_fetched_at: parse_dt(r.get(7)?),
        quota_warning: r.get(8)?,
    })
}

pub(crate) fn get_ai_settings_conn(conn: &Connection) -> Result<AiSettings, StorageError> {
    conn.query_row(
        "SELECT default_execution_mode, default_bridge_target, auto_click_generate,
                gemini_model_id, gemini_base_url, gemini_thinking_level, gemini_temperature,
                gemini_temperature_enabled, gemini_max_output_tokens, gemini_max_tokens_enabled,
                gemini_privacy_confirmed, bridge_enabled, bridge_port, bridge_pinned_origin
         FROM ai_settings WHERE id = 1",
        [],
        |r| {
            let mode_raw: String = r.get(0)?;
            let target_raw: String = r.get(1)?;
            let model_raw: String = r.get(3)?;
            let base_raw: Option<String> = r.get(4)?;
            let thinking_raw: String = r.get(5)?;
            let temp_val: f64 = r.get(6)?;
            let temp_enabled: bool = r.get::<_, i64>(7)? != 0;
            let max_tok: i64 = r.get(8)?;
            let max_tok_enabled: bool = r.get::<_, i64>(9)? != 0;
            let port: i64 = r.get(12)?;
            Ok(AiSettings {
                default_execution_mode: ExecutionMode::from_str(&mode_raw)
                    .unwrap_or(ExecutionMode::WebBridge),
                default_bridge_target: BridgeTarget::from_str(&target_raw)
                    .unwrap_or(BridgeTarget::Claude),
                auto_click_generate: r.get::<_, i64>(2)? != 0,
                gemini_model_id: if model_raw.trim().is_empty() {
                    DEFAULT_GEMINI_MODEL_ID.to_string()
                } else {
                    model_raw
                },
                gemini_base_url: radar_core::normalize_custom_base_url(base_raw.as_deref()),
                gemini_thinking_level: ThinkingLevel::from_str(&thinking_raw)
                    .unwrap_or(ThinkingLevel::Low),
                gemini_temperature: temp_enabled.then(|| temp_val.clamp(0.0, 2.0)),
                gemini_max_output_tokens: max_tok_enabled.then(|| {
                    u32::try_from(max_tok.clamp(16, 65_536))
                        .unwrap_or(GEMINI_DEFAULT_MAX_OUTPUT_TOKENS)
                }),
                gemini_privacy_confirmed: r.get::<_, i64>(10)? != 0,
                bridge_enabled: r.get::<_, i64>(11)? != 0,
                bridge_port: u16::try_from(port.clamp(1, 65535)).unwrap_or(8788),
                bridge_pinned_origin: r.get(13)?,
            })
        },
    )
    .map_err(StorageError::from)
}

pub(crate) fn update_ai_settings_conn(
    conn: &Connection,
    s: &AiSettings,
) -> Result<(), StorageError> {
    let model_id = if s.gemini_model_id.trim().is_empty() {
        DEFAULT_GEMINI_MODEL_ID
    } else {
        s.gemini_model_id.trim()
    };
    let base_url = radar_core::normalize_custom_base_url(s.gemini_base_url.as_deref());
    let (temp_enabled, temp_val) = match s.gemini_temperature {
        Some(t) => (1_i64, t.clamp(0.0, 2.0)),
        None => (0_i64, 0.4),
    };
    let (max_tok_enabled, max_tok_val) = match s.gemini_max_output_tokens {
        Some(m) => (1_i64, i64::from(m.clamp(16, 65_536))),
        None => (0_i64, i64::from(GEMINI_DEFAULT_MAX_OUTPUT_TOKENS)),
    };
    conn.execute(
        "UPDATE ai_settings SET
            default_execution_mode = ?1,
            default_bridge_target = ?2,
            auto_click_generate = ?3,
            gemini_model_id = ?4,
            gemini_base_url = ?5,
            gemini_thinking_level = ?6,
            gemini_temperature = ?7,
            gemini_temperature_enabled = ?8,
            gemini_max_output_tokens = ?9,
            gemini_max_tokens_enabled = ?10,
            gemini_privacy_confirmed = ?11,
            bridge_enabled = ?12,
            bridge_port = ?13,
            bridge_pinned_origin = ?14
         WHERE id = 1",
        params![
            s.default_execution_mode.as_str(),
            s.default_bridge_target.as_str(),
            s.auto_click_generate as i64,
            model_id,
            base_url,
            s.gemini_thinking_level.as_str(),
            temp_val,
            temp_enabled,
            max_tok_val,
            max_tok_enabled,
            s.gemini_privacy_confirmed as i64,
            s.bridge_enabled as i64,
            i64::from(s.bridge_port.max(1)),
            s.bridge_pinned_origin,
        ],
    )?;
    Ok(())
}

impl DesktopStore {
    // --- Drafting and bridge settings (zero secrets in SQLite) ---

    pub fn get_ai_settings(&self) -> Result<AiSettings, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        get_ai_settings_conn(&conn)
    }

    pub fn update_ai_settings(&self, s: &AiSettings) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        update_ai_settings_conn(&conn, s)
    }

    pub fn get_last_used_template_id(&self) -> Result<Option<i64>, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.query_row(
            "SELECT last_used_template_id FROM sync_state WHERE id = 1",
            [],
            |r| r.get(0),
        )
        .map_err(StorageError::from)
    }

    pub fn set_last_used_template_id(&self, template_id: Option<i64>) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE sync_state SET last_used_template_id = ?1 WHERE id = 1",
            params![template_id],
        )?;
        Ok(())
    }

    pub fn set_bridge_pinned_origin(&self, origin: Option<&str>) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "UPDATE ai_settings SET bridge_pinned_origin = ?1 WHERE id = 1",
            params![origin],
        )?;
        Ok(())
    }

    // --- System Prompts CRUD ---

    pub fn list_system_prompts(&self) -> Result<Vec<SystemPrompt>, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT id, name, prompt_text, is_default, updated_at
             FROM system_prompts ORDER BY is_default DESC, id ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            let updated_raw: String = r.get(4)?;
            Ok(SystemPrompt {
                id: r.get(0)?,
                name: r.get(1)?,
                prompt_text: r.get(2)?,
                is_default: r.get::<_, i64>(3)? != 0,
                updated_at: parse_dt(Some(updated_raw)).unwrap_or_else(Utc::now),
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(StorageError::from)
    }

    pub fn create_system_prompt(
        &self,
        name: &str,
        prompt_text: &str,
        is_default: bool,
    ) -> Result<SystemPrompt, StorageError> {
        let name = name.trim();
        let prompt_text = prompt_text.trim();
        if name.is_empty() {
            return Err(StorageError::Validation(
                "System prompt name is required.".into(),
            ));
        }
        if prompt_text.is_empty() {
            return Err(StorageError::Validation(
                "System prompt instructions are required.".into(),
            ));
        }
        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let tx = conn.transaction()?;
        if is_default {
            tx.execute(
                "UPDATE system_prompts SET is_default = 0 WHERE is_default = 1",
                [],
            )?;
        }
        let now = now_utc_str();
        tx.execute(
            "INSERT INTO system_prompts (name, prompt_text, is_default, updated_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![name, prompt_text, is_default as i64, now],
        )
        .map_err(|e| map_prompt_unique_err(e, "A system prompt with that name already exists."))?;
        let id = tx.last_insert_rowid();
        tx.commit()?;
        Ok(SystemPrompt {
            id,
            name: name.to_string(),
            prompt_text: prompt_text.to_string(),
            is_default,
            updated_at: parse_dt(Some(now)).unwrap_or_else(Utc::now),
        })
    }

    pub fn update_system_prompt(
        &self,
        id: i64,
        name: &str,
        prompt_text: &str,
        is_default: bool,
    ) -> Result<(), StorageError> {
        let name = name.trim();
        let prompt_text = prompt_text.trim();
        if name.is_empty() {
            return Err(StorageError::Validation(
                "System prompt name is required.".into(),
            ));
        }
        if prompt_text.is_empty() {
            return Err(StorageError::Validation(
                "System prompt instructions are required.".into(),
            ));
        }
        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let tx = conn.transaction()?;
        if is_default {
            tx.execute(
                "UPDATE system_prompts SET is_default = 0 WHERE is_default = 1 AND id != ?1",
                params![id],
            )?;
        }
        let now = now_utc_str();
        let changed = tx
            .execute(
                "UPDATE system_prompts SET name = ?1, prompt_text = ?2, is_default = ?3, updated_at = ?4 WHERE id = ?5",
                params![name, prompt_text, is_default as i64, now, id],
            )
            .map_err(|e| {
                map_prompt_unique_err(e, "A system prompt with that name already exists.")
            })?;
        if changed == 0 {
            return Err(StorageError::NotFound(format!(
                "System prompt {id} not found."
            )));
        }
        tx.commit()?;
        Ok(())
    }

    pub fn set_default_system_prompt(&self, id: i64) -> Result<(), StorageError> {
        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let tx = conn.transaction()?;
        // Two-step update avoids partial unique index violations during row scan (#21).
        tx.execute(
            "UPDATE system_prompts SET is_default = 0 WHERE is_default = 1",
            [],
        )?;
        let updated = tx.execute(
            "UPDATE system_prompts SET is_default = 1, updated_at = ?1 WHERE id = ?2",
            params![now_utc_str(), id],
        )?;
        if updated == 0 {
            // Returning without commit rolls back clearing the existing default.
            return Err(StorageError::NotFound(format!(
                "System prompt {id} not found."
            )));
        }
        tx.commit()?;
        Ok(())
    }

    pub fn delete_system_prompt(&self, id: i64) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let is_default: Option<bool> = conn
            .query_row(
                "SELECT is_default != 0 FROM system_prompts WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .optional()?;
        match is_default {
            None => {
                return Err(StorageError::NotFound(format!(
                    "System prompt {id} not found."
                )));
            }
            Some(true) => {
                return Err(StorageError::Validation(
                    "Cannot delete the active default system prompt. Mark another system prompt as default first."
                        .into(),
                ));
            }
            Some(false) => {}
        }
        conn.execute("DELETE FROM system_prompts WHERE id = ?1", params![id])?;
        Ok(())
    }

    // --- `#21` Prompt Templates CRUD ---

    pub fn list_prompt_templates(&self) -> Result<Vec<PromptTemplate>, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT id, name, category, body, system_prompt_id, updated_at
             FROM prompt_templates ORDER BY id ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            let updated_raw: String = r.get(5)?;
            Ok(PromptTemplate {
                id: r.get(0)?,
                name: r.get(1)?,
                category: r.get(2)?,
                body: r.get(3)?,
                system_prompt_id: r.get(4)?,
                updated_at: parse_dt(Some(updated_raw)).unwrap_or_else(Utc::now),
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(StorageError::from)
    }

    pub fn create_prompt_template(
        &self,
        name: &str,
        category: Option<&str>,
        body: &str,
        system_prompt_id: Option<i64>,
    ) -> Result<PromptTemplate, StorageError> {
        let name = name.trim();
        let body = body.trim();
        if name.is_empty() {
            return Err(StorageError::Validation(
                "Template name is required.".into(),
            ));
        }
        if body.is_empty() {
            return Err(StorageError::Validation(
                "Template body is required.".into(),
            ));
        }
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let norm_cat = category.map(str::trim).filter(|c| !c.is_empty());
        let now = now_utc_str();
        conn.execute(
            "INSERT INTO prompt_templates (name, category, body, system_prompt_id, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![name, norm_cat, body, system_prompt_id, now],
        )
        .map_err(|e| {
            map_prompt_unique_err(e, "A prompt template with that name already exists.")
        })?;
        let id = conn.last_insert_rowid();
        Ok(PromptTemplate {
            id,
            name: name.to_string(),
            category: norm_cat.map(ToOwned::to_owned),
            body: body.to_string(),
            system_prompt_id,
            updated_at: parse_dt(Some(now)).unwrap_or_else(Utc::now),
        })
    }

    pub fn update_prompt_template(
        &self,
        id: i64,
        name: &str,
        category: Option<&str>,
        body: &str,
        system_prompt_id: Option<i64>,
    ) -> Result<(), StorageError> {
        let name = name.trim();
        let body = body.trim();
        if name.is_empty() {
            return Err(StorageError::Validation(
                "Template name is required.".into(),
            ));
        }
        if body.is_empty() {
            return Err(StorageError::Validation(
                "Template body is required.".into(),
            ));
        }
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let norm_cat = category.map(str::trim).filter(|c| !c.is_empty());
        let changed = conn
            .execute(
                "UPDATE prompt_templates
                 SET name = ?1, category = ?2, body = ?3, system_prompt_id = ?4, updated_at = ?5
                 WHERE id = ?6",
                params![name, norm_cat, body, system_prompt_id, now_utc_str(), id],
            )
            .map_err(|e| {
                map_prompt_unique_err(e, "A prompt template with that name already exists.")
            })?;
        if changed == 0 {
            return Err(StorageError::NotFound(format!(
                "Prompt template {id} not found."
            )));
        }
        Ok(())
    }

    pub fn delete_prompt_template(&self, id: i64) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute("DELETE FROM prompt_templates WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn restore_default_prompts(&self) -> Result<usize, StorageError> {
        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let tx = conn.transaction()?;
        let count = seed_default_prompts_conn(&tx)?;
        tx.execute("UPDATE sync_state SET prompts_seeded = 1 WHERE id = 1", [])?;
        tx.commit()?;
        Ok(count)
    }

    // --- `#13` Proposals CRUD (single submitted-proposals table) ---

    pub fn list_proposals(
        &self,
        include_hidden: bool,
    ) -> Result<Vec<ProposalRecord>, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let sql = if include_hidden {
            "SELECT p.id, p.job_id, p.platform, p.external_job_id, p.external_bid_id, p.source,
                    p.project_title, p.project_url, p.status, p.raw_status, p.bid_amount, p.currency,
                    p.duration_days, p.body,
                    CASE WHEN p.job_id IS NOT NULL THEN j.notes ELSE p.notes END,
                    p.submitted_at, p.last_seen_at, p.is_hidden,
                    p.is_pinned, p.language, p.skills_json, p.category, p.outcome,
                    p.created_at, p.updated_at
             FROM proposals p
             LEFT JOIN jobs j ON j.id = p.job_id
             ORDER BY COALESCE(p.submitted_at, p.created_at) DESC, p.id DESC"
        } else {
            "SELECT p.id, p.job_id, p.platform, p.external_job_id, p.external_bid_id, p.source,
                    p.project_title, p.project_url, p.status, p.raw_status, p.bid_amount, p.currency,
                    p.duration_days, p.body,
                    CASE WHEN p.job_id IS NOT NULL THEN j.notes ELSE p.notes END,
                    p.submitted_at, p.last_seen_at, p.is_hidden,
                    p.is_pinned, p.language, p.skills_json, p.category, p.outcome,
                    p.created_at, p.updated_at
             FROM proposals p
             LEFT JOIN jobs j ON j.id = p.job_id
             WHERE p.is_hidden = 0
             ORDER BY COALESCE(p.submitted_at, p.created_at) DESC, p.id DESC"
        };
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map([], row_to_proposal)?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(StorageError::from)
    }

    pub fn get_proposal(&self, id: i64) -> Result<Option<ProposalRecord>, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.query_row(
            "SELECT p.id, p.job_id, p.platform, p.external_job_id, p.external_bid_id, p.source,
                    p.project_title, p.project_url, p.status, p.raw_status, p.bid_amount, p.currency,
                    p.duration_days, p.body,
                    CASE WHEN p.job_id IS NOT NULL THEN j.notes ELSE p.notes END,
                    p.submitted_at, p.last_seen_at, p.is_hidden,
                    p.is_pinned, p.language, p.skills_json, p.category, p.outcome,
                    p.created_at, p.updated_at
             FROM proposals p
             LEFT JOIN jobs j ON j.id = p.job_id
             WHERE p.id = ?1",
            params![id],
            row_to_proposal,
        )
        .optional()
        .map_err(StorageError::from)
    }

    pub fn create_proposal(&self, rec: &ProposalRecord) -> Result<ProposalRecord, StorageError> {
        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let tx = conn.transaction()?;
        let now = now_utc_str();
        let skills_json = serde_json::to_string(&rec.skills)?;
        let submitted = fmt_dt_secs(rec.submitted_at).unwrap_or_else(|| now.clone());

        let (stored_proposal_note, effective_note) = if let Some(job_id) = rec.job_id {
            let existing_job_note: Option<String> = tx
                .query_row(
                    "SELECT notes FROM jobs WHERE id = ?1",
                    params![job_id],
                    |r| r.get(0),
                )
                .optional()?
                .ok_or_else(|| {
                    StorageError::NotFound(format!(
                        "job {job_id} not found while creating linked proposal"
                    ))
                })?;
            let merged = merge_linked_note(existing_job_note.as_deref(), rec.notes.as_deref());
            if merged != existing_job_note {
                tx.execute(
                    "UPDATE jobs SET notes = ?1 WHERE id = ?2",
                    params![merged, job_id],
                )?;
            }
            (None, merged)
        } else {
            let norm = rec.notes.as_deref().and_then(normalize_note);
            (norm.clone(), norm)
        };

        tx.execute(
            "INSERT INTO proposals (
                job_id, platform, external_job_id, external_bid_id, source,
                project_title, project_url, status, raw_status, bid_amount, currency,
                duration_days, body, notes, submitted_at, last_seen_at, is_hidden,
                is_pinned, language, skills_json, category, outcome, created_at, updated_at
             ) VALUES (
                ?1, ?2, ?3, ?4, ?5,
                ?6, ?7, ?8, ?9, ?10, ?11,
                ?12, ?13, ?14, ?15, ?16, ?17,
                ?18, ?19, ?20, ?21, ?22, ?23, ?23
             )",
            params![
                rec.job_id,
                rec.platform.as_str(),
                rec.external_job_id,
                rec.external_bid_id,
                rec.source.as_str(),
                rec.project_title.trim(),
                rec.project_url.trim(),
                rec.status.as_str(),
                rec.raw_status,
                rec.bid_amount,
                rec.currency,
                rec.duration_days.map(i64::from),
                rec.body,
                stored_proposal_note,
                submitted,
                fmt_dt(rec.last_seen_at),
                rec.is_hidden as i64,
                rec.is_pinned as i64,
                rec.language,
                skills_json,
                rec.category,
                rec.outcome.map(|o| o.as_str()),
                now,
            ],
        )?;
        let id = tx.last_insert_rowid();
        if let Some(job_id) = rec.job_id {
            recompute_job_is_applied(&tx, job_id)?;
        }
        tx.commit()?;
        let mut saved = rec.clone();
        saved.id = id;
        saved.notes = effective_note;
        saved.submitted_at = parse_dt(Some(submitted));
        saved.created_at = parse_dt(Some(now.clone())).unwrap_or_else(Utc::now);
        saved.updated_at = parse_dt(Some(now)).unwrap_or_else(Utc::now);
        Ok(saved)
    }

    /// Updates a proposal's private note following the single-source-of-truth contract (#30, C11):
    /// - When linked (`proposals.job_id IS NOT NULL`), writes normalized text directly to
    ///   `jobs.notes` and keeps `proposals.notes = NULL`.
    /// - When unlinked (`proposals.job_id IS NULL`), writes normalized text to `proposals.notes`.
    pub fn update_proposal_note(
        &self,
        proposal_id: i64,
        raw: &str,
    ) -> Result<Option<String>, StorageError> {
        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let tx = conn.transaction()?;
        let job_id: Option<i64> = tx
            .query_row(
                "SELECT job_id FROM proposals WHERE id = ?1",
                params![proposal_id],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| {
                StorageError::NotFound(format!("proposal {proposal_id} not found for note update"))
            })?;

        let normalized = normalize_note(raw);
        let now = now_utc_str();
        if let Some(jid) = job_id {
            let changed = tx.execute(
                "UPDATE jobs SET notes = ?1 WHERE id = ?2",
                params![normalized, jid],
            )?;
            if changed == 0 {
                return Err(StorageError::NotFound(format!(
                    "linked job {jid} not found for proposal {proposal_id}"
                )));
            }
            tx.execute(
                "UPDATE proposals SET notes = NULL, updated_at = ?1 WHERE id = ?2",
                params![now, proposal_id],
            )?;
        } else {
            tx.execute(
                "UPDATE proposals SET notes = ?1, updated_at = ?2 WHERE id = ?3",
                params![normalized, now, proposal_id],
            )?;
        }
        tx.commit()?;
        Ok(normalized)
    }

    /// Atomically links a proposal to `job_id` in one SQLite transaction per ADR 0001 C11:
    /// - Merges any non-empty `proposals.notes` into `jobs.notes` (keeping `jobs.notes` unchanged
    ///   if equal or already containing the trimmed proposal note, otherwise appending
    ///   `"\n\n---\n" || proposals.notes`).
    /// - Sets `proposals.job_id = job_id` and `proposals.notes = NULL`.
    /// - Recomputes `jobs.is_applied` for both the new job and any previously linked job.
    pub fn link_proposal_to_job(
        &self,
        proposal_id: i64,
        job_id: i64,
    ) -> Result<Option<String>, StorageError> {
        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let tx = conn.transaction()?;
        let (old_job_id, proposal_notes): (Option<i64>, Option<String>) = tx
            .query_row(
                "SELECT job_id, notes FROM proposals WHERE id = ?1",
                params![proposal_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .ok_or_else(|| {
                StorageError::NotFound(format!("proposal {proposal_id} not found for linking"))
            })?;

        let job_notes: Option<String> = tx
            .query_row(
                "SELECT notes FROM jobs WHERE id = ?1",
                params![job_id],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| {
                StorageError::NotFound(format!(
                    "job {job_id} not found while linking proposal {proposal_id}"
                ))
            })?;

        let merged = merge_linked_note(job_notes.as_deref(), proposal_notes.as_deref());
        if merged != job_notes {
            tx.execute(
                "UPDATE jobs SET notes = ?1 WHERE id = ?2",
                params![merged, job_id],
            )?;
        }
        tx.execute(
            "UPDATE proposals SET job_id = ?1, notes = NULL, updated_at = ?2 WHERE id = ?3",
            params![job_id, now_utc_str(), proposal_id],
        )?;
        if let Some(prev_id) = old_job_id
            && prev_id != job_id
        {
            recompute_job_is_applied(&tx, prev_id)?;
        }
        recompute_job_is_applied(&tx, job_id)?;
        tx.commit()?;
        Ok(merged)
    }

    pub fn delete_proposal(&self, id: i64) -> Result<(), StorageError> {
        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let tx = conn.transaction()?;
        let job_id: Option<i64> = tx
            .query_row(
                "SELECT job_id FROM proposals WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        tx.execute("DELETE FROM proposals WHERE id = ?1", params![id])?;
        if let Some(jid) = job_id {
            recompute_job_is_applied(&tx, jid)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn set_proposal_hidden(&self, id: i64, hidden: bool) -> Result<bool, StorageError> {
        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let tx = conn.transaction()?;
        let job_id: Option<i64> = tx
            .query_row(
                "SELECT job_id FROM proposals WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        let changed = tx.execute(
            "UPDATE proposals SET is_hidden = ?1, updated_at = ?2 WHERE id = ?3",
            params![i64::from(hidden), now_utc_str(), id],
        )?;
        // `jobs.is_applied` stays true even when a linked proposal is soft-hidden (ADR 0001 C4).
        if changed > 0
            && let Some(jid) = job_id
        {
            recompute_job_is_applied(&tx, jid)?;
        }
        tx.commit()?;
        Ok(changed > 0)
    }

    pub fn set_proposal_pinned(&self, id: i64, pinned: bool) -> Result<bool, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let changed = conn.execute(
            "UPDATE proposals SET is_pinned = ?1, updated_at = ?2 WHERE id = ?3",
            params![i64::from(pinned), now_utc_str(), id],
        )?;
        Ok(changed > 0)
    }

    pub fn set_proposal_outcome(
        &self,
        id: i64,
        outcome: Option<ProposalOutcome>,
    ) -> Result<bool, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let changed = conn.execute(
            "UPDATE proposals SET outcome = ?1, updated_at = ?2 WHERE id = ?3",
            params![outcome.map(|o| o.as_str()), now_utc_str(), id],
        )?;
        Ok(changed > 0)
    }

    pub fn list_proposal_sync_states(&self) -> Result<Vec<ProposalSyncState>, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT platform, auth_status, last_attempted_at, last_synced_at, last_error,
                    available_bids, active_projects_count, quota_fetched_at, quota_warning
             FROM proposal_sync_state",
        )?;
        let rows = stmt
            .query_map([], row_to_sync_state)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn get_proposal_sync_state(
        &self,
        platform: Platform,
    ) -> Result<ProposalSyncState, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let state = conn
            .query_row(
                "SELECT platform, auth_status, last_attempted_at, last_synced_at, last_error,
                        available_bids, active_projects_count, quota_fetched_at, quota_warning
                 FROM proposal_sync_state WHERE platform = ?1",
                params![platform.as_str()],
                row_to_sync_state,
            )
            .optional()?;
        Ok(state.unwrap_or_else(|| ProposalSyncState::not_connected(platform)))
    }

    /// Transport-agnostic transactional ingestion for auto-detected submitted proposals (`#13`,
    /// ADR 0001 C4/C11). Commits all proposal updates and `proposal_sync_state` changes atomically.
    pub fn ingest_synced_proposals(
        &self,
        payload: &ProposalSyncPayload,
    ) -> Result<IngestResult, StorageError> {
        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let tx = conn.transaction()?;
        let platform_str = payload.platform.as_str();
        let now_str = now_utc_str();

        tx.execute(
            "INSERT OR IGNORE INTO proposal_sync_state (platform, auth_status) VALUES (?1, 'not_connected')",
            params![platform_str],
        )?;
        let prev_auth_raw: String = tx.query_row(
            "SELECT auth_status FROM proposal_sync_state WHERE platform = ?1",
            params![platform_str],
            |r| r.get(0),
        )?;
        let prev_auth = ProposalSyncAuthStatus::from_str(&prev_auth_raw)
            .unwrap_or(ProposalSyncAuthStatus::NotConnected);

        if let ProposalSyncOutcome::Failed { error } = &payload.outcome {
            // Failed commits zero proposal rows unconditionally and keeps `expired` sticky.
            let next_auth = if prev_auth == ProposalSyncAuthStatus::Expired {
                ProposalSyncAuthStatus::Expired
            } else {
                ProposalSyncAuthStatus::Error
            };
            tx.execute(
                "UPDATE proposal_sync_state
                 SET auth_status = ?1, last_attempted_at = ?2, last_error = ?3
                 WHERE platform = ?4",
                params![next_auth.as_str(), now_str, error, platform_str],
            )?;
            apply_quota_update(
                &tx,
                platform_str,
                payload.quota.as_ref(),
                payload.quota_warning.as_deref(),
            )?;
            tx.commit()?;
            return Ok(IngestResult::default());
        }

        let mut result = IngestResult::default();

        for (idx, incoming) in payload.proposals.iter().enumerate() {
            let ext_bid_id = trim_non_empty(incoming.external_bid_id.as_deref());
            let ext_job_id = trim_non_empty(incoming.external_job_id.as_deref());
            if ext_bid_id.is_none() && ext_job_id.is_none() {
                result.skipped += 1;
                result.warnings.push(format!(
                    "row {idx}: skipped proposal missing both external_bid_id and external_job_id"
                ));
                continue;
            }

            let project_title = trim_non_empty(incoming.project_title.as_deref());
            let project_url = trim_non_empty(incoming.project_url.as_deref());
            let raw_status = trim_non_empty(incoming.raw_status.as_deref());
            let currency = trim_non_empty(incoming.currency.as_deref());
            let body = trim_non_empty(incoming.body.as_deref());
            let bid_amount = incoming.bid_amount.filter(|v| v.is_finite() && *v >= 0.0);
            let submitted_at_str = fmt_dt(incoming.submitted_at);

            // 1. Match by (platform, external_bid_id).
            let mut matched_id: Option<i64> = None;
            if let Some(ref bid_id) = ext_bid_id {
                matched_id = tx
                    .query_row(
                        "SELECT id FROM proposals
                         WHERE platform = ?1 AND external_bid_id = ?2
                         LIMIT 1",
                        params![platform_str, bid_id],
                        |r| r.get(0),
                    )
                    .optional()?;
            }
            // 2. Fallback match by (platform, external_job_id) ONLY when external_bid_id IS NULL.
            if matched_id.is_none()
                && let Some(ref job_ext_id) = ext_job_id
            {
                matched_id = tx
                    .query_row(
                        "SELECT id FROM proposals
                         WHERE platform = ?1 AND external_job_id = ?2 AND external_bid_id IS NULL
                         ORDER BY id ASC LIMIT 1",
                        params![platform_str, job_ext_id],
                        |r| r.get(0),
                    )
                    .optional()?;
            }

            if let Some(pid) = matched_id {
                struct ExistingRow {
                    job_id: Option<i64>,
                    external_job_id: Option<String>,
                    external_bid_id: Option<String>,
                    source: ProposalOrigin,
                    project_title: String,
                    project_url: String,
                    status: ProposalStatus,
                    raw_status: Option<String>,
                    bid_amount: Option<f64>,
                    currency: Option<String>,
                    duration_days: Option<u32>,
                    body: Option<String>,
                    notes: Option<String>,
                    submitted_at: Option<String>,
                }
                let existing: ExistingRow = tx.query_row(
                    "SELECT job_id, external_job_id, external_bid_id, source,
                            project_title, project_url, status, raw_status,
                            bid_amount, currency, duration_days, body, notes, submitted_at
                     FROM proposals WHERE id = ?1",
                    params![pid],
                    |r| {
                        let source_raw: String = r.get(3)?;
                        let status_raw: String = r.get(6)?;
                        let dur: Option<i64> = r.get(10)?;
                        Ok(ExistingRow {
                            job_id: r.get(0)?,
                            external_job_id: r.get(1)?,
                            external_bid_id: r.get(2)?,
                            source: ProposalOrigin::from_str(&source_raw)
                                .unwrap_or(ProposalOrigin::Manual),
                            project_title: r.get(4)?,
                            project_url: r.get(5)?,
                            status: ProposalStatus::from_str(&status_raw)
                                .unwrap_or(ProposalStatus::Unknown),
                            raw_status: r.get(7)?,
                            bid_amount: r.get(8)?,
                            currency: r.get(9)?,
                            duration_days: dur.and_then(|d| u32::try_from(d).ok()),
                            body: r.get(11)?,
                            notes: r.get(12)?,
                            submitted_at: r.get(13)?,
                        })
                    },
                )?;

                let new_source = if existing.source == ProposalOrigin::Manual {
                    ProposalOrigin::Both
                } else {
                    existing.source
                };
                let new_bid_id = ext_bid_id.or_else(|| existing.external_bid_id.clone());
                let new_ext_job_id = ext_job_id.or_else(|| existing.external_job_id.clone());
                let new_title = project_title.unwrap_or_else(|| existing.project_title.clone());
                let new_url = project_url.unwrap_or_else(|| existing.project_url.clone());
                let (new_status, new_raw_status) = if let Some(raw) = raw_status {
                    (incoming.status, Some(raw))
                } else if incoming.status != ProposalStatus::Unknown {
                    (incoming.status, existing.raw_status.clone())
                } else {
                    (existing.status, existing.raw_status.clone())
                };
                let new_bid_amount = bid_amount.or(existing.bid_amount);
                let new_currency = currency.or_else(|| existing.currency.clone());
                let new_duration_days = existing.duration_days.or(incoming.duration_days);
                let new_body = if existing
                    .body
                    .as_deref()
                    .is_some_and(|b| !b.trim().is_empty())
                {
                    existing.body.clone()
                } else {
                    body.or_else(|| existing.body.clone())
                };
                let new_submitted_at = submitted_at_str.or_else(|| existing.submitted_at.clone());

                // Auto-link when previously unlinked and matching job exists (ADR 0001 C11).
                let mut linked_job_id = existing.job_id;
                let mut next_proposal_notes = existing.notes.clone();
                if linked_job_id.is_none()
                    && let Some(ref ejid) = new_ext_job_id
                    && let Some((jid, job_notes)) = tx
                        .query_row(
                            "SELECT id, notes FROM jobs WHERE platform = ?1 AND external_id = ?2 LIMIT 1",
                            params![platform_str, ejid],
                            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?)),
                        )
                        .optional()?
                {
                    let merged =
                        merge_linked_note(job_notes.as_deref(), existing.notes.as_deref());
                    if merged != job_notes {
                        tx.execute(
                            "UPDATE jobs SET notes = ?1 WHERE id = ?2",
                            params![merged, jid],
                        )?;
                    }
                    linked_job_id = Some(jid);
                    next_proposal_notes = None;
                }

                let changed = linked_job_id != existing.job_id
                    || new_ext_job_id != existing.external_job_id
                    || new_bid_id != existing.external_bid_id
                    || new_source != existing.source
                    || new_title != existing.project_title
                    || new_url != existing.project_url
                    || new_status != existing.status
                    || new_raw_status != existing.raw_status
                    || new_bid_amount != existing.bid_amount
                    || new_currency != existing.currency
                    || new_duration_days != existing.duration_days
                    || new_body != existing.body
                    || next_proposal_notes != existing.notes
                    || new_submitted_at != existing.submitted_at;

                if changed {
                    tx.execute(
                        "UPDATE proposals SET
                            job_id = ?1,
                            external_job_id = ?2,
                            external_bid_id = ?3,
                            source = ?4,
                            project_title = ?5,
                            project_url = ?6,
                            status = ?7,
                            raw_status = ?8,
                            bid_amount = ?9,
                            currency = ?10,
                            duration_days = ?11,
                            body = ?12,
                            notes = ?13,
                            submitted_at = ?14,
                            last_seen_at = ?15,
                            updated_at = ?15
                         WHERE id = ?16",
                        params![
                            linked_job_id,
                            new_ext_job_id,
                            new_bid_id,
                            new_source.as_str(),
                            new_title,
                            new_url,
                            new_status.as_str(),
                            new_raw_status,
                            new_bid_amount,
                            new_currency,
                            new_duration_days.map(i64::from),
                            new_body,
                            next_proposal_notes,
                            new_submitted_at,
                            now_str,
                            pid,
                        ],
                    )?;
                    if let Some(jid) = linked_job_id {
                        recompute_job_is_applied(&tx, jid)?;
                    }
                    result.updated += 1;
                } else {
                    tx.execute(
                        "UPDATE proposals SET last_seen_at = ?1 WHERE id = ?2",
                        params![now_str, pid],
                    )?;
                }
            } else {
                let Some(url) = project_url else {
                    result.skipped += 1;
                    result.warnings.push(format!(
                        "row {idx}: skipped insert missing project_url (bid={ext_bid_id:?}, job={ext_job_id:?})"
                    ));
                    continue;
                };
                let title = project_title.unwrap_or_else(|| "Untitled proposal".to_string());
                let linked_job_id: Option<i64> = if let Some(ref ejid) = ext_job_id {
                    tx.query_row(
                        "SELECT id FROM jobs WHERE platform = ?1 AND external_id = ?2 LIMIT 1",
                        params![platform_str, ejid],
                        |r| r.get(0),
                    )
                    .optional()?
                } else {
                    None
                };

                tx.execute(
                    "INSERT INTO proposals (
                        job_id, platform, external_job_id, external_bid_id, source,
                        project_title, project_url, status, raw_status, bid_amount, currency,
                        duration_days, body, notes, submitted_at, last_seen_at, is_hidden,
                        is_pinned, language, skills_json, category, outcome, created_at, updated_at
                     ) VALUES (
                        ?1, ?2, ?3, ?4, 'extension',
                        ?5, ?6, ?7, ?8, ?9, ?10,
                        ?11, ?12, NULL, ?13, ?14, 0,
                        0, NULL, '[]', NULL, NULL, ?14, ?14
                     )",
                    params![
                        linked_job_id,
                        platform_str,
                        ext_job_id,
                        ext_bid_id,
                        title,
                        url,
                        incoming.status.as_str(),
                        raw_status,
                        bid_amount,
                        currency,
                        incoming.duration_days.map(i64::from),
                        body,
                        submitted_at_str,
                        now_str,
                    ],
                )?;
                if let Some(jid) = linked_job_id {
                    recompute_job_is_applied(&tx, jid)?;
                }
                result.inserted += 1;
            }
        }

        match &payload.outcome {
            ProposalSyncOutcome::Full => {
                tx.execute(
                    "UPDATE proposal_sync_state
                     SET auth_status = 'ok', last_attempted_at = ?1, last_synced_at = ?1, last_error = NULL
                     WHERE platform = ?2",
                    params![now_str, platform_str],
                )?;
            }
            ProposalSyncOutcome::Partial { warning } => {
                // Preserve current auth_status (never promote not_connected/error/expired to ok).
                tx.execute(
                    "UPDATE proposal_sync_state
                     SET auth_status = ?1, last_attempted_at = ?2, last_error = ?3
                     WHERE platform = ?4",
                    params![prev_auth.as_str(), now_str, warning, platform_str],
                )?;
            }
            ProposalSyncOutcome::AuthExpired { reason } => {
                tx.execute(
                    "UPDATE proposal_sync_state
                     SET auth_status = 'expired', last_attempted_at = ?1, last_error = ?2
                     WHERE platform = ?3",
                    params![now_str, reason, platform_str],
                )?;
            }
            ProposalSyncOutcome::Failed { .. } => unreachable!("handled above"),
        }

        apply_quota_update(
            &tx,
            platform_str,
            payload.quota.as_ref(),
            payload.quota_warning.as_deref(),
        )?;
        tx.commit()?;
        Ok(result)
    }

    // --- Unified `drafts` CRUD (ADR 0001) ---

    pub fn list_drafts(&self) -> Result<Vec<ProposalDraft>, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT id, job_id, platform, external_job_id, system_prompt_id, template_id,
                    prompt_template_id, draft_text, model_name, execution_mode, provider,
                    prompt_snapshot, suggested_bid, suggested_days, currency, request_id,
                    error_reason, expires_at, user_edited, style_example_ids_json,
                    linter_flags_json, persona_id, persona_name, status, created_at, updated_at
             FROM drafts ORDER BY updated_at DESC, id DESC",
        )?;
        let rows = stmt.query_map([], row_to_draft)?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(StorageError::from)
    }

    pub fn list_drafts_for_job(&self, job_id: i64) -> Result<Vec<ProposalDraft>, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT id, job_id, platform, external_job_id, system_prompt_id, template_id,
                    prompt_template_id, draft_text, model_name, execution_mode, provider,
                    prompt_snapshot, suggested_bid, suggested_days, currency, request_id,
                    error_reason, expires_at, user_edited, style_example_ids_json,
                    linter_flags_json, persona_id, persona_name, status, created_at, updated_at
             FROM drafts WHERE job_id = ?1 ORDER BY updated_at DESC, id DESC",
        )?;
        let rows = stmt.query_map(params![job_id], row_to_draft)?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(StorageError::from)
    }

    pub fn create_draft(&self, d: &ProposalDraft) -> Result<ProposalDraft, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let now = now_utc_str();
        let style_json = serde_json::to_string(&d.style_example_ids)?;
        let flags_json = serde_json::to_string(&d.linter_flags)?;
        conn.execute(
            "INSERT INTO drafts (
                job_id, platform, external_job_id, system_prompt_id, template_id,
                prompt_template_id, draft_text, model_name, execution_mode, provider,
                prompt_snapshot, suggested_bid, suggested_days, currency, request_id,
                error_reason, expires_at, user_edited, style_example_ids_json,
                linter_flags_json, persona_id, persona_name, status, created_at, updated_at
             ) VALUES (
                ?1, ?2, ?3, ?4, ?5,
                ?6, ?7, ?8, ?9, ?10,
                ?11, ?12, ?13, ?14, ?15,
                ?16, ?17, ?18, ?19,
                ?20, ?21, ?22, ?23, ?24, ?24
             )",
            params![
                d.job_id,
                d.platform.as_str(),
                d.external_job_id,
                d.system_prompt_id,
                d.template_id,
                d.prompt_template_id,
                d.draft_text,
                d.model_name,
                d.execution_mode.map(|m| m.as_str()),
                d.provider,
                d.prompt_snapshot,
                d.suggested_bid,
                d.suggested_days.map(i64::from),
                d.currency,
                d.request_id,
                d.error_reason,
                fmt_dt_secs(d.expires_at),
                d.user_edited as i64,
                style_json,
                flags_json,
                d.persona_id,
                d.persona_name,
                d.status.as_str(),
                now,
            ],
        )?;
        let id = conn.last_insert_rowid();
        let mut saved = d.clone();
        saved.id = id;
        saved.created_at = parse_dt(Some(now.clone())).unwrap_or_else(Utc::now);
        saved.updated_at = parse_dt(Some(now)).unwrap_or_else(Utc::now);
        Ok(saved)
    }

    pub fn update_draft(&self, d: &ProposalDraft) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let style_json = serde_json::to_string(&d.style_example_ids)?;
        let flags_json = serde_json::to_string(&d.linter_flags)?;
        conn.execute(
            "UPDATE drafts SET
                draft_text = ?1, status = ?2, user_edited = ?3,
                error_reason = ?4, suggested_bid = ?5, suggested_days = ?6,
                currency = ?7, style_example_ids_json = ?8, linter_flags_json = ?9,
                persona_id = ?10, persona_name = ?11, updated_at = ?12
             WHERE id = ?13",
            params![
                d.draft_text,
                d.status.as_str(),
                d.user_edited as i64,
                d.error_reason,
                d.suggested_bid,
                d.suggested_days.map(i64::from),
                d.currency,
                style_json,
                flags_json,
                d.persona_id,
                d.persona_name,
                now_utc_str(),
                d.id,
            ],
        )?;
        Ok(())
    }

    /// Searches submitted `proposals` using the shared normalized query tokenizer without
    /// duplicating proposal text into `jobs_fts`.
    pub fn search_proposals(
        &self,
        include_hidden: bool,
        platform_filter: Option<Platform>,
        query: &str,
    ) -> Result<Vec<ProposalRecord>, StorageError> {
        let parsed = parse_search_query(query);
        let all = self.list_proposals(include_hidden)?;
        Ok(all
            .into_iter()
            .filter(|p| platform_filter.is_none_or(|pf| pf == p.platform))
            .filter(|p| {
                if parsed.is_empty() {
                    return true;
                }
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
            .collect())
    }

    /// Searches `drafts` using the shared normalized query tokenizer (matching draft text,
    /// external job ID, platform, and linked job title) without duplicating draft text into `jobs_fts`.
    pub fn search_drafts(
        &self,
        platform_filter: Option<Platform>,
        query: &str,
    ) -> Result<Vec<ProposalDraft>, StorageError> {
        let parsed = parse_search_query(query);
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT d.id, d.job_id, d.platform, d.external_job_id, d.system_prompt_id, d.template_id,
                    d.prompt_template_id, d.draft_text, d.model_name, d.execution_mode, d.provider,
                    d.prompt_snapshot, d.suggested_bid, d.suggested_days, d.currency, d.request_id,
                    d.error_reason, d.expires_at, d.user_edited, d.style_example_ids_json,
                    d.linter_flags_json, d.persona_id, d.persona_name, d.status, d.created_at,
                    d.updated_at, j.title
             FROM drafts d
             LEFT JOIN jobs j ON j.id = d.job_id
             ORDER BY d.updated_at DESC, d.id DESC",
        )?;
        let rows = stmt.query_map([], |r| {
            let draft = row_to_draft(r)?;
            let job_title: Option<String> = r.get(26)?;
            Ok((draft, job_title))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (draft, job_title) = row?;
            if !platform_filter.is_none_or(|pf| pf == draft.platform) {
                continue;
            }
            if !parsed.is_empty() {
                let extra: Vec<String> = draft.external_job_id.iter().cloned().collect();
                let hay = build_search_text_norm(
                    job_title.as_deref().unwrap_or(""),
                    &draft.draft_text,
                    &extra,
                );
                if !parsed.matches_normalized(&hay, draft.platform) {
                    continue;
                }
            }
            out.push(draft);
        }
        Ok(out)
    }

    pub fn delete_draft(&self, id: i64) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute("DELETE FROM drafts WHERE id = ?1", params![id])?;
        Ok(())
    }
}

fn row_to_proposal(r: &rusqlite::Row<'_>) -> rusqlite::Result<ProposalRecord> {
    let platform_raw: String = r.get(2)?;
    let source_raw: String = r.get(5)?;
    let status_raw: String = r.get(8)?;
    let duration: Option<i64> = r.get(12)?;
    let skills_json: String = r.get(20)?;
    let outcome_raw: Option<String> = r.get(22)?;
    let created_raw: String = r.get(23)?;
    let updated_raw: String = r.get(24)?;

    Ok(ProposalRecord {
        id: r.get(0)?,
        job_id: r.get(1)?,
        platform: Platform::from_str(&platform_raw).unwrap_or(Platform::Mostaql),
        external_job_id: r.get(3)?,
        external_bid_id: r.get(4)?,
        source: ProposalOrigin::from_str(&source_raw).unwrap_or(ProposalOrigin::Manual),
        project_title: r.get(6)?,
        project_url: r.get(7)?,
        status: ProposalStatus::from_str(&status_raw).unwrap_or(ProposalStatus::Unknown),
        raw_status: r.get(9)?,
        bid_amount: r.get(10)?,
        currency: r.get(11)?,
        duration_days: duration.and_then(|d| u32::try_from(d).ok()),
        body: r.get(13)?,
        notes: r.get(14)?,
        submitted_at: parse_dt(r.get(15)?),
        last_seen_at: parse_dt(r.get(16)?),
        is_hidden: r.get::<_, i64>(17)? != 0,
        is_pinned: r.get::<_, i64>(18)? != 0,
        language: r.get(19)?,
        skills: serde_json::from_str(&skills_json).unwrap_or_default(),
        category: r.get(21)?,
        outcome: outcome_raw.and_then(|o| ProposalOutcome::from_str(&o).ok()),
        created_at: parse_dt(Some(created_raw)).unwrap_or_else(Utc::now),
        updated_at: parse_dt(Some(updated_raw)).unwrap_or_else(Utc::now),
    })
}

pub(crate) fn row_to_draft(r: &rusqlite::Row<'_>) -> rusqlite::Result<ProposalDraft> {
    let platform_raw: String = r.get(2)?;
    let exec_raw: Option<String> = r.get(9)?;
    let suggested_days: Option<i64> = r.get(13)?;
    let style_json: String = r.get(19)?;
    let flags_json: String = r.get(20)?;
    let status_raw: String = r.get(23)?;
    let created_raw: String = r.get(24)?;
    let updated_raw: String = r.get(25)?;

    Ok(ProposalDraft {
        id: r.get(0)?,
        job_id: r.get(1)?,
        platform: Platform::from_str(&platform_raw).unwrap_or(Platform::Mostaql),
        external_job_id: r.get(3)?,
        system_prompt_id: r.get(4)?,
        template_id: r.get(5)?,
        prompt_template_id: r.get(6)?,
        draft_text: r.get(7)?,
        model_name: r.get(8)?,
        execution_mode: exec_raw.and_then(|m| ExecutionMode::from_str(&m).ok()),
        provider: r.get(10)?,
        prompt_snapshot: r.get(11)?,
        suggested_bid: r.get(12)?,
        suggested_days: suggested_days.and_then(|d| u32::try_from(d).ok()),
        currency: r.get(14)?,
        request_id: r.get(15)?,
        error_reason: r.get(16)?,
        expires_at: parse_dt(r.get(17)?),
        user_edited: r.get::<_, i64>(18)? != 0,
        style_example_ids: serde_json::from_str(&style_json).unwrap_or_default(),
        linter_flags: serde_json::from_str(&flags_json).unwrap_or_default(),
        persona_id: r.get(21)?,
        persona_name: r.get(22)?,
        status: DraftStatus::from_str(&status_raw).unwrap_or(DraftStatus::Draft),
        created_at: parse_dt(Some(created_raw)).unwrap_or_else(Utc::now),
        updated_at: parse_dt(Some(updated_raw)).unwrap_or_else(Utc::now),
    })
}

use crate::desktop_store::{merge_linked_note, normalize_note};
use crate::search::{build_search_text_norm, parse_search_query};
use crate::{DesktopStore, StorageError, ensure_column, fmt_dt, parse_dt};
use chrono::Utc;
use radar_core::{
    AiSettings, BRIDGE_DEFAULT_PORT, BridgeTarget, DEFAULT_CLARIFYING_TEMPLATE_BODY,
    DEFAULT_CLARIFYING_TEMPLATE_NAME, DEFAULT_GEMINI_DECISION_MODEL_ID, DEFAULT_GEMINI_MODEL_ID,
    DEFAULT_PROPOSAL_AUTO_SYNC_INTERVAL_MINS, DEFAULT_PROPOSAL_POST_PREFILL_DELAY_SECS,
    DEFAULT_SHORT_TEMPLATE_BODY, DEFAULT_SHORT_TEMPLATE_NAME, DEFAULT_SYSTEM_PROMPT_NAME,
    DEFAULT_SYSTEM_PROMPT_TEXT, DEFAULT_TEMPLATE_BODY, DEFAULT_TEMPLATE_NAME, DraftStatus,
    DraftingModelConfig, EstimateExecutionMode, EstimateModelConfig, ExecutionMode,
    GEMINI_DEFAULT_MAX_OUTPUT_TOKENS, IngestResult, Platform, PromptTemplate, ProposalDraft,
    ProposalOrigin, ProposalOutcome, ProposalRecord, ProposalStatus, ProposalSyncAuthStatus,
    ProposalSyncOutcome, ProposalSyncPayload, ProposalSyncState, ScoringModelConfig, SystemPrompt,
    ThinkingLevel, clamp_optional_gemini_max_output_tokens, clamp_optional_gemini_temperature,
    clamp_proposal_auto_sync_interval_mins, clamp_proposal_post_prefill_delay_secs,
    derive_outcome_from_status, detect_job_language_fields, detect_text_language, format_utc_secs,
    truncate_utc_secs, validate_bridge_port,
};
use rusqlite::{Connection, OptionalExtension, params};
use std::str::FromStr;

fn now_utc_str() -> String {
    radar_core::format_utc_secs(Utc::now())
}

const PROPOSAL_SELECT_COLS: &str =
    "p.id, p.job_id, p.platform, p.external_job_id, p.external_bid_id, p.source,
    p.project_title, p.project_url, p.status, p.raw_status, p.bid_amount, p.currency,
    p.duration_days, p.body,
    CASE WHEN p.job_id IS NOT NULL THEN j.notes ELSE p.notes END,
    p.submitted_at, p.last_seen_at, p.is_hidden,
    p.is_pinned, p.language, p.skills_json, p.category, p.outcome,
    p.created_at, p.updated_at";

const DRAFT_SELECT_COLS: &str =
    "id, job_id, platform, external_job_id, system_prompt_id, template_id,
    prompt_template_id, draft_text, model_name, execution_mode, provider,
    prompt_snapshot, suggested_bid, suggested_days, currency, request_id,
    error_reason, expires_at, user_edited, style_example_ids_json,
    linter_flags_json, persona_id, persona_name, status, created_at, updated_at";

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

/// Runs additive `PRAGMA user_version` migrations for `#12`, `#13`, and `#21`.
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

    // 1. `#13` proposals table (+ `#12` style-example columns)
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

    // 6. Additive extensions on `drafts` unified schema.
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

/// Additive transactional migration `v17 -> v18`: adds `ai_settings.gemini_base_url`
/// for custom Gemini-compatible endpoints and advances `PRAGMA user_version` to 18.
pub(crate) fn migrate_v17_to_v18(conn: &mut Connection) -> Result<(), StorageError> {
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version >= 18 {
        return Ok(());
    }
    let tx = conn.transaction()?;
    if table_exists(&tx, "ai_settings")? {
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

/// Additive transactional migration `v32 -> v33`: adds independent per-feature model config
/// columns for Drafting, Estimates, and Scoring (schema-ready, disabled by default for #145)
/// and copies existing global `ai_settings` values so upgrades preserve current behavior.
pub(crate) fn migrate_v32_to_v33(conn: &mut Connection) -> Result<(), StorageError> {
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version >= 33 {
        return Ok(());
    }
    let tx = conn.transaction()?;
    if table_exists(&tx, "ai_settings")? {
        let had_drafting_mode: bool = {
            let mut stmt = tx.prepare("PRAGMA table_info(ai_settings)")?;
            let cols: Vec<String> = stmt
                .query_map([], |r| r.get::<_, String>(1))?
                .collect::<Result<Vec<_>, _>>()?;
            cols.iter().any(|c| c == "drafting_mode")
        };

        for (col, sql) in [
            // Drafting per-feature config
            (
                "drafting_mode",
                "ALTER TABLE ai_settings ADD COLUMN drafting_mode TEXT NOT NULL DEFAULT 'web_bridge'",
            ),
            (
                "drafting_bridge_target",
                "ALTER TABLE ai_settings ADD COLUMN drafting_bridge_target TEXT NOT NULL DEFAULT 'claude'",
            ),
            (
                "drafting_gemini_model_id",
                "ALTER TABLE ai_settings ADD COLUMN drafting_gemini_model_id TEXT NOT NULL DEFAULT 'gemini-helium'",
            ),
            (
                "drafting_thinking_level",
                "ALTER TABLE ai_settings ADD COLUMN drafting_thinking_level TEXT NOT NULL DEFAULT 'low'",
            ),
            (
                "drafting_temperature",
                "ALTER TABLE ai_settings ADD COLUMN drafting_temperature REAL NOT NULL DEFAULT 0.4",
            ),
            (
                "drafting_temperature_enabled",
                "ALTER TABLE ai_settings ADD COLUMN drafting_temperature_enabled INTEGER NOT NULL DEFAULT 0",
            ),
            (
                "drafting_max_output_tokens",
                "ALTER TABLE ai_settings ADD COLUMN drafting_max_output_tokens INTEGER NOT NULL DEFAULT 8192",
            ),
            (
                "drafting_max_tokens_enabled",
                "ALTER TABLE ai_settings ADD COLUMN drafting_max_tokens_enabled INTEGER NOT NULL DEFAULT 1",
            ),
            // Estimates per-feature config
            (
                "estimate_mode",
                "ALTER TABLE ai_settings ADD COLUMN estimate_mode TEXT NOT NULL DEFAULT 'gemini_decisions'",
            ),
            (
                "estimate_bridge_target",
                "ALTER TABLE ai_settings ADD COLUMN estimate_bridge_target TEXT NOT NULL DEFAULT 'claude'",
            ),
            (
                "estimate_decisions_model_id",
                "ALTER TABLE ai_settings ADD COLUMN estimate_decisions_model_id TEXT NOT NULL DEFAULT 'gemini-decision-2'",
            ),
            (
                "estimate_gemini_model_id",
                "ALTER TABLE ai_settings ADD COLUMN estimate_gemini_model_id TEXT NOT NULL DEFAULT 'gemini-helium'",
            ),
            (
                "estimate_thinking_level",
                "ALTER TABLE ai_settings ADD COLUMN estimate_thinking_level TEXT NOT NULL DEFAULT 'low'",
            ),
            (
                "estimate_temperature",
                "ALTER TABLE ai_settings ADD COLUMN estimate_temperature REAL NOT NULL DEFAULT 0.4",
            ),
            (
                "estimate_temperature_enabled",
                "ALTER TABLE ai_settings ADD COLUMN estimate_temperature_enabled INTEGER NOT NULL DEFAULT 0",
            ),
            (
                "estimate_max_output_tokens",
                "ALTER TABLE ai_settings ADD COLUMN estimate_max_output_tokens INTEGER NOT NULL DEFAULT 8192",
            ),
            (
                "estimate_max_tokens_enabled",
                "ALTER TABLE ai_settings ADD COLUMN estimate_max_tokens_enabled INTEGER NOT NULL DEFAULT 1",
            ),
            // Scoring schema-ready refinement slot (#145 — disabled by default)
            (
                "scoring_model_enabled",
                "ALTER TABLE ai_settings ADD COLUMN scoring_model_enabled INTEGER NOT NULL DEFAULT 0",
            ),
            (
                "scoring_mode",
                "ALTER TABLE ai_settings ADD COLUMN scoring_mode TEXT NOT NULL DEFAULT 'gemini_decisions'",
            ),
            (
                "scoring_bridge_target",
                "ALTER TABLE ai_settings ADD COLUMN scoring_bridge_target TEXT NOT NULL DEFAULT 'claude'",
            ),
            (
                "scoring_decisions_model_id",
                "ALTER TABLE ai_settings ADD COLUMN scoring_decisions_model_id TEXT NOT NULL DEFAULT 'gemini-decision-2'",
            ),
            (
                "scoring_gemini_model_id",
                "ALTER TABLE ai_settings ADD COLUMN scoring_gemini_model_id TEXT NOT NULL DEFAULT 'gemini-helium'",
            ),
            (
                "scoring_thinking_level",
                "ALTER TABLE ai_settings ADD COLUMN scoring_thinking_level TEXT NOT NULL DEFAULT 'low'",
            ),
            (
                "scoring_temperature",
                "ALTER TABLE ai_settings ADD COLUMN scoring_temperature REAL NOT NULL DEFAULT 0.4",
            ),
            (
                "scoring_temperature_enabled",
                "ALTER TABLE ai_settings ADD COLUMN scoring_temperature_enabled INTEGER NOT NULL DEFAULT 0",
            ),
            (
                "scoring_max_output_tokens",
                "ALTER TABLE ai_settings ADD COLUMN scoring_max_output_tokens INTEGER NOT NULL DEFAULT 8192",
            ),
            (
                "scoring_max_tokens_enabled",
                "ALTER TABLE ai_settings ADD COLUMN scoring_max_tokens_enabled INTEGER NOT NULL DEFAULT 1",
            ),
        ] {
            ensure_column(&tx, "ai_settings", col, sql)?;
        }

        if !had_drafting_mode {
            tx.execute(
                "UPDATE ai_settings SET
                    drafting_mode = CASE WHEN default_execution_mode = 'direct_api' THEN 'direct_api' ELSE 'web_bridge' END,
                    drafting_bridge_target = default_bridge_target,
                    drafting_gemini_model_id = gemini_model_id,
                    drafting_thinking_level = gemini_thinking_level,
                    drafting_temperature = gemini_temperature,
                    drafting_temperature_enabled = gemini_temperature_enabled,
                    drafting_max_output_tokens = gemini_max_output_tokens,
                    drafting_max_tokens_enabled = gemini_max_tokens_enabled,
                    estimate_mode = estimate_execution_mode,
                    estimate_bridge_target = default_bridge_target,
                    estimate_decisions_model_id = ?1,
                    estimate_gemini_model_id = gemini_model_id,
                    estimate_thinking_level = gemini_thinking_level,
                    estimate_temperature = gemini_temperature,
                    estimate_temperature_enabled = gemini_temperature_enabled,
                    estimate_max_output_tokens = gemini_max_output_tokens,
                    estimate_max_tokens_enabled = gemini_max_tokens_enabled,
                    scoring_model_enabled = 0,
                    scoring_mode = 'gemini_decisions',
                    scoring_bridge_target = default_bridge_target,
                    scoring_decisions_model_id = ?1,
                    scoring_gemini_model_id = gemini_model_id,
                    scoring_thinking_level = gemini_thinking_level,
                    scoring_temperature = gemini_temperature,
                    scoring_temperature_enabled = gemini_temperature_enabled,
                    scoring_max_output_tokens = gemini_max_output_tokens,
                    scoring_max_tokens_enabled = gemini_max_tokens_enabled
                 WHERE id = 1",
                params![DEFAULT_GEMINI_DECISION_MODEL_ID],
            )?;
        }
    }
    tx.pragma_update(None, "user_version", 33_i64)?;
    tx.commit()?;
    Ok(())
}

/// Additive transactional migration `v20 -> v21` (`#87`):
/// - Adds `active_projects_is_manual`, `total_bids_count`, `waiting_bids_count`, and
///   `max_bids_limit` to `proposal_sync_state`.
/// - Adds `outcome_is_manual` to `proposals` (marking pre-existing non-NULL outcomes as manual).
/// - Backfills `language`, `skills_json`, `category`, and unambiguous `outcome` on existing
///   synced proposals without overwriting manually set outcomes.
pub(crate) fn migrate_v20_to_v21(conn: &mut Connection) -> Result<(), StorageError> {
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version >= 21 {
        return Ok(());
    }
    let tx = conn.transaction()?;

    if table_exists(&tx, "proposal_sync_state")? {
        ensure_column(
            &tx,
            "proposal_sync_state",
            "active_projects_is_manual",
            "ALTER TABLE proposal_sync_state ADD COLUMN active_projects_is_manual INTEGER NOT NULL DEFAULT 0",
        )?;
        ensure_column(
            &tx,
            "proposal_sync_state",
            "total_bids_count",
            "ALTER TABLE proposal_sync_state ADD COLUMN total_bids_count INTEGER",
        )?;
        ensure_column(
            &tx,
            "proposal_sync_state",
            "waiting_bids_count",
            "ALTER TABLE proposal_sync_state ADD COLUMN waiting_bids_count INTEGER",
        )?;
        ensure_column(
            &tx,
            "proposal_sync_state",
            "max_bids_limit",
            "ALTER TABLE proposal_sync_state ADD COLUMN max_bids_limit INTEGER",
        )?;
    }

    if table_exists(&tx, "proposals")? {
        let has_outcome_is_manual: bool = {
            let mut stmt = tx.prepare("PRAGMA table_info(proposals)")?;
            let cols: Vec<String> = stmt
                .query_map([], |r| r.get::<_, String>(1))?
                .collect::<Result<Vec<_>, _>>()?;
            cols.iter().any(|c| c == "outcome_is_manual")
        };
        if !has_outcome_is_manual {
            tx.execute(
                "ALTER TABLE proposals ADD COLUMN outcome_is_manual INTEGER NOT NULL DEFAULT 0",
                [],
            )?;
            // Any pre-v21 non-NULL outcome was set manually or imported from legacy past_proposals.
            tx.execute(
                "UPDATE proposals SET outcome_is_manual = 1 WHERE outcome IS NOT NULL",
                [],
            )?;
        }

        // Backfill linked synced proposals (`source IN ('extension', 'both')`).
        struct LinkedBackfillRow {
            id: i64,
            status_raw: String,
            language: Option<String>,
            skills_json: String,
            category: Option<String>,
            outcome: Option<String>,
            outcome_is_manual: bool,
            job_title: String,
            job_desc: String,
            job_skills: String,
            job_cat: Option<String>,
        }
        let linked_rows: Vec<LinkedBackfillRow> = {
            let mut stmt = tx.prepare(
                "SELECT p.id, p.status, p.language, p.skills_json, p.category,
                        p.outcome, p.outcome_is_manual != 0,
                        j.title, j.description, j.skills_json, j.category
                 FROM proposals p
                 INNER JOIN jobs j ON j.id = p.job_id
                 WHERE p.source IN ('extension', 'both')",
            )?;
            stmt.query_map([], |r| {
                Ok(LinkedBackfillRow {
                    id: r.get(0)?,
                    status_raw: r.get(1)?,
                    language: r.get(2)?,
                    skills_json: r.get(3)?,
                    category: r.get(4)?,
                    outcome: r.get(5)?,
                    outcome_is_manual: r.get(6)?,
                    job_title: r.get(7)?,
                    job_desc: r.get(8)?,
                    job_skills: r.get(9)?,
                    job_cat: r.get(10)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?
        };

        let mut update_linked = tx.prepare(
            "UPDATE proposals
             SET language = ?1, skills_json = ?2, category = ?3, outcome = ?4
             WHERE id = ?5",
        )?;
        for row in linked_rows {
            let status =
                ProposalStatus::from_str(&row.status_raw).unwrap_or(ProposalStatus::Unknown);
            let next_lang = row.language.clone().or_else(|| {
                Some(
                    detect_job_language_fields(&row.job_title, &row.job_desc)
                        .as_str()
                        .to_string(),
                )
            });
            let next_skills = if row.skills_json.trim().is_empty() || row.skills_json.trim() == "[]"
            {
                row.job_skills
            } else {
                row.skills_json.clone()
            };
            let next_cat = row.category.clone().or(row.job_cat);
            let next_outcome = if row.outcome_is_manual {
                row.outcome.clone()
            } else {
                row.outcome
                    .clone()
                    .or_else(|| derive_outcome_from_status(status).map(|o| o.as_str().to_string()))
            };
            if next_lang != row.language
                || next_skills != row.skills_json
                || next_cat != row.category
                || next_outcome != row.outcome
            {
                update_linked.execute(params![
                    next_lang,
                    next_skills,
                    next_cat,
                    next_outcome,
                    row.id
                ])?;
            }
        }
        drop(update_linked);

        // Backfill unlinked synced proposals (`language` from body and unambiguous `outcome`).
        struct UnlinkedBackfillRow {
            id: i64,
            status_raw: String,
            body: Option<String>,
            language: Option<String>,
            outcome: Option<String>,
            outcome_is_manual: bool,
        }
        let unlinked_rows: Vec<UnlinkedBackfillRow> = {
            let mut stmt = tx.prepare(
                "SELECT id, status, body, language, outcome, outcome_is_manual != 0
                 FROM proposals
                 WHERE job_id IS NULL AND source IN ('extension', 'both')",
            )?;
            stmt.query_map([], |r| {
                Ok(UnlinkedBackfillRow {
                    id: r.get(0)?,
                    status_raw: r.get(1)?,
                    body: r.get(2)?,
                    language: r.get(3)?,
                    outcome: r.get(4)?,
                    outcome_is_manual: r.get(5)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?
        };
        let mut update_unlinked =
            tx.prepare("UPDATE proposals SET language = ?1, outcome = ?2 WHERE id = ?3")?;
        for row in unlinked_rows {
            let status =
                ProposalStatus::from_str(&row.status_raw).unwrap_or(ProposalStatus::Unknown);
            let next_lang = row.language.clone().or_else(|| {
                row.body
                    .as_deref()
                    .map(str::trim)
                    .filter(|b| !b.is_empty())
                    .map(|b| detect_text_language(b).as_str().to_string())
            });
            let next_outcome = if row.outcome_is_manual {
                row.outcome.clone()
            } else {
                row.outcome
                    .clone()
                    .or_else(|| derive_outcome_from_status(status).map(|o| o.as_str().to_string()))
            };
            if next_lang != row.language || next_outcome != row.outcome {
                update_unlinked.execute(params![next_lang, next_outcome, row.id])?;
            }
        }
        drop(update_unlinked);
    }

    tx.pragma_update(None, "user_version", 21_i64)?;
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
/// row is inserted into `jobs` (server sync or local fallback). Merges any non-empty
/// `proposals.notes` into `jobs.notes`, clears `proposals.notes = NULL`, and backfills
/// `language`, `skills_json`, `category`, and unambiguous `outcome` (unless manually set).
/// Returns `(is_applied, merged_job_notes)`.
pub(crate) fn auto_link_proposals_for_new_job(
    tx: &Connection,
    job_id: i64,
    platform: Platform,
    external_id: &str,
) -> Result<(bool, Option<String>), StorageError> {
    let ext_id = external_id.trim();
    if ext_id.is_empty() {
        return Ok((false, None));
    }
    struct AutoLinkProposalRow {
        id: i64,
        notes: Option<String>,
        status_raw: String,
        outcome: Option<String>,
        outcome_is_manual: bool,
    }
    let matches: Vec<AutoLinkProposalRow> = {
        let mut stmt = match tx.prepare_cached(
            "SELECT id, notes, status, outcome, outcome_is_manual != 0 FROM proposals
             WHERE platform = ?1 AND external_job_id = ?2 AND job_id IS NULL
             ORDER BY id ASC",
        ) {
            Ok(stmt) => stmt,
            Err(rusqlite::Error::SqliteFailure(_, Some(ref msg)))
                if msg.contains("no such table") =>
            {
                return Ok((false, None));
            }
            Err(err) => return Err(err.into()),
        };
        stmt.query_map(params![platform.as_str(), ext_id], |r| {
            Ok(AutoLinkProposalRow {
                id: r.get(0)?,
                notes: r.get(1)?,
                status_raw: r.get(2)?,
                outcome: r.get(3)?,
                outcome_is_manual: r.get(4)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?
    };

    if matches.is_empty() {
        return Ok((false, None));
    }

    let (job_title, job_desc, job_skills_json, job_category): (
        String,
        String,
        String,
        Option<String>,
    ) = tx
        .prepare_cached("SELECT title, description, skills_json, category FROM jobs WHERE id = ?1")?
        .query_row(params![job_id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?;
    let job_lang = detect_job_language_fields(&job_title, &job_desc).as_str();

    let mut job_notes: Option<String> = None;
    let now = now_utc_str();
    let mut link_stmt = tx.prepare_cached(
        "UPDATE proposals
         SET job_id = ?1,
             notes = NULL,
             language = ?2,
             skills_json = ?3,
             category = ?4,
             outcome = ?5,
             updated_at = ?6
         WHERE id = ?7",
    )?;
    for row in matches {
        job_notes = merge_linked_note(job_notes.as_deref(), row.notes.as_deref());
        let status = ProposalStatus::from_str(&row.status_raw).unwrap_or(ProposalStatus::Unknown);
        let next_outcome = if row.outcome_is_manual {
            row.outcome
        } else {
            derive_outcome_from_status(status).map(|o| o.as_str().to_string())
        };
        link_stmt.execute(params![
            job_id,
            job_lang,
            &job_skills_json,
            &job_category,
            next_outcome,
            &now,
            row.id
        ])?;
    }
    if job_notes.is_some() {
        tx.prepare_cached("UPDATE jobs SET notes = ?1 WHERE id = ?2")?
            .execute(params![&job_notes, job_id])?;
    }
    tx.prepare_cached("UPDATE jobs SET is_applied = 1 WHERE id = ?1")?
        .execute(params![job_id])?;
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
             SET available_bids = COALESCE(?1, available_bids),
                 quota_fetched_at = ?2,
                 active_projects_count = CASE
                     WHEN active_projects_is_manual != 0 THEN active_projects_count
                     ELSE COALESCE(?3, active_projects_count)
                 END,
                 total_bids_count = COALESCE(?4, total_bids_count),
                 waiting_bids_count = COALESCE(?5, waiting_bids_count),
                 max_bids_limit = COALESCE(?6, max_bids_limit),
                 quota_warning = ?7
             WHERE platform = ?8",
            params![
                q.available_bids.map(i64::from),
                fetched,
                q.active_projects_count.map(i64::from),
                q.total_bids_count.map(i64::from),
                q.waiting_bids_count.map(i64::from),
                q.max_bids_limit.map(i64::from),
                trim_non_empty(quota_warning),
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
    let total_bids: Option<i64> = r.get(9)?;
    let waiting_bids: Option<i64> = r.get(10)?;
    let max_bids: Option<i64> = r.get(11)?;
    let active_is_manual: i64 = r.get(12)?;
    Ok(ProposalSyncState {
        platform: Platform::from_str(&platform_raw).unwrap_or(Platform::Mostaql),
        auth_status: ProposalSyncAuthStatus::from_str(&auth_raw)
            .unwrap_or(ProposalSyncAuthStatus::NotConnected),
        last_attempted_at: parse_dt(r.get(2)?),
        last_synced_at: parse_dt(r.get(3)?),
        last_error: r.get(4)?,
        available_bids: avail.and_then(|v| u32::try_from(v).ok()),
        active_projects_count: active.and_then(|v| u32::try_from(v).ok()),
        total_bids_count: total_bids.and_then(|v| u32::try_from(v).ok()),
        waiting_bids_count: waiting_bids.and_then(|v| u32::try_from(v).ok()),
        max_bids_limit: max_bids.and_then(|v| u32::try_from(v).ok()),
        active_projects_is_manual: active_is_manual != 0,
        quota_fetched_at: parse_dt(r.get(7)?),
        quota_warning: r.get(8)?,
    })
}

pub(crate) fn encode_opt_temp(temp: Option<f64>) -> (i64, f64) {
    match clamp_optional_gemini_temperature(temp) {
        Some(t) => (1_i64, t),
        None => (0_i64, 0.4),
    }
}

pub(crate) fn encode_opt_max_tokens(tokens: Option<u32>) -> (i64, i64) {
    match clamp_optional_gemini_max_output_tokens(tokens) {
        Some(m) => (1_i64, i64::from(m)),
        None => (0_i64, i64::from(GEMINI_DEFAULT_MAX_OUTPUT_TOKENS)),
    }
}

fn non_empty_or(raw: &str, default_val: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        default_val.to_string()
    } else {
        trimmed.to_string()
    }
}

pub(crate) fn get_ai_settings_conn(conn: &Connection) -> Result<AiSettings, StorageError> {
    conn.query_row(
        "SELECT auto_click_generate, gemini_base_url, gemini_privacy_confirmed, bridge_enabled,
                bridge_port, bridge_pinned_origin, proposal_auto_sync_enabled,
                proposal_auto_sync_interval_mins, proposal_post_prefill_delay_secs,
                default_include_style_examples, close_cold_launched_tab,
                drafting_mode, drafting_bridge_target, drafting_gemini_model_id,
                drafting_thinking_level, drafting_temperature, drafting_temperature_enabled,
                drafting_max_output_tokens, drafting_max_tokens_enabled,
                estimate_mode, estimate_bridge_target, estimate_decisions_model_id,
                estimate_gemini_model_id, estimate_thinking_level, estimate_temperature,
                estimate_temperature_enabled, estimate_max_output_tokens, estimate_max_tokens_enabled,
                scoring_model_enabled, scoring_mode, scoring_bridge_target,
                scoring_decisions_model_id, scoring_gemini_model_id, scoring_thinking_level,
                scoring_temperature, scoring_temperature_enabled, scoring_max_output_tokens,
                scoring_max_tokens_enabled
         FROM ai_settings WHERE id = 1",
        [],
        |r| {
            let base_raw: Option<String> = r.get(1)?;
            let port: i64 = r.get(4)?;
            let sync_interval_raw: i64 = r.get(7)?;
            let prefill_delay_raw: i64 = r.get(8)?;

            let d_mode_raw: String = r.get(11)?;
            let d_target_raw: String = r.get(12)?;
            let d_model_raw: String = r.get(13)?;
            let d_thinking_raw: String = r.get(14)?;
            let d_temp_val: f64 = r.get(15)?;
            let d_temp_enabled: bool = r.get::<_, i64>(16)? != 0;
            let d_max_tok: i64 = r.get(17)?;
            let d_max_tok_enabled: bool = r.get::<_, i64>(18)? != 0;

            let e_mode_raw: String = r.get(19)?;
            let e_target_raw: String = r.get(20)?;
            let e_decisions_model_raw: String = r.get(21)?;
            let e_model_raw: String = r.get(22)?;
            let e_thinking_raw: String = r.get(23)?;
            let e_temp_val: f64 = r.get(24)?;
            let e_temp_enabled: bool = r.get::<_, i64>(25)? != 0;
            let e_max_tok: i64 = r.get(26)?;
            let e_max_tok_enabled: bool = r.get::<_, i64>(27)? != 0;

            let s_enabled: bool = r.get::<_, i64>(28)? != 0;
            let s_mode_raw: String = r.get(29)?;
            let s_target_raw: String = r.get(30)?;
            let s_decisions_model_raw: String = r.get(31)?;
            let s_model_raw: String = r.get(32)?;
            let s_thinking_raw: String = r.get(33)?;
            let s_temp_val: f64 = r.get(34)?;
            let s_temp_enabled: bool = r.get::<_, i64>(35)? != 0;
            let s_max_tok: i64 = r.get(36)?;
            let s_max_tok_enabled: bool = r.get::<_, i64>(37)? != 0;

            let decode_temp = |enabled: bool, v: f64| {
                enabled
                    .then_some(v)
                    .and_then(|t| clamp_optional_gemini_temperature(Some(t)))
            };
            let decode_max_tok = |enabled: bool, v: i64| {
                enabled.then(|| {
                    u32::try_from(v.clamp(16, 65_536))
                        .unwrap_or(GEMINI_DEFAULT_MAX_OUTPUT_TOKENS)
                })
            };

            let drafting_mode = match ExecutionMode::from_str(&d_mode_raw)
                .unwrap_or(ExecutionMode::WebBridge)
            {
                ExecutionMode::DirectApi => ExecutionMode::DirectApi,
                ExecutionMode::WebBridge | ExecutionMode::Prefill => ExecutionMode::WebBridge,
            };

            Ok(AiSettings {
                auto_click_generate: r.get::<_, i64>(0)? != 0,
                gemini_base_url: radar_core::normalize_custom_base_url(base_raw.as_deref()),
                gemini_privacy_confirmed: r.get::<_, i64>(2)? != 0,
                bridge_enabled: r.get::<_, i64>(3)? != 0,
                bridge_port: u16::try_from(port)
                    .ok()
                    .and_then(|p| validate_bridge_port(p).ok())
                    .unwrap_or(BRIDGE_DEFAULT_PORT),
                bridge_pinned_origin: r.get(5)?,
                proposal_auto_sync_enabled: r.get::<_, i64>(6)? != 0,
                proposal_auto_sync_interval_mins: clamp_proposal_auto_sync_interval_mins(
                    u32::try_from(sync_interval_raw)
                        .unwrap_or(DEFAULT_PROPOSAL_AUTO_SYNC_INTERVAL_MINS),
                ),
                proposal_post_prefill_delay_secs: clamp_proposal_post_prefill_delay_secs(
                    u32::try_from(prefill_delay_raw)
                        .unwrap_or(DEFAULT_PROPOSAL_POST_PREFILL_DELAY_SECS),
                ),
                default_include_style_examples: r.get::<_, i64>(9)? != 0,
                close_cold_launched_tab: r.get::<_, i64>(10)? != 0,
                drafting: DraftingModelConfig {
                    mode: drafting_mode,
                    bridge_target: BridgeTarget::from_str(&d_target_raw)
                        .unwrap_or(BridgeTarget::Claude),
                    gemini_model_id: non_empty_or(&d_model_raw, DEFAULT_GEMINI_MODEL_ID),
                    thinking_level: ThinkingLevel::from_str(&d_thinking_raw)
                        .unwrap_or(ThinkingLevel::Low),
                    temperature: decode_temp(d_temp_enabled, d_temp_val),
                    max_output_tokens: decode_max_tok(d_max_tok_enabled, d_max_tok),
                },
                estimates: EstimateModelConfig {
                    mode: EstimateExecutionMode::from_str(&e_mode_raw)
                        .unwrap_or(EstimateExecutionMode::GeminiDecisions),
                    bridge_target: BridgeTarget::from_str(&e_target_raw)
                        .unwrap_or(BridgeTarget::Claude),
                    decisions_model_id: non_empty_or(
                        &e_decisions_model_raw,
                        DEFAULT_GEMINI_DECISION_MODEL_ID,
                    ),
                    gemini_model_id: non_empty_or(&e_model_raw, DEFAULT_GEMINI_MODEL_ID),
                    thinking_level: ThinkingLevel::from_str(&e_thinking_raw)
                        .unwrap_or(ThinkingLevel::Low),
                    temperature: decode_temp(e_temp_enabled, e_temp_val),
                    max_output_tokens: decode_max_tok(e_max_tok_enabled, e_max_tok),
                },
                scoring: ScoringModelConfig {
                    enabled: s_enabled,
                    mode: EstimateExecutionMode::from_str(&s_mode_raw)
                        .unwrap_or(EstimateExecutionMode::GeminiDecisions),
                    bridge_target: BridgeTarget::from_str(&s_target_raw)
                        .unwrap_or(BridgeTarget::Claude),
                    decisions_model_id: non_empty_or(
                        &s_decisions_model_raw,
                        DEFAULT_GEMINI_DECISION_MODEL_ID,
                    ),
                    gemini_model_id: non_empty_or(&s_model_raw, DEFAULT_GEMINI_MODEL_ID),
                    thinking_level: ThinkingLevel::from_str(&s_thinking_raw)
                        .unwrap_or(ThinkingLevel::Low),
                    temperature: decode_temp(s_temp_enabled, s_temp_val),
                    max_output_tokens: decode_max_tok(s_max_tok_enabled, s_max_tok),
                },
            })
        },
    )
    .map_err(StorageError::from)
}

pub(crate) fn update_ai_settings_conn(
    conn: &Connection,
    s: &AiSettings,
) -> Result<(), StorageError> {
    let base_url = radar_core::normalize_custom_base_url(s.gemini_base_url.as_deref());
    let bridge_port = validate_bridge_port(s.bridge_port).map_err(StorageError::Validation)?;
    let interval_mins = clamp_proposal_auto_sync_interval_mins(s.proposal_auto_sync_interval_mins);
    let prefill_delay_secs =
        clamp_proposal_post_prefill_delay_secs(s.proposal_post_prefill_delay_secs);

    let d = s.drafting.normalized();
    let (d_temp_enabled, d_temp_val) = encode_opt_temp(d.temperature);
    let (d_max_tok_enabled, d_max_tok_val) = encode_opt_max_tokens(d.max_output_tokens);

    let e = s.estimates.normalized();
    let (e_temp_enabled, e_temp_val) = encode_opt_temp(e.temperature);
    let (e_max_tok_enabled, e_max_tok_val) = encode_opt_max_tokens(e.max_output_tokens);

    let sc = s.scoring.normalized();
    let (sc_temp_enabled, sc_temp_val) = encode_opt_temp(sc.temperature);
    let (sc_max_tok_enabled, sc_max_tok_val) = encode_opt_max_tokens(sc.max_output_tokens);

    conn.execute(
        "UPDATE ai_settings SET
            auto_click_generate = ?1,
            gemini_base_url = ?2,
            gemini_privacy_confirmed = ?3,
            bridge_enabled = ?4,
            bridge_port = ?5,
            bridge_pinned_origin = ?6,
            proposal_auto_sync_enabled = ?7,
            proposal_auto_sync_interval_mins = ?8,
            proposal_post_prefill_delay_secs = ?9,
            default_include_style_examples = ?10,
            close_cold_launched_tab = ?11,
            drafting_mode = ?12,
            drafting_bridge_target = ?13,
            drafting_gemini_model_id = ?14,
            drafting_thinking_level = ?15,
            drafting_temperature = ?16,
            drafting_temperature_enabled = ?17,
            drafting_max_output_tokens = ?18,
            drafting_max_tokens_enabled = ?19,
            estimate_mode = ?20,
            estimate_bridge_target = ?21,
            estimate_decisions_model_id = ?22,
            estimate_gemini_model_id = ?23,
            estimate_thinking_level = ?24,
            estimate_temperature = ?25,
            estimate_temperature_enabled = ?26,
            estimate_max_output_tokens = ?27,
            estimate_max_tokens_enabled = ?28,
            scoring_model_enabled = ?29,
            scoring_mode = ?30,
            scoring_bridge_target = ?31,
            scoring_decisions_model_id = ?32,
            scoring_gemini_model_id = ?33,
            scoring_thinking_level = ?34,
            scoring_temperature = ?35,
            scoring_temperature_enabled = ?36,
            scoring_max_output_tokens = ?37,
            scoring_max_tokens_enabled = ?38
         WHERE id = 1",
        params![
            s.auto_click_generate as i64,
            base_url,
            s.gemini_privacy_confirmed as i64,
            s.bridge_enabled as i64,
            i64::from(bridge_port),
            s.bridge_pinned_origin,
            s.proposal_auto_sync_enabled as i64,
            i64::from(interval_mins),
            i64::from(prefill_delay_secs),
            s.default_include_style_examples as i64,
            s.close_cold_launched_tab as i64,
            d.mode.as_str(),
            d.bridge_target.as_str(),
            d.gemini_model_id,
            d.thinking_level.as_str(),
            d_temp_val,
            d_temp_enabled,
            d_max_tok_val,
            d_max_tok_enabled,
            e.mode.as_str(),
            e.bridge_target.as_str(),
            e.decisions_model_id,
            e.gemini_model_id,
            e.thinking_level.as_str(),
            e_temp_val,
            e_temp_enabled,
            e_max_tok_val,
            e_max_tok_enabled,
            sc.enabled as i64,
            sc.mode.as_str(),
            sc.bridge_target.as_str(),
            sc.decisions_model_id,
            sc.gemini_model_id,
            sc.thinking_level.as_str(),
            sc_temp_val,
            sc_temp_enabled,
            sc_max_tok_val,
            sc_max_tok_enabled,
        ],
    )?;
    Ok(())
}

pub(crate) fn get_last_used_template_id_conn(
    conn: &Connection,
) -> Result<Option<i64>, StorageError> {
    conn.query_row(
        "SELECT last_used_template_id FROM sync_state WHERE id = 1",
        [],
        |r| r.get(0),
    )
    .map_err(StorageError::from)
}

pub(crate) fn list_system_prompts_conn(
    conn: &Connection,
) -> Result<Vec<SystemPrompt>, StorageError> {
    let mut stmt = conn.prepare_cached(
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

pub(crate) fn list_prompt_templates_conn(
    conn: &Connection,
) -> Result<Vec<PromptTemplate>, StorageError> {
    let mut stmt = conn.prepare_cached(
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
        get_last_used_template_id_conn(&conn)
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
        list_system_prompts_conn(&conn)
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
        list_prompt_templates_conn(&conn)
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
        let where_clause = if include_hidden {
            ""
        } else {
            "WHERE p.is_hidden = 0"
        };
        let sql = format!(
            "SELECT {PROPOSAL_SELECT_COLS}
             FROM proposals p
             LEFT JOIN jobs j ON j.id = p.job_id
             {where_clause}
             ORDER BY COALESCE(p.submitted_at, p.created_at) DESC, p.id DESC"
        );
        let mut stmt = conn.prepare_cached(&sql)?;
        let rows = stmt.query_map([], row_to_proposal)?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(StorageError::from)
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

    pub fn set_proposal_hidden(&self, id: i64, hidden: bool) -> Result<bool, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        // `jobs.is_applied` stays true even when a linked proposal is soft-hidden.
        let changed = conn
            .prepare_cached("UPDATE proposals SET is_hidden = ?1, updated_at = ?2 WHERE id = ?3")?
            .execute(params![i64::from(hidden), now_utc_str(), id])?;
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
            "UPDATE proposals SET outcome = ?1, outcome_is_manual = 1, updated_at = ?2 WHERE id = ?3",
            params![outcome.map(|o| o.as_str()), now_utc_str(), id],
        )?;
        Ok(changed > 0)
    }

    pub fn list_proposal_sync_states(&self) -> Result<Vec<ProposalSyncState>, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT platform, auth_status, last_attempted_at, last_synced_at, last_error,
                    available_bids, active_projects_count, quota_fetched_at, quota_warning,
                    total_bids_count, waiting_bids_count, max_bids_limit, active_projects_is_manual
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
        get_proposal_sync_state_conn(&conn, platform)
    }

    /// Transport-agnostic transactional ingestion for auto-detected submitted proposals (`#13`).
    /// Commits all proposal updates and `proposal_sync_state` changes atomically.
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
                    language: Option<String>,
                    skills_json: String,
                    category: Option<String>,
                    outcome: Option<String>,
                    outcome_is_manual: bool,
                }
                let existing: ExistingRow = tx.query_row(
                    "SELECT job_id, external_job_id, external_bid_id, source,
                            project_title, project_url, status, raw_status,
                            bid_amount, currency, duration_days, body, notes, submitted_at,
                            language, skills_json, category, outcome, outcome_is_manual != 0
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
                            language: r.get(14)?,
                            skills_json: r.get(15)?,
                            category: r.get(16)?,
                            outcome: r.get(17)?,
                            outcome_is_manual: r.get(18)?,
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

                // Auto-link when previously unlinked and matching job exists.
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

                let linked_job_meta: Option<(String, String, String, Option<String>)> =
                    if let Some(jid) = linked_job_id {
                        tx.query_row(
                            "SELECT title, description, skills_json, category FROM jobs WHERE id = ?1",
                            params![jid],
                            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                        )
                        .optional()?
                    } else {
                        None
                    };

                let (new_language, new_skills_json, new_category) =
                    if let Some((j_title, j_desc, j_skills, j_cat)) = linked_job_meta {
                        let lang = Some(
                            detect_job_language_fields(&j_title, &j_desc)
                                .as_str()
                                .to_string(),
                        );
                        let skills = if j_skills.trim().is_empty() || j_skills.trim() == "[]" {
                            existing.skills_json.clone()
                        } else {
                            j_skills
                        };
                        let cat = j_cat.or_else(|| existing.category.clone());
                        (lang, skills, cat)
                    } else {
                        let lang = new_body
                            .as_deref()
                            .map(str::trim)
                            .filter(|b| !b.is_empty())
                            .map(|b| detect_text_language(b).as_str().to_string())
                            .or_else(|| existing.language.clone());
                        (
                            lang,
                            existing.skills_json.clone(),
                            existing.category.clone(),
                        )
                    };
                let new_outcome = if existing.outcome_is_manual {
                    existing.outcome.clone()
                } else {
                    derive_outcome_from_status(new_status).map(|o| o.as_str().to_string())
                };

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
                    || new_submitted_at != existing.submitted_at
                    || new_language != existing.language
                    || new_skills_json != existing.skills_json
                    || new_category != existing.category
                    || new_outcome != existing.outcome;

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
                            language = ?15,
                            skills_json = ?16,
                            category = ?17,
                            outcome = ?18,
                            last_seen_at = ?19,
                            updated_at = ?19
                         WHERE id = ?20",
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
                            new_language,
                            new_skills_json,
                            new_category,
                            new_outcome,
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
                let linked_job: Option<(i64, String, String, String, Option<String>)> =
                    if let Some(ref ejid) = ext_job_id {
                        tx.query_row(
                            "SELECT id, title, description, skills_json, category
                             FROM jobs WHERE platform = ?1 AND external_id = ?2 LIMIT 1",
                            params![platform_str, ejid],
                            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                        )
                        .optional()?
                    } else {
                        None
                    };
                let (linked_job_id, language, skills_json, category) =
                    if let Some((jid, j_title, j_desc, j_skills, j_cat)) = linked_job {
                        let lang = Some(
                            detect_job_language_fields(&j_title, &j_desc)
                                .as_str()
                                .to_string(),
                        );
                        (Some(jid), lang, j_skills, j_cat)
                    } else {
                        let lang = body
                            .as_deref()
                            .map(str::trim)
                            .filter(|b| !b.is_empty())
                            .map(|b| detect_text_language(b).as_str().to_string());
                        (None, lang, "[]".to_string(), None)
                    };
                let derived_outcome =
                    derive_outcome_from_status(incoming.status).map(|o| o.as_str());

                tx.execute(
                    "INSERT INTO proposals (
                        job_id, platform, external_job_id, external_bid_id, source,
                        project_title, project_url, status, raw_status, bid_amount, currency,
                        duration_days, body, notes, submitted_at, last_seen_at, is_hidden,
                        is_pinned, language, skills_json, category, outcome, outcome_is_manual,
                        created_at, updated_at
                     ) VALUES (
                        ?1, ?2, ?3, ?4, 'extension',
                        ?5, ?6, ?7, ?8, ?9, ?10,
                        ?11, ?12, NULL, ?13, ?14, 0,
                        0, ?15, ?16, ?17, ?18, 0,
                        ?14, ?14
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
                        language,
                        skills_json,
                        category,
                        derived_outcome,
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

        // When Mostaql homepage HTML omits `active_projects_count` and the user has not
        // manually overridden it, derive it from synced Mostaql `InProgress` proposals.
        if payload.platform == Platform::Mostaql
            && matches!(
                payload.outcome,
                ProposalSyncOutcome::Full | ProposalSyncOutcome::Partial { .. }
            )
            && payload
                .quota
                .as_ref()
                .and_then(|q| q.active_projects_count)
                .is_none()
        {
            let derived_active: i64 = tx.query_row(
                "SELECT COUNT(*) FROM proposals
                 WHERE platform = 'mostaql'
                   AND status = 'in_progress'
                   AND source IN ('extension', 'both')",
                [],
                |r| r.get(0),
            )?;
            tx.execute(
                "UPDATE proposal_sync_state
                 SET active_projects_count = ?1
                 WHERE platform = 'mostaql' AND active_projects_is_manual = 0",
                params![derived_active],
            )?;
        }

        tx.commit()?;
        Ok(result)
    }

    // --- Unified `drafts` CRUD ---

    pub fn list_drafts(&self) -> Result<Vec<ProposalDraft>, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let sql =
            format!("SELECT {DRAFT_SELECT_COLS} FROM drafts ORDER BY updated_at DESC, id DESC");
        let mut stmt = conn.prepare_cached(&sql)?;
        let rows = stmt.query_map([], row_to_draft)?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(StorageError::from)
    }

    pub fn list_drafts_for_job(&self, job_id: i64) -> Result<Vec<ProposalDraft>, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let sql = format!(
            "SELECT {DRAFT_SELECT_COLS} FROM drafts WHERE job_id = ?1 ORDER BY updated_at DESC, id DESC"
        );
        let mut stmt = conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(params![job_id], row_to_draft)?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(StorageError::from)
    }

    /// Inserts a draft while atomically clearing any optional foreign-key IDs whose referenced
    /// rows were deleted while an async AI generation was in flight (preserving `persona_name`).
    pub fn create_draft_fk_safe(&self, d: &ProposalDraft) -> Result<ProposalDraft, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let row_exists_i64 = |table: &str, id: i64| -> Result<bool, StorageError> {
            let sql = format!("SELECT 1 FROM {table} WHERE id = ?1 LIMIT 1");
            Ok(conn
                .query_row(&sql, params![id], |r| r.get::<_, i64>(0))
                .optional()?
                .is_some())
        };
        let row_exists_str = |table: &str, id: &str| -> Result<bool, StorageError> {
            let sql = format!("SELECT 1 FROM {table} WHERE id = ?1 LIMIT 1");
            Ok(conn
                .query_row(&sql, params![id], |r| r.get::<_, i64>(0))
                .optional()?
                .is_some())
        };

        let mut sanitized = d.clone();
        if let Some(id) = sanitized.job_id
            && !row_exists_i64("jobs", id)?
        {
            sanitized.job_id = None;
        }
        if let Some(id) = sanitized.system_prompt_id
            && !row_exists_i64("system_prompts", id)?
        {
            sanitized.system_prompt_id = None;
        }
        if let Some(id) = sanitized.template_id
            && !row_exists_i64("default_templates", id)?
        {
            sanitized.template_id = None;
        }
        if let Some(id) = sanitized.prompt_template_id
            && !row_exists_i64("prompt_templates", id)?
        {
            sanitized.prompt_template_id = None;
        }
        if let Some(ref pid) = sanitized.persona_id
            && !row_exists_str("freelancer_personas", pid)?
        {
            sanitized.persona_id = None;
        }

        Self::insert_draft_locked(&conn, &sanitized)
    }

    pub fn create_draft(&self, d: &ProposalDraft) -> Result<ProposalDraft, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        Self::insert_draft_locked(&conn, d)
    }

    fn insert_draft_locked(
        conn: &Connection,
        d: &ProposalDraft,
    ) -> Result<ProposalDraft, StorageError> {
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
                fmt_dt(d.expires_at),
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
                persona_id = ?10, persona_name = ?11, request_id = ?12, updated_at = ?13
             WHERE id = ?14",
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
                d.request_id,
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
    let platform_raw = crate::col_str(r, 2)?;
    let source_raw = crate::col_str(r, 5)?;
    let status_raw = crate::col_str(r, 8)?;
    let duration: Option<i64> = r.get(12)?;
    let skills_json = crate::col_str(r, 20)?;
    let outcome_raw = crate::col_opt_str(r, 22)?;

    Ok(ProposalRecord {
        id: r.get(0)?,
        job_id: r.get(1)?,
        platform: Platform::from_str(platform_raw).unwrap_or(Platform::Mostaql),
        external_job_id: r.get(3)?,
        external_bid_id: r.get(4)?,
        source: ProposalOrigin::from_str(source_raw).unwrap_or(ProposalOrigin::Manual),
        project_title: r.get(6)?,
        project_url: r.get(7)?,
        status: ProposalStatus::from_str(status_raw).unwrap_or(ProposalStatus::Unknown),
        raw_status: r.get(9)?,
        bid_amount: r.get(10)?,
        currency: r.get(11)?,
        duration_days: duration.and_then(|d| u32::try_from(d).ok()),
        body: r.get(13)?,
        notes: r.get(14)?,
        submitted_at: crate::col_dt(r, 15)?,
        last_seen_at: crate::col_dt(r, 16)?,
        is_hidden: r.get::<_, i64>(17)? != 0,
        is_pinned: r.get::<_, i64>(18)? != 0,
        language: r.get(19)?,
        skills: serde_json::from_str(skills_json).unwrap_or_default(),
        category: r.get(21)?,
        outcome: outcome_raw.and_then(|o| ProposalOutcome::from_str(o).ok()),
        created_at: crate::col_dt(r, 23)?.unwrap_or_else(Utc::now),
        updated_at: crate::col_dt(r, 24)?.unwrap_or_else(Utc::now),
    })
}

pub(crate) fn row_to_draft(r: &rusqlite::Row<'_>) -> rusqlite::Result<ProposalDraft> {
    let platform_raw = crate::col_str(r, 2)?;
    let exec_raw = crate::col_opt_str(r, 9)?;
    let suggested_days: Option<i64> = r.get(13)?;
    let style_json = crate::col_str(r, 19)?;
    let flags_json = crate::col_str(r, 20)?;
    let status_raw = crate::col_str(r, 23)?;

    Ok(ProposalDraft {
        id: r.get(0)?,
        job_id: r.get(1)?,
        platform: Platform::from_str(platform_raw).unwrap_or(Platform::Mostaql),
        external_job_id: r.get(3)?,
        system_prompt_id: r.get(4)?,
        template_id: r.get(5)?,
        prompt_template_id: r.get(6)?,
        draft_text: r.get(7)?,
        model_name: r.get(8)?,
        execution_mode: exec_raw.and_then(|m| ExecutionMode::from_str(m).ok()),
        provider: r.get(10)?,
        prompt_snapshot: r.get(11)?,
        suggested_bid: r.get(12)?,
        suggested_days: suggested_days.and_then(|d| u32::try_from(d).ok()),
        currency: r.get(14)?,
        request_id: r.get(15)?,
        error_reason: r.get(16)?,
        expires_at: crate::col_dt(r, 17)?,
        user_edited: r.get::<_, i64>(18)? != 0,
        style_example_ids: serde_json::from_str(style_json).unwrap_or_default(),
        linter_flags: serde_json::from_str(flags_json).unwrap_or_default(),
        persona_id: r.get(21)?,
        persona_name: r.get(22)?,
        status: DraftStatus::from_str(status_raw).unwrap_or(DraftStatus::Draft),
        created_at: crate::col_dt(r, 24)?.unwrap_or_else(Utc::now),
        updated_at: crate::col_dt(r, 25)?.unwrap_or_else(Utc::now),
    })
}

pub(crate) fn get_proposal_sync_state_conn(
    conn: &Connection,
    platform: Platform,
) -> Result<ProposalSyncState, StorageError> {
    let state = conn
        .prepare_cached(
            "SELECT platform, auth_status, last_attempted_at, last_synced_at, last_error,
                    available_bids, active_projects_count, quota_fetched_at, quota_warning,
                    total_bids_count, waiting_bids_count, max_bids_limit, active_projects_is_manual
             FROM proposal_sync_state WHERE platform = ?1",
        )?
        .query_row(params![platform.as_str()], row_to_sync_state)
        .optional()?;
    Ok(state.unwrap_or_else(|| ProposalSyncState::not_connected(platform)))
}

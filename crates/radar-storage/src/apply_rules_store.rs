use crate::desktop_store::get_sync_state_conn;
use crate::persona_store::list_personas_conn;
use crate::prefill_store::{get_prefill_settings_conn, list_default_templates_conn};
use crate::proposal_store::{
    get_ai_settings_conn, get_last_used_template_id_conn, list_prompt_templates_conn,
    list_system_prompts_conn, table_exists,
};
use crate::{DesktopStore, StorageError, ensure_column};
use chrono::Utc;
use radar_core::{
    ApplyAction, ApplyResolutionDefaults, ApplyRule, ApplyRuleMatchContext, DesktopJob,
    JobCategory, KeywordMode, PersonaLanguage, Platform, ProjectType, ResolvedApplySettings,
    format_utc_secs, resolve_apply_settings, truncate_utc_secs, validate_apply_rule,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::str::FromStr;

fn now_utc_str() -> String {
    format_utc_secs(truncate_utc_secs(Utc::now()))
}

const APPLY_RULE_SELECT_COLS: &str =
    "id, name, enabled, sort_order, platforms_json, categories_json,
     project_type_filter, include_keywords_json, include_mode, exclude_keywords_json,
     language, min_budget, max_budget, max_offers, min_score, filter_profile_id,
     apply_action, default_template_id, persona_id, system_prompt_id, prompt_template_id,
     include_style_examples, price_position_pct, extra_days, auto_submit, auto_apply_on_arrival,
     app_apply_action, notification_apply_action, app_apply_auto_submit, notification_apply_auto_submit";

fn row_to_apply_rule(r: &rusqlite::Row<'_>) -> rusqlite::Result<ApplyRule> {
    let platforms_json: String = r.get(4)?;
    let categories_json: String = r.get(5)?;
    let pt_raw: Option<String> = r.get(6)?;
    let inc_json: String = r.get(7)?;
    let inc_mode_raw: String = r.get(8)?;
    let exc_json: String = r.get(9)?;
    let lang_raw: Option<String> = r.get(10)?;
    let max_offers_raw: Option<i64> = r.get(13)?;
    let min_score_raw: Option<i64> = r.get(14)?;
    let action_raw: Option<String> = r.get(16)?;
    let inc_style_raw: Option<i64> = r.get(21)?;
    let price_pct_raw: Option<i64> = r.get(22)?;
    let extra_days_raw: Option<i64> = r.get(23)?;
    let auto_submit_raw: Option<i64> = r.get(24)?;
    let auto_apply_raw: Option<i64> = r.get(25)?;
    let app_action_raw: Option<String> = r.get(26)?;
    let notif_action_raw: Option<String> = r.get(27)?;
    let app_auto_submit_raw: Option<i64> = r.get(28)?;
    let notif_auto_submit_raw: Option<i64> = r.get(29)?;

    Ok(ApplyRule {
        id: r.get(0)?,
        name: r.get(1)?,
        enabled: r.get::<_, i64>(2)? != 0,
        sort_order: r.get(3)?,
        platforms: serde_json::from_str::<Vec<Platform>>(&platforms_json).unwrap_or_default(),
        categories: serde_json::from_str::<Vec<JobCategory>>(&categories_json).unwrap_or_default(),
        project_type_filter: pt_raw.and_then(|s| ProjectType::from_str(&s).ok()),
        include_keywords: serde_json::from_str::<Vec<String>>(&inc_json).unwrap_or_default(),
        include_mode: KeywordMode::from_str(&inc_mode_raw).unwrap_or(KeywordMode::Any),
        exclude_keywords: serde_json::from_str::<Vec<String>>(&exc_json).unwrap_or_default(),
        language: lang_raw.and_then(|s| PersonaLanguage::from_str(&s).ok()),
        min_budget: r.get(11)?,
        max_budget: r.get(12)?,
        max_offers: max_offers_raw.and_then(|v| u32::try_from(v).ok()),
        min_score: min_score_raw.and_then(|v| u8::try_from(v.clamp(0, 100)).ok()),
        filter_profile_id: r.get(15)?,
        apply_action: action_raw.and_then(|s| ApplyAction::from_str(&s).ok()),
        app_apply_action: app_action_raw.and_then(|s| ApplyAction::from_str(&s).ok()),
        notification_apply_action: notif_action_raw.and_then(|s| ApplyAction::from_str(&s).ok()),
        default_template_id: r.get(17)?,
        persona_id: r.get(18)?,
        system_prompt_id: r.get(19)?,
        prompt_template_id: r.get(20)?,
        include_style_examples: inc_style_raw.map(|v| v != 0),
        price_position_pct: price_pct_raw.and_then(|v| {
            u8::try_from(v.clamp(0, i64::from(radar_core::PRICE_POSITION_PCT_MAX))).ok()
        }),
        extra_days: extra_days_raw
            .and_then(|v| u16::try_from(v.clamp(0, i64::from(radar_core::EXTRA_DAYS_MAX))).ok()),
        auto_submit: auto_submit_raw.map(|v| v != 0),
        app_apply_auto_submit: app_auto_submit_raw.map(|v| v != 0),
        notification_apply_auto_submit: notif_auto_submit_raw.map(|v| v != 0),
        auto_apply_on_arrival: auto_apply_raw.map(|v| v != 0),
    })
}

/// Additive `v39 -> v40` migration (`#63`):
/// - Creates `apply_rules` with `ON DELETE SET NULL` foreign keys to `filter_profiles`,
///   `default_templates`, `freelancer_personas`, `system_prompts`, and `prompt_templates`.
/// - Creates `idx_apply_rules_order` on `(sort_order ASC, id ASC)`.
/// - Adds `sync_state.default_apply_action` (default `'prefill_template'`).
pub(crate) fn migrate_v39_to_v40(conn: &mut Connection) -> Result<(), StorageError> {
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version >= 40 {
        return Ok(());
    }
    let tx = conn.transaction()?;

    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS apply_rules (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            name TEXT NOT NULL,
            enabled INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
            sort_order INTEGER NOT NULL DEFAULT 0,
            platforms_json TEXT NOT NULL DEFAULT '[]',
            categories_json TEXT NOT NULL DEFAULT '[]',
            project_type_filter TEXT CHECK (project_type_filter IS NULL OR project_type_filter IN ('fixed', 'recurring')),
            include_keywords_json TEXT NOT NULL DEFAULT '[]',
            include_mode TEXT NOT NULL DEFAULT 'any' CHECK (include_mode IN ('any', 'all')),
            exclude_keywords_json TEXT NOT NULL DEFAULT '[]',
            language TEXT CHECK (language IS NULL OR language IN ('ar', 'en')),
            min_budget REAL,
            max_budget REAL,
            max_offers INTEGER,
            min_score INTEGER CHECK (min_score IS NULL OR (min_score >= 0 AND min_score <= 100)),
            filter_profile_id INTEGER REFERENCES filter_profiles(id) ON DELETE SET NULL,
            apply_action TEXT,
            default_template_id INTEGER REFERENCES default_templates(id) ON DELETE SET NULL,
            persona_id TEXT REFERENCES freelancer_personas(id) ON DELETE SET NULL,
            system_prompt_id INTEGER REFERENCES system_prompts(id) ON DELETE SET NULL,
            prompt_template_id INTEGER REFERENCES prompt_templates(id) ON DELETE SET NULL,
            include_style_examples INTEGER CHECK (include_style_examples IS NULL OR include_style_examples IN (0, 1)),
            price_position_pct INTEGER CHECK (price_position_pct IS NULL OR (price_position_pct >= 0 AND price_position_pct <= 100)),
            extra_days INTEGER CHECK (extra_days IS NULL OR (extra_days >= 0 AND extra_days <= 90)),
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_apply_rules_order
            ON apply_rules(sort_order ASC, id ASC);",
    )?;

    if table_exists(&tx, "sync_state")? {
        ensure_column(
            &tx,
            "sync_state",
            "default_apply_action",
            "ALTER TABLE sync_state ADD COLUMN default_apply_action TEXT NOT NULL DEFAULT 'prefill_template'",
        )?;
    }

    tx.pragma_update(None, "user_version", 40_i64)?;
    tx.commit()?;
    Ok(())
}

/// Additive `v40 -> v41` migration (`#166`):
/// - Adds `apply_policies.auto_submit_mode` (default `'off'`) and `apply_policies.auto_submit_min_score`.
/// - Adds `platform_preferences.auto_submit_enabled` (default `0`).
/// - Adds `apply_rules.auto_submit` (`NULL` = inherit, `0` = off, `1` = on).
pub(crate) fn migrate_v40_to_v41(conn: &mut Connection) -> Result<(), StorageError> {
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version >= 41 {
        return Ok(());
    }
    let tx = conn.transaction()?;

    if table_exists(&tx, "apply_policies")? {
        ensure_column(
            &tx,
            "apply_policies",
            "auto_submit_mode",
            "ALTER TABLE apply_policies ADD COLUMN auto_submit_mode TEXT NOT NULL DEFAULT 'off'",
        )?;
        ensure_column(
            &tx,
            "apply_policies",
            "auto_submit_min_score",
            "ALTER TABLE apply_policies ADD COLUMN auto_submit_min_score INTEGER",
        )?;
    }

    if table_exists(&tx, "platform_preferences")? {
        ensure_column(
            &tx,
            "platform_preferences",
            "auto_submit_enabled",
            "ALTER TABLE platform_preferences ADD COLUMN auto_submit_enabled INTEGER NOT NULL DEFAULT 0",
        )?;
    }

    if table_exists(&tx, "apply_rules")? {
        ensure_column(
            &tx,
            "apply_rules",
            "auto_submit",
            "ALTER TABLE apply_rules ADD COLUMN auto_submit INTEGER",
        )?;
    }

    tx.pragma_update(None, "user_version", 41_i64)?;
    tx.commit()?;
    Ok(())
}

/// Additive `v41 -> v42` migration (`#167`):
/// - Adds `apply_policies.auto_apply_on_arrival_enabled` (default `0`).
/// - Adds `apply_policies.auto_apply_respect_quiet_hours` (default `1`).
/// - Adds `platform_preferences.auto_apply_on_arrival_enabled` (default `0`).
/// - Adds `apply_rules.auto_apply_on_arrival` (`NULL` = inherit, `0` = off, `1` = on).
pub(crate) fn migrate_v41_to_v42(conn: &mut Connection) -> Result<(), StorageError> {
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version >= 42 {
        return Ok(());
    }
    let tx = conn.transaction()?;

    if table_exists(&tx, "apply_policies")? {
        ensure_column(
            &tx,
            "apply_policies",
            "auto_apply_on_arrival_enabled",
            "ALTER TABLE apply_policies ADD COLUMN auto_apply_on_arrival_enabled INTEGER NOT NULL DEFAULT 0",
        )?;
        ensure_column(
            &tx,
            "apply_policies",
            "auto_apply_respect_quiet_hours",
            "ALTER TABLE apply_policies ADD COLUMN auto_apply_respect_quiet_hours INTEGER NOT NULL DEFAULT 1",
        )?;
    }

    if table_exists(&tx, "platform_preferences")? {
        ensure_column(
            &tx,
            "platform_preferences",
            "auto_apply_on_arrival_enabled",
            "ALTER TABLE platform_preferences ADD COLUMN auto_apply_on_arrival_enabled INTEGER NOT NULL DEFAULT 0",
        )?;
    }

    if table_exists(&tx, "apply_rules")? {
        ensure_column(
            &tx,
            "apply_rules",
            "auto_apply_on_arrival",
            "ALTER TABLE apply_rules ADD COLUMN auto_apply_on_arrival INTEGER",
        )?;
    }

    tx.pragma_update(None, "user_version", 42_i64)?;
    tx.commit()?;
    Ok(())
}

/// Additive `v43 -> v44` migration:
/// - Adds separate App Apply button and Notification Prefill button defaults, auto-submit
///   toggles, and rule-override toggles to `sync_state` (keeping `default_apply_action` intact
///   and seeding the two new action columns from it on upgrade).
/// - Adds separate per-button action and auto-submit override columns (`NULL` = inherit) to
///   `apply_rules`.
pub(crate) fn migrate_v43_to_v44(conn: &mut Connection) -> Result<(), StorageError> {
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version >= 44 {
        return Ok(());
    }
    let tx = conn.transaction()?;

    if table_exists(&tx, "sync_state")? {
        let added_app = ensure_column(
            &tx,
            "sync_state",
            "app_apply_action",
            "ALTER TABLE sync_state ADD COLUMN app_apply_action TEXT NOT NULL DEFAULT 'prefill_template'",
        )?;
        let added_notif = ensure_column(
            &tx,
            "sync_state",
            "notification_apply_action",
            "ALTER TABLE sync_state ADD COLUMN notification_apply_action TEXT NOT NULL DEFAULT 'prefill_template'",
        )?;
        ensure_column(
            &tx,
            "sync_state",
            "app_apply_auto_submit",
            "ALTER TABLE sync_state ADD COLUMN app_apply_auto_submit INTEGER NOT NULL DEFAULT 0 CHECK (app_apply_auto_submit IN (0, 1))",
        )?;
        ensure_column(
            &tx,
            "sync_state",
            "notification_apply_auto_submit",
            "ALTER TABLE sync_state ADD COLUMN notification_apply_auto_submit INTEGER NOT NULL DEFAULT 0 CHECK (notification_apply_auto_submit IN (0, 1))",
        )?;
        ensure_column(
            &tx,
            "sync_state",
            "app_apply_override_rules",
            "ALTER TABLE sync_state ADD COLUMN app_apply_override_rules INTEGER NOT NULL DEFAULT 0 CHECK (app_apply_override_rules IN (0, 1))",
        )?;
        ensure_column(
            &tx,
            "sync_state",
            "notification_apply_override_rules",
            "ALTER TABLE sync_state ADD COLUMN notification_apply_override_rules INTEGER NOT NULL DEFAULT 0 CHECK (notification_apply_override_rules IN (0, 1))",
        )?;
        if added_app {
            tx.execute(
                "UPDATE sync_state SET app_apply_action = default_apply_action WHERE id = 1",
                [],
            )?;
        }
        if added_notif {
            tx.execute(
                "UPDATE sync_state SET notification_apply_action = default_apply_action WHERE id = 1",
                [],
            )?;
        }
    }

    if table_exists(&tx, "apply_rules")? {
        ensure_column(
            &tx,
            "apply_rules",
            "app_apply_action",
            "ALTER TABLE apply_rules ADD COLUMN app_apply_action TEXT",
        )?;
        ensure_column(
            &tx,
            "apply_rules",
            "notification_apply_action",
            "ALTER TABLE apply_rules ADD COLUMN notification_apply_action TEXT",
        )?;
        ensure_column(
            &tx,
            "apply_rules",
            "app_apply_auto_submit",
            "ALTER TABLE apply_rules ADD COLUMN app_apply_auto_submit INTEGER CHECK (app_apply_auto_submit IS NULL OR app_apply_auto_submit IN (0, 1))",
        )?;
        ensure_column(
            &tx,
            "apply_rules",
            "notification_apply_auto_submit",
            "ALTER TABLE apply_rules ADD COLUMN notification_apply_auto_submit INTEGER CHECK (notification_apply_auto_submit IS NULL OR notification_apply_auto_submit IN (0, 1))",
        )?;
    }

    tx.pragma_update(None, "user_version", 44_i64)?;
    tx.commit()?;
    Ok(())
}

pub(crate) fn list_apply_rules_conn(conn: &Connection) -> Result<Vec<ApplyRule>, StorageError> {
    let sql =
        format!("SELECT {APPLY_RULE_SELECT_COLS} FROM apply_rules ORDER BY sort_order ASC, id ASC");
    let mut stmt = conn.prepare_cached(&sql)?;
    let rows = stmt.query_map([], row_to_apply_rule)?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(StorageError::from)
}

fn fk_id_exists(conn: &Connection, table: &str, id: i64) -> Result<bool, StorageError> {
    let sql = format!("SELECT 1 FROM {table} WHERE id = ?1 LIMIT 1");
    let found: Option<i64> = conn.query_row(&sql, params![id], |r| r.get(0)).optional()?;
    Ok(found.is_some())
}

fn persona_id_exists(conn: &Connection, id: &str) -> Result<bool, StorageError> {
    let found: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM freelancer_personas WHERE id = ?1 LIMIT 1",
            params![id],
            |r| r.get(0),
        )
        .optional()?;
    Ok(found.is_some())
}

/// Clears any optional FK reference whose target row does not exist in `conn` so settings
/// imports never fail under `PRAGMA foreign_keys = ON` and require zero ID remapping (`#63`).
fn sanitize_missing_fks_conn(
    conn: &Connection,
    mut rule: ApplyRule,
) -> Result<ApplyRule, StorageError> {
    if let Some(pid) = rule.filter_profile_id
        && !fk_id_exists(conn, "filter_profiles", pid)?
    {
        rule.filter_profile_id = None;
    }
    if let Some(tid) = rule.default_template_id
        && !fk_id_exists(conn, "default_templates", tid)?
    {
        rule.default_template_id = None;
    }
    if let Some(ref pid) = rule.persona_id
        && !persona_id_exists(conn, pid)?
    {
        rule.persona_id = None;
    }
    if let Some(sid) = rule.system_prompt_id
        && !fk_id_exists(conn, "system_prompts", sid)?
    {
        rule.system_prompt_id = None;
    }
    if let Some(ptid) = rule.prompt_template_id
        && !fk_id_exists(conn, "prompt_templates", ptid)?
    {
        rule.prompt_template_id = None;
    }
    Ok(rule)
}

pub(crate) fn insert_apply_rule_for_import_conn(
    conn: &Connection,
    rule: &ApplyRule,
    preserve_id: bool,
) -> Result<(), StorageError> {
    let clean = validate_apply_rule(rule).map_err(StorageError::SettingsImport)?;
    let clean = sanitize_missing_fks_conn(conn, clean)?;
    let now = now_utc_str();
    let platforms_json = serde_json::to_string(&clean.platforms)?;
    let categories_json = serde_json::to_string(&clean.categories)?;
    let inc_json = serde_json::to_string(&clean.include_keywords)?;
    let exc_json = serde_json::to_string(&clean.exclude_keywords)?;

    if preserve_id && clean.id > 0 {
        conn.execute(
            "INSERT INTO apply_rules (
                id, name, enabled, sort_order, platforms_json, categories_json,
                project_type_filter, include_keywords_json, include_mode, exclude_keywords_json,
                language, min_budget, max_budget, max_offers, min_score, filter_profile_id,
                apply_action, default_template_id, persona_id, system_prompt_id, prompt_template_id,
                include_style_examples, price_position_pct, extra_days, auto_submit,
                auto_apply_on_arrival, created_at, updated_at
             ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6,
                ?7, ?8, ?9, ?10,
                ?11, ?12, ?13, ?14, ?15, ?16,
                ?17, ?18, ?19, ?20, ?21,
                ?22, ?23, ?24, ?25,
                ?26, ?27, ?27
             )",
            params![
                clean.id,
                clean.name,
                clean.enabled as i64,
                clean.sort_order,
                platforms_json,
                categories_json,
                clean.project_type_filter.map(ProjectType::as_str),
                inc_json,
                clean.include_mode.as_str(),
                exc_json,
                clean.language.map(PersonaLanguage::as_str),
                clean.min_budget,
                clean.max_budget,
                clean.max_offers.map(i64::from),
                clean.min_score.map(i64::from),
                clean.filter_profile_id,
                clean.apply_action.map(ApplyAction::as_str),
                clean.default_template_id,
                clean.persona_id,
                clean.system_prompt_id,
                clean.prompt_template_id,
                clean.include_style_examples.map(i64::from),
                clean.price_position_pct.map(i64::from),
                clean.extra_days.map(i64::from),
                clean.auto_submit.map(i64::from),
                clean.auto_apply_on_arrival.map(i64::from),
                now,
            ],
        )?;
    } else {
        conn.execute(
            "INSERT INTO apply_rules (
                name, enabled, sort_order, platforms_json, categories_json,
                project_type_filter, include_keywords_json, include_mode, exclude_keywords_json,
                language, min_budget, max_budget, max_offers, min_score, filter_profile_id,
                apply_action, app_apply_action, notification_apply_action,
                default_template_id, persona_id, system_prompt_id, prompt_template_id,
                include_style_examples, price_position_pct, extra_days,
                auto_submit, app_apply_auto_submit, notification_apply_auto_submit,
                auto_apply_on_arrival, created_at, updated_at
             ) VALUES (
                ?1, ?2, ?3, ?4, ?5,
                ?6, ?7, ?8, ?9,
                ?10, ?11, ?12, ?13, ?14, ?15,
                ?16, ?17, ?18,
                ?19, ?20, ?21, ?22,
                ?23, ?24, ?25,
                ?26, ?27, ?28,
                ?29, ?30, ?30
             )",
            params![
                clean.name,
                clean.enabled as i64,
                clean.sort_order,
                platforms_json,
                categories_json,
                clean.project_type_filter.map(ProjectType::as_str),
                inc_json,
                clean.include_mode.as_str(),
                exc_json,
                clean.language.map(PersonaLanguage::as_str),
                clean.min_budget,
                clean.max_budget,
                clean.max_offers.map(i64::from),
                clean.min_score.map(i64::from),
                clean.filter_profile_id,
                clean.apply_action.map(ApplyAction::as_str),
                clean.app_apply_action.map(ApplyAction::as_str),
                clean.notification_apply_action.map(ApplyAction::as_str),
                clean.default_template_id,
                clean.persona_id,
                clean.system_prompt_id,
                clean.prompt_template_id,
                clean.include_style_examples.map(i64::from),
                clean.price_position_pct.map(i64::from),
                clean.extra_days.map(i64::from),
                clean.auto_submit.map(i64::from),
                clean.app_apply_auto_submit.map(i64::from),
                clean.notification_apply_auto_submit.map(i64::from),
                clean.auto_apply_on_arrival.map(i64::from),
                now,
            ],
        )?;
    }
    Ok(())
}

pub(crate) fn update_apply_rule_for_import_conn(
    conn: &Connection,
    rule: &ApplyRule,
) -> Result<(), StorageError> {
    let clean = validate_apply_rule(rule).map_err(StorageError::SettingsImport)?;
    let clean = sanitize_missing_fks_conn(conn, clean)?;
    let now = now_utc_str();
    conn.execute(
        "UPDATE apply_rules SET
            name = ?1, enabled = ?2, sort_order = ?3,
            platforms_json = ?4, categories_json = ?5, project_type_filter = ?6,
            include_keywords_json = ?7, include_mode = ?8, exclude_keywords_json = ?9,
            language = ?10, min_budget = ?11, max_budget = ?12, max_offers = ?13,
            min_score = ?14, filter_profile_id = ?15,
            apply_action = ?16, app_apply_action = ?17, notification_apply_action = ?18,
            default_template_id = ?19, persona_id = ?20,
            system_prompt_id = ?21, prompt_template_id = ?22,
            include_style_examples = ?23, price_position_pct = ?24, extra_days = ?25,
            auto_submit = ?26, app_apply_auto_submit = ?27, notification_apply_auto_submit = ?28,
            auto_apply_on_arrival = ?29, updated_at = ?30
         WHERE id = ?31",
        params![
            clean.name,
            clean.enabled as i64,
            clean.sort_order,
            serde_json::to_string(&clean.platforms)?,
            serde_json::to_string(&clean.categories)?,
            clean.project_type_filter.map(ProjectType::as_str),
            serde_json::to_string(&clean.include_keywords)?,
            clean.include_mode.as_str(),
            serde_json::to_string(&clean.exclude_keywords)?,
            clean.language.map(PersonaLanguage::as_str),
            clean.min_budget,
            clean.max_budget,
            clean.max_offers.map(i64::from),
            clean.min_score.map(i64::from),
            clean.filter_profile_id,
            clean.apply_action.map(ApplyAction::as_str),
            clean.app_apply_action.map(ApplyAction::as_str),
            clean.notification_apply_action.map(ApplyAction::as_str),
            clean.default_template_id,
            clean.persona_id,
            clean.system_prompt_id,
            clean.prompt_template_id,
            clean.include_style_examples.map(i64::from),
            clean.price_position_pct.map(i64::from),
            clean.extra_days.map(i64::from),
            clean.auto_submit.map(i64::from),
            clean.app_apply_auto_submit.map(i64::from),
            clean.notification_apply_auto_submit.map(i64::from),
            clean.auto_apply_on_arrival.map(i64::from),
            now,
            clean.id,
        ],
    )?;
    Ok(())
}

fn swap_orders_in_tx(
    tx: &rusqlite::Transaction<'_>,
    first_id: i64,
    second_id: i64,
) -> Result<(), StorageError> {
    if first_id == second_id {
        return Ok(());
    }
    let first_order: Option<i64> = tx
        .query_row(
            "SELECT sort_order FROM apply_rules WHERE id = ?1",
            params![first_id],
            |r| r.get(0),
        )
        .optional()?;
    let second_order: Option<i64> = tx
        .query_row(
            "SELECT sort_order FROM apply_rules WHERE id = ?1",
            params![second_id],
            |r| r.get(0),
        )
        .optional()?;
    let (Some(mut ord_a), Some(mut ord_b)) = (first_order, second_order) else {
        return Err(StorageError::NotFound(format!(
            "Apply rule not found for reorder ({first_id}, {second_id})"
        )));
    };

    let now = now_utc_str();
    if ord_a == ord_b {
        // Normalize tied sort_order values cleanly in deterministic `(sort_order ASC, id ASC)`
        // order so swapping adjacent rules always produces distinct priority ranks.
        let ordered_ids: Vec<i64> = {
            let mut stmt =
                tx.prepare("SELECT id FROM apply_rules ORDER BY sort_order ASC, id ASC")?;
            stmt.query_map([], |r| r.get(0))?
                .collect::<Result<Vec<_>, _>>()?
        };
        for (idx, rid) in ordered_ids.iter().enumerate() {
            let next_ord = idx as i64;
            tx.execute(
                "UPDATE apply_rules SET sort_order = ?1 WHERE id = ?2",
                params![next_ord, rid],
            )?;
            if *rid == first_id {
                ord_a = next_ord;
            } else if *rid == second_id {
                ord_b = next_ord;
            }
        }
    }

    tx.execute(
        "UPDATE apply_rules SET sort_order = ?1, updated_at = ?2 WHERE id = ?3",
        params![ord_b, now, first_id],
    )?;
    tx.execute(
        "UPDATE apply_rules SET sort_order = ?1, updated_at = ?2 WHERE id = ?3",
        params![ord_a, now, second_id],
    )?;
    Ok(())
}

impl DesktopStore {
    /// Lists all Apply Rules ordered strictly by `(sort_order ASC, id ASC)` (`#63`).
    pub fn list_apply_rules(&self) -> Result<Vec<ApplyRule>, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        list_apply_rules_conn(&conn)
    }

    /// Fetches a single Apply Rule by primary key (`#63`).
    pub fn get_apply_rule(&self, id: i64) -> Result<Option<ApplyRule>, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let sql = format!("SELECT {APPLY_RULE_SELECT_COLS} FROM apply_rules WHERE id = ?1");
        conn.query_row(&sql, params![id], row_to_apply_rule)
            .optional()
            .map_err(StorageError::from)
    }

    /// Creates a new Apply Rule appended after the current highest `sort_order` (`#63`).
    /// Never modifies `filter_profiles` or `jobs.is_matched`.
    pub fn create_apply_rule(&self, rule: &ApplyRule) -> Result<ApplyRule, StorageError> {
        let mut clean = validate_apply_rule(rule).map_err(StorageError::Validation)?;
        let now = now_utc_str();

        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let next_order: i64 = tx.query_row(
            "SELECT COALESCE(MAX(sort_order), -1) + 1 FROM apply_rules",
            [],
            |r| r.get(0),
        )?;
        clean.sort_order = next_order;

        tx.execute(
            "INSERT INTO apply_rules (
                name, enabled, sort_order, platforms_json, categories_json,
                project_type_filter, include_keywords_json, include_mode, exclude_keywords_json,
                language, min_budget, max_budget, max_offers, min_score, filter_profile_id,
                apply_action, app_apply_action, notification_apply_action,
                default_template_id, persona_id, system_prompt_id, prompt_template_id,
                include_style_examples, price_position_pct, extra_days,
                auto_submit, app_apply_auto_submit, notification_apply_auto_submit,
                auto_apply_on_arrival, created_at, updated_at
             ) VALUES (
                ?1, ?2, ?3, ?4, ?5,
                ?6, ?7, ?8, ?9,
                ?10, ?11, ?12, ?13, ?14, ?15,
                ?16, ?17, ?18,
                ?19, ?20, ?21, ?22,
                ?23, ?24, ?25,
                ?26, ?27, ?28,
                ?29, ?30, ?30
             )",
            params![
                clean.name,
                clean.enabled as i64,
                clean.sort_order,
                serde_json::to_string(&clean.platforms)?,
                serde_json::to_string(&clean.categories)?,
                clean.project_type_filter.map(ProjectType::as_str),
                serde_json::to_string(&clean.include_keywords)?,
                clean.include_mode.as_str(),
                serde_json::to_string(&clean.exclude_keywords)?,
                clean.language.map(PersonaLanguage::as_str),
                clean.min_budget,
                clean.max_budget,
                clean.max_offers.map(i64::from),
                clean.min_score.map(i64::from),
                clean.filter_profile_id,
                clean.apply_action.map(ApplyAction::as_str),
                clean.app_apply_action.map(ApplyAction::as_str),
                clean.notification_apply_action.map(ApplyAction::as_str),
                clean.default_template_id,
                clean.persona_id,
                clean.system_prompt_id,
                clean.prompt_template_id,
                clean.include_style_examples.map(i64::from),
                clean.price_position_pct.map(i64::from),
                clean.extra_days.map(i64::from),
                clean.auto_submit.map(i64::from),
                clean.app_apply_auto_submit.map(i64::from),
                clean.notification_apply_auto_submit.map(i64::from),
                clean.auto_apply_on_arrival.map(i64::from),
                now,
            ],
        )?;
        clean.id = tx.last_insert_rowid();
        tx.commit()?;
        Ok(clean)
    }

    /// Updates an existing Apply Rule in place without mutating `filter_profiles`, `jobs`,
    /// `drafts`, or `proposals` (`#63`).
    pub fn update_apply_rule(&self, rule: &ApplyRule) -> Result<ApplyRule, StorageError> {
        let clean = validate_apply_rule(rule).map_err(StorageError::Validation)?;
        let now = now_utc_str();

        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let changed = conn.execute(
            "UPDATE apply_rules SET
                name = ?1, enabled = ?2, sort_order = ?3,
                platforms_json = ?4, categories_json = ?5, project_type_filter = ?6,
                include_keywords_json = ?7, include_mode = ?8, exclude_keywords_json = ?9,
                language = ?10, min_budget = ?11, max_budget = ?12, max_offers = ?13,
                min_score = ?14, filter_profile_id = ?15,
                apply_action = ?16, app_apply_action = ?17, notification_apply_action = ?18,
                default_template_id = ?19, persona_id = ?20,
                system_prompt_id = ?21, prompt_template_id = ?22,
                include_style_examples = ?23, price_position_pct = ?24, extra_days = ?25,
                auto_submit = ?26, app_apply_auto_submit = ?27, notification_apply_auto_submit = ?28,
                auto_apply_on_arrival = ?29, updated_at = ?30
             WHERE id = ?31",
            params![
                clean.name,
                clean.enabled as i64,
                clean.sort_order,
                serde_json::to_string(&clean.platforms)?,
                serde_json::to_string(&clean.categories)?,
                clean.project_type_filter.map(ProjectType::as_str),
                serde_json::to_string(&clean.include_keywords)?,
                clean.include_mode.as_str(),
                serde_json::to_string(&clean.exclude_keywords)?,
                clean.language.map(PersonaLanguage::as_str),
                clean.min_budget,
                clean.max_budget,
                clean.max_offers.map(i64::from),
                clean.min_score.map(i64::from),
                clean.filter_profile_id,
                clean.apply_action.map(ApplyAction::as_str),
                clean.app_apply_action.map(ApplyAction::as_str),
                clean.notification_apply_action.map(ApplyAction::as_str),
                clean.default_template_id,
                clean.persona_id,
                clean.system_prompt_id,
                clean.prompt_template_id,
                clean.include_style_examples.map(i64::from),
                clean.price_position_pct.map(i64::from),
                clean.extra_days.map(i64::from),
                clean.auto_submit.map(i64::from),
                clean.app_apply_auto_submit.map(i64::from),
                clean.notification_apply_auto_submit.map(i64::from),
                clean.auto_apply_on_arrival.map(i64::from),
                now,
                clean.id,
            ],
        )?;
        if changed == 0 {
            return Err(StorageError::NotFound(format!(
                "Apply rule {} not found",
                clean.id
            )));
        }
        Ok(clean)
    }

    /// Toggles `enabled` on an Apply Rule without touching any other columns (`#63`).
    pub fn set_apply_rule_enabled(&self, id: i64, enabled: bool) -> Result<bool, StorageError> {
        let now = now_utc_str();
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let changed = conn.execute(
            "UPDATE apply_rules SET enabled = ?1, updated_at = ?2 WHERE id = ?3",
            params![enabled as i64, now, id],
        )?;
        Ok(changed > 0)
    }

    /// Deletes an Apply Rule by ID (`#63`).
    pub fn delete_apply_rule(&self, id: i64) -> Result<bool, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let changed = conn.execute("DELETE FROM apply_rules WHERE id = ?1", params![id])?;
        Ok(changed > 0)
    }

    /// Atomically swaps `sort_order` between two Apply Rules in one `BEGIN IMMEDIATE` transaction
    /// and returns the reordered list (`#63`).
    pub fn swap_apply_rule_order(
        &self,
        first_id: i64,
        second_id: i64,
    ) -> Result<Vec<ApplyRule>, StorageError> {
        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        swap_orders_in_tx(&tx, first_id, second_id)?;
        let rules = list_apply_rules_conn(&tx)?;
        tx.commit()?;
        Ok(rules)
    }

    /// Atomically moves an Apply Rule one slot up or down in `(sort_order ASC, id ASC)` order
    /// by swapping `sort_order` with its immediate neighbor (`#63`).
    pub fn move_apply_rule(&self, id: i64, move_up: bool) -> Result<Vec<ApplyRule>, StorageError> {
        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let ordered_ids: Vec<i64> = {
            let mut stmt =
                tx.prepare("SELECT id FROM apply_rules ORDER BY sort_order ASC, id ASC")?;
            stmt.query_map([], |r| r.get(0))?
                .collect::<Result<Vec<_>, _>>()?
        };
        let Some(pos) = ordered_ids.iter().position(|&rid| rid == id) else {
            return Err(StorageError::NotFound(format!("Apply rule {id} not found")));
        };
        let neighbor = if move_up {
            pos.checked_sub(1).and_then(|i| ordered_ids.get(i).copied())
        } else {
            ordered_ids.get(pos + 1).copied()
        };
        if let Some(other_id) = neighbor {
            swap_orders_in_tx(&tx, id, other_id)?;
        }
        let rules = list_apply_rules_conn(&tx)?;
        tx.commit()?;
        Ok(rules)
    }

    /// Resolves effective Apply settings for `job` using the shared `radar-core` resolver
    /// under a single consistent SQLite read (`#63`).
    pub fn resolve_apply_settings_for_job(
        &self,
        job: &DesktopJob,
    ) -> Result<ResolvedApplySettings, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let rules = list_apply_rules_conn(&conn)?;
        let sync = get_sync_state_conn(&conn)?;
        let default_templates = list_default_templates_conn(&conn)?;
        let personas = list_personas_conn(&conn)?;
        let system_prompts = list_system_prompts_conn(&conn)?;
        let prompt_templates = list_prompt_templates_conn(&conn)?;
        let last_used_prompt_template_id = get_last_used_template_id_conn(&conn)?;
        let ai_settings = get_ai_settings_conn(&conn)?;
        let apply_policy = crate::scoring_store::get_apply_policy_conn(&conn)?;
        let prefill_pricing = get_prefill_settings_conn(&conn)?;
        let latest_score: Option<u8> = conn
            .query_row(
                "SELECT score FROM apply_decisions
                 WHERE job_id = ?1
                 ORDER BY evaluated_at DESC, id DESC
                 LIMIT 1",
                params![job.id],
                |r| r.get::<_, Option<i64>>(0),
            )
            .optional()?
            .flatten()
            .and_then(|v| u8::try_from(v.clamp(0, 100)).ok());

        let ctx = ApplyRuleMatchContext::from_job(&job.job, latest_score, &job.matched_profile_ids);
        let defaults = ApplyResolutionDefaults {
            default_apply_action: sync.default_apply_action,
            app_apply_action: sync.app_apply_action,
            notification_apply_action: sync.notification_apply_action,
            app_apply_auto_submit: sync.app_apply_auto_submit,
            notification_apply_auto_submit: sync.notification_apply_auto_submit,
            app_apply_override_rules: sync.app_apply_override_rules,
            notification_apply_override_rules: sync.notification_apply_override_rules,
            auto_submit_mode: apply_policy.auto_submit_mode,
            default_templates: &default_templates,
            personas: &personas,
            system_prompts: &system_prompts,
            prompt_templates: &prompt_templates,
            last_used_prompt_template_id,
            default_include_style_examples: ai_settings.default_include_style_examples,
            prefill_pricing,
        };
        Ok(resolve_apply_settings(&rules, &ctx, &defaults))
    }
}

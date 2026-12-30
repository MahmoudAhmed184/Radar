use crate::{DesktopStore, StorageError, fmt_dt, parse_dt};
use chrono::{DateTime, Utc};
use radar_core::{
    ApplyAuditEntry, ApplyDecisionKind, ApplyDecisionRecord, ApplyPolicy, CachedClientProfile,
    ClientMetrics, ClientProfileCacheStatus, DEFAULT_HIGH_SCORE_THRESHOLD,
    DEFAULT_MID_SCORE_THRESHOLD, DEFAULT_WEIGHT_BUDGET, DEFAULT_WEIGHT_CLIENT_TRUST,
    DEFAULT_WEIGHT_FIT, EstimateExecutionMode, FreelancerProfile, MAX_AUDIT_EXCERPT_CHARS,
    Platform, ProposalDraft, ProposalSyncState, ScoreSubScores, ScoreTier, Stage1GateFailure,
    ThinkingLevel, cairo_day_bounds_utc, format_utc_secs, redact_and_bound_excerpt,
    truncate_utc_secs,
};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::BTreeMap;
use std::str::FromStr;

/// Result of attempting to save or regenerate a Stage 2b draft with `user_edited` protection.
#[derive(Debug, Clone, PartialEq)]
pub enum DraftSaveOutcome {
    Saved(Box<ProposalDraft>),
    BlockedByUserEdit { existing_draft_id: i64 },
}

/// Transactional additive migration `v16 -> v17` for `#23`:
/// - `client_profiles_cache` (local positive/negative TTL cache)
/// - `freelancer_profile` (global hard-gate fields ONLY — zero `bio` column)
/// - `apply_policies` (prefill-only — zero auto-submit/risk-ack/submission-locks, split three-state defaults)
/// - `apply_decisions` (cached Stage 1 + Stage 2a outcomes keyed by `(job_id, rules_version, profile_version)`)
/// - `apply_audit_log` (append-only, redacted bounded excerpts, `style_example_ids_json`)
pub(crate) fn migrate_v16_to_v17(conn: &mut Connection) -> Result<(), StorageError> {
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version >= 17 {
        return Ok(());
    }
    let tx = conn.transaction()?;
    let now = format_utc_secs(truncate_utc_secs(Utc::now()));

    // If a pre-v16 legacy `freelancer_profile` table (e.g. with deprecated `bio`) exists,
    // `v15 -> v16` already migrated its bio/language into `freelancer_personas`. Rebuild the
    // table cleanly into the v17 bio-free hard-gate schema.
    let fp_cols: Vec<String> = {
        let mut stmt = tx.prepare("PRAGMA table_info(freelancer_profile)")?;
        stmt.query_map([], |r| r.get::<_, String>(1))?
            .collect::<Result<Vec<_>, _>>()?
    };
    if !fp_cols.is_empty()
        && (!fp_cols.iter().any(|c| c == "profile_version")
            || fp_cols.iter().any(|c| c.eq_ignore_ascii_case("bio")))
    {
        tx.execute("DROP TABLE freelancer_profile", [])?;
    }

    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS client_profiles_cache (
            platform TEXT NOT NULL,
            client_id TEXT NOT NULL,
            profile_json TEXT,
            status TEXT NOT NULL CHECK (status IN ('ok', 'not_found', 'error')),
            last_http_status INTEGER,
            fetched_at TEXT NOT NULL,
            expires_at TEXT NOT NULL,
            error_message TEXT,
            PRIMARY KEY (platform, client_id)
        );
        CREATE INDEX IF NOT EXISTS idx_client_profiles_cache_expires
            ON client_profiles_cache(expires_at);

        CREATE TABLE IF NOT EXISTS freelancer_profile (
            id INTEGER PRIMARY KEY CHECK (id = 1),
            min_budget REAL,
            max_budget REAL,
            min_delivery_days INTEGER,
            max_delivery_days INTEGER,
            target_skills_json TEXT NOT NULL DEFAULT '[]',
            preferred_languages_json TEXT NOT NULL DEFAULT '[\"ar\",\"en\"]',
            available INTEGER NOT NULL DEFAULT 1,
            active_project_cap INTEGER NOT NULL DEFAULT 3,
            khamsat_categories_json TEXT NOT NULL DEFAULT '[]',
            hard_exclusions_json TEXT NOT NULL DEFAULT '[]',
            profile_version INTEGER NOT NULL DEFAULT 1,
            updated_at TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS apply_policies (
            id INTEGER PRIMARY KEY CHECK (id = 1),
            rules_version INTEGER NOT NULL DEFAULT 1,
            min_llm_score INTEGER NOT NULL DEFAULT 80,
            draft_threshold INTEGER NOT NULL DEFAULT 65,
            credit_floor INTEGER NOT NULL DEFAULT 5,
            active_project_limit INTEGER NOT NULL DEFAULT 3,
            daily_cap_cairo INTEGER NOT NULL DEFAULT 3,
            cooldown_base_secs INTEGER NOT NULL DEFAULT 180,
            min_hiring_rate REAL NOT NULL DEFAULT 40.0,
            min_account_age_days INTEGER NOT NULL DEFAULT 30,
            max_open_projects INTEGER,
            max_in_progress_projects INTEGER,
            max_ongoing_communications INTEGER,
            max_offers INTEGER,
            allow_new_client_metrics INTEGER NOT NULL DEFAULT 1,
            allow_missing_client_metrics INTEGER NOT NULL DEFAULT 1,
            allow_missing_budget INTEGER NOT NULL DEFAULT 1,
            system_prompt_id INTEGER REFERENCES system_prompts(id) ON DELETE SET NULL,
            style_example_limit INTEGER NOT NULL DEFAULT 3,
            max_example_chars INTEGER NOT NULL DEFAULT 6000,
            quota_stale_hours INTEGER NOT NULL DEFAULT 24,
            pause_job_scoring INTEGER NOT NULL DEFAULT 0,
            pause_draft_regeneration INTEGER NOT NULL DEFAULT 0,
            pause_prefill_handoff INTEGER NOT NULL DEFAULT 0,
            pause_auto_apply_on_arrival INTEGER NOT NULL DEFAULT 0,
            pause_reason TEXT,
            updated_at TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS apply_decisions (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            job_id INTEGER NOT NULL REFERENCES jobs(id) ON DELETE CASCADE,
            rules_version INTEGER NOT NULL,
            profile_version INTEGER NOT NULL,
            stage1_passed INTEGER NOT NULL,
            gate_failures_json TEXT NOT NULL DEFAULT '[]',
            score INTEGER,
            sub_scores_json TEXT,
            decision TEXT NOT NULL CHECK (decision IN ('apply', 'review', 'skip')),
            rationale TEXT,
            risk_flags_json TEXT NOT NULL DEFAULT '[]',
            suggested_bid REAL,
            suggested_days INTEGER,
            model_name TEXT,
            evaluated_at TEXT NOT NULL,
            UNIQUE(job_id, rules_version, profile_version)
        );
        CREATE INDEX IF NOT EXISTS idx_apply_decisions_job_latest
            ON apply_decisions(job_id, evaluated_at DESC, id DESC);

        CREATE TABLE IF NOT EXISTS apply_audit_log (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            job_key TEXT NOT NULL,
            stage_reached TEXT NOT NULL,
            gate_failure_reasons_json TEXT NOT NULL DEFAULT '[]',
            client_metrics_snapshot_json TEXT,
            profile_version INTEGER NOT NULL,
            rules_version INTEGER NOT NULL,
            llm_model TEXT,
            score INTEGER,
            rationale TEXT,
            prompt_excerpt TEXT,
            response_excerpt TEXT,
            system_prompt_id INTEGER,
            style_example_ids_json TEXT NOT NULL DEFAULT '[]',
            linter_flags_json TEXT NOT NULL DEFAULT '[]',
            action_taken TEXT NOT NULL,
            credit_balance_before INTEGER,
            credit_balance_after INTEGER,
            error_code TEXT,
            occurred_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_apply_audit_log_occurred
            ON apply_audit_log(occurred_at DESC, id DESC);",
    )?;

    tx.execute(
        "INSERT OR IGNORE INTO freelancer_profile (
            id, min_budget, max_budget, min_delivery_days, max_delivery_days,
            target_skills_json, preferred_languages_json, available, active_project_cap,
            khamsat_categories_json, hard_exclusions_json, profile_version, updated_at
         ) VALUES (
            1, 25.0, NULL, 1, 90,
            '[]', '[\"ar\",\"en\"]', 1, 3,
            '[]', '[]', 1, ?1
         )",
        params![now],
    )?;

    let default_sys_id: Option<i64> = tx
        .query_row(
            "SELECT id FROM system_prompts WHERE is_default = 1 ORDER BY id ASC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .optional()?;

    tx.execute(
        "INSERT OR IGNORE INTO apply_policies (
            id, rules_version, min_llm_score, draft_threshold, credit_floor,
            active_project_limit, daily_cap_cairo, cooldown_base_secs,
            min_hiring_rate, min_account_age_days,
            max_open_projects, max_in_progress_projects, max_ongoing_communications, max_offers,
            allow_new_client_metrics, allow_missing_client_metrics, allow_missing_budget,
            system_prompt_id, style_example_limit, max_example_chars, quota_stale_hours,
            pause_job_scoring, pause_draft_regeneration, pause_prefill_handoff,
            pause_auto_apply_on_arrival, pause_reason, updated_at
         ) VALUES (
            1, 1, 80, 65, 5,
            3, 3, 180,
            40.0, 30,
            NULL, NULL, NULL, NULL,
            1, 1, 1,
            ?1, 3, 6000, 24,
            0, 0, 0, 0, NULL, ?2
         )",
        params![default_sys_id, now],
    )?;

    tx.pragma_update(None, "user_version", 17_i64)?;
    tx.commit()?;
    Ok(())
}

/// Additive migration `v22 -> v23` for `#91`:
/// - `apply_decisions.job_content_hash` and `apply_decisions.thinking_level` so Stage 2 detail
///   enrichment, model changes, and thinking-level changes invalidate cached decisions without
///   rebuilding `UNIQUE(job_id, rules_version, profile_version)`.
/// - `apply_policies.enforce_account_guardrails` (default `1`) so account quota/cap guardrails
///   are configurable in Settings -> Prefill instead of hardcoded off.
pub(crate) fn migrate_v22_to_v23(conn: &mut Connection) -> Result<(), StorageError> {
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version >= 23 {
        return Ok(());
    }
    let tx = conn.transaction()?;

    let add_col_if_missing = |table: &str, col: &str, ddl: &str| -> Result<(), StorageError> {
        let mut stmt = tx.prepare(&format!("PRAGMA table_info({table})"))?;
        let exists = stmt
            .query_map([], |r| r.get::<_, String>(1))?
            .collect::<Result<Vec<_>, _>>()?
            .iter()
            .any(|name| name.eq_ignore_ascii_case(col));
        if !exists {
            tx.execute(ddl, [])?;
        }
        Ok(())
    };

    add_col_if_missing(
        "apply_decisions",
        "job_content_hash",
        "ALTER TABLE apply_decisions ADD COLUMN job_content_hash TEXT",
    )?;
    add_col_if_missing(
        "apply_decisions",
        "thinking_level",
        "ALTER TABLE apply_decisions ADD COLUMN thinking_level TEXT",
    )?;
    add_col_if_missing(
        "apply_policies",
        "enforce_account_guardrails",
        "ALTER TABLE apply_policies ADD COLUMN enforce_account_guardrails INTEGER NOT NULL DEFAULT 1",
    )?;

    tx.pragma_update(None, "user_version", 23_i64)?;
    tx.commit()?;
    Ok(())
}

/// Additive migration `v26 -> v27` for `#92`:
/// - `apply_policies`: editable `High`/`Mid`/`Low` band thresholds (`high_score_threshold`,
///   `mid_score_threshold`) and sub-score weights (`weight_client_trust`, `weight_fit`,
///   `weight_budget`).
/// - `apply_decisions`: `score_tier`, `top_reasons_json`, and `llm_refined` static-versus-LLM
///   provenance flag (backfilling legacy rows with a `model_name` as `llm_refined = 1`).
pub(crate) fn migrate_v26_to_v27(conn: &mut Connection) -> Result<(), StorageError> {
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version >= 27 {
        return Ok(());
    }
    let tx = conn.transaction()?;

    for (table, col, ddl) in [
        (
            "apply_policies",
            "high_score_threshold",
            "ALTER TABLE apply_policies ADD COLUMN high_score_threshold INTEGER NOT NULL DEFAULT 80",
        ),
        (
            "apply_policies",
            "mid_score_threshold",
            "ALTER TABLE apply_policies ADD COLUMN mid_score_threshold INTEGER NOT NULL DEFAULT 65",
        ),
        (
            "apply_policies",
            "weight_client_trust",
            "ALTER TABLE apply_policies ADD COLUMN weight_client_trust INTEGER NOT NULL DEFAULT 35",
        ),
        (
            "apply_policies",
            "weight_fit",
            "ALTER TABLE apply_policies ADD COLUMN weight_fit INTEGER NOT NULL DEFAULT 40",
        ),
        (
            "apply_policies",
            "weight_budget",
            "ALTER TABLE apply_policies ADD COLUMN weight_budget INTEGER NOT NULL DEFAULT 25",
        ),
        (
            "apply_decisions",
            "score_tier",
            "ALTER TABLE apply_decisions ADD COLUMN score_tier TEXT",
        ),
        (
            "apply_decisions",
            "top_reasons_json",
            "ALTER TABLE apply_decisions ADD COLUMN top_reasons_json TEXT NOT NULL DEFAULT '[]'",
        ),
        (
            "apply_decisions",
            "llm_refined",
            "ALTER TABLE apply_decisions ADD COLUMN llm_refined INTEGER NOT NULL DEFAULT 0",
        ),
    ] {
        crate::ensure_column(&tx, table, col, ddl)?;
    }

    tx.execute(
        "UPDATE apply_decisions SET llm_refined = 1 WHERE model_name IS NOT NULL AND TRIM(model_name) != ''",
        [],
    )?;

    tx.pragma_update(None, "user_version", 27_i64)?;
    tx.commit()?;
    Ok(())
}

/// Additive migration `v38 -> v39` for `#145`:
/// - Stores deterministic baseline fields alongside Stage 2a refined fields in `apply_decisions`
///   and records `refinement_mode` (`gemini_decisions`, `direct_api`, `web_bridge`) so cache
///   lookups distinguish provider modes cleanly.
pub(crate) fn migrate_v38_to_v39(conn: &mut Connection) -> Result<(), StorageError> {
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version >= 39 {
        return Ok(());
    }
    let tx = conn.transaction()?;

    for (col, ddl) in [
        (
            "baseline_score",
            "ALTER TABLE apply_decisions ADD COLUMN baseline_score INTEGER",
        ),
        (
            "baseline_sub_scores_json",
            "ALTER TABLE apply_decisions ADD COLUMN baseline_sub_scores_json TEXT",
        ),
        (
            "baseline_score_tier",
            "ALTER TABLE apply_decisions ADD COLUMN baseline_score_tier TEXT",
        ),
        (
            "baseline_decision",
            "ALTER TABLE apply_decisions ADD COLUMN baseline_decision TEXT",
        ),
        (
            "refinement_mode",
            "ALTER TABLE apply_decisions ADD COLUMN refinement_mode TEXT",
        ),
    ] {
        crate::ensure_column(&tx, "apply_decisions", col, ddl)?;
    }

    tx.pragma_update(None, "user_version", 39_i64)?;
    tx.commit()?;
    Ok(())
}

/// Additive migration `v42 -> v43` for the Settings redesign:
/// Splits `apply_policies.global_paused` into 4 independent pause flags:
/// - `pause_job_scoring`
/// - `pause_draft_regeneration`
/// - `pause_prefill_handoff`
/// - `pause_auto_apply_on_arrival`
///
/// Existing databases with `global_paused = 1` turn all 4 flags on so nothing silently resumes,
/// then drop the legacy `global_paused` column.
pub(crate) fn migrate_v42_to_v43(conn: &mut Connection) -> Result<(), StorageError> {
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version >= 43 {
        return Ok(());
    }
    let tx = conn.transaction()?;

    for (col, ddl) in [
        (
            "pause_job_scoring",
            "ALTER TABLE apply_policies ADD COLUMN pause_job_scoring INTEGER NOT NULL DEFAULT 0",
        ),
        (
            "pause_draft_regeneration",
            "ALTER TABLE apply_policies ADD COLUMN pause_draft_regeneration INTEGER NOT NULL DEFAULT 0",
        ),
        (
            "pause_prefill_handoff",
            "ALTER TABLE apply_policies ADD COLUMN pause_prefill_handoff INTEGER NOT NULL DEFAULT 0",
        ),
        (
            "pause_auto_apply_on_arrival",
            "ALTER TABLE apply_policies ADD COLUMN pause_auto_apply_on_arrival INTEGER NOT NULL DEFAULT 0",
        ),
    ] {
        crate::ensure_column(&tx, "apply_policies", col, ddl)?;
    }

    let has_legacy_col: bool = {
        let mut stmt = tx.prepare("PRAGMA table_info(apply_policies)")?;
        stmt.query_map([], |r| r.get::<_, String>(1))?
            .collect::<Result<Vec<_>, _>>()?
            .iter()
            .any(|name| name.eq_ignore_ascii_case("global_paused"))
    };
    if has_legacy_col {
        tx.execute(
            "UPDATE apply_policies SET
                pause_job_scoring = 1,
                pause_draft_regeneration = 1,
                pause_prefill_handoff = 1,
                pause_auto_apply_on_arrival = 1
             WHERE global_paused != 0",
            [],
        )?;
        tx.execute("ALTER TABLE apply_policies DROP COLUMN global_paused", [])?;
    }

    tx.pragma_update(None, "user_version", 43_i64)?;
    tx.commit()?;
    Ok(())
}

impl DesktopStore {
    // --- Lazy client profile cache (`client_profiles_cache`) ---

    fn get_cached_client_profile(
        &self,
        platform: Platform,
        client_id: &str,
    ) -> Result<Option<CachedClientProfile>, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.query_row(
            "SELECT platform, client_id, profile_json, status, last_http_status,
                    fetched_at, expires_at, error_message
             FROM client_profiles_cache
             WHERE platform = ?1 AND client_id = ?2",
            params![platform.as_str(), client_id.trim()],
            row_to_cached_profile,
        )
        .optional()
        .map_err(StorageError::from)
    }

    pub fn get_fresh_client_profile(
        &self,
        platform: Platform,
        client_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<CachedClientProfile>, StorageError> {
        let Some(entry) = self.get_cached_client_profile(platform, client_id)? else {
            return Ok(None);
        };
        Ok(entry.is_fresh(now).then_some(entry))
    }

    pub fn upsert_cached_client_profile(
        &self,
        entry: &CachedClientProfile,
    ) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let profile_json = entry
            .profile
            .as_ref()
            .and_then(ClientMetrics::to_json_if_non_empty);
        let fetched = format_utc_secs(truncate_utc_secs(entry.fetched_at));
        let expires = format_utc_secs(truncate_utc_secs(entry.expires_at));
        conn.execute(
            "INSERT INTO client_profiles_cache (
                platform, client_id, profile_json, status, last_http_status,
                fetched_at, expires_at, error_message
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(platform, client_id) DO UPDATE SET
                profile_json = excluded.profile_json,
                status = excluded.status,
                last_http_status = excluded.last_http_status,
                fetched_at = excluded.fetched_at,
                expires_at = excluded.expires_at,
                error_message = excluded.error_message",
            params![
                entry.platform.as_str(),
                entry.client_id.trim(),
                profile_json,
                entry.status.as_str(),
                entry.last_http_status.map(i64::from),
                fetched,
                expires,
                entry.error_message,
            ],
        )?;
        Ok(())
    }

    // --- Freelancer profile (global hard-gate fields ONLY — zero `bio`) ---

    pub fn get_freelancer_profile(&self) -> Result<FreelancerProfile, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        get_freelancer_profile_conn(&conn)
    }

    pub fn save_freelancer_profile(
        &self,
        profile: &FreelancerProfile,
        now: DateTime<Utc>,
    ) -> Result<FreelancerProfile, StorageError> {
        if let (Some(lo), Some(hi)) = (profile.min_budget, profile.max_budget)
            && lo > hi
        {
            return Err(StorageError::Validation(
                "Minimum budget cannot exceed maximum budget.".into(),
            ));
        }
        if let Some(lo) = profile.min_budget
            && (!lo.is_finite() || lo < 0.0)
        {
            return Err(StorageError::Validation(
                "Minimum budget must be a non-negative number.".into(),
            ));
        }
        if let Some(hi) = profile.max_budget
            && (!hi.is_finite() || hi <= 0.0)
        {
            return Err(StorageError::Validation(
                "Maximum budget must be positive.".into(),
            ));
        }
        if let (Some(lo), Some(hi)) = (profile.min_delivery_days, profile.max_delivery_days)
            && lo > hi
        {
            return Err(StorageError::Validation(
                "Minimum delivery days cannot exceed maximum delivery days.".into(),
            ));
        }

        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let tx = conn.transaction()?;
        let cur_ver: i64 = tx.query_row(
            "SELECT profile_version FROM freelancer_profile WHERE id = 1",
            [],
            |r| r.get(0),
        )?;
        let next_ver = cur_ver.saturating_add(1);
        let ts = truncate_utc_secs(now);
        let ts_str = format_utc_secs(ts);

        let skills_json = serde_json::to_string(&profile.target_skills)?;
        let langs_json = serde_json::to_string(&profile.preferred_languages)?;
        let khamsat_json = serde_json::to_string(&profile.khamsat_categories)?;
        let excl_json = serde_json::to_string(&profile.hard_exclusions)?;

        tx.execute(
            "UPDATE freelancer_profile SET
                min_budget = ?1,
                max_budget = ?2,
                min_delivery_days = ?3,
                max_delivery_days = ?4,
                target_skills_json = ?5,
                preferred_languages_json = ?6,
                available = ?7,
                active_project_cap = ?8,
                khamsat_categories_json = ?9,
                hard_exclusions_json = ?10,
                profile_version = ?11,
                updated_at = ?12
             WHERE id = 1",
            params![
                profile.min_budget,
                profile.max_budget,
                profile.min_delivery_days.map(i64::from),
                profile.max_delivery_days.map(i64::from),
                skills_json,
                langs_json,
                i64::from(profile.available),
                i64::from(profile.active_project_cap.max(1)),
                khamsat_json,
                excl_json,
                next_ver,
                ts_str,
            ],
        )?;
        tx.commit()?;

        let mut saved = profile.clone();
        saved.active_project_cap = saved.active_project_cap.max(1);
        saved.profile_version = next_ver;
        saved.updated_at = ts;
        Ok(saved)
    }

    // --- Prefill-only apply policies (`apply_policies`) ---

    pub fn get_apply_policy(&self) -> Result<ApplyPolicy, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        get_apply_policy_conn(&conn)
    }

    pub fn save_apply_policy(
        &self,
        policy: &ApplyPolicy,
        now: DateTime<Utc>,
    ) -> Result<ApplyPolicy, StorageError> {
        if policy.min_llm_score > 100
            || policy.draft_threshold > 100
            || policy.high_score_threshold > 100
            || policy.mid_score_threshold > 100
        {
            return Err(StorageError::Validation(
                "Score thresholds must be between 0 and 100.".into(),
            ));
        }
        if policy.mid_score_threshold > policy.high_score_threshold {
            return Err(StorageError::Validation(
                "Mid score threshold cannot exceed High score threshold.".into(),
            ));
        }
        if policy.weight_client_trust > 100 || policy.weight_fit > 100 || policy.weight_budget > 100
        {
            return Err(StorageError::Validation(
                "Sub-score weights must be between 0 and 100.".into(),
            ));
        }
        if !policy.min_hiring_rate.is_finite() || !(0.0..=100.0).contains(&policy.min_hiring_rate) {
            return Err(StorageError::Validation(
                "Minimum hiring rate must be between 0 and 100.".into(),
            ));
        }

        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let tx = conn.transaction()?;
        let cur_ver: i64 = tx.query_row(
            "SELECT rules_version FROM apply_policies WHERE id = 1",
            [],
            |r| r.get(0),
        )?;
        let next_ver = cur_ver.saturating_add(1);
        let ts = truncate_utc_secs(now);
        let ts_str = format_utc_secs(ts);

        tx.execute(
            "UPDATE apply_policies SET
                rules_version = ?1,
                min_llm_score = ?2,
                draft_threshold = ?3,
                high_score_threshold = ?4,
                mid_score_threshold = ?5,
                weight_client_trust = ?6,
                weight_fit = ?7,
                weight_budget = ?8,
                credit_floor = ?9,
                active_project_limit = ?10,
                daily_cap_cairo = ?11,
                cooldown_base_secs = ?12,
                min_hiring_rate = ?13,
                min_account_age_days = ?14,
                max_open_projects = ?15,
                max_in_progress_projects = ?16,
                max_ongoing_communications = ?17,
                max_offers = ?18,
                allow_new_client_metrics = ?19,
                allow_missing_client_metrics = ?20,
                allow_missing_budget = ?21,
                system_prompt_id = ?22,
                style_example_limit = ?23,
                max_example_chars = ?24,
                quota_stale_hours = ?25,
                enforce_account_guardrails = ?26,
                pause_job_scoring = ?27,
                pause_draft_regeneration = ?28,
                pause_prefill_handoff = ?29,
                pause_auto_apply_on_arrival = ?30,
                pause_reason = ?31,
                updated_at = ?32
             WHERE id = 1",
            params![
                next_ver,
                i64::from(policy.min_llm_score),
                i64::from(policy.draft_threshold),
                i64::from(policy.high_score_threshold),
                i64::from(policy.mid_score_threshold),
                i64::from(policy.weight_client_trust),
                i64::from(policy.weight_fit),
                i64::from(policy.weight_budget),
                i64::from(policy.credit_floor),
                i64::from(policy.active_project_limit.max(1)),
                i64::from(policy.daily_cap_cairo),
                i64::from(policy.cooldown_base_secs),
                policy.min_hiring_rate,
                i64::from(policy.min_account_age_days),
                policy.max_open_projects.map(i64::from),
                policy.max_in_progress_projects.map(i64::from),
                policy.max_ongoing_communications.map(i64::from),
                policy.max_offers.map(i64::from),
                i64::from(policy.allow_new_client_metrics),
                i64::from(policy.allow_missing_client_metrics),
                i64::from(policy.allow_missing_budget),
                policy.system_prompt_id,
                i64::from(policy.style_example_limit.clamp(1, 10)),
                policy.max_example_chars.clamp(500, 20_000) as i64,
                i64::from(policy.quota_stale_hours),
                i64::from(policy.enforce_account_guardrails),
                i64::from(policy.pause_job_scoring),
                i64::from(policy.pause_draft_regeneration),
                i64::from(policy.pause_prefill_handoff),
                i64::from(policy.pause_auto_apply_on_arrival),
                policy.pause_reason,
                ts_str,
            ],
        )?;
        tx.commit()?;

        let mut saved = policy.clone();
        saved.rules_version = next_ver;
        saved.active_project_limit = saved.active_project_limit.max(1);
        saved.style_example_limit = saved.style_example_limit.clamp(1, 10);
        saved.max_example_chars = saved.max_example_chars.clamp(500, 20_000);
        saved.updated_at = ts;
        Ok(saved)
    }

    /// Sets all 4 independent workflow pause flags together without bumping `rules_version`,
    /// preserving Stage 2a decision caches.
    pub fn set_apply_policy_paused(
        &self,
        paused: bool,
        reason: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<ApplyPolicy, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let ts_str = format_utc_secs(truncate_utc_secs(now));
        let clean_reason = if paused {
            reason
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
        } else {
            None
        };
        conn.execute(
            "UPDATE apply_policies SET
                pause_job_scoring = ?1,
                pause_draft_regeneration = ?1,
                pause_prefill_handoff = ?1,
                pause_auto_apply_on_arrival = ?1,
                pause_reason = ?2,
                updated_at = ?3
             WHERE id = 1",
            params![i64::from(paused), clean_reason, ts_str],
        )?;
        get_apply_policy_conn(&conn)
    }

    /// Updates all 4 independent workflow pause flags individually without bumping `rules_version`.
    pub fn set_apply_policy_pause_flags(
        &self,
        pause_job_scoring: bool,
        pause_draft_regeneration: bool,
        pause_prefill_handoff: bool,
        pause_auto_apply_on_arrival: bool,
        reason: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<ApplyPolicy, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let ts_str = format_utc_secs(truncate_utc_secs(now));
        let any_paused = pause_job_scoring
            || pause_draft_regeneration
            || pause_prefill_handoff
            || pause_auto_apply_on_arrival;
        let clean_reason = if any_paused {
            reason
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
        } else {
            None
        };
        conn.execute(
            "UPDATE apply_policies SET
                pause_job_scoring = ?1,
                pause_draft_regeneration = ?2,
                pause_prefill_handoff = ?3,
                pause_auto_apply_on_arrival = ?4,
                pause_reason = ?5,
                updated_at = ?6
             WHERE id = 1",
            params![
                i64::from(pause_job_scoring),
                i64::from(pause_draft_regeneration),
                i64::from(pause_prefill_handoff),
                i64::from(pause_auto_apply_on_arrival),
                clean_reason,
                ts_str,
            ],
        )?;
        get_apply_policy_conn(&conn)
    }

    /// Updates global auto-submit mode and optional minimum score threshold without bumping
    /// `rules_version`, preserving Stage 2a decision caches (`#166`).
    pub fn set_auto_submit_settings(
        &self,
        mode: radar_core::AutoSubmitMode,
        min_score: Option<u8>,
        now: DateTime<Utc>,
    ) -> Result<ApplyPolicy, StorageError> {
        if let Some(sc) = min_score
            && sc > 100
        {
            return Err(StorageError::Validation(
                "Auto-submit minimum score must be between 0 and 100.".into(),
            ));
        }
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let ts_str = format_utc_secs(truncate_utc_secs(now));
        conn.execute(
            "UPDATE apply_policies SET auto_submit_mode = ?1, auto_submit_min_score = ?2, updated_at = ?3 WHERE id = 1",
            params![mode.as_str(), min_score.map(i64::from), ts_str],
        )?;
        get_apply_policy_conn(&conn)
    }

    /// Updates global arrival auto-apply toggle and quiet-hours opt-in without bumping
    /// `rules_version`, preserving Stage 2a decision caches (`#167`).
    pub fn set_auto_apply_settings(
        &self,
        enabled: bool,
        respect_quiet_hours: bool,
        now: DateTime<Utc>,
    ) -> Result<ApplyPolicy, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let ts_str = format_utc_secs(truncate_utc_secs(now));
        conn.execute(
            "UPDATE apply_policies SET auto_apply_on_arrival_enabled = ?1, auto_apply_respect_quiet_hours = ?2, updated_at = ?3 WHERE id = 1",
            params![i64::from(enabled), i64::from(respect_quiet_hours), ts_str],
        )?;
        get_apply_policy_conn(&conn)
    }

    // --- Reuse `#13` `proposal_sync_state` for manual / DOM-readback account quota ---

    pub fn update_account_quota_readback(
        &self,
        platform: Platform,
        available_bids: Option<u32>,
        active_projects_count: Option<u32>,
        observed_at: DateTime<Utc>,
    ) -> Result<ProposalSyncState, StorageError> {
        let ts = format_utc_secs(truncate_utc_secs(observed_at));
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "INSERT OR IGNORE INTO proposal_sync_state (platform, auth_status) VALUES (?1, 'not_connected')",
            params![platform.as_str()],
        )?;
        conn.execute(
            "UPDATE proposal_sync_state SET
                available_bids = COALESCE(?1, available_bids),
                active_projects_count = CASE
                    WHEN active_projects_is_manual != 0 THEN active_projects_count
                    ELSE COALESCE(?2, active_projects_count)
                END,
                quota_fetched_at = ?3,
                quota_warning = NULL
             WHERE platform = ?4",
            params![
                available_bids.map(i64::from),
                active_projects_count.map(i64::from),
                ts,
                platform.as_str(),
            ],
        )?;
        crate::proposal_store::get_proposal_sync_state_conn(&conn, platform)
    }

    /// Manually overrides saved account quota fields (`available_bids` and/or `active_projects_count`).
    /// Sets `active_projects_is_manual = 1` when `active_projects_count` is provided so subsequent
    /// syncs and automatic derivation never overwrite the user's explicit override.
    pub fn set_manual_account_quota(
        &self,
        platform: Platform,
        available_bids: Option<u32>,
        active_projects_count: Option<u32>,
        observed_at: DateTime<Utc>,
    ) -> Result<ProposalSyncState, StorageError> {
        let ts = format_utc_secs(truncate_utc_secs(observed_at));
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.execute(
            "INSERT OR IGNORE INTO proposal_sync_state (platform, auth_status) VALUES (?1, 'not_connected')",
            params![platform.as_str()],
        )?;
        conn.execute(
            "UPDATE proposal_sync_state SET
                available_bids = COALESCE(?1, available_bids),
                active_projects_count = COALESCE(?2, active_projects_count),
                active_projects_is_manual = CASE
                    WHEN ?2 IS NOT NULL THEN 1
                    ELSE active_projects_is_manual
                END,
                quota_fetched_at = ?3,
                quota_warning = NULL
             WHERE platform = ?4",
            params![
                available_bids.map(i64::from),
                active_projects_count.map(i64::from),
                ts,
                platform.as_str(),
            ],
        )?;
        crate::proposal_store::get_proposal_sync_state_conn(&conn, platform)
    }

    /// Counts unique submitted proposals and prefilled drafts for `platform` in `now`'s
    /// `Africa/Cairo` calendar day (DST-safe via `cairo_day_bounds_utc`), deduplicating by job
    /// so an auto-submitted draft and its synced `proposals` row count as `1`, not `2` (`#166`).
    pub fn count_cairo_day_actions(
        &self,
        platform: Platform,
        now: DateTime<Utc>,
    ) -> Result<u32, StorageError> {
        let Some((start, end)) = cairo_day_bounds_utc(now) else {
            return Ok(0);
        };
        let start_s = format_utc_secs(start);
        let end_s = format_utc_secs(end);
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let total: i64 = conn
            .prepare_cached(
                "SELECT COUNT(*) FROM (
                    SELECT COALESCE(
                        NULLIF(TRIM(external_job_id), ''),
                        (SELECT external_id FROM jobs WHERE id = proposals.job_id),
                        'p:' || id
                    ) AS action_key
                    FROM proposals
                    WHERE platform = ?1 AND submitted_at IS NOT NULL
                      AND submitted_at >= ?2 AND submitted_at < ?3
                    UNION
                    SELECT COALESCE(
                        NULLIF(TRIM(external_job_id), ''),
                        (SELECT external_id FROM jobs WHERE id = drafts.job_id),
                        'd:' || id
                    ) AS action_key
                    FROM drafts
                    WHERE platform = ?1 AND status = 'prefilled'
                      AND updated_at >= ?2 AND updated_at < ?3
                )",
            )?
            .query_row(params![platform.as_str(), start_s, end_s], |r| r.get(0))?;
        Ok(total.max(0) as u32)
    }

    /// Returns the most recent submission or prefill timestamp on `platform` for cooldown enforcement.
    pub fn latest_platform_action_at(
        &self,
        platform: Platform,
    ) -> Result<Option<DateTime<Utc>>, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let (latest_prop, latest_prefill): (Option<DateTime<Utc>>, Option<DateTime<Utc>>) = conn
            .prepare_cached(
                "SELECT
                    (SELECT MAX(submitted_at) FROM proposals WHERE platform = ?1),
                    (SELECT MAX(updated_at) FROM drafts WHERE platform = ?1 AND status = 'prefilled')",
            )?
            .query_row(params![platform.as_str()], |r| {
                Ok((crate::col_dt(r, 0)?, crate::col_dt(r, 1)?))
            })?;
        Ok(match (latest_prop, latest_prefill) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        })
    }

    // --- Stage 1 + Stage 2a cached decisions (`apply_decisions`) ---

    #[allow(clippy::too_many_arguments)]
    pub fn get_cached_apply_decision(
        &self,
        job_id: i64,
        rules_version: i64,
        profile_version: i64,
        job_content_hash: &str,
        model_name: &str,
        thinking_level: Option<ThinkingLevel>,
        refinement_mode: EstimateExecutionMode,
    ) -> Result<Option<ApplyDecisionRecord>, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.query_row(
            "SELECT id, job_id, rules_version, profile_version, stage1_passed, gate_failures_json,
                    score, sub_scores_json, score_tier, decision, rationale, top_reasons_json,
                    risk_flags_json, suggested_bid, suggested_days, model_name, job_content_hash,
                    thinking_level, llm_refined, evaluated_at,
                    baseline_score, baseline_sub_scores_json, baseline_score_tier,
                    baseline_decision, refinement_mode
             FROM apply_decisions
             WHERE job_id = ?1
               AND rules_version = ?2
               AND profile_version = ?3
               AND job_content_hash = ?4
               AND model_name = ?5
               AND COALESCE(thinking_level, '') = ?6
               AND COALESCE(refinement_mode, '') = ?7
               AND llm_refined = 1",
            params![
                job_id,
                rules_version,
                profile_version,
                job_content_hash,
                model_name,
                thinking_level.map(ThinkingLevel::as_str).unwrap_or(""),
                refinement_mode.as_str(),
            ],
            row_to_decision,
        )
        .optional()
        .map_err(StorageError::from)
    }

    pub fn get_cached_static_apply_decision(
        &self,
        job_id: i64,
        rules_version: i64,
        profile_version: i64,
        job_content_hash: &str,
    ) -> Result<Option<ApplyDecisionRecord>, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        conn.query_row(
            "SELECT id, job_id, rules_version, profile_version, stage1_passed, gate_failures_json,
                    score, sub_scores_json, score_tier, decision, rationale, top_reasons_json,
                    risk_flags_json, suggested_bid, suggested_days, model_name, job_content_hash,
                    thinking_level, llm_refined, evaluated_at,
                    baseline_score, baseline_sub_scores_json, baseline_score_tier,
                    baseline_decision, refinement_mode
             FROM apply_decisions
             WHERE job_id = ?1
               AND rules_version = ?2
               AND profile_version = ?3
               AND job_content_hash = ?4",
            params![job_id, rules_version, profile_version, job_content_hash],
            row_to_decision,
        )
        .optional()
        .map_err(StorageError::from)
    }

    pub fn list_latest_apply_decisions(
        &self,
    ) -> Result<BTreeMap<i64, ApplyDecisionRecord>, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        // Filter latest decision per `job_id` in SQL so superseded historical rows are never
        // fetched or JSON-deserialized.
        let mut stmt = conn.prepare_cached(
            "WITH ranked AS (
                 SELECT id, job_id, rules_version, profile_version, stage1_passed,
                        gate_failures_json, score, sub_scores_json, score_tier, decision,
                        rationale, top_reasons_json, risk_flags_json, suggested_bid,
                        suggested_days, model_name, job_content_hash, thinking_level,
                        llm_refined, evaluated_at,
                        baseline_score, baseline_sub_scores_json, baseline_score_tier,
                        baseline_decision, refinement_mode,
                        ROW_NUMBER() OVER (
                            PARTITION BY job_id
                            ORDER BY evaluated_at DESC, id DESC
                        ) AS rn
                 FROM apply_decisions
             )
             SELECT id, job_id, rules_version, profile_version, stage1_passed,
                    gate_failures_json, score, sub_scores_json, score_tier, decision,
                    rationale, top_reasons_json, risk_flags_json, suggested_bid,
                    suggested_days, model_name, job_content_hash, thinking_level,
                    llm_refined, evaluated_at,
                    baseline_score, baseline_sub_scores_json, baseline_score_tier,
                    baseline_decision, refinement_mode
             FROM ranked
             WHERE rn = 1",
        )?;
        let rows = stmt.query_map([], row_to_decision)?;
        let mut map = BTreeMap::new();
        for row in rows {
            let rec = row?;
            map.insert(rec.job_id, rec);
        }
        Ok(map)
    }

    pub fn upsert_apply_decision(
        &self,
        rec: &ApplyDecisionRecord,
    ) -> Result<ApplyDecisionRecord, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let gate_json = serde_json::to_string(&rec.gate_failures)?;
        let sub_json = rec
            .sub_scores
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        let tier_str = rec.score_tier.map(ScoreTier::as_str);
        let top_reasons_json = serde_json::to_string(&rec.top_reasons)?;
        let risk_json = serde_json::to_string(&rec.risk_flags)?;
        let evaluated_ts = truncate_utc_secs(rec.evaluated_at);
        let evaluated_str = format_utc_secs(evaluated_ts);
        let thinking_str = rec.thinking_level.map(ThinkingLevel::as_str);
        let baseline_sub_json = rec
            .baseline_sub_scores
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        let baseline_tier_str = rec.baseline_score_tier.map(ScoreTier::as_str);
        let baseline_decision_str = rec.baseline_decision.map(ApplyDecisionKind::as_str);
        let refinement_mode_str = rec.refinement_mode.map(EstimateExecutionMode::as_str);

        let id: i64 = conn
            .prepare_cached(
                "INSERT INTO apply_decisions (
                    job_id, rules_version, profile_version, stage1_passed, gate_failures_json,
                    score, sub_scores_json, score_tier, decision, rationale, top_reasons_json,
                    risk_flags_json, suggested_bid, suggested_days, model_name, job_content_hash,
                    thinking_level, llm_refined, evaluated_at,
                    baseline_score, baseline_sub_scores_json, baseline_score_tier,
                    baseline_decision, refinement_mode
                 ) VALUES (
                    ?1, ?2, ?3, ?4, ?5,
                    ?6, ?7, ?8, ?9, ?10, ?11,
                    ?12, ?13, ?14, ?15, ?16,
                    ?17, ?18, ?19,
                    ?20, ?21, ?22,
                    ?23, ?24
                 )
                 ON CONFLICT(job_id, rules_version, profile_version) DO UPDATE SET
                    stage1_passed = excluded.stage1_passed,
                    gate_failures_json = excluded.gate_failures_json,
                    score = excluded.score,
                    sub_scores_json = excluded.sub_scores_json,
                    score_tier = excluded.score_tier,
                    decision = excluded.decision,
                    rationale = excluded.rationale,
                    top_reasons_json = excluded.top_reasons_json,
                    risk_flags_json = excluded.risk_flags_json,
                    suggested_bid = excluded.suggested_bid,
                    suggested_days = excluded.suggested_days,
                    model_name = excluded.model_name,
                    job_content_hash = excluded.job_content_hash,
                    thinking_level = excluded.thinking_level,
                    llm_refined = excluded.llm_refined,
                    evaluated_at = excluded.evaluated_at,
                    baseline_score = excluded.baseline_score,
                    baseline_sub_scores_json = excluded.baseline_sub_scores_json,
                    baseline_score_tier = excluded.baseline_score_tier,
                    baseline_decision = excluded.baseline_decision,
                    refinement_mode = excluded.refinement_mode
                 RETURNING id",
            )?
            .query_row(
                params![
                    rec.job_id,
                    rec.rules_version,
                    rec.profile_version,
                    i64::from(rec.stage1_passed),
                    gate_json,
                    rec.score.map(i64::from),
                    sub_json,
                    tier_str,
                    rec.decision.as_str(),
                    rec.rationale,
                    top_reasons_json,
                    risk_json,
                    rec.suggested_bid,
                    rec.suggested_days.map(i64::from),
                    rec.model_name,
                    rec.job_content_hash,
                    thinking_str,
                    i64::from(rec.llm_refined),
                    evaluated_str,
                    rec.baseline_score.map(i64::from),
                    baseline_sub_json,
                    baseline_tier_str,
                    baseline_decision_str,
                    refinement_mode_str,
                ],
                |r| r.get(0),
            )?;
        let mut saved = rec.clone();
        saved.id = id;
        saved.evaluated_at = evaluated_ts;
        Ok(saved)
    }

    // --- `user_edited` protection for Stage 2b drafting & regeneration ---

    /// Saves or updates a generated draft for `draft.job_id` (or `draft.id`), refusing to
    /// overwrite an existing row where `user_edited = 1` unless `allow_overwrite_user_edited` is true.
    pub fn save_or_regenerate_draft(
        &self,
        draft: &ProposalDraft,
        allow_overwrite_user_edited: bool,
        now: DateTime<Utc>,
    ) -> Result<DraftSaveOutcome, StorageError> {
        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let tx = conn.transaction()?;

        let existing: Option<(i64, bool)> = if draft.id > 0 {
            tx.query_row(
                "SELECT id, user_edited != 0 FROM drafts WHERE id = ?1",
                params![draft.id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
        } else if let Some(jid) = draft.job_id {
            tx.query_row(
                "SELECT id, user_edited != 0 FROM drafts
                 WHERE job_id = ?1 AND status IN ('draft', 'final', 'queued')
                 ORDER BY updated_at DESC, id DESC LIMIT 1",
                params![jid],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
        } else {
            None
        };

        if let Some((existing_id, was_edited)) = existing {
            if was_edited && !allow_overwrite_user_edited {
                return Ok(DraftSaveOutcome::BlockedByUserEdit {
                    existing_draft_id: existing_id,
                });
            }
            let ts = truncate_utc_secs(now);
            let ts_str = format_utc_secs(ts);
            let style_json = serde_json::to_string(&draft.style_example_ids)?;
            let flags_json = serde_json::to_string(&draft.linter_flags)?;
            tx.execute(
                "UPDATE drafts SET
                    system_prompt_id = ?1,
                    draft_text = ?2,
                    model_name = ?3,
                    execution_mode = ?4,
                    provider = ?5,
                    prompt_snapshot = ?6,
                    suggested_bid = ?7,
                    suggested_days = ?8,
                    currency = ?9,
                    error_reason = ?10,
                    user_edited = 0,
                    style_example_ids_json = ?11,
                    linter_flags_json = ?12,
                    persona_id = ?13,
                    persona_name = ?14,
                    status = ?15,
                    updated_at = ?16
                 WHERE id = ?17",
                params![
                    draft.system_prompt_id,
                    draft.draft_text,
                    draft.model_name,
                    draft.execution_mode.map(|m| m.as_str()),
                    draft.provider,
                    draft.prompt_snapshot,
                    draft.suggested_bid,
                    draft.suggested_days.map(i64::from),
                    draft.currency,
                    draft.error_reason,
                    style_json,
                    flags_json,
                    draft.persona_id,
                    draft.persona_name,
                    draft.status.as_str(),
                    ts_str,
                    existing_id,
                ],
            )?;
            tx.commit()?;
            let mut saved = draft.clone();
            saved.id = existing_id;
            saved.user_edited = false;
            saved.updated_at = ts;
            return Ok(DraftSaveOutcome::Saved(Box::new(saved)));
        }

        let ts = truncate_utc_secs(now);
        let ts_str = format_utc_secs(ts);
        let style_json = serde_json::to_string(&draft.style_example_ids)?;
        let flags_json = serde_json::to_string(&draft.linter_flags)?;
        tx.execute(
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
                draft.job_id,
                draft.platform.as_str(),
                draft.external_job_id,
                draft.system_prompt_id,
                draft.template_id,
                draft.prompt_template_id,
                draft.draft_text,
                draft.model_name,
                draft.execution_mode.map(|m| m.as_str()),
                draft.provider,
                draft.prompt_snapshot,
                draft.suggested_bid,
                draft.suggested_days.map(i64::from),
                draft.currency,
                draft.request_id,
                draft.error_reason,
                fmt_dt(draft.expires_at),
                i64::from(draft.user_edited),
                style_json,
                flags_json,
                draft.persona_id,
                draft.persona_name,
                draft.status.as_str(),
                ts_str,
            ],
        )?;
        let id = tx.last_insert_rowid();
        tx.commit()?;
        let mut saved = draft.clone();
        saved.id = id;
        saved.created_at = ts;
        saved.updated_at = ts;
        Ok(DraftSaveOutcome::Saved(Box::new(saved)))
    }

    // --- Append-only decision & prefill audit log (`apply_audit_log`) ---

    /// Appends one immutable audit row, redacting secrets and bounding prompt/response excerpts.
    pub fn append_apply_audit_log(&self, entry: &ApplyAuditEntry) -> Result<i64, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let gate_json = serde_json::to_string(&entry.gate_failure_reasons)?;
        let style_json = serde_json::to_string(&entry.style_example_ids)?;
        let flags_json = serde_json::to_string(&entry.linter_flags)?;
        let prompt_excerpt = entry
            .prompt_excerpt
            .as_deref()
            .map(|s| redact_and_bound_excerpt(s, MAX_AUDIT_EXCERPT_CHARS));
        let response_excerpt = entry
            .response_excerpt
            .as_deref()
            .map(|s| redact_and_bound_excerpt(s, MAX_AUDIT_EXCERPT_CHARS));
        let occurred = format_utc_secs(truncate_utc_secs(entry.occurred_at));

        conn.execute(
            "INSERT INTO apply_audit_log (
                job_key, stage_reached, gate_failure_reasons_json, client_metrics_snapshot_json,
                profile_version, rules_version, llm_model, score, rationale,
                prompt_excerpt, response_excerpt, system_prompt_id, style_example_ids_json,
                linter_flags_json, action_taken, credit_balance_before, credit_balance_after,
                error_code, occurred_at
             ) VALUES (
                ?1, ?2, ?3, ?4,
                ?5, ?6, ?7, ?8, ?9,
                ?10, ?11, ?12, ?13,
                ?14, ?15, ?16, ?17,
                ?18, ?19
             )",
            params![
                entry.job_key,
                entry.stage_reached,
                gate_json,
                entry.client_metrics_snapshot_json,
                entry.profile_version,
                entry.rules_version,
                entry.llm_model,
                entry.score.map(i64::from),
                entry.rationale,
                prompt_excerpt,
                response_excerpt,
                entry.system_prompt_id,
                style_json,
                flags_json,
                entry.action_taken,
                entry.credit_balance_before.map(i64::from),
                entry.credit_balance_after.map(i64::from),
                entry.error_code,
                occurred,
            ],
        )?;
        Ok(conn.last_insert_rowid())
    }

    pub fn list_apply_audit_log(&self, limit: usize) -> Result<Vec<ApplyAuditEntry>, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let cap = limit.clamp(1, 500) as i64;
        let mut stmt = conn.prepare(
            "SELECT id, job_key, stage_reached, gate_failure_reasons_json,
                    client_metrics_snapshot_json, profile_version, rules_version,
                    llm_model, score, rationale, prompt_excerpt, response_excerpt,
                    system_prompt_id, style_example_ids_json, linter_flags_json,
                    action_taken, credit_balance_before, credit_balance_after,
                    error_code, occurred_at
             FROM apply_audit_log
             ORDER BY occurred_at DESC, id DESC
             LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![cap], row_to_audit_entry)?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(StorageError::from)
    }

    /// Lists recent automation audit entries (`stage_reached IN ('auto_submit', 'auto_apply_arrival')`)
    /// newest-first (`#166`, `#167`).
    pub fn list_automation_audit_log(
        &self,
        limit: usize,
    ) -> Result<Vec<ApplyAuditEntry>, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let cap = limit.clamp(1, 200) as i64;
        let mut stmt = conn.prepare(
            "SELECT id, job_key, stage_reached, gate_failure_reasons_json,
                    client_metrics_snapshot_json, profile_version, rules_version,
                    llm_model, score, rationale, prompt_excerpt, response_excerpt,
                    system_prompt_id, style_example_ids_json, linter_flags_json,
                    action_taken, credit_balance_before, credit_balance_after,
                    error_code, occurred_at
             FROM apply_audit_log
             WHERE stage_reached IN (?1, ?2)
             ORDER BY occurred_at DESC, id DESC
             LIMIT ?3",
        )?;
        let rows = stmt.query_map(
            params![
                radar_core::AUTO_SUBMIT_AUDIT_STAGE,
                radar_core::AUTO_APPLY_ARRIVAL_AUDIT_STAGE,
                cap
            ],
            row_to_audit_entry,
        )?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(StorageError::from)
    }
}

fn get_freelancer_profile_conn(conn: &Connection) -> Result<FreelancerProfile, StorageError> {
    conn.query_row(
        "SELECT min_budget, max_budget, min_delivery_days, max_delivery_days,
                target_skills_json, preferred_languages_json, available, active_project_cap,
                khamsat_categories_json, hard_exclusions_json, profile_version, updated_at
         FROM freelancer_profile WHERE id = 1",
        [],
        |r| {
            let min_d: Option<i64> = r.get(2)?;
            let max_d: Option<i64> = r.get(3)?;
            let skills_json: String = r.get(4)?;
            let langs_json: String = r.get(5)?;
            let cap: i64 = r.get(7)?;
            let khamsat_json: String = r.get(8)?;
            let excl_json: String = r.get(9)?;
            let updated_raw: String = r.get(11)?;
            Ok(FreelancerProfile {
                min_budget: r.get(0)?,
                max_budget: r.get(1)?,
                min_delivery_days: min_d.and_then(|v| u32::try_from(v).ok()),
                max_delivery_days: max_d.and_then(|v| u32::try_from(v).ok()),
                target_skills: serde_json::from_str(&skills_json).unwrap_or_default(),
                preferred_languages: serde_json::from_str(&langs_json).unwrap_or_default(),
                available: r.get::<_, i64>(6)? != 0,
                active_project_cap: u32::try_from(cap.max(1)).unwrap_or(3),
                khamsat_categories: serde_json::from_str(&khamsat_json).unwrap_or_default(),
                hard_exclusions: serde_json::from_str(&excl_json).unwrap_or_default(),
                profile_version: r.get(10)?,
                updated_at: parse_dt(Some(updated_raw)).unwrap_or_else(Utc::now),
            })
        },
    )
    .map_err(StorageError::from)
}

pub(crate) fn get_apply_policy_conn(conn: &Connection) -> Result<ApplyPolicy, StorageError> {
    conn.query_row(
        "SELECT rules_version, min_llm_score, draft_threshold,
                high_score_threshold, mid_score_threshold,
                weight_client_trust, weight_fit, weight_budget,
                credit_floor, active_project_limit, daily_cap_cairo, cooldown_base_secs,
                min_hiring_rate, min_account_age_days,
                max_open_projects, max_in_progress_projects, max_ongoing_communications,
                max_offers, allow_new_client_metrics, allow_missing_client_metrics,
                allow_missing_budget, system_prompt_id, style_example_limit,
                max_example_chars, quota_stale_hours, enforce_account_guardrails,
                pause_job_scoring, pause_draft_regeneration, pause_prefill_handoff,
                pause_auto_apply_on_arrival, pause_reason, auto_submit_mode, auto_submit_min_score,
                auto_apply_on_arrival_enabled, auto_apply_respect_quiet_hours, updated_at
         FROM apply_policies WHERE id = 1",
        [],
        |r| {
            let min_score: i64 = r.get(1)?;
            let draft_thr: i64 = r.get(2)?;
            let high_thr: i64 = r.get(3)?;
            let mid_thr: i64 = r.get(4)?;
            let w_trust: i64 = r.get(5)?;
            let w_fit: i64 = r.get(6)?;
            let w_budget: i64 = r.get(7)?;
            let credit_floor: i64 = r.get(8)?;
            let active_limit: i64 = r.get(9)?;
            let daily_cap: i64 = r.get(10)?;
            let cooldown: i64 = r.get(11)?;
            let min_age: i64 = r.get(13)?;
            let max_open: Option<i64> = r.get(14)?;
            let max_inp: Option<i64> = r.get(15)?;
            let max_comms: Option<i64> = r.get(16)?;
            let max_offers: Option<i64> = r.get(17)?;
            let ex_limit: i64 = r.get(22)?;
            let ex_chars: i64 = r.get(23)?;
            let stale_h: i64 = r.get(24)?;
            let auto_submit_mode_raw: String = r.get(31)?;
            let auto_submit_min_score_raw: Option<i64> = r.get(32)?;
            let auto_apply_enabled: bool = r.get::<_, i64>(33)? != 0;
            let auto_apply_respect_quiet: bool = r.get::<_, i64>(34)? != 0;
            let updated_raw: String = r.get(35)?;
            let high_u8 =
                u8::try_from(high_thr.clamp(0, 100)).unwrap_or(DEFAULT_HIGH_SCORE_THRESHOLD);
            let mid_u8 = u8::try_from(mid_thr.clamp(0, i64::from(high_u8)))
                .unwrap_or(DEFAULT_MID_SCORE_THRESHOLD.min(high_u8));
            Ok(ApplyPolicy {
                rules_version: r.get(0)?,
                min_llm_score: u8::try_from(min_score.clamp(0, 100)).unwrap_or(80),
                draft_threshold: u8::try_from(draft_thr.clamp(0, 100)).unwrap_or(65),
                high_score_threshold: high_u8,
                mid_score_threshold: mid_u8,
                weight_client_trust: u8::try_from(w_trust.clamp(0, 100))
                    .unwrap_or(DEFAULT_WEIGHT_CLIENT_TRUST),
                weight_fit: u8::try_from(w_fit.clamp(0, 100)).unwrap_or(DEFAULT_WEIGHT_FIT),
                weight_budget: u8::try_from(w_budget.clamp(0, 100))
                    .unwrap_or(DEFAULT_WEIGHT_BUDGET),
                credit_floor: u32::try_from(credit_floor.max(0)).unwrap_or(5),
                active_project_limit: u32::try_from(active_limit.max(1)).unwrap_or(3),
                daily_cap_cairo: u32::try_from(daily_cap.max(0)).unwrap_or(3),
                cooldown_base_secs: u32::try_from(cooldown.max(0)).unwrap_or(180),
                min_hiring_rate: r.get(12)?,
                min_account_age_days: u32::try_from(min_age.max(0)).unwrap_or(30),
                max_open_projects: max_open.and_then(|v| u32::try_from(v).ok()),
                max_in_progress_projects: max_inp.and_then(|v| u32::try_from(v).ok()),
                max_ongoing_communications: max_comms.and_then(|v| u32::try_from(v).ok()),
                max_offers: max_offers.and_then(|v| u32::try_from(v).ok()),
                allow_new_client_metrics: r.get::<_, i64>(18)? != 0,
                allow_missing_client_metrics: r.get::<_, i64>(19)? != 0,
                allow_missing_budget: r.get::<_, i64>(20)? != 0,
                system_prompt_id: r.get(21)?,
                style_example_limit: u32::try_from(ex_limit.clamp(1, 10)).unwrap_or(3),
                max_example_chars: usize::try_from(ex_chars.clamp(500, 20_000)).unwrap_or(6000),
                quota_stale_hours: u32::try_from(stale_h.max(0)).unwrap_or(24),
                enforce_account_guardrails: r.get::<_, i64>(25)? != 0,
                pause_job_scoring: r.get::<_, i64>(26)? != 0,
                pause_draft_regeneration: r.get::<_, i64>(27)? != 0,
                pause_prefill_handoff: r.get::<_, i64>(28)? != 0,
                pause_auto_apply_on_arrival: r.get::<_, i64>(29)? != 0,
                pause_reason: r.get(30)?,
                auto_submit_mode: radar_core::AutoSubmitMode::from_str(&auto_submit_mode_raw)
                    .unwrap_or_default(),
                auto_submit_min_score: auto_submit_min_score_raw
                    .and_then(|v| u8::try_from(v.clamp(0, 100)).ok()),
                auto_apply_on_arrival_enabled: auto_apply_enabled,
                auto_apply_respect_quiet_hours: auto_apply_respect_quiet,
                updated_at: parse_dt(Some(updated_raw)).unwrap_or_else(Utc::now),
            })
        },
    )
    .map_err(StorageError::from)
}

pub(crate) fn update_score_bands_and_weights_conn(
    conn: &Connection,
    high_score_threshold: u8,
    mid_score_threshold: u8,
    weight_client_trust: u8,
    weight_fit: u8,
    weight_budget: u8,
    now: DateTime<Utc>,
) -> Result<(), StorageError> {
    let cur = get_apply_policy_conn(conn)?;
    let high = high_score_threshold.min(100);
    let mid = mid_score_threshold.min(high);
    let wt = weight_client_trust.min(100);
    let wf = weight_fit.min(100);
    let wb = weight_budget.min(100);
    let changed = cur.high_score_threshold != high
        || cur.mid_score_threshold != mid
        || cur.weight_client_trust != wt
        || cur.weight_fit != wf
        || cur.weight_budget != wb;
    let next_ver = if changed {
        cur.rules_version.saturating_add(1)
    } else {
        cur.rules_version
    };
    let ts_str = format_utc_secs(truncate_utc_secs(now));
    conn.execute(
        "UPDATE apply_policies SET
            rules_version = ?1,
            high_score_threshold = ?2,
            mid_score_threshold = ?3,
            weight_client_trust = ?4,
            weight_fit = ?5,
            weight_budget = ?6,
            updated_at = ?7
         WHERE id = 1",
        params![
            next_ver,
            i64::from(high),
            i64::from(mid),
            i64::from(wt),
            i64::from(wf),
            i64::from(wb),
            ts_str,
        ],
    )?;
    Ok(())
}

fn row_to_cached_profile(r: &rusqlite::Row<'_>) -> rusqlite::Result<CachedClientProfile> {
    let plat_raw: String = r.get(0)?;
    let profile_json: Option<String> = r.get(2)?;
    let status_raw: String = r.get(3)?;
    let http_status: Option<i64> = r.get(4)?;
    let fetched_raw: String = r.get(5)?;
    let expires_raw: String = r.get(6)?;
    Ok(CachedClientProfile {
        platform: Platform::from_str(&plat_raw).unwrap_or(Platform::Mostaql),
        client_id: r.get(1)?,
        profile: profile_json
            .as_deref()
            .and_then(ClientMetrics::from_json_str),
        status: ClientProfileCacheStatus::from_str(&status_raw)
            .unwrap_or(ClientProfileCacheStatus::Error),
        last_http_status: http_status.and_then(|v| u16::try_from(v).ok()),
        fetched_at: parse_dt(Some(fetched_raw)).unwrap_or_else(Utc::now),
        expires_at: parse_dt(Some(expires_raw)).unwrap_or_else(Utc::now),
        error_message: r.get(7)?,
    })
}

fn row_to_decision(r: &rusqlite::Row<'_>) -> rusqlite::Result<ApplyDecisionRecord> {
    let gate_json = crate::col_str(r, 5)?;
    let score: Option<i64> = r.get(6)?;
    let sub_json = crate::col_opt_str(r, 7)?;
    let tier_raw = crate::col_opt_str(r, 8)?;
    let decision_raw = crate::col_str(r, 9)?;
    let top_reasons_json = crate::col_str(r, 11)?;
    let risk_json = crate::col_str(r, 12)?;
    let days: Option<i64> = r.get(14)?;
    let thinking_raw = crate::col_opt_str(r, 17)?;
    let llm_refined = r.get::<_, i64>(18)? != 0;
    let baseline_score: Option<i64> = r.get(20)?;
    let baseline_sub_json = crate::col_opt_str(r, 21)?;
    let baseline_tier_raw = crate::col_opt_str(r, 22)?;
    let baseline_decision_raw = crate::col_opt_str(r, 23)?;
    let refinement_mode_raw = crate::col_opt_str(r, 24)?;
    Ok(ApplyDecisionRecord {
        id: r.get(0)?,
        job_id: r.get(1)?,
        rules_version: r.get(2)?,
        profile_version: r.get(3)?,
        stage1_passed: r.get::<_, i64>(4)? != 0,
        gate_failures: serde_json::from_str::<Vec<Stage1GateFailure>>(gate_json)
            .unwrap_or_default(),
        score: score.and_then(|v| u8::try_from(v).ok()),
        sub_scores: sub_json.and_then(|s| serde_json::from_str::<ScoreSubScores>(s).ok()),
        score_tier: tier_raw.and_then(|s| ScoreTier::from_str(s).ok()),
        decision: ApplyDecisionKind::from_str(decision_raw).unwrap_or(ApplyDecisionKind::Skip),
        rationale: r.get(10)?,
        top_reasons: serde_json::from_str(top_reasons_json).unwrap_or_default(),
        risk_flags: serde_json::from_str(risk_json).unwrap_or_default(),
        suggested_bid: r.get(13)?,
        suggested_days: days.and_then(|v| u32::try_from(v).ok()),
        model_name: r.get(15)?,
        job_content_hash: r.get(16)?,
        thinking_level: thinking_raw.and_then(|s| ThinkingLevel::from_str(s).ok()),
        llm_refined,
        baseline_score: baseline_score.and_then(|v| u8::try_from(v).ok()),
        baseline_sub_scores: baseline_sub_json
            .and_then(|s| serde_json::from_str::<ScoreSubScores>(s).ok()),
        baseline_score_tier: baseline_tier_raw.and_then(|s| ScoreTier::from_str(s).ok()),
        baseline_decision: baseline_decision_raw.and_then(|s| ApplyDecisionKind::from_str(s).ok()),
        refinement_mode: refinement_mode_raw.and_then(|s| EstimateExecutionMode::from_str(s).ok()),
        evaluated_at: crate::col_dt(r, 19)?.unwrap_or_else(Utc::now),
    })
}

fn row_to_audit_entry(r: &rusqlite::Row<'_>) -> rusqlite::Result<ApplyAuditEntry> {
    let gate_json = crate::col_str(r, 3)?;
    let score: Option<i64> = r.get(8)?;
    let style_json = crate::col_str(r, 13)?;
    let flags_json = crate::col_str(r, 14)?;
    let before: Option<i64> = r.get(16)?;
    let after: Option<i64> = r.get(17)?;
    Ok(ApplyAuditEntry {
        id: r.get(0)?,
        job_key: r.get(1)?,
        stage_reached: r.get(2)?,
        gate_failure_reasons: serde_json::from_str(gate_json).unwrap_or_default(),
        client_metrics_snapshot_json: r.get(4)?,
        profile_version: r.get(5)?,
        rules_version: r.get(6)?,
        llm_model: r.get(7)?,
        score: score.and_then(|v| u8::try_from(v).ok()),
        rationale: r.get(9)?,
        prompt_excerpt: r.get(10)?,
        response_excerpt: r.get(11)?,
        system_prompt_id: r.get(12)?,
        style_example_ids: serde_json::from_str(style_json).unwrap_or_default(),
        linter_flags: serde_json::from_str(flags_json).unwrap_or_default(),
        action_taken: r.get(15)?,
        credit_balance_before: before.and_then(|v| u32::try_from(v).ok()),
        credit_balance_after: after.and_then(|v| u32::try_from(v).ok()),
        error_code: r.get(18)?,
        occurred_at: crate::col_dt(r, 19)?.unwrap_or_else(Utc::now),
    })
}

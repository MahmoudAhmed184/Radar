use chrono::{Duration, TimeZone, Utc};
use radar_core::{
    ApplyAuditEntry, ApplyDecisionKind, ApplyDecisionRecord, CachedClientProfile, ClientMetrics,
    DraftStatus, ExecutionMode, JobSource, MetricValue, NotificationState, Platform, ProposalDraft,
    ScoreProvenance, ScoreSubScores, ScoreTier, ScrapedJob, ThinkingLevel,
};
use radar_storage::{DesktopStore, DraftSaveOutcome};
use rusqlite::Connection;
use tempfile::tempdir;

fn utc(y: i32, m: u32, d: u32, hh: u32, mm: u32, ss: u32) -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(y, m, d, hh, mm, ss).unwrap()
}

fn sample_job(now: chrono::DateTime<Utc>) -> ScrapedJob {
    ScrapedJob {
        platform: Platform::Mostaql,
        external_id: "55123".into(),
        title: "Rust SQLite Desktop Feature".into(),
        description: "Implement deterministic scoring and prefill queue.".into(),
        url: "https://mostaql.com/project/55123".into(),
        budget_min: Some(300.0),
        budget_max: Some(600.0),
        currency: Some("USD".into()),
        budget_raw: Some("$300 - $600".into()),
        category: Some("برمجة، تطوير المواقع والتطبيقات".into()),
        skills: vec!["Rust".into(), "SQLite".into()],
        offers_count: Some(3),
        offers_count_is_lower_bound: false,
        project_type: None,
        renew_every: None,
        renew_raw: None,
        duration_raw: Some("10 أيام".into()),
        duration_days: Some(10),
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
        posted_at: Some(now),
        posted_raw: None,
        scraped_at: now,
    }
}

#[test]
fn v16_to_v17_schema_omits_bio_and_legacy_tables_and_sets_null_on_system_prompt_delete() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("desktop.db");
    let store = DesktopStore::open(&db_path).unwrap();

    let conn = Connection::open(&db_path).unwrap();
    let ver: i64 = conn
        .query_row("PRAGMA user_version;", [], |r| r.get(0))
        .unwrap();
    assert!(ver >= 17, "expected user_version >= 17, got {ver}");

    let tables = store.table_names().unwrap();
    for required in [
        "client_profiles_cache",
        "freelancer_profile",
        "apply_policies",
        "apply_decisions",
        "apply_audit_log",
    ] {
        assert!(
            tables.iter().any(|t| t == required),
            "missing table {required}"
        );
    }
    for dropped in ["submission_locks", "bid_credit_ledger", "past_proposals"] {
        assert!(
            !tables.iter().any(|t| t == dropped),
            "legacy table {dropped} must not exist"
        );
    }

    // Verify freelancer_profile has ZERO `bio` column.
    let fp_cols: Vec<String> = {
        let mut stmt = conn
            .prepare("PRAGMA table_info(freelancer_profile)")
            .unwrap();
        stmt.query_map([], |r| r.get::<_, String>(1))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    };
    assert!(
        !fp_cols.iter().any(|c| c.eq_ignore_ascii_case("bio")),
        "freelancer_profile must never create a bio column: {fp_cols:?}"
    );

    // Split three-state defaults are enabled by default.
    let mut pol = store.get_apply_policy().unwrap();
    assert!(pol.allow_new_client_metrics);
    assert!(pol.allow_missing_client_metrics);
    assert_eq!(pol.min_llm_score, 80);
    assert_eq!(pol.credit_floor, 5);
    assert_eq!(pol.daily_cap_cairo, 3);

    // `apply_policies.system_prompt_id` uses `ON DELETE SET NULL`.
    let extra_sp = store
        .create_system_prompt("Scoring Prompt", "Evaluate cleanly.", false)
        .unwrap();
    pol.system_prompt_id = Some(extra_sp.id);
    let saved_pol = store
        .save_apply_policy(&pol, utc(2026, 12, 25, 12, 0, 0))
        .unwrap();
    assert_eq!(saved_pol.system_prompt_id, Some(extra_sp.id));
    assert_eq!(saved_pol.rules_version, 2);

    store.delete_system_prompt(extra_sp.id).unwrap();
    let after_del = store.get_apply_policy().unwrap();
    assert_eq!(after_del.system_prompt_id, None);
}

#[test]
fn client_profile_cache_ttls_quota_readback_decisions_user_edited_and_audit_redaction() {
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let now = utc(2026, 12, 25, 12, 0, 0);

    // 1. Positive (24h), not_found (6h), and error (30m) TTLs via deterministic clock instants.
    let ok_entry = CachedClientProfile::ok(
        Platform::Kafiil,
        "client_ok",
        ClientMetrics {
            client_id: Some("client_ok".into()),
            hiring_rate: MetricValue::Value(82.0),
            ..ClientMetrics::default()
        },
        200,
        now,
    );
    let nf_entry = CachedClientProfile::not_found(Platform::Khamsat, "client_nf", 404, now);
    let err_entry =
        CachedClientProfile::error(Platform::Kafiil, "client_err", Some(502), "502", now);
    store.upsert_cached_client_profile(&ok_entry).unwrap();
    store.upsert_cached_client_profile(&nf_entry).unwrap();
    store.upsert_cached_client_profile(&err_entry).unwrap();

    assert!(
        store
            .get_fresh_client_profile(Platform::Kafiil, "client_err", now + Duration::minutes(29))
            .unwrap()
            .is_some()
    );
    assert!(
        store
            .get_fresh_client_profile(Platform::Kafiil, "client_err", now + Duration::minutes(30))
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .get_fresh_client_profile(Platform::Khamsat, "client_nf", now + Duration::hours(5))
            .unwrap()
            .is_some()
    );
    assert!(
        store
            .get_fresh_client_profile(Platform::Khamsat, "client_nf", now + Duration::hours(6))
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .get_fresh_client_profile(Platform::Kafiil, "client_ok", now + Duration::hours(23))
            .unwrap()
            .is_some()
    );
    assert!(
        store
            .get_fresh_client_profile(Platform::Kafiil, "client_ok", now + Duration::hours(24))
            .unwrap()
            .is_none()
    );

    // 2. Manual/DOM readback updates #13's proposal_sync_state directly.
    let sync = store
        .update_account_quota_readback(Platform::Mostaql, Some(12), Some(2), now)
        .unwrap();
    assert_eq!(sync.available_bids, Some(12));
    assert_eq!(sync.active_projects_count, Some(2));
    assert_eq!(sync.quota_fetched_at, Some(now));

    // 3. Stage 2a decision cache keyed by (job_id, rules_version, profile_version).
    let dj = store
        .insert_incoming_job(
            &sample_job(now),
            JobSource::Server,
            Some(1),
            &[],
            NotificationState::NotMatched,
        )
        .unwrap()
        .unwrap();
    let dec = ApplyDecisionRecord {
        id: 0,
        job_id: dj.id,
        rules_version: 1,
        profile_version: 1,
        stage1_passed: true,
        gate_failures: Vec::new(),
        score: Some(86),
        sub_scores: Some(ScoreSubScores {
            client_trust: 84,
            fit: 90,
            budget: 82,
        }),
        score_tier: Some(ScoreTier::High),
        decision: ApplyDecisionKind::Apply,
        rationale: Some("Great fit".into()),
        top_reasons: vec!["Strong Rust fit".into(), "Good hiring rate".into()],
        risk_flags: Vec::new(),
        suggested_bid: Some(420.0),
        suggested_days: Some(8),
        model_name: Some("gemini-helium".into()),
        job_content_hash: Some("hash-v1".into()),
        thinking_level: Some(ThinkingLevel::Low),
        llm_refined: true,
        baseline_score: Some(78),
        baseline_sub_scores: Some(ScoreSubScores {
            client_trust: 84,
            fit: 80,
            budget: 74,
        }),
        baseline_score_tier: Some(ScoreTier::Mid),
        baseline_decision: Some(ApplyDecisionKind::Review),
        refinement_mode: Some(radar_core::EstimateExecutionMode::DirectApi),
        evaluated_at: now,
    };
    store.upsert_apply_decision(&dec).unwrap();
    let fetched = store
        .get_cached_apply_decision(
            dj.id,
            1,
            1,
            "hash-v1",
            "gemini-helium",
            Some(ThinkingLevel::Low),
            radar_core::EstimateExecutionMode::DirectApi,
        )
        .unwrap()
        .expect("cache hit");
    assert_eq!(fetched.baseline_score, Some(78));
    assert_eq!(fetched.baseline_score_tier, Some(ScoreTier::Mid));
    assert_eq!(fetched.baseline_decision, Some(ApplyDecisionKind::Review));
    assert_eq!(
        fetched.refinement_mode,
        Some(radar_core::EstimateExecutionMode::DirectApi)
    );
    assert!(
        store
            .get_cached_apply_decision(
                dj.id,
                2,
                1,
                "hash-v1",
                "gemini-helium",
                Some(ThinkingLevel::Low),
                radar_core::EstimateExecutionMode::DirectApi,
            )
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .get_cached_apply_decision(
                dj.id,
                1,
                1,
                "hash-v2",
                "gemini-helium",
                Some(ThinkingLevel::Low),
                radar_core::EstimateExecutionMode::DirectApi,
            )
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .get_cached_apply_decision(
                dj.id,
                1,
                1,
                "hash-v1",
                "gemini-other",
                Some(ThinkingLevel::Low),
                radar_core::EstimateExecutionMode::DirectApi,
            )
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .get_cached_apply_decision(
                dj.id,
                1,
                1,
                "hash-v1",
                "gemini-helium",
                Some(ThinkingLevel::Minimal),
                radar_core::EstimateExecutionMode::DirectApi,
            )
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .get_cached_apply_decision(
                dj.id,
                1,
                1,
                "hash-v1",
                "gemini-helium",
                Some(ThinkingLevel::Low),
                radar_core::EstimateExecutionMode::GeminiDecisions,
            )
            .unwrap()
            .is_none()
    );

    // Updating the decision in place updates hash/model/thinking_level/mode cleanly.
    let mut updated_dec = dec.clone();
    updated_dec.job_content_hash = Some("hash-v2".into());
    updated_dec.thinking_level = None;
    updated_dec.model_name = Some("gemini-decision-2".into());
    updated_dec.refinement_mode = Some(radar_core::EstimateExecutionMode::GeminiDecisions);
    store.upsert_apply_decision(&updated_dec).unwrap();
    assert!(
        store
            .get_cached_apply_decision(
                dj.id,
                1,
                1,
                "hash-v2",
                "gemini-decision-2",
                None,
                radar_core::EstimateExecutionMode::GeminiDecisions,
            )
            .unwrap()
            .is_some()
    );

    // Pausing policy preserves rules_version so decision cache stays valid and turns all 4 flags on.
    let paused = store
        .set_apply_policy_paused(true, Some("Manual break"), now)
        .unwrap();
    assert!(paused.pause_job_scoring);
    assert!(paused.pause_draft_regeneration);
    assert!(paused.pause_prefill_handoff);
    assert!(paused.pause_auto_apply_on_arrival);
    assert!(paused.all_workflow_paused());
    assert_eq!(paused.rules_version, 1);

    // Individual pause flags update independently without bumping rules_version.
    let partial = store
        .set_apply_policy_pause_flags(true, false, true, false, Some("Partial"), now)
        .unwrap();
    assert!(partial.pause_job_scoring);
    assert!(!partial.pause_draft_regeneration);
    assert!(partial.pause_prefill_handoff);
    assert!(!partial.pause_auto_apply_on_arrival);
    assert!(partial.any_workflow_paused());
    assert!(!partial.all_workflow_paused());
    assert_eq!(partial.rules_version, 1);

    // 4. `user_edited` draft protection prevents overwriting manual edits without confirmation.
    let mut draft = ProposalDraft {
        id: 0,
        job_id: Some(dj.id),
        platform: Platform::Mostaql,
        external_job_id: Some("55123".into()),
        system_prompt_id: None,
        template_id: None,
        prompt_template_id: None,
        draft_text: "Initial generated draft".into(),
        model_name: Some("gemini-helium".into()),
        execution_mode: Some(ExecutionMode::DirectApi),
        provider: Some("gemini".into()),
        prompt_snapshot: None,
        suggested_bid: Some(420.0),
        suggested_days: Some(8),
        currency: Some("USD".into()),
        request_id: None,
        error_reason: None,
        expires_at: None,
        user_edited: false,
        style_example_ids: vec![],
        linter_flags: vec![],
        persona_id: None,
        persona_name: None,
        status: DraftStatus::Draft,
        created_at: now,
        updated_at: now,
    };
    let saved = match store.save_or_regenerate_draft(&draft, false, now).unwrap() {
        DraftSaveOutcome::Saved(d) => *d,
        other => panic!("expected Saved, got {other:?}"),
    };
    draft = saved;
    draft.draft_text = "My hand-crafted edits".into();
    draft.user_edited = true;
    store.update_draft(&draft).unwrap();

    let mut regen = draft.clone();
    regen.draft_text = "Auto regenerated text".into();
    assert!(matches!(
        store.save_or_regenerate_draft(&regen, false, now).unwrap(),
        DraftSaveOutcome::BlockedByUserEdit { .. }
    ));
    let forced = store.save_or_regenerate_draft(&regen, true, now).unwrap();
    assert!(
        matches!(forced, DraftSaveOutcome::Saved(d) if d.draft_text == "Auto regenerated text")
    );

    // 5. Append-only audit log redacts secrets deterministically.
    store
        .append_apply_audit_log(&ApplyAuditEntry {
            id: 0,
            job_key: "mostaql:55123".into(),
            stage_reached: "stage2a_scored".into(),
            gate_failure_reasons: vec![],
            client_metrics_snapshot_json: None,
            profile_version: 1,
            rules_version: 1,
            llm_model: Some("gemini-helium".into()),
            score: Some(86),
            rationale: Some("Great fit".into()),
            prompt_excerpt: Some("x-goog-api-key: AIzaSySuperSecret9999999".into()),
            response_excerpt: Some("Cookie: session=abc123456".into()),
            system_prompt_id: None,
            style_example_ids: vec![],
            linter_flags: vec![],
            action_taken: "decision_apply".into(),
            credit_balance_before: Some(12),
            credit_balance_after: Some(12),
            error_code: None,
            occurred_at: now,
        })
        .unwrap();
    let logs = store.list_apply_audit_log(10).unwrap();
    assert_eq!(logs.len(), 1);
    assert!(
        !logs[0]
            .prompt_excerpt
            .as_deref()
            .unwrap()
            .contains("AIzaSySuperSecret")
    );
    assert!(
        !logs[0]
            .response_excerpt
            .as_deref()
            .unwrap()
            .contains("session=abc")
    );
}

#[test]
fn v22_to_v23_migration_adds_cache_and_guardrail_columns_with_defaults() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("desktop.db");
    let store = DesktopStore::open(&db_path).unwrap();
    let conn = Connection::open(&db_path).unwrap();
    let ver: i64 = conn
        .query_row("PRAGMA user_version;", [], |r| r.get(0))
        .unwrap();
    assert!(ver >= 23, "expected user_version >= 23, got {ver}");

    let cols: Vec<String> = {
        let mut stmt = conn.prepare("PRAGMA table_info(apply_decisions)").unwrap();
        stmt.query_map([], |r| r.get::<_, String>(1))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    };
    assert!(cols.iter().any(|c| c == "job_content_hash"));
    assert!(cols.iter().any(|c| c == "thinking_level"));

    let mut pol = store.get_apply_policy().unwrap();
    assert!(pol.enforce_account_guardrails);
    pol.enforce_account_guardrails = false;
    let saved = store
        .save_apply_policy(&pol, utc(2026, 12, 26, 10, 0, 0))
        .unwrap();
    assert!(!saved.enforce_account_guardrails);
    assert!(!store.get_apply_policy().unwrap().enforce_account_guardrails);
}

#[test]
fn v26_to_v27_migration_persists_bands_weights_tier_reasons_and_provenance() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("desktop.db");
    let store = DesktopStore::open(&db_path).unwrap();
    let conn = Connection::open(&db_path).unwrap();
    let ver: i64 = conn
        .query_row("PRAGMA user_version;", [], |r| r.get(0))
        .unwrap();
    assert!(ver >= 27, "expected user_version >= 27, got {ver}");

    let mut pol = store.get_apply_policy().unwrap();
    assert_eq!(pol.high_score_threshold, 80);
    assert_eq!(pol.mid_score_threshold, 65);
    assert_eq!(pol.weight_client_trust, 35);
    assert_eq!(pol.weight_fit, 40);
    assert_eq!(pol.weight_budget, 25);

    // Reject inverted thresholds (mid > high).
    let mut bad = pol.clone();
    bad.high_score_threshold = 60;
    bad.mid_score_threshold = 70;
    assert!(
        store
            .save_apply_policy(&bad, utc(2026, 12, 27, 10, 0, 0))
            .is_err()
    );

    // Save custom thresholds and weights and verify persistence across reopen.
    pol.high_score_threshold = 78;
    pol.mid_score_threshold = 55;
    pol.weight_client_trust = 20;
    pol.weight_fit = 50;
    pol.weight_budget = 30;
    store
        .save_apply_policy(&pol, utc(2026, 12, 27, 10, 0, 0))
        .unwrap();
    drop(conn);
    drop(store);

    let reopened = DesktopStore::open(&db_path).unwrap();
    let loaded = reopened.get_apply_policy().unwrap();
    assert_eq!(loaded.high_score_threshold, 78);
    assert_eq!(loaded.mid_score_threshold, 55);
    assert_eq!(loaded.weight_client_trust, 20);
    assert_eq!(loaded.weight_fit, 50);
    assert_eq!(loaded.weight_budget, 30);

    // Static-only decision persists tier, top_reasons, and llm_refined=false; does NOT hit LLM cache.
    let now = utc(2026, 12, 27, 12, 0, 0);
    let dj = reopened
        .insert_incoming_job(
            &sample_job(now),
            JobSource::Server,
            Some(2),
            &[],
            NotificationState::NotMatched,
        )
        .unwrap()
        .unwrap();
    let static_rec = ApplyDecisionRecord {
        id: 0,
        job_id: dj.id,
        rules_version: loaded.rules_version,
        profile_version: 1,
        stage1_passed: true,
        gate_failures: Vec::new(),
        score: Some(74),
        sub_scores: Some(ScoreSubScores {
            client_trust: 70,
            fit: 80,
            budget: 70,
        }),
        score_tier: Some(ScoreTier::Mid),
        decision: ApplyDecisionKind::Review,
        rationale: Some(
            "Mid (74/100 · Review): Good skill match; Budget fits target range.".into(),
        ),
        top_reasons: vec!["Good skill match".into(), "Budget fits target range".into()],
        risk_flags: vec!["Missing client metrics".into()],
        suggested_bid: Some(450.0),
        suggested_days: Some(10),
        model_name: None,
        job_content_hash: Some("static-hash".into()),
        thinking_level: None,
        llm_refined: false,
        baseline_score: None,
        baseline_sub_scores: None,
        baseline_score_tier: None,
        baseline_decision: None,
        refinement_mode: None,
        evaluated_at: now,
    };
    reopened.upsert_apply_decision(&static_rec).unwrap();
    let cached_static = reopened
        .get_cached_static_apply_decision(dj.id, loaded.rules_version, 1, "static-hash")
        .unwrap()
        .expect("static cache hit");
    assert_eq!(cached_static.provenance(), ScoreProvenance::StaticOnly);
    assert_eq!(cached_static.score_tier, Some(ScoreTier::Mid));
    assert_eq!(cached_static.top_reasons.len(), 2);
    assert!(
        reopened
            .get_cached_apply_decision(
                dj.id,
                loaded.rules_version,
                1,
                "static-hash",
                "gemini-helium",
                Some(ThinkingLevel::Low),
                radar_core::EstimateExecutionMode::DirectApi,
            )
            .unwrap()
            .is_none(),
        "static-only decision must not satisfy LLM-refined cache lookup"
    );

    // Simulate upgrading an existing v26 database: legacy decision rows with `model_name` get
    // backfilled to `llm_refined = 1` during v26 -> v27 migration.
    {
        let mut llm_row = static_rec.clone();
        llm_row.rules_version = loaded.rules_version + 1;
        llm_row.model_name = Some("gemini-helium".into());
        llm_row.llm_refined = false;
        reopened.upsert_apply_decision(&llm_row).unwrap();
    }
    drop(reopened);
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute("UPDATE apply_decisions SET llm_refined = 0", [])
            .unwrap();
        conn.pragma_update(None, "user_version", 26_i64).unwrap();
    }
    let upgraded = DesktopStore::open(&db_path).unwrap();
    let latest = upgraded.list_latest_apply_decisions().unwrap();
    let migrated_dec = latest.get(&dj.id).expect("decision preserved");
    assert_eq!(migrated_dec.provenance(), ScoreProvenance::LlmRefined);

    // Verify v38 -> v39 migration adds baseline columns and refinement_mode without losing data.
    drop(upgraded);
    {
        let conn = Connection::open(&db_path).unwrap();
        let ver: i64 = conn
            .query_row("PRAGMA user_version;", [], |r| r.get(0))
            .unwrap();
        assert_eq!(ver, radar_storage::CURRENT_DESKTOP_SCHEMA_VERSION);
        for col in [
            "baseline_score",
            "baseline_sub_scores_json",
            "baseline_score_tier",
            "baseline_decision",
            "refinement_mode",
        ] {
            conn.execute(
                &format!("ALTER TABLE apply_decisions DROP COLUMN {col}"),
                [],
            )
            .unwrap();
        }
        conn.pragma_update(None, "user_version", 38_i64).unwrap();
    }
    let v39_store = DesktopStore::open(&db_path).unwrap();
    let v39_ver: i64 = Connection::open(&db_path)
        .unwrap()
        .query_row("PRAGMA user_version;", [], |r| r.get(0))
        .unwrap();
    assert_eq!(v39_ver, radar_storage::CURRENT_DESKTOP_SCHEMA_VERSION);
    let mut bridge_dec = static_rec.clone();
    bridge_dec.model_name = Some("bridge:chatgpt".into());
    bridge_dec.thinking_level = None;
    bridge_dec.llm_refined = true;
    bridge_dec.baseline_score = Some(74);
    bridge_dec.baseline_sub_scores = static_rec.sub_scores.clone();
    bridge_dec.baseline_score_tier = Some(ScoreTier::Mid);
    bridge_dec.baseline_decision = Some(ApplyDecisionKind::Review);
    bridge_dec.refinement_mode = Some(radar_core::EstimateExecutionMode::WebBridge);
    v39_store.upsert_apply_decision(&bridge_dec).unwrap();
    let bridge_hit = v39_store
        .get_cached_apply_decision(
            dj.id,
            loaded.rules_version,
            1,
            "static-hash",
            "bridge:chatgpt",
            None,
            radar_core::EstimateExecutionMode::WebBridge,
        )
        .unwrap()
        .expect("bridge cache hit with NULL thinking_level");
    assert_eq!(bridge_hit.baseline_score, Some(74));
    assert_eq!(
        bridge_hit.refinement_mode,
        Some(radar_core::EstimateExecutionMode::WebBridge)
    );
}

#[test]
fn client_profile_cache_round_trips_full_parsed_metrics_and_ttls() {
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let now = utc(2026, 12, 29, 12, 0, 0);

    let fixtures = [
        (
            Platform::Khamsat,
            "example_client",
            include_str!("../../../fixtures/khamsat/profile.html"),
        ),
        (
            Platform::Kafiil,
            "example-client",
            include_str!("../../../fixtures/kafiil/profile.html"),
        ),
        (
            Platform::Nafezly,
            "example-client",
            include_str!("../../../fixtures/nafezly/profile.html"),
        ),
        (
            Platform::Mostaql,
            "example_client",
            include_str!("../../../fixtures/mostaql/profile.html"),
        ),
    ];

    for (platform, client_id, html) in fixtures {
        let parser = radar_core::client_profile_parser_for(platform).expect("parser registered");
        let parsed = parser
            .parse_profile_at(client_id, html, now)
            .expect("fixture parsed");
        let entry = CachedClientProfile::ok(platform, client_id, parsed.clone(), 200, now);
        store.upsert_cached_client_profile(&entry).unwrap();

        let hit = store
            .get_fresh_client_profile(platform, client_id, now + Duration::hours(23))
            .unwrap()
            .expect("fresh within 24h TTL");
        assert_eq!(hit.profile.as_ref(), Some(&parsed));
        assert!(
            store
                .get_fresh_client_profile(platform, client_id, now + Duration::hours(24))
                .unwrap()
                .is_none(),
            "expected 24h TTL expiry for {platform:?}"
        );
    }

    let nf_cached = store
        .get_fresh_client_profile(Platform::Nafezly, "example-client", now)
        .unwrap()
        .unwrap()
        .profile
        .unwrap();
    assert_eq!(nf_cached.completed_projects, MetricValue::Value(74));
    assert_eq!(nf_cached.payment_verified, Some(true));
    assert_eq!(nf_cached.buyer_level.as_deref(), Some("صاحب أعمال مميز"));
}

#[test]
fn migrate_v42_to_v43_maps_global_paused_to_all_four_flags_and_drops_legacy_column() {
    for (legacy_paused, expected) in [(1_i64, true), (0_i64, false)] {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("desktop.db");
        {
            let store = DesktopStore::open(&db_path).unwrap();
            drop(store);
        }
        // Rewind DB to a v42-style schema with legacy `global_paused` column.
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "ALTER TABLE apply_policies ADD COLUMN global_paused INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE apply_policies DROP COLUMN pause_job_scoring;
             ALTER TABLE apply_policies DROP COLUMN pause_draft_regeneration;
             ALTER TABLE apply_policies DROP COLUMN pause_prefill_handoff;
             ALTER TABLE apply_policies DROP COLUMN pause_auto_apply_on_arrival;",
        )
        .unwrap();
        conn.execute(
            "UPDATE apply_policies SET global_paused = ?1 WHERE id = 1",
            rusqlite::params![legacy_paused],
        )
        .unwrap();
        conn.pragma_update(None, "user_version", 42_i64).unwrap();
        drop(conn);

        let migrated = DesktopStore::open(&db_path).unwrap();
        let pol = migrated.get_apply_policy().unwrap();
        assert_eq!(pol.pause_job_scoring, expected);
        assert_eq!(pol.pause_draft_regeneration, expected);
        assert_eq!(pol.pause_prefill_handoff, expected);
        assert_eq!(pol.pause_auto_apply_on_arrival, expected);
        assert_eq!(pol.all_workflow_paused(), expected);
        assert_eq!(pol.any_workflow_paused(), expected);
        drop(migrated);

        let check = rusqlite::Connection::open(&db_path).unwrap();
        let ver: i64 = check
            .query_row("PRAGMA user_version;", [], |r| r.get(0))
            .unwrap();
        assert_eq!(ver, radar_storage::CURRENT_DESKTOP_SCHEMA_VERSION);
        let cols: Vec<String> = {
            let mut stmt = check.prepare("PRAGMA table_info(apply_policies)").unwrap();
            stmt.query_map([], |r| r.get::<_, String>(1))
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap()
        };
        assert!(
            !cols.iter().any(|c| c == "global_paused"),
            "legacy global_paused column should be dropped: {cols:?}"
        );
    }
}

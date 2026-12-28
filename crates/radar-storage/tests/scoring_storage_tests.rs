use chrono::{Duration, TimeZone, Utc};
use radar_core::{
    ApplyAuditEntry, ApplyDecisionKind, ApplyDecisionRecord, CachedClientProfile, ClientMetrics,
    DraftStatus, ExecutionMode, JobSource, MetricValue, NotificationState, Platform, ProposalDraft,
    ScoreSubScores, ScrapedJob, ThinkingLevel,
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
        decision: ApplyDecisionKind::Apply,
        rationale: Some("Great fit".into()),
        risk_flags: Vec::new(),
        suggested_bid: Some(420.0),
        suggested_days: Some(8),
        model_name: Some("gemini-helium".into()),
        job_content_hash: Some("hash-v1".into()),
        thinking_level: Some(ThinkingLevel::Low),
        evaluated_at: now,
    };
    store.upsert_apply_decision(&dec).unwrap();
    assert!(
        store
            .get_cached_apply_decision(dj.id, 1, 1, "hash-v1", "gemini-helium", ThinkingLevel::Low)
            .unwrap()
            .is_some()
    );
    assert!(
        store
            .get_cached_apply_decision(dj.id, 2, 1, "hash-v1", "gemini-helium", ThinkingLevel::Low)
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .get_cached_apply_decision(dj.id, 1, 1, "hash-v2", "gemini-helium", ThinkingLevel::Low)
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .get_cached_apply_decision(dj.id, 1, 1, "hash-v1", "gemini-other", ThinkingLevel::Low)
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
                ThinkingLevel::Minimal
            )
            .unwrap()
            .is_none()
    );

    // Updating the decision in place updates hash/model/thinking_level without duplicating rows.
    let mut updated_dec = dec.clone();
    updated_dec.job_content_hash = Some("hash-v2".into());
    updated_dec.thinking_level = Some(ThinkingLevel::Minimal);
    updated_dec.model_name = Some("gemini-other".into());
    store.upsert_apply_decision(&updated_dec).unwrap();
    assert!(
        store
            .get_cached_apply_decision(
                dj.id,
                1,
                1,
                "hash-v2",
                "gemini-other",
                ThinkingLevel::Minimal
            )
            .unwrap()
            .is_some()
    );

    // Pausing policy preserves rules_version so decision cache stays valid.
    let paused = store
        .set_apply_policy_paused(true, Some("WAF"), now)
        .unwrap();
    assert!(paused.global_paused);
    assert_eq!(paused.rules_version, 1);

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

use chrono::{TimeZone, Utc};
use radar_core::{
    ApplyAction, ApplyDecisionKind, ApplyDecisionRecord, ApplyRule, ApplySettingSource,
    DetailFetchMeta, FilterProfile, JobCategory, JobSource, KeywordMode, NotificationState,
    PersonaFields, PersonaLanguage, Platform, ProjectType, ScrapedJob, SettingsImportMode,
};
use radar_storage::{CURRENT_DESKTOP_SCHEMA_VERSION, DesktopStore, parse_settings_import_json};
use rusqlite::{Connection, params};
use tempfile::TempDir;

fn sample_job(platform: Platform, ext: &str, title: &str, desc: &str) -> ScrapedJob {
    let now = Utc.with_ymd_and_hms(2026, 12, 28, 10, 0, 0).unwrap();
    ScrapedJob {
        platform,
        external_id: ext.into(),
        title: title.into(),
        description: desc.into(),
        url: format!("https://{}/project/{ext}", platform.host()),
        budget_min: Some(200.0),
        budget_max: Some(400.0),
        currency: Some("USD".into()),
        budget_raw: Some("$200 - $400".into()),
        category: Some("برمجة، تطوير المواقع والتطبيقات".into()),
        skills: vec!["Rust".into(), "SQLite".into()],
        offers_count: Some(3),
        offers_count_is_lower_bound: false,
        project_type: Some(ProjectType::Fixed),
        renew_every: None,
        renew_raw: None,
        duration_raw: Some("7 أيام".into()),
        duration_days: Some(7),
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
fn v39_to_v40_migration_creates_apply_rules_and_default_apply_action_with_fks_on() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("desktop.db");
    let store = DesktopStore::open(&db_path).unwrap();
    drop(store);

    // Downgrade schema state to simulate a real v39 database before v40 existed.
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "DROP TABLE IF EXISTS apply_rules;
             PRAGMA user_version = 39;",
        )
        .unwrap();
    }

    let reopened = DesktopStore::open(&db_path).unwrap();
    assert_eq!(
        reopened.get_default_apply_action().unwrap(),
        ApplyAction::PrefillTemplate
    );
    assert!(reopened.list_apply_rules().unwrap().is_empty());

    let tables = reopened.table_names().unwrap();
    assert!(tables.iter().any(|t| t == "apply_rules"));

    let conn = Connection::open(&db_path).unwrap();
    let version: i64 = conn
        .query_row("PRAGMA user_version;", [], |r| r.get(0))
        .unwrap();
    assert_eq!(version, CURRENT_DESKTOP_SCHEMA_VERSION);

    // Global default apply action persists cleanly across reopens.
    reopened
        .set_default_apply_action(ApplyAction::OpenPropose)
        .unwrap();
    drop(reopened);
    let reopened2 = DesktopStore::open(&db_path).unwrap();
    assert_eq!(
        reopened2.get_default_apply_action().unwrap(),
        ApplyAction::OpenPropose
    );
    assert_eq!(
        reopened2.get_sync_state().unwrap().default_apply_action,
        ApplyAction::OpenPropose
    );
}

#[test]
fn v43_to_v44_migration_seeds_per_button_defaults_and_persists_rule_overrides() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("v43.db");
    let store = DesktopStore::open(&db_path).unwrap();
    drop(store);

    // Simulate a v43 database where default_apply_action was set to AiGenerateAndPrefill.
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "UPDATE sync_state SET default_apply_action = 'ai_generate_and_prefill' WHERE id = 1;
             ALTER TABLE sync_state DROP COLUMN app_apply_action;
             ALTER TABLE sync_state DROP COLUMN notification_apply_action;
             ALTER TABLE sync_state DROP COLUMN app_apply_auto_submit;
             ALTER TABLE sync_state DROP COLUMN notification_apply_auto_submit;
             ALTER TABLE sync_state DROP COLUMN app_apply_override_rules;
             ALTER TABLE sync_state DROP COLUMN notification_apply_override_rules;
             ALTER TABLE apply_rules DROP COLUMN app_apply_action;
             ALTER TABLE apply_rules DROP COLUMN notification_apply_action;
             ALTER TABLE apply_rules DROP COLUMN app_apply_auto_submit;
             ALTER TABLE apply_rules DROP COLUMN notification_apply_auto_submit;
             PRAGMA user_version = 43;",
        )
        .unwrap();
    }

    let reopened = DesktopStore::open(&db_path).unwrap();
    let sync = reopened.get_sync_state().unwrap();
    assert_eq!(sync.default_apply_action, ApplyAction::AiGenerateAndPrefill);
    assert_eq!(sync.app_apply_action, ApplyAction::AiGenerateAndPrefill);
    assert_eq!(
        sync.notification_apply_action,
        ApplyAction::AiGenerateAndPrefill
    );
    assert!(!sync.app_apply_auto_submit);
    assert!(!sync.notification_apply_auto_submit);
    assert!(!sync.app_apply_override_rules);
    assert!(!sync.notification_apply_override_rules);

    reopened
        .set_app_apply_action(ApplyAction::OpenPropose)
        .unwrap();
    reopened.set_app_apply_auto_submit(true).unwrap();
    reopened.set_app_apply_override_rules(true).unwrap();
    reopened
        .set_notification_apply_action(ApplyAction::PrefillTemplate)
        .unwrap();
    reopened.set_notification_apply_auto_submit(false).unwrap();
    reopened
        .set_notification_apply_override_rules(true)
        .unwrap();

    let rule = reopened
        .create_apply_rule(&ApplyRule {
            name: "Per-button overrides".into(),
            enabled: true,
            app_apply_action: Some(ApplyAction::PrefillTemplate),
            notification_apply_action: Some(ApplyAction::OpenPropose),
            app_apply_auto_submit: Some(false),
            notification_apply_auto_submit: Some(true),
            ..ApplyRule::default()
        })
        .unwrap();
    let loaded = reopened.get_apply_rule(rule.id).unwrap().unwrap();
    assert_eq!(loaded.app_apply_action, Some(ApplyAction::PrefillTemplate));
    assert_eq!(
        loaded.notification_apply_action,
        Some(ApplyAction::OpenPropose)
    );
    assert_eq!(loaded.app_apply_auto_submit, Some(false));
    assert_eq!(loaded.notification_apply_auto_submit, Some(true));

    let json = reopened.export_settings_json().unwrap();
    let parsed = parse_settings_import_json(json.as_bytes()).unwrap();
    assert_eq!(parsed.app_apply_action, ApplyAction::OpenPropose);
    assert!(parsed.app_apply_auto_submit);
    assert!(parsed.app_apply_override_rules);
    assert_eq!(
        parsed.notification_apply_action,
        ApplyAction::PrefillTemplate
    );
    assert!(!parsed.notification_apply_auto_submit);
    assert!(parsed.notification_apply_override_rules);

    // Import into a fresh DB and confirm override toggles round-trip.
    let dst_dir = TempDir::new().unwrap();
    let dst = DesktopStore::open(dst_dir.path().join("dst.db")).unwrap();
    dst.import_settings(&parsed, SettingsImportMode::Replace)
        .unwrap();
    let dst_sync = dst.get_sync_state().unwrap();
    assert!(dst_sync.app_apply_override_rules);
    assert!(dst_sync.notification_apply_override_rules);
}

#[test]
fn atomic_sort_order_swap_and_tie_breaking_move_up_down() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("reorder.db");
    let store = DesktopStore::open(&db_path).unwrap();

    let r1 = store
        .create_apply_rule(&ApplyRule {
            name: "First".into(),
            price_position_pct: Some(10),
            ..ApplyRule::default()
        })
        .unwrap();
    let r2 = store
        .create_apply_rule(&ApplyRule {
            name: "Second".into(),
            price_position_pct: Some(50),
            ..ApplyRule::default()
        })
        .unwrap();
    let r3 = store
        .create_apply_rule(&ApplyRule {
            name: "Third".into(),
            price_position_pct: Some(90),
            ..ApplyRule::default()
        })
        .unwrap();
    assert_eq!((r1.sort_order, r2.sort_order, r3.sort_order), (0, 1, 2));

    // Move r3 up -> [r1, r3, r2]
    let after_up = store.move_apply_rule(r3.id, true).unwrap();
    assert_eq!(
        after_up.iter().map(|r| r.id).collect::<Vec<_>>(),
        vec![r1.id, r3.id, r2.id]
    );

    // Explicit atomic swap between r1 and r2 -> [r2, r3, r1]
    let after_swap = store.swap_apply_rule_order(r1.id, r2.id).unwrap();
    assert_eq!(
        after_swap.iter().map(|r| r.id).collect::<Vec<_>>(),
        vec![r2.id, r3.id, r1.id]
    );

    // Force identical sort_order on all rows (simulating tied rows) and verify move_down still swaps cleanly.
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute("UPDATE apply_rules SET sort_order = 5", [])
            .unwrap();
    }
    let tied = store.list_apply_rules().unwrap();
    assert_eq!(
        tied.iter().map(|r| r.id).collect::<Vec<_>>(),
        vec![r1.id, r2.id, r3.id]
    );
    let after_tie_down = store.move_apply_rule(r1.id, false).unwrap();
    assert_eq!(
        after_tie_down.iter().map(|r| r.id).collect::<Vec<_>>(),
        vec![r2.id, r1.id, r3.id]
    );
    assert!(after_tie_down[0].sort_order < after_tie_down[1].sort_order);

    // Boundary moves (moving top up or bottom down) are safe no-ops.
    let same = store.move_apply_rule(r2.id, true).unwrap();
    assert_eq!(
        same.iter().map(|r| r.id).collect::<Vec<_>>(),
        vec![r2.id, r1.id, r3.id]
    );
}

#[test]
fn on_delete_set_null_clears_all_five_foreign_keys_back_to_inherit() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("fk.db");
    let store = DesktopStore::open(&db_path).unwrap();

    let profile = store
        .create_filter_profile(&FilterProfile {
            name: "Rust Inbox".into(),
            platforms: vec![Platform::Mostaql],
            include_keywords: vec!["rust".into()],
            ..FilterProfile::default()
        })
        .unwrap();
    let default_tpl = store
        .create_default_template("Custom Static", None, "Hello from static template", false)
        .unwrap();
    let persona = store
        .create_persona(&PersonaFields {
            name: "English Systems".into(),
            experience: "Rust systems".into(),
            portfolio: String::new(),
            tone: "Direct".into(),
            language: PersonaLanguage::En,
            is_default: false,
        })
        .unwrap();
    let sys_prompt = store
        .create_system_prompt("Custom Sys", "Be sharp.", false)
        .unwrap();
    let prompt_tpl = store
        .create_prompt_template("Custom Prompt", None, "Pitch for {title}", None)
        .unwrap();

    let rule = store
        .create_apply_rule(&ApplyRule {
            name: "All FKs".into(),
            enabled: true,
            filter_profile_id: Some(profile.id),
            default_template_id: Some(default_tpl.id),
            persona_id: Some(persona.id.clone()),
            system_prompt_id: Some(sys_prompt.id),
            prompt_template_id: Some(prompt_tpl.id),
            apply_action: Some(ApplyAction::OpenPropose),
            ..ApplyRule::default()
        })
        .unwrap();

    // Delete each referenced entity one by one and confirm the rule survives with that field NULL.
    store.delete_filter_profile(profile.id).unwrap();
    let r = store.get_apply_rule(rule.id).unwrap().unwrap();
    assert_eq!(r.filter_profile_id, None);
    assert_eq!(r.default_template_id, Some(default_tpl.id));

    store.delete_default_template(default_tpl.id).unwrap();
    let r = store.get_apply_rule(rule.id).unwrap().unwrap();
    assert_eq!(r.default_template_id, None);
    assert_eq!(r.persona_id.as_deref(), Some(persona.id.as_str()));

    store.delete_persona(&persona.id).unwrap();
    let r = store.get_apply_rule(rule.id).unwrap().unwrap();
    assert_eq!(r.persona_id, None);
    assert_eq!(r.system_prompt_id, Some(sys_prompt.id));

    store.delete_system_prompt(sys_prompt.id).unwrap();
    let r = store.get_apply_rule(rule.id).unwrap().unwrap();
    assert_eq!(r.system_prompt_id, None);
    assert_eq!(r.prompt_template_id, Some(prompt_tpl.id));

    store.delete_prompt_template(prompt_tpl.id).unwrap();
    let r = store.get_apply_rule(rule.id).unwrap().unwrap();
    assert_eq!(r.prompt_template_id, None);
    // Non-FK override stays intact.
    assert_eq!(r.apply_action, Some(ApplyAction::OpenPropose));
}

#[test]
fn apply_rules_never_change_inbox_matching_and_resolve_with_latest_score() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("resolve.db");
    let store = DesktopStore::open(&db_path).unwrap();

    let inbox_profile = store
        .create_filter_profile(&FilterProfile {
            name: "Rust Only".into(),
            enabled: true,
            platforms: vec![Platform::Mostaql],
            include_keywords: vec!["rust".into()],
            ..FilterProfile::default()
        })
        .unwrap();

    let now = Utc.with_ymd_and_hms(2026, 12, 28, 10, 0, 0).unwrap();
    let matched_job = store
        .insert_incoming_job_with_detail(
            &sample_job(
                Platform::Mostaql,
                "701",
                "Build Rust backend",
                "Fast Rust SQLite backend",
            ),
            JobSource::Local,
            None,
            &[inbox_profile.id],
            NotificationState::Dispatched,
            &DetailFetchMeta::ready_at(now),
        )
        .unwrap()
        .unwrap();
    let unmatched_job = store
        .insert_incoming_job_with_detail(
            &sample_job(
                Platform::Kafiil,
                "702",
                "WordPress theme",
                "Install WP theme",
            ),
            JobSource::Local,
            None,
            &[],
            NotificationState::NotMatched,
            &DetailFetchMeta::ready_at(now),
        )
        .unwrap()
        .unwrap();

    // Record a latest score of 88 on matched_job.
    store
        .upsert_apply_decision(&ApplyDecisionRecord {
            id: 0,
            job_id: matched_job.id,
            rules_version: 1,
            profile_version: 1,
            stage1_passed: true,
            gate_failures: vec![],
            score: Some(88),
            sub_scores: None,
            score_tier: None,
            decision: ApplyDecisionKind::Apply,
            rationale: Some("Great fit".into()),
            top_reasons: vec![],
            risk_flags: vec![],
            suggested_bid: None,
            suggested_days: None,
            model_name: None,
            job_content_hash: Some("hash-1".into()),
            thinking_level: None,
            llm_refined: false,
            baseline_score: None,
            baseline_sub_scores: None,
            baseline_score_tier: None,
            baseline_decision: None,
            refinement_mode: None,
            evaluated_at: now,
        })
        .unwrap();

    let vip_tpl = store
        .create_default_template("VIP Template", None, "VIP template text", false)
        .unwrap();
    let _global_tpl = store
        .create_default_template("Global", None, "Global template text", true)
        .unwrap();

    // Broad Apply Rule matching ALL platforms must NOT change Inbox matching or unmatched_job.
    let _broad = store
        .create_apply_rule(&ApplyRule {
            name: "High Score Propose".into(),
            enabled: true,
            min_score: Some(85),
            filter_profile_id: Some(inbox_profile.id),
            apply_action: Some(ApplyAction::OpenPropose),
            price_position_pct: Some(80),
            ..ApplyRule::default()
        })
        .unwrap();
    let _stack = store
        .create_apply_rule(&ApplyRule {
            name: "Mostaql VIP Template".into(),
            enabled: true,
            platforms: vec![Platform::Mostaql],
            categories: vec![JobCategory::ProgrammingDevelopment],
            include_keywords: vec!["sqlite".into()],
            include_mode: KeywordMode::Any,
            default_template_id: Some(vip_tpl.id),
            extra_days: Some(4),
            price_position_pct: Some(15), // lower priority than High Score Propose
            ..ApplyRule::default()
        })
        .unwrap();

    // Verify Inbox matching stayed completely untouched.
    let unmatched_reloaded = store.get_job_by_id(unmatched_job.id).unwrap().unwrap();
    assert!(!unmatched_reloaded.is_matched);
    assert!(unmatched_reloaded.matched_profile_ids.is_empty());

    // Verify shared resolver stacks both rules cleanly on matched_job.
    let resolved = store.resolve_apply_settings_for_job(&matched_job).unwrap();
    assert_eq!(resolved.apply_action.value, ApplyAction::OpenPropose);
    assert_eq!(resolved.price_position_pct.value, 80);
    assert_eq!(resolved.extra_days.value, 4);
    assert_eq!(
        resolved.default_template.as_ref().map(|r| r.value.id),
        Some(vip_tpl.id)
    );
    assert!(matches!(
        resolved.apply_action.source,
        ApplySettingSource::Rule { ref rule_name, .. } if rule_name == "High Score Propose"
    ));
    assert!(matches!(
        resolved.extra_days.source,
        ApplySettingSource::Rule { ref rule_name, .. } if rule_name == "Mostaql VIP Template"
    ));
}

#[test]
fn settings_export_import_round_trips_apply_rules_and_clears_missing_fks() {
    let src_dir = TempDir::new().unwrap();
    let src = DesktopStore::open(src_dir.path().join("src.db")).unwrap();
    src.set_default_apply_action(ApplyAction::OpenPropose)
        .unwrap();
    let tpl = src
        .create_default_template("Local Only Tpl", None, "Local body", true)
        .unwrap();
    let rule = src
        .create_apply_rule(&ApplyRule {
            name: "Exported Rule".into(),
            enabled: true,
            platforms: vec![Platform::Mostaql],
            language: Some(PersonaLanguage::Ar),
            default_template_id: Some(tpl.id),
            apply_action: Some(ApplyAction::PrefillTemplate),
            include_style_examples: Some(true),
            price_position_pct: Some(60),
            extra_days: Some(3),
            ..ApplyRule::default()
        })
        .unwrap();

    let json = src.export_settings_json().unwrap();
    let parsed = parse_settings_import_json(json.as_bytes()).unwrap();
    assert_eq!(parsed.default_apply_action, ApplyAction::OpenPropose);
    assert_eq!(parsed.apply_rules.len(), 1);
    assert_eq!(parsed.apply_rules[0].name, "Exported Rule");

    // Import into a brand-new DB that does NOT have `default_templates.id == tpl.id`:
    // missing FK clears cleanly to None with zero FK error and zero ID remapping.
    let dst_dir = TempDir::new().unwrap();
    let dst = DesktopStore::open(dst_dir.path().join("dst.db")).unwrap();
    dst.import_settings(&parsed, SettingsImportMode::Replace)
        .unwrap();
    assert_eq!(
        dst.get_default_apply_action().unwrap(),
        ApplyAction::OpenPropose
    );
    let imported = dst.list_apply_rules().unwrap();
    assert_eq!(imported.len(), 1);
    assert_eq!(imported[0].id, rule.id);
    assert_eq!(imported[0].default_template_id, None);
    assert_eq!(imported[0].apply_action, Some(ApplyAction::PrefillTemplate));
    assert_eq!(imported[0].include_style_examples, Some(true));
    assert_eq!(imported[0].price_position_pct, Some(60));
    assert_eq!(imported[0].extra_days, Some(3));
}

#[test]
fn ai_generate_and_prefill_persists_resolves_and_round_trips_export_import() {
    let src_dir = TempDir::new().unwrap();
    let src = DesktopStore::open(src_dir.path().join("src.db")).unwrap();
    src.set_default_apply_action(ApplyAction::AiGenerateAndPrefill)
        .unwrap();
    assert_eq!(
        src.get_default_apply_action().unwrap(),
        ApplyAction::AiGenerateAndPrefill
    );
    assert_eq!(
        src.get_sync_state().unwrap().default_apply_action,
        ApplyAction::AiGenerateAndPrefill
    );

    let rule = src
        .create_apply_rule(&ApplyRule {
            name: "AI Prefill Rust Rule".into(),
            enabled: true,
            platforms: vec![Platform::Mostaql],
            apply_action: Some(ApplyAction::AiGenerateAndPrefill),
            include_style_examples: Some(true),
            price_position_pct: Some(65),
            extra_days: Some(2),
            ..ApplyRule::default()
        })
        .unwrap();
    let loaded = src.get_apply_rule(rule.id).unwrap().unwrap();
    assert_eq!(loaded.apply_action, Some(ApplyAction::AiGenerateAndPrefill));

    let json = src.export_settings_json().unwrap();
    assert!(json.contains("\"ai_generate_and_prefill\""));
    let parsed = parse_settings_import_json(json.as_bytes()).unwrap();
    assert_eq!(
        parsed.default_apply_action,
        ApplyAction::AiGenerateAndPrefill
    );

    let dst_dir = TempDir::new().unwrap();
    let dst = DesktopStore::open(dst_dir.path().join("dst.db")).unwrap();
    dst.import_settings(&parsed, SettingsImportMode::Replace)
        .unwrap();
    assert_eq!(
        dst.get_default_apply_action().unwrap(),
        ApplyAction::AiGenerateAndPrefill
    );
    let imported = dst.list_apply_rules().unwrap();
    assert_eq!(imported.len(), 1);
    assert_eq!(
        imported[0].apply_action,
        Some(ApplyAction::AiGenerateAndPrefill)
    );
}

#[test]
fn v40_to_v41_auto_submit_settings_khamsat_guard_dedup_cap_audit_and_export_round_trip() {
    use radar_core::{
        AUTO_SUBMIT_ACTION_BLOCKED_PREFILLED, AUTO_SUBMIT_ACTION_SUBMITTED,
        AUTO_SUBMIT_AUDIT_STAGE, ApplyAuditEntry, AutoSubmitMode, DraftStatus, ExecutionMode,
        ProposalDraft,
    };

    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("auto_submit.db");
    let now = Utc.with_ymd_and_hms(2026, 12, 30, 10, 0, 0).unwrap();

    // 1. Migrate a simulated v40 database (without #166 columns) to v41.
    {
        let store = DesktopStore::open(&db_path).unwrap();
        drop(store);
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "ALTER TABLE apply_policies DROP COLUMN auto_submit_mode;
             ALTER TABLE apply_policies DROP COLUMN auto_submit_min_score;
             ALTER TABLE apply_rules DROP COLUMN auto_submit;
             ALTER TABLE platform_preferences DROP COLUMN auto_submit_enabled;
             PRAGMA user_version = 40;",
        )
        .unwrap();
    }

    let store = DesktopStore::open(&db_path).unwrap();
    let policy_before = store.get_apply_policy().unwrap();
    assert_eq!(policy_before.auto_submit_mode, AutoSubmitMode::Off);
    assert_eq!(policy_before.auto_submit_min_score, None);
    assert!(
        !store
            .is_platform_auto_submit_enabled(Platform::Mostaql)
            .unwrap()
    );
    assert!(
        !store
            .is_platform_auto_submit_enabled(Platform::Khamsat)
            .unwrap()
    );

    // 2. set_auto_submit_settings persists without bumping rules_version and validates 0..=100.
    let updated = store
        .set_auto_submit_settings(AutoSubmitMode::RulesOnly, Some(80), now)
        .unwrap();
    assert_eq!(updated.auto_submit_mode, AutoSubmitMode::RulesOnly);
    assert_eq!(updated.auto_submit_min_score, Some(80));
    assert_eq!(updated.rules_version, policy_before.rules_version);
    assert!(
        store
            .set_auto_submit_settings(AutoSubmitMode::RulesOnly, Some(101), now)
            .is_err()
    );

    // 3. Khamsat toggle rejects enabling until #48 is completed.
    assert!(
        store
            .set_platform_auto_submit_enabled(Platform::Khamsat, true)
            .is_err()
    );
    assert!(
        !store
            .is_platform_auto_submit_enabled(Platform::Khamsat)
            .unwrap()
    );
    store
        .set_platform_auto_submit_enabled(Platform::Mostaql, true)
        .unwrap();
    assert!(
        store
            .is_platform_auto_submit_enabled(Platform::Mostaql)
            .unwrap()
    );

    // 4. count_cairo_day_actions deduplicates a prefilled draft and its synced proposal row to 1.
    let sj = radar_core::ServerJob {
        seq_id: 1,
        job: sample_job(Platform::Mostaql, "dup-100", "Rust job", "Need Rust"),
        detail_status: radar_core::DetailFetchStatus::Ready,
        detail_fetched_at: None,
        detail_last_attempt_at: None,
        detail_error: None,
    };
    let (saved_job, _) = store
        .upsert_server_job(&sj, JobSource::Server, &[], NotificationState::Dispatched)
        .unwrap();
    let draft = store
        .create_draft(&ProposalDraft {
            id: 0,
            job_id: Some(saved_job.id),
            platform: Platform::Mostaql,
            external_job_id: Some("dup-100".into()),
            system_prompt_id: None,
            template_id: None,
            prompt_template_id: None,
            draft_text: "Detailed Rust proposal body for testing dedup.".into(),
            model_name: None,
            execution_mode: Some(ExecutionMode::Prefill),
            provider: None,
            prompt_snapshot: None,
            suggested_bid: Some(250.0),
            suggested_days: Some(5),
            currency: Some("USD".into()),
            request_id: None,
            error_reason: None,
            expires_at: None,
            user_edited: false,
            style_example_ids: Vec::new(),
            linter_flags: Vec::new(),
            persona_id: None,
            persona_name: None,
            status: DraftStatus::Prefilled,
            created_at: now,
            updated_at: now,
        })
        .unwrap();
    // `create_draft` stamps `created_at`/`updated_at` with wall-clock UTC now; align them with
    // the test's fixed `now` before asserting Cairo-day counts (matching `analytics_tests.rs`).
    {
        let conn = Connection::open(&db_path).unwrap();
        let ts = radar_core::format_utc_secs(now);
        conn.execute(
            "UPDATE drafts SET created_at = ?1, updated_at = ?1 WHERE id = ?2",
            params![ts, draft.id],
        )
        .unwrap();
    }
    assert_eq!(
        store
            .count_cairo_day_actions(Platform::Mostaql, now)
            .unwrap(),
        1
    );
    store
        .ingest_synced_proposals(&radar_core::ProposalSyncPayload {
            platform: Platform::Mostaql,
            proposals: vec![radar_core::SyncedProposal {
                external_bid_id: Some("prop-1".into()),
                external_job_id: Some("dup-100".into()),
                project_title: Some("Rust job".into()),
                project_url: Some(saved_job.job.url.clone()),
                status: radar_core::ProposalStatus::Pending,
                raw_status: None,
                bid_amount: Some(250.0),
                currency: Some("USD".into()),
                duration_days: Some(5),
                body: Some("Detailed Rust proposal body for testing dedup.".into()),
                submitted_at: Some(now),
            }],
            quota: None,
            outcome: radar_core::ProposalSyncOutcome::Full,
            quota_warning: None,
        })
        .unwrap();
    assert_eq!(
        store
            .count_cairo_day_actions(Platform::Mostaql, now)
            .unwrap(),
        1,
        "prefilled draft + synced proposal for the same job must count as 1, not 2"
    );

    // 5. list_automation_audit_log filters to stage_reached IN ('auto_submit', 'auto_apply_arrival').
    store
        .append_apply_audit_log(&ApplyAuditEntry {
            id: 0,
            job_key: "mostaql:dup-100".into(),
            stage_reached: "stage2a".into(),
            gate_failure_reasons: Vec::new(),
            client_metrics_snapshot_json: None,
            profile_version: 1,
            rules_version: 1,
            llm_model: None,
            score: Some(85),
            rationale: Some("Stage 2a score".into()),
            prompt_excerpt: None,
            response_excerpt: None,
            system_prompt_id: None,
            style_example_ids: Vec::new(),
            linter_flags: Vec::new(),
            action_taken: "scored".into(),
            credit_balance_before: Some(12),
            credit_balance_after: None,
            error_code: None,
            occurred_at: now,
        })
        .unwrap();
    store
        .append_apply_audit_log(&ApplyAuditEntry {
            id: 0,
            job_key: "mostaql:dup-100".into(),
            stage_reached: AUTO_SUBMIT_AUDIT_STAGE.into(),
            gate_failure_reasons: Vec::new(),
            client_metrics_snapshot_json: None,
            profile_version: 1,
            rules_version: 1,
            llm_model: None,
            score: Some(88),
            rationale: Some("Armed by rule".into()),
            prompt_excerpt: None,
            response_excerpt: None,
            system_prompt_id: None,
            style_example_ids: Vec::new(),
            linter_flags: Vec::new(),
            action_taken: AUTO_SUBMIT_ACTION_SUBMITTED.into(),
            credit_balance_before: Some(12),
            credit_balance_after: None,
            error_code: None,
            occurred_at: now,
        })
        .unwrap();
    store
        .append_apply_audit_log(&ApplyAuditEntry {
            id: 0,
            job_key: "mostaql:dup-101".into(),
            stage_reached: AUTO_SUBMIT_AUDIT_STAGE.into(),
            gate_failure_reasons: vec!["score 60 < 80".into()],
            client_metrics_snapshot_json: None,
            profile_version: 1,
            rules_version: 1,
            llm_model: None,
            score: Some(60),
            rationale: Some("Blocked".into()),
            prompt_excerpt: None,
            response_excerpt: None,
            system_prompt_id: None,
            style_example_ids: Vec::new(),
            linter_flags: Vec::new(),
            action_taken: AUTO_SUBMIT_ACTION_BLOCKED_PREFILLED.into(),
            credit_balance_before: Some(12),
            credit_balance_after: None,
            error_code: Some("score_below_threshold".into()),
            occurred_at: now + chrono::Duration::seconds(5),
        })
        .unwrap();
    let audit = store.list_automation_audit_log(15).unwrap();
    assert_eq!(audit.len(), 2);
    assert_eq!(audit[0].action_taken, AUTO_SUBMIT_ACTION_BLOCKED_PREFILLED);
    assert_eq!(audit[1].action_taken, AUTO_SUBMIT_ACTION_SUBMITTED);

    // 6. Export / import round-trips auto_submit fields and clamps Khamsat false on import.
    store
        .create_apply_rule(&ApplyRule {
            name: "Auto Rule".into(),
            enabled: true,
            platforms: vec![Platform::Mostaql],
            auto_submit: Some(true),
            ..ApplyRule::default()
        })
        .unwrap();
    let json = store.export_settings_json().unwrap();
    let mut parsed = parse_settings_import_json(json.as_bytes()).unwrap();
    assert_eq!(parsed.auto_submit_mode, AutoSubmitMode::RulesOnly);
    assert_eq!(parsed.auto_submit_min_score, Some(80));
    assert_eq!(parsed.apply_rules[0].auto_submit, Some(true));
    assert!(
        parsed
            .platform_preferences
            .iter()
            .any(|p| p.platform == Platform::Mostaql && p.auto_submit_enabled)
    );
    // Simulate a tampered export claiming Khamsat auto_submit_enabled = true.
    for pref in &mut parsed.platform_preferences {
        if pref.platform == Platform::Khamsat {
            pref.auto_submit_enabled = true;
        }
    }
    let dst_dir = TempDir::new().unwrap();
    let dst = DesktopStore::open(dst_dir.path().join("dst.db")).unwrap();
    dst.import_settings(&parsed, SettingsImportMode::Replace)
        .unwrap();
    let dst_policy = dst.get_apply_policy().unwrap();
    assert_eq!(dst_policy.auto_submit_mode, AutoSubmitMode::RulesOnly);
    assert_eq!(dst_policy.auto_submit_min_score, Some(80));
    assert!(
        dst.is_platform_auto_submit_enabled(Platform::Mostaql)
            .unwrap()
    );
    assert!(
        !dst.is_platform_auto_submit_enabled(Platform::Khamsat)
            .unwrap()
    );
    assert_eq!(dst.list_apply_rules().unwrap()[0].auto_submit, Some(true));
}

#[test]
fn v41_to_v42_auto_apply_on_arrival_migration_draft_guard_khamsat_lock_audit_and_export_round_trip()
{
    use radar_core::{
        AUTO_APPLY_ACTION_SKIPPED, AUTO_APPLY_ARRIVAL_AUDIT_STAGE, AUTO_SUBMIT_ACTION_SUBMITTED,
        AUTO_SUBMIT_AUDIT_STAGE, ApplyAuditEntry, DraftStatus, ExecutionMode, ProposalDraft,
    };

    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("auto_apply.db");
    let now = chrono::Utc::now();

    // Simulate a v41 database by dropping v42 columns and downgrading user_version to 41.
    let _ = DesktopStore::open(&db_path).unwrap();
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "ALTER TABLE apply_policies DROP COLUMN auto_apply_on_arrival_enabled;
             ALTER TABLE apply_policies DROP COLUMN auto_apply_respect_quiet_hours;
             ALTER TABLE platform_preferences DROP COLUMN auto_apply_on_arrival_enabled;
             ALTER TABLE apply_rules DROP COLUMN auto_apply_on_arrival;
             PRAGMA user_version = 41;",
        )
        .unwrap();
    }

    // 1. Reopening migrates cleanly to v42 with safe defaults (off, respect quiet hours on).
    let store = DesktopStore::open(&db_path).unwrap();
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        let ver: i64 = conn
            .query_row("PRAGMA user_version;", [], |r| r.get(0))
            .unwrap();
        assert_eq!(ver, CURRENT_DESKTOP_SCHEMA_VERSION);
    }
    let policy_before = store.get_apply_policy().unwrap();
    assert!(!policy_before.auto_apply_on_arrival_enabled);
    assert!(policy_before.auto_apply_respect_quiet_hours);
    assert!(
        !store
            .is_platform_auto_apply_on_arrival_enabled(Platform::Mostaql)
            .unwrap()
    );
    assert!(
        !store
            .is_platform_auto_apply_on_arrival_enabled(Platform::Khamsat)
            .unwrap()
    );

    // 2. set_auto_apply_settings persists without bumping rules_version.
    let updated = store.set_auto_apply_settings(true, false, now).unwrap();
    assert!(updated.auto_apply_on_arrival_enabled);
    assert!(!updated.auto_apply_respect_quiet_hours);
    assert_eq!(updated.rules_version, policy_before.rules_version);

    // 3. Khamsat stays locked false until #48; Mostaql persists true.
    assert!(
        store
            .set_platform_auto_apply_on_arrival_enabled(Platform::Khamsat, true)
            .is_err()
    );
    assert!(
        !store
            .is_platform_auto_apply_on_arrival_enabled(Platform::Khamsat)
            .unwrap()
    );
    store
        .set_platform_auto_apply_on_arrival_enabled(Platform::Mostaql, true)
        .unwrap();
    assert!(
        store
            .is_platform_auto_apply_on_arrival_enabled(Platform::Mostaql)
            .unwrap()
    );

    // 4. has_active_draft_for_job blocks Queued|Final|Draft|Prefilled and ignores terminal states.
    let job_id = store
        .insert_incoming_job(
            &sample_job(Platform::Mostaql, "arr-1", "Rust Job", "Build Rust service"),
            JobSource::Server,
            Some(1),
            &[],
            NotificationState::Dispatched,
        )
        .unwrap()
        .unwrap()
        .id;
    let make_draft = |jid: Option<i64>, ext: &str, status: DraftStatus| ProposalDraft {
        id: 0,
        job_id: jid,
        platform: Platform::Mostaql,
        external_job_id: Some(ext.into()),
        system_prompt_id: None,
        template_id: None,
        prompt_template_id: None,
        draft_text: "body".into(),
        model_name: None,
        execution_mode: Some(ExecutionMode::Prefill),
        provider: None,
        prompt_snapshot: None,
        suggested_bid: Some(100.0),
        suggested_days: Some(5),
        currency: Some("USD".into()),
        request_id: None,
        error_reason: None,
        expires_at: None,
        user_edited: false,
        style_example_ids: Vec::new(),
        linter_flags: Vec::new(),
        persona_id: None,
        persona_name: None,
        status,
        created_at: now,
        updated_at: now,
    };
    for ignored in [
        DraftStatus::Archived,
        DraftStatus::Superseded,
        DraftStatus::Failed,
        DraftStatus::Expired,
    ] {
        let d = store
            .create_draft(&make_draft(Some(job_id), "arr-1", ignored))
            .unwrap();
        assert!(
            !store
                .has_active_draft_for_job(job_id, Platform::Mostaql, "arr-1")
                .unwrap(),
            "status {ignored:?} should not block arrival"
        );
        store.delete_draft(d.id).unwrap();
    }
    for blocking in [
        DraftStatus::Queued,
        DraftStatus::Final,
        DraftStatus::Draft,
        DraftStatus::Prefilled,
    ] {
        let d = store
            .create_draft(&make_draft(Some(job_id), "arr-1", blocking))
            .unwrap();
        assert!(
            store
                .has_active_draft_for_job(job_id, Platform::Mostaql, "arr-1")
                .unwrap(),
            "status {blocking:?} should block arrival"
        );
        store.delete_draft(d.id).unwrap();
    }
    // Also matches unlinked draft by (platform, external_job_id).
    store
        .create_draft(&make_draft(None, "arr-1", DraftStatus::Prefilled))
        .unwrap();
    assert!(
        store
            .has_active_draft_for_job(job_id, Platform::Mostaql, "arr-1")
            .unwrap()
    );

    // 5. list_automation_audit_log includes both auto_submit and auto_apply_arrival.
    store
        .append_apply_audit_log(&ApplyAuditEntry {
            id: 0,
            job_key: "mostaql:arr-1".into(),
            stage_reached: "stage2a".into(),
            gate_failure_reasons: Vec::new(),
            client_metrics_snapshot_json: None,
            profile_version: 1,
            rules_version: 1,
            llm_model: None,
            score: Some(80),
            rationale: None,
            prompt_excerpt: None,
            response_excerpt: None,
            system_prompt_id: None,
            style_example_ids: Vec::new(),
            linter_flags: Vec::new(),
            action_taken: "scored".into(),
            credit_balance_before: None,
            credit_balance_after: None,
            error_code: None,
            occurred_at: now,
        })
        .unwrap();
    store
        .append_apply_audit_log(&ApplyAuditEntry {
            id: 0,
            job_key: "mostaql:arr-1".into(),
            stage_reached: AUTO_SUBMIT_AUDIT_STAGE.into(),
            gate_failure_reasons: Vec::new(),
            client_metrics_snapshot_json: None,
            profile_version: 1,
            rules_version: 1,
            llm_model: None,
            score: Some(88),
            rationale: None,
            prompt_excerpt: None,
            response_excerpt: None,
            system_prompt_id: None,
            style_example_ids: Vec::new(),
            linter_flags: Vec::new(),
            action_taken: AUTO_SUBMIT_ACTION_SUBMITTED.into(),
            credit_balance_before: Some(10),
            credit_balance_after: None,
            error_code: None,
            occurred_at: now,
        })
        .unwrap();
    store
        .append_apply_audit_log(&ApplyAuditEntry {
            id: 0,
            job_key: "mostaql:arr-2".into(),
            stage_reached: AUTO_APPLY_ARRIVAL_AUDIT_STAGE.into(),
            gate_failure_reasons: vec!["Quiet hours active".into()],
            client_metrics_snapshot_json: None,
            profile_version: 1,
            rules_version: 1,
            llm_model: None,
            score: Some(85),
            rationale: None,
            prompt_excerpt: None,
            response_excerpt: None,
            system_prompt_id: None,
            style_example_ids: Vec::new(),
            linter_flags: Vec::new(),
            action_taken: AUTO_APPLY_ACTION_SKIPPED.into(),
            credit_balance_before: Some(10),
            credit_balance_after: None,
            error_code: Some("quiet_hours_active".into()),
            occurred_at: now + chrono::Duration::seconds(5),
        })
        .unwrap();
    let audit = store.list_automation_audit_log(10).unwrap();
    assert_eq!(audit.len(), 2);
    assert_eq!(audit[0].stage_reached, AUTO_APPLY_ARRIVAL_AUDIT_STAGE);
    assert_eq!(audit[1].stage_reached, AUTO_SUBMIT_AUDIT_STAGE);

    // 6. Export/import round-trips v42 fields and clamps tampered Khamsat false.
    store
        .create_apply_rule(&ApplyRule {
            name: "Arrival Rule".into(),
            enabled: true,
            platforms: vec![Platform::Mostaql],
            auto_apply_on_arrival: Some(true),
            ..ApplyRule::default()
        })
        .unwrap();
    let json = store.export_settings_json().unwrap();
    let mut parsed = parse_settings_import_json(json.as_bytes()).unwrap();
    assert!(parsed.auto_apply_on_arrival_enabled);
    assert!(!parsed.auto_apply_respect_quiet_hours);
    assert_eq!(parsed.apply_rules[0].auto_apply_on_arrival, Some(true));
    assert!(
        parsed
            .platform_preferences
            .iter()
            .any(|p| p.platform == Platform::Mostaql && p.auto_apply_on_arrival_enabled)
    );
    for pref in &mut parsed.platform_preferences {
        if pref.platform == Platform::Khamsat {
            pref.auto_apply_on_arrival_enabled = true;
        }
    }
    let dst_dir = TempDir::new().unwrap();
    let dst = DesktopStore::open(dst_dir.path().join("dst.db")).unwrap();
    dst.import_settings(&parsed, SettingsImportMode::Replace)
        .unwrap();
    let dst_pol = dst.get_apply_policy().unwrap();
    assert!(dst_pol.auto_apply_on_arrival_enabled);
    assert!(!dst_pol.auto_apply_respect_quiet_hours);
    assert!(
        dst.is_platform_auto_apply_on_arrival_enabled(Platform::Mostaql)
            .unwrap()
    );
    assert!(
        !dst.is_platform_auto_apply_on_arrival_enabled(Platform::Khamsat)
            .unwrap()
    );
    assert_eq!(
        dst.list_apply_rules().unwrap()[0].auto_apply_on_arrival,
        Some(true)
    );
}

fn automation_audit_entry(
    stage: &str,
    action: &str,
    occurred_at: chrono::DateTime<Utc>,
    error_code: Option<&str>,
) -> radar_core::ApplyAuditEntry {
    radar_core::ApplyAuditEntry {
        id: 0,
        job_key: "mostaql:audit-summary".into(),
        stage_reached: stage.into(),
        gate_failure_reasons: Vec::new(),
        client_metrics_snapshot_json: None,
        profile_version: 1,
        rules_version: 1,
        llm_model: None,
        score: None,
        rationale: None,
        prompt_excerpt: None,
        response_excerpt: None,
        system_prompt_id: None,
        style_example_ids: Vec::new(),
        linter_flags: Vec::new(),
        action_taken: action.into(),
        credit_balance_before: None,
        credit_balance_after: None,
        error_code: error_code.map(str::to_owned),
        occurred_at,
    }
}

#[test]
fn automation_audit_summary_counts_each_outcome_once_across_rolling_windows() {
    use radar_core::{
        AUTO_APPLY_ACTION_PREFILLED, AUTO_APPLY_ACTION_SKIPPED, AUTO_APPLY_ARRIVAL_AUDIT_STAGE,
        AUTO_SUBMIT_ACTION_AMBIGUOUS, AUTO_SUBMIT_ACTION_BLOCKED_ABORTED,
        AUTO_SUBMIT_ACTION_BLOCKED_PREFILLED, AUTO_SUBMIT_ACTION_FAILED,
        AUTO_SUBMIT_ACTION_SUBMITTED, AUTO_SUBMIT_AUDIT_STAGE,
    };
    use radar_storage::{AutomationAuditSummary, AutomationAuditWindow};

    let dir = TempDir::new().unwrap();
    let store = DesktopStore::open(dir.path().join("automation.db")).unwrap();
    let now = Utc.with_ymd_and_hms(2026, 12, 30, 10, 0, 0).unwrap();
    let week = now - chrono::Duration::days(7);
    let month = now - chrono::Duration::days(30);
    let second = chrono::Duration::seconds(1);
    assert_eq!(
        store.automation_audit_summary(now).unwrap(),
        AutomationAuditSummary::default()
    );

    let click = AUTO_SUBMIT_AUDIT_STAGE;
    let arrival = AUTO_APPLY_ARRIVAL_AUDIT_STAGE;
    let mut entries = vec![
        automation_audit_entry(click, AUTO_SUBMIT_ACTION_SUBMITTED, now, None),
        automation_audit_entry(arrival, AUTO_APPLY_ACTION_PREFILLED, month, None),
        automation_audit_entry(click, AUTO_SUBMIT_ACTION_FAILED, week, Some("bridge_error")),
        automation_audit_entry(
            click,
            AUTO_SUBMIT_ACTION_AMBIGUOUS,
            now,
            Some("submit_ambiguous"),
        ),
        automation_audit_entry(
            click,
            AUTO_SUBMIT_ACTION_BLOCKED_PREFILLED,
            week,
            Some("daily_cap_reached"),
        ),
        automation_audit_entry(
            click,
            AUTO_SUBMIT_ACTION_BLOCKED_ABORTED,
            week - second,
            Some("quota_stale"),
        ),
        automation_audit_entry(
            arrival,
            AUTO_APPLY_ACTION_SKIPPED,
            now,
            Some("daily_cap_reached"),
        ),
        automation_audit_entry(arrival, AUTO_APPLY_ACTION_SKIPPED, month, None),
        // Outside the windows, scoring-only and unrecognized events do not count.
        automation_audit_entry(click, AUTO_SUBMIT_ACTION_SUBMITTED, now + second, None),
        automation_audit_entry(arrival, AUTO_APPLY_ACTION_PREFILLED, month - second, None),
        automation_audit_entry("stage1_rejected", AUTO_APPLY_ACTION_SKIPPED, now, None),
        automation_audit_entry(click, "unknown_action", now, None),
    ];
    for (age, code) in [
        (1, Some("stage1_screening_failed")),
        (3, Some("unknown")),
        (6, None),
    ] {
        let mut entry = automation_audit_entry(arrival, AUTO_APPLY_ACTION_SKIPPED, now, code);
        let gate = radar_core::Stage1GateFailure::ClientAccountTooNew {
            age_days: age,
            min_days: 30,
        };
        entry.gate_failure_reasons = vec![
            radar_core::ArrivalPreflightFailure::Stage1ScreeningFailed {
                reasons: vec![gate.summary()],
            }
            .summary(),
            "Job score 30 is below minimum 60".into(),
        ];
        entries.push(entry);
    }
    for entry in &entries {
        store.append_apply_audit_log(entry).unwrap();
    }

    let summary = store.automation_audit_summary(now).unwrap();
    assert_eq!(summary, AutomationAuditSummary::from_entries(&entries, now));
    assert_eq!(
        summary.last_7_days,
        AutomationAuditWindow {
            auto_submitted: 1,
            prefilled: 0,
            skipped: 4,
            blocked: 1,
            failed: 1,
            ambiguous: 1,
            top_reasons: vec![
                ("min_account_age_days".into(), 3),
                ("daily_cap_reached".into(), 2)
            ],
        }
    );
    assert_eq!(
        summary.last_30_days,
        AutomationAuditWindow {
            auto_submitted: 1,
            prefilled: 1,
            skipped: 5,
            blocked: 2,
            failed: 1,
            ambiguous: 1,
            top_reasons: vec![
                ("min_account_age_days".into(), 3),
                ("daily_cap_reached".into(), 2),
                ("quota_stale".into(), 1),
                ("unknown".into(), 1)
            ],
        }
    );
}

#[test]
fn automation_audit_summary_groups_the_first_screening_gate_across_jobs() {
    use radar_core::{
        AUTO_SUBMIT_ACTION_BLOCKED_ABORTED, AUTO_SUBMIT_AUDIT_STAGE, AutoSubmitGuardrailFailure,
        Stage1GateFailure,
    };
    let dir = TempDir::new().unwrap();
    let store = DesktopStore::open(dir.path().join("automation.db")).unwrap();
    let now = Utc::now();
    for gate in [
        Stage1GateFailure::OffersCapExceeded {
            offers: 26,
            max_offers: 20,
        },
        Stage1GateFailure::OffersCapExceeded {
            offers: 41,
            max_offers: 30,
        },
        Stage1GateFailure::MissingBudget,
        Stage1GateFailure::DeliveryDaysAboveMax {
            job_days: 10,
            max_days: 4,
        },
    ] {
        let failure = AutoSubmitGuardrailFailure::Stage1ScreeningFailed {
            reasons: vec![
                gate.summary(),
                Stage1GateFailure::FreelancerUnavailable.summary(),
            ],
        };
        let mut entry = automation_audit_entry(
            AUTO_SUBMIT_AUDIT_STAGE,
            AUTO_SUBMIT_ACTION_BLOCKED_ABORTED,
            now,
            Some(failure.code()),
        );
        entry.gate_failure_reasons.push(failure.summary());
        store.append_apply_audit_log(&entry).unwrap();
    }
    let summary = store.automation_audit_summary(now).unwrap();
    assert_eq!(
        summary.last_7_days.top_reasons,
        vec![
            ("offers_cap_exceeded".into(), 2),
            ("delivery_days_above_max".into(), 1),
            ("missing_budget".into(), 1),
        ]
    );
}

#[test]
fn automation_audit_summary_ranks_reasons_beyond_the_recent_log_limit() {
    use radar_core::{AUTO_APPLY_ACTION_SKIPPED, AUTO_APPLY_ARRIVAL_AUDIT_STAGE};

    let dir = TempDir::new().unwrap();
    let store = DesktopStore::open(dir.path().join("automation.db")).unwrap();
    let now = Utc.with_ymd_and_hms(2026, 12, 30, 10, 0, 0).unwrap();
    for code in std::iter::repeat_n("quiet_hours_active", 201).chain([
        "min_score_not_met",
        "daily_cap_reached",
        "quota_stale",
        "already_bid",
        "queue_full",
    ]) {
        store
            .append_apply_audit_log(&automation_audit_entry(
                AUTO_APPLY_ARRIVAL_AUDIT_STAGE,
                AUTO_APPLY_ACTION_SKIPPED,
                now,
                Some(code),
            ))
            .unwrap();
    }

    let summary = store.automation_audit_summary(now).unwrap();
    assert_eq!(summary.last_7_days, summary.last_30_days);
    assert_eq!(summary.last_7_days.skipped, 206);
    assert_eq!(
        summary.last_7_days.top_reasons,
        vec![
            ("quiet_hours_active".into(), 201),
            ("already_bid".into(), 1),
            ("daily_cap_reached".into(), 1),
            ("min_score_not_met".into(), 1),
            ("queue_full".into(), 1),
        ]
    );
}

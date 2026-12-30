use chrono::{TimeZone, Utc};
use radar_core::{
    ApplyAction, ApplyDecisionKind, ApplyDecisionRecord, ApplyRule, ApplySettingSource,
    DetailFetchMeta, FilterProfile, JobCategory, JobSource, KeywordMode, NotificationState,
    PersonaFields, PersonaLanguage, Platform, ProjectType, ScrapedJob, SettingsImportMode,
};
use radar_storage::{CURRENT_DESKTOP_SCHEMA_VERSION, DesktopStore, parse_settings_import_json};
use rusqlite::Connection;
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
    assert_eq!(version, 40);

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

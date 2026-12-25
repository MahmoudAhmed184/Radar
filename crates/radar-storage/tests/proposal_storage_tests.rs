use chrono::Utc;
use radar_core::{
    DEFAULT_GEMINI_MODEL_ID, DraftStatus, ExecutionMode, JobSource, NotificationState, Platform,
    ProposalDraft, ProposalOrigin, ProposalOutcome, ProposalRecord, ProposalStatus, ScrapedJob,
    ThinkingLevel,
};
use radar_storage::DesktopStore;
use tempfile::tempdir;

fn make_job(platform: Platform, ext_id: &str) -> ScrapedJob {
    ScrapedJob {
        platform,
        external_id: ext_id.into(),
        title: "Build SQLite sync tool".into(),
        description: "Need Rust CLI".into(),
        url: format!("https://{}.com/project/{ext_id}", platform.as_str()),
        budget_min: Some(150.0),
        budget_max: Some(300.0),
        currency: Some("USD".into()),
        budget_raw: Some("$150 - $300".into()),
        category: Some("Programming".into()),
        skills: vec!["Rust".into(), "SQLite".into()],
        offers_count: Some(3),
        project_type: None,
        renew_every: None,
        renew_raw: None,
        duration_raw: None,
        duration_days: None,
        project_status: None,
        client_metrics_json: None,
        posted_at: Some(Utc::now()),
        posted_raw: None,
        scraped_at: Utc::now(),
    }
}

#[test]
fn additive_migration_from_v1_drops_past_proposals_backfills_applied_and_seeds_once() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("v1.db");
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE jobs (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                server_seq_id INTEGER,
                source TEXT NOT NULL,
                platform TEXT NOT NULL,
                external_id TEXT NOT NULL,
                title TEXT NOT NULL,
                description TEXT NOT NULL,
                url TEXT NOT NULL,
                budget_min REAL,
                budget_max REAL,
                currency TEXT,
                category TEXT,
                skills_json TEXT NOT NULL,
                offers_count INTEGER,
                posted_at TEXT,
                posted_raw TEXT,
                scraped_at TEXT NOT NULL,
                is_read INTEGER NOT NULL DEFAULT 0,
                is_bookmarked INTEGER NOT NULL DEFAULT 0,
                is_applied INTEGER NOT NULL DEFAULT 0,
                is_hidden INTEGER NOT NULL DEFAULT 0,
                is_matched INTEGER NOT NULL DEFAULT 0,
                matched_profile_ids_json TEXT NOT NULL DEFAULT '[]',
                notification_state TEXT NOT NULL DEFAULT 'not_matched',
                UNIQUE(platform, external_id)
            );
            INSERT INTO jobs (source, platform, external_id, title, description, url, skills_json, scraped_at, is_applied)
            VALUES ('server', 'mostaql', '77', 'Legacy applied', 'Desc', 'https://mostaql.com/project/77', '[]', '2026-12-20T10:00:00Z', 1);
            CREATE TABLE sync_state (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                server_base_url TEXT NOT NULL DEFAULT 'http://100.64.0.1:8787',
                last_synced_seq_id INTEGER NOT NULL DEFAULT 0,
                alerts_paused INTEGER NOT NULL DEFAULT 0,
                sidebar_collapsed INTEGER NOT NULL DEFAULT 0,
                theme_mode TEXT NOT NULL DEFAULT 'auto'
            );
            INSERT INTO sync_state (id) VALUES (1);
            CREATE TABLE past_proposals (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                platform TEXT NOT NULL,
                external_job_id TEXT,
                title TEXT NOT NULL,
                body TEXT NOT NULL,
                outcome TEXT,
                bid_amount REAL,
                currency TEXT,
                created_at TEXT NOT NULL
            );
            INSERT INTO past_proposals (platform, external_job_id, title, body, outcome, bid_amount, currency, created_at)
            VALUES ('khamsat', '12', 'Old won bid', 'My winning pitch', 'won', 120.0, 'USD', '2026-12-01T00:00:00Z');
            CREATE TABLE default_templates (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL UNIQUE, category TEXT, body TEXT NOT NULL, updated_at TEXT NOT NULL);
            CREATE TABLE system_prompts (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL UNIQUE, prompt_text TEXT NOT NULL, is_default INTEGER NOT NULL DEFAULT 0, updated_at TEXT NOT NULL);
            CREATE TABLE drafts (id INTEGER PRIMARY KEY AUTOINCREMENT, job_id INTEGER REFERENCES jobs(id) ON DELETE SET NULL, platform TEXT NOT NULL, external_job_id TEXT, system_prompt_id INTEGER REFERENCES system_prompts(id) ON DELETE SET NULL, template_id INTEGER REFERENCES default_templates(id) ON DELETE SET NULL, draft_text TEXT NOT NULL, model_name TEXT, status TEXT NOT NULL DEFAULT 'draft', created_at TEXT NOT NULL, updated_at TEXT NOT NULL);",
        )
        .unwrap();
    }

    let store = DesktopStore::open(&db_path).unwrap();
    assert!(
        !store
            .table_names()
            .unwrap()
            .contains(&"past_proposals".to_string())
    );

    let proposals = store.list_proposals(true).unwrap();
    assert_eq!(proposals.len(), 2);
    assert!(
        proposals
            .iter()
            .any(|p| p.external_job_id.as_deref() == Some("12")
                && p.outcome == Some(ProposalOutcome::Won))
    );
    assert!(
        proposals
            .iter()
            .any(|p| p.external_job_id.as_deref() == Some("77")
                && p.source == ProposalOrigin::Manual)
    );

    // Seeded starters exist once; deleting them persists across reopen.
    let templates = store.list_prompt_templates().unwrap();
    assert_eq!(templates.len(), 3);
    store.delete_prompt_template(templates[0].id).unwrap();
    drop(store);

    let reopened = DesktopStore::open(&db_path).unwrap();
    assert_eq!(reopened.list_prompt_templates().unwrap().len(), 2);

    // Non-destructive restore adds back missing starter only.
    assert_eq!(reopened.restore_default_prompts().unwrap(), 1);
    assert_eq!(reopened.list_prompt_templates().unwrap().len(), 3);
}

#[test]
fn ai_settings_has_no_secret_columns_and_persists_cleanly() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("desktop.db");
    let store = DesktopStore::open(&db_path).unwrap();

    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let cols: Vec<String> = conn
        .prepare("PRAGMA table_info(ai_settings)")
        .unwrap()
        .query_map([], |r| r.get(1))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    for col in &cols {
        assert!(
            !col.contains("api_key"),
            "secret column {col} found in ai_settings"
        );
        assert!(
            !col.contains("token")
                || matches!(
                    col.as_str(),
                    "gemini_max_output_tokens" | "gemini_max_tokens_enabled"
                ),
            "secret column {col} found in ai_settings"
        );
    }

    let mut cfg = store.get_ai_settings().unwrap();
    assert_eq!(cfg.gemini_model_id, DEFAULT_GEMINI_MODEL_ID);
    assert_eq!(cfg.gemini_thinking_level, ThinkingLevel::Low);
    assert_eq!(cfg.gemini_temperature, None);
    assert_eq!(cfg.gemini_max_output_tokens, Some(8192));
    assert_eq!(cfg.bridge_port, 8788);
    assert!(!cfg.gemini_privacy_confirmed);

    cfg.default_execution_mode = ExecutionMode::DirectApi;
    cfg.gemini_privacy_confirmed = true;
    cfg.gemini_thinking_level = ThinkingLevel::High;
    cfg.gemini_temperature = Some(0.65);
    cfg.gemini_max_output_tokens = None;
    store.update_ai_settings(&cfg).unwrap();

    let reloaded = store.get_ai_settings().unwrap();
    assert_eq!(reloaded.default_execution_mode, ExecutionMode::DirectApi);
    assert!(reloaded.gemini_privacy_confirmed);
    assert_eq!(reloaded.gemini_thinking_level, ThinkingLevel::High);
    assert!((reloaded.gemini_temperature.unwrap() - 0.65).abs() < 1e-6);
    assert_eq!(reloaded.gemini_max_output_tokens, None);
}

#[test]
fn v2_to_v3_migration_upgrades_defaults_and_persists_last_used_template_id() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("v2.db");
    {
        let store = DesktopStore::open(&db_path).unwrap();
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute(
            "UPDATE ai_settings SET gemini_model_id = 'gemini-2.5-flash', gemini_max_output_tokens = 2048 WHERE id = 1",
            [],
        )
        .unwrap();
        conn.pragma_update(None, "user_version", 2_i64).unwrap();
        drop(store);
    }

    let store = DesktopStore::open(&db_path).unwrap();
    let cfg = store.get_ai_settings().unwrap();
    assert_eq!(cfg.gemini_model_id, "gemini-helium");
    assert_eq!(cfg.gemini_thinking_level, ThinkingLevel::Low);
    assert_eq!(cfg.gemini_temperature, None);
    assert_eq!(cfg.gemini_max_output_tokens, Some(8192));

    let tpls = store.list_prompt_templates().unwrap();
    assert!(store.get_last_used_template_id().unwrap().is_none());
    store.set_last_used_template_id(Some(tpls[1].id)).unwrap();
    assert_eq!(store.get_last_used_template_id().unwrap(), Some(tpls[1].id));
}

#[test]
fn multiple_drafts_per_job_do_not_toggle_is_applied_until_saved_to_proposals() {
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();

    let job = store
        .insert_incoming_job(
            &make_job(Platform::Mostaql, "999"),
            JobSource::Server,
            Some(1),
            &[],
            NotificationState::NotMatched,
        )
        .unwrap()
        .unwrap();
    assert!(!job.is_applied);

    let now = Utc::now();
    let d1 = store
        .create_draft(&ProposalDraft {
            id: 0,
            job_id: Some(job.id),
            platform: Platform::Mostaql,
            external_job_id: Some("999".into()),
            system_prompt_id: None,
            template_id: None,
            prompt_template_id: None,
            draft_text: "First draft".into(),
            model_name: Some(DEFAULT_GEMINI_MODEL_ID.into()),
            execution_mode: Some(ExecutionMode::DirectApi),
            provider: Some("gemini".into()),
            prompt_snapshot: Some("prompt".into()),
            suggested_bid: None,
            suggested_days: None,
            currency: Some("USD".into()),
            request_id: None,
            error_reason: None,
            expires_at: None,
            user_edited: false,
            past_proposal_ids: vec![],
            linter_flags: vec![],
            persona_id: None,
            persona_name: None,
            status: DraftStatus::Draft,
            created_at: now,
            updated_at: now,
        })
        .unwrap();
    let _d2 = store
        .create_draft(&ProposalDraft {
            id: 0,
            draft_text: "Second draft".into(),
            execution_mode: Some(ExecutionMode::WebBridge),
            provider: Some("claude".into()),
            ..d1.clone()
        })
        .unwrap();

    assert_eq!(store.list_drafts_for_job(job.id).unwrap().len(), 2);
    assert!(
        !store
            .get_job_by_composite_key(Platform::Mostaql, "999")
            .unwrap()
            .unwrap()
            .is_applied,
        "creating drafts must never auto-mark job as applied"
    );

    let now = chrono::Utc::now();
    let prop = store
        .create_proposal(&ProposalRecord {
            id: 0,
            job_id: Some(job.id),
            platform: Platform::Mostaql,
            external_job_id: Some("999".into()),
            external_bid_id: None,
            source: ProposalOrigin::Manual,
            project_title: "Build SQLite sync tool".into(),
            project_url: "https://mostaql.com/project/999".into(),
            status: ProposalStatus::Completed,
            raw_status: None,
            bid_amount: Some(220.0),
            currency: Some("USD".into()),
            duration_days: None,
            body: Some("Second draft".into()),
            notes: None,
            submitted_at: Some(now),
            last_seen_at: None,
            is_hidden: false,
            is_pinned: false,
            language: None,
            skills: Vec::new(),
            category: None,
            outcome: Some(ProposalOutcome::Won),
            created_at: now,
            updated_at: now,
        })
        .unwrap();
    assert_eq!(prop.status, ProposalStatus::Completed);
    assert!(
        store
            .get_job_by_composite_key(Platform::Mostaql, "999")
            .unwrap()
            .unwrap()
            .is_applied
    );

    // Deleting the sole submitted proposal recomputes is_applied back to false.
    store.delete_proposal(prop.id).unwrap();
    assert!(
        !store
            .get_job_by_composite_key(Platform::Mostaql, "999")
            .unwrap()
            .unwrap()
            .is_applied
    );
}

#[test]
fn system_prompts_and_prompt_templates_crud_enforces_nocase_uniqueness() {
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();

    let sp = store
        .create_system_prompt("Arabic Expert", "اكتب عرضا احترافيا", true)
        .unwrap();
    assert!(sp.is_default);
    store
        .update_system_prompt(sp.id, "Arabic Expert v2", "Updated", true)
        .unwrap();
    let sps = store.list_system_prompts().unwrap();
    assert_eq!(sps.iter().filter(|x| x.is_default).count(), 1);
    assert!(
        sps.iter()
            .any(|x| x.name == "Arabic Expert v2" && x.is_default)
    );

    let tpl = store
        .create_prompt_template("My Template", Some("Dev"), "Title: {title}", Some(sp.id))
        .unwrap();
    // Case-insensitive duplicate fails cleanly.
    assert!(
        store
            .create_prompt_template("my template", None, "Dup", None)
            .is_err()
    );
    store
        .update_prompt_template(tpl.id, "My Template", None, "Updated {title}", None)
        .unwrap();
    assert_eq!(
        store
            .list_prompt_templates()
            .unwrap()
            .into_iter()
            .find(|t| t.id == tpl.id)
            .unwrap()
            .body,
        "Updated {title}"
    );
    store.delete_prompt_template(tpl.id).unwrap();
    assert!(
        !store
            .list_prompt_templates()
            .unwrap()
            .iter()
            .any(|t| t.id == tpl.id)
    );

    let _unused = ProposalRecord {
        id: 0,
        job_id: None,
        platform: Platform::Mostaql,
        external_job_id: None,
        external_bid_id: None,
        source: ProposalOrigin::Manual,
        project_title: "T".into(),
        project_url: "https://mostaql.com".into(),
        status: ProposalStatus::Pending,
        raw_status: None,
        bid_amount: None,
        currency: None,
        duration_days: None,
        body: None,
        notes: None,
        submitted_at: None,
        last_seen_at: None,
        is_hidden: false,
        is_pinned: false,
        language: None,
        skills: vec![],
        category: None,
        outcome: None,
        created_at: Utc::now(),
        updated_at: Utc::now(),
    };
}

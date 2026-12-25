use chrono::Utc;
use radar_core::{
    DEFAULT_GEMINI_MODEL_ID, DraftStatus, ExecutionMode, JobSource, NotificationState, Platform,
    PlatformQuota, ProposalDraft, ProposalOrigin, ProposalOutcome, ProposalRecord, ProposalStatus,
    ProposalSyncAuthStatus, ProposalSyncOutcome, ProposalSyncPayload, ScrapedJob, SyncedProposal,
    ThinkingLevel,
};
use radar_storage::{DesktopStore, JobListFilter, ServerStore, merge_linked_note, normalize_note};
use rusqlite::Connection;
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
            style_example_ids: vec![],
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

fn sample_proposal(job_id: Option<i64>, notes: Option<&str>) -> ProposalRecord {
    let now = Utc::now();
    ProposalRecord {
        id: 0,
        job_id,
        platform: Platform::Mostaql,
        external_job_id: None,
        external_bid_id: None,
        source: ProposalOrigin::Manual,
        project_title: "Sample proposal".into(),
        project_url: "https://mostaql.com/project/sample".into(),
        status: ProposalStatus::Pending,
        raw_status: None,
        bid_amount: Some(300.0),
        currency: Some("USD".into()),
        duration_days: Some(5),
        body: Some("Proposal body".into()),
        notes: notes.map(ToOwned::to_owned),
        submitted_at: Some(now),
        last_seen_at: None,
        is_hidden: false,
        is_pinned: false,
        language: None,
        skills: vec!["Rust".into()],
        category: None,
        outcome: None,
        created_at: now,
        updated_at: now,
    }
}

#[test]
fn job_notes_normalization_cleanup_and_privacy_boundary() {
    assert_eq!(normalize_note(""), None);
    assert_eq!(normalize_note("   "), None);
    assert_eq!(normalize_note("\n\t  \r\n"), None);
    assert_eq!(
        normalize_note("  line 1\n\nline 2  "),
        Some("line 1\n\nline 2".to_string())
    );
    assert_eq!(
        merge_linked_note(Some("Base note"), Some("Base note")),
        Some("Base note".to_string())
    );
    assert_eq!(
        merge_linked_note(Some("Header\nBase note\nFooter"), Some("  Base note  ")),
        Some("Header\nBase note\nFooter".to_string())
    );
    assert_eq!(
        merge_linked_note(Some("Job note"), Some("Proposal note")),
        Some("Job note\n\n---\nProposal note".to_string())
    );

    let dir = tempdir().unwrap();
    let db_path = dir.path().join("desktop.db");
    let store = DesktopStore::open(&db_path).unwrap();
    let server_store = ServerStore::open(dir.path().join("server.db")).unwrap();

    // Privacy: ServerStore has no `notes` column on `jobs`.
    let srv_conn = Connection::open(dir.path().join("server.db")).unwrap();
    let srv_cols: Vec<String> = srv_conn
        .prepare("PRAGMA table_info(jobs)")
        .unwrap()
        .query_map([], |r| r.get(1))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert!(!srv_cols.iter().any(|c| c == "notes"));
    drop(server_store);

    let job = store
        .insert_incoming_job(
            &make_job(Platform::Mostaql, "note-1"),
            JobSource::Server,
            Some(1),
            &[],
            NotificationState::NotMatched,
        )
        .unwrap()
        .unwrap();

    // Save non-empty multiline note with surrounding whitespace.
    let saved = store
        .set_job_note(job.id, "  \n  secretneedle42\nملاحظة داخلية  \t ")
        .unwrap();
    assert_eq!(saved.as_deref(), Some("secretneedle42\nملاحظة داخلية"));
    assert_eq!(
        store.get_job_by_id(job.id).unwrap().unwrap().notes,
        Some("secretneedle42\nملاحظة داخلية".to_string())
    );

    // Non-null note protects job in cleanup predicate; excluded from search_text_norm & FTS5.
    let conn = Connection::open(&db_path).unwrap();
    let protected: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM jobs WHERE id = ?1 AND notes IS NOT NULL",
            rusqlite::params![job.id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(protected, 1);
    let search_norm: String = conn
        .query_row(
            "SELECT search_text_norm FROM jobs WHERE id = ?1",
            rusqlite::params![job.id],
            |r| r.get(0),
        )
        .unwrap();
    assert!(!search_norm.contains("secretneedle42"));
    let fts_hits = store
        .search_jobs(JobListFilter::All, None, "secretneedle42", 10)
        .unwrap();
    assert!(fts_hits.is_empty());

    // Server refresh / detail update never clobbers private notes.
    let refreshed = radar_core::ServerJob {
        seq_id: 1,
        job: make_job(Platform::Mostaql, "note-1"),
        detail_status: radar_core::DetailFetchStatus::Ready,
        detail_fetched_at: Some(Utc::now()),
        detail_last_attempt_at: Some(Utc::now()),
        detail_error: None,
    };
    let (after_refresh, inserted) = store
        .upsert_server_job(
            &refreshed,
            JobSource::Server,
            &[],
            NotificationState::NotMatched,
        )
        .unwrap();
    assert!(!inserted);
    assert_eq!(
        after_refresh.notes.as_deref(),
        Some("secretneedle42\nملاحظة داخلية")
    );

    // Clearing to whitespace/empty stores SQL NULL so cleanup eligibility resumes.
    for empty in ["", "   ", "\n\t"] {
        assert_eq!(store.set_job_note(job.id, empty).unwrap(), None);
        let is_null: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM jobs WHERE id = ?1 AND notes IS NULL",
                rusqlite::params![job.id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(is_null, 1);
    }

    assert!(store.set_job_note(999_999, "nope").is_err());
}

#[test]
fn proposal_notes_single_source_of_truth_and_atomic_merge() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("desktop.db");
    let store = DesktopStore::open(&db_path).unwrap();
    let conn = Connection::open(&db_path).unwrap();

    let raw_proposal_notes = |pid: i64| -> Option<String> {
        conn.query_row(
            "SELECT notes FROM proposals WHERE id = ?1",
            rusqlite::params![pid],
            |r| r.get(0),
        )
        .unwrap()
    };

    let job_empty = store
        .insert_incoming_job(
            &make_job(Platform::Mostaql, "link-empty"),
            JobSource::Server,
            Some(1),
            &[],
            NotificationState::NotMatched,
        )
        .unwrap()
        .unwrap();
    let job_with_note = store
        .insert_incoming_job(
            &make_job(Platform::Mostaql, "link-existing"),
            JobSource::Server,
            Some(2),
            &[],
            NotificationState::NotMatched,
        )
        .unwrap()
        .unwrap();
    store
        .set_job_note(job_with_note.id, "Existing job context")
        .unwrap();

    // 1. Unlinked proposal writes normalized text to proposals.notes.
    let p_move = store
        .create_proposal(&sample_proposal(None, Some("  Move me to job  ")))
        .unwrap();
    assert_eq!(
        raw_proposal_notes(p_move.id).as_deref(),
        Some("Move me to job")
    );
    assert_eq!(
        store
            .update_proposal_note(p_move.id, "  Updated unlinked note \n line 2  ")
            .unwrap(),
        Some("Updated unlinked note \n line 2".to_string())
    );
    assert_eq!(
        raw_proposal_notes(p_move.id).as_deref(),
        Some("Updated unlinked note \n line 2")
    );

    // Failed link rolls back cleanly and keeps proposal unlinked with its note.
    assert!(store.link_proposal_to_job(p_move.id, 999_999).is_err());
    let still_unlinked = store.get_proposal(p_move.id).unwrap().unwrap();
    assert_eq!(still_unlinked.job_id, None);
    assert_eq!(
        raw_proposal_notes(p_move.id).as_deref(),
        Some("Updated unlinked note \n line 2")
    );

    // 2. Linking unlinked proposal to job with NULL note moves text and clears proposals.notes.
    let merged = store.link_proposal_to_job(p_move.id, job_empty.id).unwrap();
    assert_eq!(merged.as_deref(), Some("Updated unlinked note \n line 2"));
    assert_eq!(raw_proposal_notes(p_move.id), None);
    assert_eq!(
        store
            .get_job_by_id(job_empty.id)
            .unwrap()
            .unwrap()
            .notes
            .as_deref(),
        Some("Updated unlinked note \n line 2")
    );

    // 3. Linked proposal reads Inbox edits and writes directly to jobs.notes (proposals.notes stays NULL).
    store
        .set_job_note(job_empty.id, "Edited from Inbox")
        .unwrap();
    assert_eq!(
        store
            .get_proposal(p_move.id)
            .unwrap()
            .unwrap()
            .notes
            .as_deref(),
        Some("Edited from Inbox")
    );
    assert_eq!(
        store
            .update_proposal_note(p_move.id, "  Edited from Applications  ")
            .unwrap(),
        Some("Edited from Applications".to_string())
    );
    assert_eq!(raw_proposal_notes(p_move.id), None);
    assert_eq!(
        store
            .get_job_by_id(job_empty.id)
            .unwrap()
            .unwrap()
            .notes
            .as_deref(),
        Some("Edited from Applications")
    );

    // 4. Linking unlinked proposal to job with existing non-empty note appends with `\n\n---\n`.
    let p_merge = store
        .create_proposal(&sample_proposal(None, Some("Legacy proposal note")))
        .unwrap();
    let merged_both = store
        .link_proposal_to_job(p_merge.id, job_with_note.id)
        .unwrap();
    assert_eq!(
        merged_both.as_deref(),
        Some("Existing job context\n\n---\nLegacy proposal note")
    );
    assert_eq!(raw_proposal_notes(p_merge.id), None);
    assert_eq!(
        store
            .get_job_by_id(job_with_note.id)
            .unwrap()
            .unwrap()
            .notes
            .as_deref(),
        Some("Existing job context\n\n---\nLegacy proposal note")
    );

    // 5. Linking proposal whose trimmed note is already contained in jobs.notes keeps jobs.notes unchanged.
    let p_dup = store
        .create_proposal(&sample_proposal(None, Some("  Legacy proposal note  ")))
        .unwrap();
    let merged_dup = store
        .link_proposal_to_job(p_dup.id, job_with_note.id)
        .unwrap();
    assert_eq!(
        merged_dup.as_deref(),
        Some("Existing job context\n\n---\nLegacy proposal note")
    );
    assert_eq!(raw_proposal_notes(p_dup.id), None);

    // 6. Creating a linked proposal with notes merges into jobs.notes and keeps proposals.notes = NULL.
    let p_create_linked = store
        .create_proposal(&sample_proposal(Some(job_empty.id), Some("Added on link")))
        .unwrap();
    assert_eq!(raw_proposal_notes(p_create_linked.id), None);
    assert_eq!(
        p_create_linked.notes.as_deref(),
        Some("Edited from Applications\n\n---\nAdded on link")
    );
}

#[test]
fn migrate_v9_to_v10_reconciles_legacy_linked_proposal_notes() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("legacy_v9.db");
    {
        let store = DesktopStore::open(&db_path).unwrap();
        let job = store
            .insert_incoming_job(
                &make_job(Platform::Mostaql, "leg-1"),
                JobSource::Server,
                Some(1),
                &[],
                NotificationState::NotMatched,
            )
            .unwrap()
            .unwrap();
        let prop = store
            .create_proposal(&sample_proposal(Some(job.id), None))
            .unwrap();
        drop(store);

        let conn = Connection::open(&db_path).unwrap();
        conn.execute(
            "UPDATE jobs SET notes = ?1 WHERE id = ?2",
            rusqlite::params!["Job side", job.id],
        )
        .unwrap();
        conn.execute(
            "UPDATE proposals SET notes = ?1 WHERE id = ?2",
            rusqlite::params!["Legacy linked note", prop.id],
        )
        .unwrap();
        conn.pragma_update(None, "user_version", 9_i64).unwrap();
    }

    let reopened = DesktopStore::open(&db_path).unwrap();
    let conn = Connection::open(&db_path).unwrap();
    let ver: i64 = conn
        .query_row("PRAGMA user_version;", [], |r| r.get(0))
        .unwrap();
    assert!(ver >= 10, "expected user_version >= 10, got {ver}");
    let job = reopened
        .get_job_by_composite_key(Platform::Mostaql, "leg-1")
        .unwrap()
        .unwrap();
    assert_eq!(
        job.notes.as_deref(),
        Some("Job side\n\n---\nLegacy linked note")
    );
    let raw_p_note: Option<String> = conn
        .query_row("SELECT notes FROM proposals LIMIT 1", [], |r| r.get(0))
        .unwrap();
    assert_eq!(raw_p_note, None);
}

fn synced_item(
    bid_id: Option<&str>,
    job_id: Option<&str>,
    title: Option<&str>,
    url: Option<&str>,
    status: ProposalStatus,
    raw_status: Option<&str>,
) -> SyncedProposal {
    SyncedProposal {
        external_bid_id: bid_id.map(ToOwned::to_owned),
        external_job_id: job_id.map(ToOwned::to_owned),
        project_title: title.map(ToOwned::to_owned),
        project_url: url.map(ToOwned::to_owned),
        status,
        raw_status: raw_status.map(ToOwned::to_owned),
        bid_amount: Some(350.0),
        currency: Some("USD".into()),
        duration_days: Some(7),
        body: Some("Synced proposal text".into()),
        submitted_at: Some(Utc::now() - chrono::Duration::hours(6)),
    }
}

#[test]
fn ingest_synced_proposals_outcomes_quota_and_sticky_expired() {
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();

    // 1. Partial sync on initial not_connected preserves not_connected and does not advance last_synced_at.
    let partial = ProposalSyncPayload {
        platform: Platform::Mostaql,
        proposals: vec![synced_item(
            Some("b1"),
            Some("j1"),
            Some("First bid"),
            Some("https://mostaql.com/project/j1"),
            ProposalStatus::Pending,
            Some("بانتظار الموافقة"),
        )],
        quota: None,
        outcome: ProposalSyncOutcome::Partial {
            warning: "page 2 failed".into(),
        },
        quota_warning: Some("homepage unavailable".into()),
    };
    let r1 = store.ingest_synced_proposals(&partial).unwrap();
    assert_eq!(r1.inserted, 1);
    let s1 = store.get_proposal_sync_state(Platform::Mostaql).unwrap();
    assert_eq!(s1.auth_status, ProposalSyncAuthStatus::NotConnected);
    assert!(s1.last_attempted_at.is_some());
    assert!(s1.last_synced_at.is_none());
    assert_eq!(s1.last_error.as_deref(), Some("page 2 failed"));
    assert_eq!(s1.quota_warning.as_deref(), Some("homepage unavailable"));

    // 2. Full sync advances last_synced_at, clears last_error, sets ok, writes quota.
    let qtime = Utc::now() - chrono::Duration::minutes(1);
    let full = ProposalSyncPayload {
        platform: Platform::Mostaql,
        proposals: vec![synced_item(
            Some("b1"),
            Some("j1"),
            Some("First bid"),
            Some("https://mostaql.com/project/j1"),
            ProposalStatus::InProgress,
            Some("قيد التنفيذ"),
        )],
        quota: Some(PlatformQuota {
            available_bids: 9,
            fetched_at: qtime,
            active_projects_count: Some(2),
        }),
        outcome: ProposalSyncOutcome::Full,
        quota_warning: None,
    };
    let r2 = store.ingest_synced_proposals(&full).unwrap();
    assert_eq!(r2.inserted, 0);
    assert_eq!(r2.updated, 1);
    // Re-ingesting identical data must NOT report spurious updates (updated == 0).
    let r2_noop = store.ingest_synced_proposals(&full).unwrap();
    assert_eq!(r2_noop.inserted, 0);
    assert_eq!(r2_noop.updated, 0);
    let s2 = store.get_proposal_sync_state(Platform::Mostaql).unwrap();
    assert_eq!(s2.auth_status, ProposalSyncAuthStatus::Ok);
    assert!(s2.last_synced_at.is_some());
    assert_eq!(s2.last_error, None);
    assert_eq!(s2.available_bids, Some(9));
    assert_eq!(s2.active_projects_count, Some(2));
    assert_eq!(s2.quota_warning, None);
    let prev_synced = s2.last_synced_at;
    let prev_quota_at = s2.quota_fetched_at;

    // 3. Failed commits ZERO rows unconditionally and preserves quota/last_synced_at.
    let failed = ProposalSyncPayload {
        platform: Platform::Mostaql,
        proposals: vec![synced_item(
            Some("b_should_not_commit"),
            Some("j99"),
            Some("Ghost bid"),
            Some("https://mostaql.com/project/j99"),
            ProposalStatus::Pending,
            Some("بانتظار الموافقة"),
        )],
        quota: None,
        outcome: ProposalSyncOutcome::Failed {
            error: "network error".into(),
        },
        quota_warning: Some("quota fetch skipped".into()),
    };
    let r3 = store.ingest_synced_proposals(&failed).unwrap();
    assert_eq!(r3.inserted, 0);
    assert_eq!(r3.updated, 0);
    assert_eq!(store.list_proposals(true).unwrap().len(), 1);
    let s3 = store.get_proposal_sync_state(Platform::Mostaql).unwrap();
    assert_eq!(s3.auth_status, ProposalSyncAuthStatus::Error);
    assert_eq!(s3.last_synced_at, prev_synced);
    assert_eq!(s3.last_error.as_deref(), Some("network error"));
    assert_eq!(s3.available_bids, Some(9));
    assert_eq!(s3.quota_fetched_at, prev_quota_at);
    assert_eq!(s3.quota_warning.as_deref(), Some("quota fetch skipped"));

    // 4. Partial after error never promotes error to ok.
    let partial2 = ProposalSyncPayload {
        platform: Platform::Mostaql,
        proposals: vec![],
        quota: None,
        outcome: ProposalSyncOutcome::Partial {
            warning: "still partial".into(),
        },
        quota_warning: None,
    };
    store.ingest_synced_proposals(&partial2).unwrap();
    assert_eq!(
        store
            .get_proposal_sync_state(Platform::Mostaql)
            .unwrap()
            .auth_status,
        ProposalSyncAuthStatus::Error
    );

    // 5. AuthExpired commits present rows and sets sticky expired; Failed keeps expired sticky.
    let expired = ProposalSyncPayload {
        platform: Platform::Mostaql,
        proposals: vec![synced_item(
            Some("b2"),
            Some("j2"),
            Some("Before expiry"),
            Some("https://mostaql.com/project/j2"),
            ProposalStatus::Pending,
            Some("بانتظار الموافقة"),
        )],
        quota: None,
        outcome: ProposalSyncOutcome::AuthExpired {
            reason: "redirected to login".into(),
        },
        quota_warning: None,
    };
    let r5 = store.ingest_synced_proposals(&expired).unwrap();
    assert_eq!(r5.inserted, 1);
    assert_eq!(
        store
            .get_proposal_sync_state(Platform::Mostaql)
            .unwrap()
            .auth_status,
        ProposalSyncAuthStatus::Expired
    );
    store.ingest_synced_proposals(&failed).unwrap();
    assert_eq!(
        store
            .get_proposal_sync_state(Platform::Mostaql)
            .unwrap()
            .auth_status,
        ProposalSyncAuthStatus::Expired
    );
    // Older rows absent from incoming batch are retained when Full sync runs.
    let full2 = ProposalSyncPayload {
        platform: Platform::Mostaql,
        proposals: vec![],
        quota: None,
        outcome: ProposalSyncOutcome::Full,
        quota_warning: None,
    };
    store.ingest_synced_proposals(&full2).unwrap();
    assert_eq!(store.list_proposals(true).unwrap().len(), 2);
    assert_eq!(
        store
            .get_proposal_sync_state(Platform::Mostaql)
            .unwrap()
            .auth_status,
        ProposalSyncAuthStatus::Ok
    );
}

#[test]
fn ingest_merge_rules_skip_guards_manual_promotion_hidden_and_user_owned_fields() {
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();

    // Seed an existing manual row (ORDER BY id ASC should pick this one) with user-owned fields.
    let manual_first = store
        .create_proposal(&ProposalRecord {
            id: 0,
            job_id: None,
            platform: Platform::Mostaql,
            external_job_id: Some("500".into()),
            external_bid_id: None,
            source: ProposalOrigin::Manual,
            project_title: "Original Manual Title".into(),
            project_url: "https://mostaql.com/project/500".into(),
            status: ProposalStatus::Completed,
            raw_status: Some("مكتمل".into()),
            bid_amount: Some(400.0),
            currency: Some("USD".into()),
            duration_days: Some(12),
            body: Some("My hand-written body".into()),
            notes: Some("My private note".into()),
            submitted_at: Some(Utc::now() - chrono::Duration::days(4)),
            last_seen_at: None,
            is_hidden: false,
            is_pinned: true,
            language: Some("en".into()),
            skills: vec!["Rust".into()],
            category: Some("Dev".into()),
            outcome: Some(ProposalOutcome::Won),
            created_at: Utc::now(),
            updated_at: Utc::now(),
        })
        .unwrap();
    // Second manual row with same external_job_id and external_bid_id = NULL stays untouched.
    let manual_second = store
        .create_proposal(&ProposalRecord {
            project_title: "Duplicate Manual".into(),
            notes: None,
            ..manual_first.clone()
        })
        .unwrap();

    // Hide the first row and verify sync never unhides it.
    assert!(store.set_proposal_hidden(manual_first.id, true).unwrap());
    assert!(store.set_proposal_pinned(manual_first.id, true).unwrap());
    assert!(
        store
            .set_proposal_outcome(manual_first.id, Some(ProposalOutcome::Won))
            .unwrap()
    );

    let payload = ProposalSyncPayload {
        platform: Platform::Mostaql,
        proposals: vec![
            // Missing both IDs -> skipped with warning.
            synced_item(
                None,
                None,
                Some("No IDs"),
                Some("https://mostaql.com/x"),
                ProposalStatus::Pending,
                None,
            ),
            // Missing project_url on insert -> skipped with warning.
            synced_item(
                Some("no_url_bid"),
                Some("999"),
                Some("No URL"),
                None,
                ProposalStatus::Pending,
                None,
            ),
            // Missing project_title on insert -> "Untitled proposal".
            synced_item(
                Some("untitled_bid"),
                Some("777"),
                None,
                Some("https://mostaql.com/project/777"),
                ProposalStatus::Pending,
                Some("بانتظار الموافقة"),
            ),
            // Matches manual_first via external_job_id (external_bid_id IS NULL), promotes manual -> both,
            // preserves user-owned notes/duration_days/body/is_hidden/is_pinned/outcome,
            // does NOT overwrite non-null with NULL, does NOT downgrade Completed -> Unknown on empty raw_status.
            SyncedProposal {
                external_bid_id: Some("promoted_bid".into()),
                external_job_id: Some("500".into()),
                project_title: None,
                project_url: None,
                status: ProposalStatus::Unknown,
                raw_status: None,
                bid_amount: None,
                currency: None,
                duration_days: Some(3),
                body: Some("Should not overwrite".into()),
                submitted_at: None,
            },
            // Different external_bid_id on same job_id 500 in a separate row with existing bid below.
            synced_item(
                Some("existing_bid_501"),
                Some("501"),
                Some("Existing bid 501"),
                Some("https://mostaql.com/project/501"),
                ProposalStatus::Pending,
                Some("بانتظار الموافقة"),
            ),
            // Row with external_bid_id = None, external_job_id = Some("600") re-ingested idempotently below.
            synced_item(
                None,
                Some("600"),
                Some("Job-keyed bid"),
                Some("https://mostaql.com/project/600"),
                ProposalStatus::Pending,
                Some("بانتظار الموافقة"),
            ),
        ],
        quota: None,
        outcome: ProposalSyncOutcome::Full,
        quota_warning: None,
    };
    let res = store.ingest_synced_proposals(&payload).unwrap();
    assert_eq!(res.skipped, 2);
    assert_eq!(res.warnings.len(), 2);
    assert_eq!(res.inserted, 3);
    assert_eq!(res.updated, 1);

    // Different external_bid_id on job_id 501 (which only has a row with a different external_bid_id)
    // must NOT collide and inserts as a distinct row.
    let non_collide = store
        .ingest_synced_proposals(&ProposalSyncPayload {
            platform: Platform::Mostaql,
            proposals: vec![synced_item(
                Some("second_bid_501"),
                Some("501"),
                Some("Second bid 501"),
                Some("https://mostaql.com/project/501"),
                ProposalStatus::Pending,
                Some("بانتظار الموافقة"),
            )],
            quota: None,
            outcome: ProposalSyncOutcome::Full,
            quota_warning: None,
        })
        .unwrap();
    assert_eq!(non_collide.inserted, 1);
    assert_eq!(non_collide.updated, 0);

    // Re-ingest same job-keyed row (external_bid_id = None) -> zero duplicates, stays extension.
    let reingest = store
        .ingest_synced_proposals(&ProposalSyncPayload {
            platform: Platform::Mostaql,
            proposals: vec![synced_item(
                None,
                Some("600"),
                Some("Job-keyed bid updated"),
                Some("https://mostaql.com/project/600"),
                ProposalStatus::Unknown,
                Some("حالة غريبة"),
            )],
            quota: None,
            outcome: ProposalSyncOutcome::Full,
            quota_warning: None,
        })
        .unwrap();
    assert_eq!(reingest.inserted, 0);
    assert_eq!(reingest.updated, 1);

    let all = store.list_proposals(true).unwrap();
    let promoted = all.iter().find(|p| p.id == manual_first.id).unwrap();
    assert_eq!(promoted.source, ProposalOrigin::Both);
    assert_eq!(promoted.external_bid_id.as_deref(), Some("promoted_bid"));
    assert_eq!(promoted.project_title, "Original Manual Title");
    assert_eq!(promoted.project_url, "https://mostaql.com/project/500");
    assert_eq!(promoted.status, ProposalStatus::Completed);
    assert_eq!(promoted.raw_status.as_deref(), Some("مكتمل"));
    assert_eq!(promoted.bid_amount, Some(400.0));
    assert_eq!(promoted.currency.as_deref(), Some("USD"));
    assert_eq!(promoted.duration_days, Some(12));
    assert_eq!(promoted.body.as_deref(), Some("My hand-written body"));
    assert_eq!(promoted.notes.as_deref(), Some("My private note"));
    assert!(promoted.is_hidden);
    assert!(promoted.is_pinned);
    assert_eq!(promoted.outcome, Some(ProposalOutcome::Won));

    let untouched = all.iter().find(|p| p.id == manual_second.id).unwrap();
    assert_eq!(untouched.source, ProposalOrigin::Manual);
    assert_eq!(untouched.external_bid_id, None);

    let untitled = all
        .iter()
        .find(|p| p.external_bid_id.as_deref() == Some("untitled_bid"))
        .unwrap();
    assert_eq!(untitled.project_title, "Untitled proposal");

    let job_keyed = all
        .iter()
        .find(|p| p.external_job_id.as_deref() == Some("600"))
        .unwrap();
    assert_eq!(job_keyed.source, ProposalOrigin::Extension);
    assert_eq!(job_keyed.status, ProposalStatus::Unknown);
    assert_eq!(job_keyed.raw_status.as_deref(), Some("حالة غريبة"));

    // Search includes notes and raw_status.
    assert_eq!(
        store
            .search_proposals(true, Some(Platform::Mostaql), "حالة غريبة")
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        store
            .search_proposals(true, Some(Platform::Mostaql), "private note")
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn late_scraped_jobs_auto_link_proposals_merge_notes_and_keep_is_applied_when_hidden() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("desktop.db");
    let store = DesktopStore::open(&db_path).unwrap();

    // Unlinked proposal for job "late-1" with note, and unlinked proposal for job "late-2".
    let p1 = store
        .create_proposal(&ProposalRecord {
            id: 0,
            job_id: None,
            platform: Platform::Mostaql,
            external_job_id: Some("late-1".into()),
            external_bid_id: Some("b-late-1".into()),
            source: ProposalOrigin::Extension,
            project_title: "Late 1".into(),
            project_url: "https://mostaql.com/project/late-1".into(),
            status: ProposalStatus::Pending,
            raw_status: None,
            bid_amount: Some(200.0),
            currency: Some("USD".into()),
            duration_days: None,
            body: None,
            notes: Some("Pre-scrape note".into()),
            submitted_at: Some(Utc::now()),
            last_seen_at: None,
            is_hidden: false,
            is_pinned: false,
            language: None,
            skills: vec![],
            category: None,
            outcome: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        })
        .unwrap();
    store
        .create_proposal(&ProposalRecord {
            external_job_id: Some("late-2".into()),
            external_bid_id: Some("b-late-2".into()),
            notes: Some("Server upsert note".into()),
            ..p1.clone()
        })
        .unwrap();

    // 1. Late scrape via insert_incoming_job links p1, moves note to jobs.notes, sets is_applied=1.
    let job1 = store
        .insert_incoming_job(
            &make_job(Platform::Mostaql, "late-1"),
            JobSource::Server,
            Some(10),
            &[],
            NotificationState::NotMatched,
        )
        .unwrap()
        .unwrap();
    assert!(job1.is_applied);
    assert_eq!(job1.notes.as_deref(), Some("Pre-scrape note"));

    let p1_after = store.get_proposal(p1.id).unwrap().unwrap();
    assert_eq!(p1_after.job_id, Some(job1.id));
    assert_eq!(p1_after.notes.as_deref(), Some("Pre-scrape note"));

    // Raw proposals.notes is cleared to NULL on link.
    let conn = Connection::open(&db_path).unwrap();
    let raw_p1_note: Option<String> = conn
        .query_row(
            "SELECT notes FROM proposals WHERE id = ?1",
            rusqlite::params![p1.id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(raw_p1_note, None);

    // Hiding the linked proposal keeps jobs.is_applied = true!
    assert!(store.set_proposal_hidden(p1.id, true).unwrap());
    assert!(store.get_job_by_id(job1.id).unwrap().unwrap().is_applied);

    // 2. Late scrape via upsert_server_job links p2, moves note, sets is_applied=1.
    let sj = radar_core::ServerJob {
        seq_id: 11,
        job: make_job(Platform::Mostaql, "late-2"),
        detail_status: radar_core::DetailFetchStatus::Ready,
        detail_fetched_at: Some(Utc::now()),
        detail_last_attempt_at: Some(Utc::now()),
        detail_error: None,
    };
    let (job2, inserted) = store
        .upsert_server_job(&sj, JobSource::Server, &[], NotificationState::NotMatched)
        .unwrap();
    assert!(inserted);
    assert!(job2.is_applied);
    assert_eq!(job2.notes.as_deref(), Some("Server upsert note"));
}

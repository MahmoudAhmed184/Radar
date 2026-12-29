use chrono::Utc;
use radar_core::{
    DEFAULT_GEMINI_MODEL_ID, DraftStatus, ExecutionMode, JobSource, NotificationState, Platform,
    PlatformQuota, ProposalDraft, ProposalOrigin, ProposalOutcome, ProposalRecord, ProposalStatus,
    ProposalSyncAuthStatus, ProposalSyncOutcome, ProposalSyncPayload, ScrapedJob, SyncedProposal,
    ThinkingLevel,
};
use radar_storage::{DesktopStore, JobListFilter, normalize_note};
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
        offers_count_is_lower_bound: false,
        project_type: None,
        renew_every: None,
        renew_raw: None,
        duration_raw: None,
        duration_days: None,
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
    assert_eq!(cfg.drafting.gemini_model_id, "gemini-helium");
    assert_eq!(cfg.drafting.thinking_level, ThinkingLevel::Low);
    assert_eq!(cfg.drafting.temperature, None);
    assert_eq!(cfg.drafting.max_output_tokens, Some(8192));
    assert_eq!(cfg.estimates.gemini_model_id, "gemini-helium");
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let (legacy_model, legacy_max): (String, i64) = conn
        .query_row(
            "SELECT gemini_model_id, gemini_max_output_tokens FROM ai_settings WHERE id = 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(legacy_model, "gemini-helium");
    assert_eq!(legacy_max, 8192);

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
    store
        .ingest_synced_proposals(&ProposalSyncPayload {
            platform: Platform::Mostaql,
            proposals: vec![SyncedProposal {
                external_bid_id: Some("bid-999".into()),
                external_job_id: Some("999".into()),
                project_title: Some("Build SQLite sync tool".into()),
                project_url: Some("https://mostaql.com/project/999".into()),
                status: ProposalStatus::Completed,
                raw_status: None,
                bid_amount: Some(220.0),
                currency: Some("USD".into()),
                duration_days: None,
                body: Some("Second draft".into()),
                submitted_at: Some(now),
            }],
            quota: None,
            outcome: ProposalSyncOutcome::Full,
            quota_warning: None,
        })
        .unwrap();
    let prop = store
        .list_proposals(true)
        .unwrap()
        .into_iter()
        .find(|p| p.external_job_id.as_deref() == Some("999"))
        .unwrap();
    assert_eq!(prop.status, ProposalStatus::Completed);
    assert!(
        store
            .get_job_by_composite_key(Platform::Mostaql, "999")
            .unwrap()
            .unwrap()
            .is_applied
    );

    // AI settings round-trip on the same DB.
    let mut cfg = store.get_ai_settings().unwrap();
    assert_eq!(cfg.drafting.gemini_model_id, DEFAULT_GEMINI_MODEL_ID);
    assert_eq!(cfg.drafting.thinking_level, ThinkingLevel::Low);
    assert_eq!(cfg.drafting.temperature, None);
    assert_eq!(cfg.drafting.max_output_tokens, Some(8192));
    cfg.drafting.mode = ExecutionMode::DirectApi;
    cfg.gemini_privacy_confirmed = true;
    cfg.drafting.thinking_level = ThinkingLevel::High;
    cfg.drafting.temperature = Some(0.65);
    cfg.drafting.max_output_tokens = None;
    store.update_ai_settings(&cfg).unwrap();
    let reloaded = store.get_ai_settings().unwrap();
    assert_eq!(reloaded.drafting.mode, ExecutionMode::DirectApi);
    assert!(reloaded.gemini_privacy_confirmed);
    assert_eq!(reloaded.drafting.thinking_level, ThinkingLevel::High);
    assert!((reloaded.drafting.temperature.unwrap() - 0.65).abs() < 1e-6);
    assert_eq!(reloaded.drafting.max_output_tokens, None);
}

fn insert_raw_proposal(db_path: &std::path::Path, rec: &ProposalRecord) -> i64 {
    let conn = Connection::open(db_path).unwrap();
    let now = rec.created_at.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let submitted = rec
        .submitted_at
        .map(|d| d.format("%Y-%m-%dT%H:%M:%SZ").to_string())
        .unwrap_or_else(|| now.clone());
    let skills_json = serde_json::to_string(&rec.skills).unwrap();
    let stored_note = if rec.job_id.is_some() {
        None
    } else {
        rec.notes.as_deref().and_then(normalize_note)
    };
    conn.execute(
        "INSERT INTO proposals (
            job_id, platform, external_job_id, external_bid_id, source,
            project_title, project_url, status, raw_status, bid_amount, currency,
            duration_days, body, notes, submitted_at, last_seen_at, is_hidden,
            is_pinned, language, skills_json, category, outcome, created_at, updated_at
         ) VALUES (
            ?1, ?2, ?3, ?4, ?5,
            ?6, ?7, ?8, ?9, ?10, ?11,
            ?12, ?13, ?14, ?15, NULL, ?16,
            ?17, ?18, ?19, ?20, ?21, ?22, ?22
         )",
        rusqlite::params![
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
            stored_note,
            submitted,
            rec.is_hidden as i64,
            rec.is_pinned as i64,
            rec.language,
            skills_json,
            rec.category,
            rec.outcome.map(|o| o.as_str()),
            now,
        ],
    )
    .unwrap();
    conn.last_insert_rowid()
}

fn find_proposal(store: &DesktopStore, id: i64) -> ProposalRecord {
    store
        .list_proposals(true)
        .unwrap()
        .into_iter()
        .find(|p| p.id == id)
        .unwrap()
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
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("desktop.db");
    let store = DesktopStore::open(&db_path).unwrap();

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

    // 1. Unlinked proposal writes normalized text to proposals.notes.
    let p_unlinked_id =
        insert_raw_proposal(&db_path, &sample_proposal(None, Some("  Initial note  ")));
    assert_eq!(
        raw_proposal_notes(p_unlinked_id).as_deref(),
        Some("Initial note")
    );
    assert_eq!(
        store
            .update_proposal_note(p_unlinked_id, "  Updated unlinked note \n line 2  ")
            .unwrap(),
        Some("Updated unlinked note \n line 2".to_string())
    );
    assert_eq!(
        raw_proposal_notes(p_unlinked_id).as_deref(),
        Some("Updated unlinked note \n line 2")
    );

    // 2. Linked proposal reads Inbox edits and writes directly to jobs.notes (proposals.notes stays NULL).
    let p_linked_id = insert_raw_proposal(&db_path, &sample_proposal(Some(job_empty.id), None));
    store
        .set_job_note(job_empty.id, "Edited from Inbox")
        .unwrap();
    assert_eq!(
        find_proposal(&store, p_linked_id).notes.as_deref(),
        Some("Edited from Inbox")
    );
    assert_eq!(
        store
            .update_proposal_note(p_linked_id, "  Edited from Applications  ")
            .unwrap(),
        Some("Edited from Applications".to_string())
    );
    assert_eq!(raw_proposal_notes(p_linked_id), None);
    assert_eq!(
        store
            .get_job_by_id(job_empty.id)
            .unwrap()
            .unwrap()
            .notes
            .as_deref(),
        Some("Edited from Applications")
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
        let prop_id = insert_raw_proposal(&db_path, &sample_proposal(Some(job.id), None));
        drop(store);

        let conn = Connection::open(&db_path).unwrap();
        conn.execute(
            "UPDATE jobs SET notes = ?1 WHERE id = ?2",
            rusqlite::params!["Job side", job.id],
        )
        .unwrap();
        conn.execute(
            "UPDATE proposals SET notes = ?1 WHERE id = ?2",
            rusqlite::params!["Legacy linked note", prop_id],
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
            available_bids: Some(9),
            fetched_at: qtime,
            active_projects_count: Some(2),
            total_bids_count: None,
            waiting_bids_count: None,
            max_bids_limit: None,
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
    let db_path = dir.path().join("desktop.db");
    let store = DesktopStore::open(&db_path).unwrap();

    // Seed an existing legacy manual row (ORDER BY id ASC should pick this one) with user-owned fields.
    let manual_template = ProposalRecord {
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
    };
    let manual_first_id = insert_raw_proposal(&db_path, &manual_template);
    // Second manual row with same external_job_id and external_bid_id = NULL stays untouched.
    let manual_second_id = insert_raw_proposal(
        &db_path,
        &ProposalRecord {
            project_title: "Duplicate Manual".into(),
            notes: None,
            ..manual_template.clone()
        },
    );

    // Hide the first row and verify sync never unhides it.
    assert!(store.set_proposal_hidden(manual_first_id, true).unwrap());
    assert!(store.set_proposal_pinned(manual_first_id, true).unwrap());
    assert!(
        store
            .set_proposal_outcome(manual_first_id, Some(ProposalOutcome::Won))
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
    let promoted = all.iter().find(|p| p.id == manual_first_id).unwrap();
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

    let untouched = all.iter().find(|p| p.id == manual_second_id).unwrap();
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
    let p_template = ProposalRecord {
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
    };
    let p1_id = insert_raw_proposal(&db_path, &p_template);
    insert_raw_proposal(
        &db_path,
        &ProposalRecord {
            external_job_id: Some("late-2".into()),
            external_bid_id: Some("b-late-2".into()),
            notes: Some("Server upsert note".into()),
            ..p_template
        },
    );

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

    let p1_after = find_proposal(&store, p1_id);
    assert_eq!(p1_after.job_id, Some(job1.id));
    assert_eq!(p1_after.notes.as_deref(), Some("Pre-scrape note"));

    // Raw proposals.notes is cleared to NULL on link.
    let conn = Connection::open(&db_path).unwrap();
    let raw_p1_note: Option<String> = conn
        .query_row(
            "SELECT notes FROM proposals WHERE id = ?1",
            rusqlite::params![p1_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(raw_p1_note, None);

    // Hiding the linked proposal keeps jobs.is_applied = true!
    assert!(store.set_proposal_hidden(p1_id, true).unwrap());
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

#[test]
fn quota_coalesce_mostaql_derivation_kafiil_fields_and_manual_guards() {
    let dir = tempfile::tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let now = Utc::now();

    // 1. Mostaql homepage omits active_projects_count -> derived from synced InProgress rows.
    let payload = ProposalSyncPayload {
        platform: Platform::Mostaql,
        proposals: vec![
            synced_item(
                Some("m-1"),
                Some("mj-1"),
                Some("Active one"),
                Some("https://mostaql.com/project/mj-1"),
                ProposalStatus::InProgress,
                Some("قيد التنفيذ"),
            ),
            synced_item(
                Some("m-2"),
                Some("mj-2"),
                Some("Active two"),
                Some("https://mostaql.com/project/mj-2"),
                ProposalStatus::InProgress,
                Some("قيد التنفيذ"),
            ),
            synced_item(
                Some("m-3"),
                Some("mj-3"),
                Some("Pending one"),
                Some("https://mostaql.com/project/mj-3"),
                ProposalStatus::Pending,
                Some("بانتظار الموافقة"),
            ),
        ],
        quota: Some(PlatformQuota {
            available_bids: Some(11),
            fetched_at: now,
            active_projects_count: None,
            total_bids_count: None,
            waiting_bids_count: None,
            max_bids_limit: None,
        }),
        outcome: ProposalSyncOutcome::Full,
        quota_warning: None,
    };
    store.ingest_synced_proposals(&payload).unwrap();
    let st = store.get_proposal_sync_state(Platform::Mostaql).unwrap();
    assert_eq!(st.available_bids, Some(11));
    assert_eq!(st.active_projects_count, Some(2));
    assert!(!st.active_projects_is_manual);

    // 2. Manual override sets active_projects_is_manual = true and is never overwritten by sync.
    let manual = store
        .set_manual_account_quota(Platform::Mostaql, Some(10), Some(5), now)
        .unwrap();
    assert_eq!(manual.available_bids, Some(10));
    assert_eq!(manual.active_projects_count, Some(5));
    assert!(manual.active_projects_is_manual);

    store.ingest_synced_proposals(&payload).unwrap();
    let after_sync = store.get_proposal_sync_state(Platform::Mostaql).unwrap();
    assert_eq!(after_sync.available_bids, Some(11));
    assert_eq!(after_sync.active_projects_count, Some(5));
    assert!(after_sync.active_projects_is_manual);

    // 3. PlatformQuota { available_bids: None, active_projects_count: Some(3) } (Nafezly)
    //    preserves any existing available_bids via COALESCE and persists active_projects_count.
    store
        .update_account_quota_readback(Platform::Nafezly, Some(4), None, now)
        .unwrap();
    let naf_payload = ProposalSyncPayload {
        platform: Platform::Nafezly,
        proposals: vec![],
        quota: Some(PlatformQuota {
            available_bids: None,
            fetched_at: now,
            active_projects_count: Some(3),
            total_bids_count: None,
            waiting_bids_count: None,
            max_bids_limit: None,
        }),
        outcome: ProposalSyncOutcome::Full,
        quota_warning: None,
    };
    store.ingest_synced_proposals(&naf_payload).unwrap();
    let naf_st = store.get_proposal_sync_state(Platform::Nafezly).unwrap();
    assert_eq!(naf_st.available_bids, Some(4));
    assert_eq!(naf_st.active_projects_count, Some(3));

    // 4. Kafiil full quota stats persist cleanly.
    let kaf_payload = ProposalSyncPayload {
        platform: Platform::Kafiil,
        proposals: vec![],
        quota: Some(PlatformQuota {
            available_bids: Some(8),
            fetched_at: now,
            active_projects_count: Some(1),
            total_bids_count: Some(2),
            waiting_bids_count: Some(1),
            max_bids_limit: Some(10),
        }),
        outcome: ProposalSyncOutcome::Full,
        quota_warning: None,
    };
    store.ingest_synced_proposals(&kaf_payload).unwrap();
    let kaf_st = store.get_proposal_sync_state(Platform::Kafiil).unwrap();
    assert_eq!(kaf_st.available_bids, Some(8));
    assert_eq!(kaf_st.active_projects_count, Some(1));
    assert_eq!(kaf_st.total_bids_count, Some(2));
    assert_eq!(kaf_st.waiting_bids_count, Some(1));
    assert_eq!(kaf_st.max_bids_limit, Some(10));
}

#[test]
fn synced_proposals_populate_metadata_and_outcomes_without_overwriting_manual_edits() {
    let dir = tempfile::tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();

    // Linked job already exists before sync (Arabic).
    let mut linked_job = make_job(Platform::Mostaql, "meta-1");
    linked_job.title = "تطوير تطبيق ويب".into();
    linked_job.description = "مطلوب مبرمج Rust لبناء واجهة برمجية".into();
    linked_job.category = Some("برمجة وتطوير".into());
    linked_job.skills = vec!["Rust".into(), "SQLite".into()];
    store
        .insert_incoming_job(
            &linked_job,
            JobSource::Server,
            Some(1),
            &[],
            NotificationState::NotMatched,
        )
        .unwrap();

    // Sync linked InProgress, unlinked English Excluded, and ambiguous Closed proposals.
    let mut p_unlinked = synced_item(
        Some("b-en"),
        Some("meta-late"),
        Some("Build REST API"),
        Some("https://mostaql.com/project/meta-late"),
        ProposalStatus::Excluded,
        Some("مستبعد"),
    );
    p_unlinked.body = Some("Hello, I can build your backend REST API in Rust.".into());

    let p_closed = synced_item(
        Some("b-closed"),
        Some("meta-closed"),
        Some("Closed project"),
        Some("https://mostaql.com/project/meta-closed"),
        ProposalStatus::Closed,
        Some("مغلق"),
    );

    let payload = ProposalSyncPayload {
        platform: Platform::Mostaql,
        proposals: vec![
            synced_item(
                Some("b-linked"),
                Some("meta-1"),
                Some("تطوير تطبيق ويب"),
                Some("https://mostaql.com/project/meta-1"),
                ProposalStatus::InProgress,
                Some("قيد التنفيذ"),
            ),
            p_unlinked,
            p_closed,
        ],
        quota: None,
        outcome: ProposalSyncOutcome::Full,
        quota_warning: None,
    };
    store.ingest_synced_proposals(&payload).unwrap();

    let props = store.list_proposals(true).unwrap();
    let linked = props
        .iter()
        .find(|p| p.external_bid_id.as_deref() == Some("b-linked"))
        .unwrap();
    assert_eq!(linked.language.as_deref(), Some("ar"));
    assert_eq!(
        linked.skills,
        vec!["Rust".to_string(), "SQLite".to_string()]
    );
    assert_eq!(linked.category.as_deref(), Some("برمجة وتطوير"));
    assert_eq!(linked.outcome, Some(ProposalOutcome::Won));

    let unlinked = props
        .iter()
        .find(|p| p.external_bid_id.as_deref() == Some("b-en"))
        .unwrap();
    assert_eq!(unlinked.language.as_deref(), Some("en"));
    assert!(unlinked.skills.is_empty());
    assert_eq!(unlinked.category, None);
    assert_eq!(unlinked.outcome, Some(ProposalOutcome::Lost));

    let closed = props
        .iter()
        .find(|p| p.external_bid_id.as_deref() == Some("b-closed"))
        .unwrap();
    assert_eq!(closed.outcome, None);

    // Manually override linked outcome to Lost -> subsequent re-sync must NOT overwrite it.
    store
        .set_proposal_outcome(linked.id, Some(ProposalOutcome::Lost))
        .unwrap();
    store.ingest_synced_proposals(&payload).unwrap();
    let linked_after = find_proposal(&store, linked.id);
    assert_eq!(linked_after.outcome, Some(ProposalOutcome::Lost));

    // Late job arrival for `meta-late` backfills skills, category, and job language.
    let mut late_job = make_job(Platform::Mostaql, "meta-late");
    late_job.title = "Build Rust Backend".into();
    late_job.description = "Looking for a senior Rust engineer for an API.".into();
    late_job.category = Some("Backend".into());
    late_job.skills = vec!["Rust".into(), "Axum".into()];
    store
        .insert_incoming_job(
            &late_job,
            JobSource::Server,
            Some(2),
            &[],
            NotificationState::NotMatched,
        )
        .unwrap();
    let late_after = find_proposal(&store, unlinked.id);
    assert!(late_after.job_id.is_some());
    assert_eq!(late_after.language.as_deref(), Some("en"));
    assert_eq!(
        late_after.skills,
        vec!["Rust".to_string(), "Axum".to_string()]
    );
    assert_eq!(late_after.category.as_deref(), Some("Backend"));
    assert_eq!(late_after.outcome, Some(ProposalOutcome::Lost));
}

#[test]
fn v20_to_v21_migration_backfills_linked_proposals_without_overwriting_manual_outcomes() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("migrate_v20.db");
    {
        let store = DesktopStore::open(&db_path).unwrap();
        let mut job = make_job(Platform::Mostaql, "mig-1");
        job.title = "بناء موقع".into();
        job.description = "تطوير موقع كامل بلغة Rust".into();
        job.category = Some("تطوير ويب".into());
        job.skills = vec!["Rust".into(), "HTML".into()];
        let saved_job = store
            .insert_incoming_job(
                &job,
                JobSource::Server,
                Some(1),
                &[],
                NotificationState::NotMatched,
            )
            .unwrap()
            .unwrap();

        // Simulate pre-v21 database state (user_version = 20, missing metadata, one manual outcome).
        let conn = Connection::open(&db_path).unwrap();
        let now = radar_core::format_utc_secs(Utc::now());
        conn.execute(
            "INSERT INTO proposals (
                job_id, platform, external_job_id, external_bid_id, source,
                project_title, project_url, status, raw_status, is_hidden, is_pinned,
                language, skills_json, category, outcome, outcome_is_manual, created_at, updated_at
             ) VALUES (
                ?1, 'mostaql', 'mig-1', 'mig-b1', 'extension',
                'بناء موقع', 'https://mostaql.com/project/mig-1', 'completed', 'مكتمل', 0, 0,
                NULL, '[]', NULL, NULL, 0, ?2, ?2
             )",
            rusqlite::params![saved_job.id, &now],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO proposals (
                job_id, platform, external_job_id, external_bid_id, source,
                project_title, project_url, status, raw_status, is_hidden, is_pinned,
                language, skills_json, category, outcome, outcome_is_manual, created_at, updated_at
             ) VALUES (
                ?1, 'mostaql', 'mig-1', 'mig-b2', 'extension',
                'بناء موقع', 'https://mostaql.com/project/mig-1', 'completed', 'مكتمل', 0, 0,
                NULL, '[]', NULL, 'lost', 1, ?2, ?2
             )",
            rusqlite::params![saved_job.id, &now],
        )
        .unwrap();
        conn.pragma_update(None, "user_version", 20_i64).unwrap();
    }

    let reopened = DesktopStore::open(&db_path).unwrap();
    let props = reopened.list_proposals(true).unwrap();
    let auto_p = props
        .iter()
        .find(|p| p.external_bid_id.as_deref() == Some("mig-b1"))
        .unwrap();
    assert_eq!(auto_p.language.as_deref(), Some("ar"));
    assert_eq!(auto_p.skills, vec!["Rust".to_string(), "HTML".to_string()]);
    assert_eq!(auto_p.category.as_deref(), Some("تطوير ويب"));
    assert_eq!(auto_p.outcome, Some(ProposalOutcome::Won));

    let manual_p = props
        .iter()
        .find(|p| p.external_bid_id.as_deref() == Some("mig-b2"))
        .unwrap();
    assert_eq!(manual_p.language.as_deref(), Some("ar"));
    assert_eq!(
        manual_p.skills,
        vec!["Rust".to_string(), "HTML".to_string()]
    );
    assert_eq!(manual_p.category.as_deref(), Some("تطوير ويب"));
    // Manual outcome preserved!
    assert_eq!(manual_p.outcome, Some(ProposalOutcome::Lost));
}

#[test]
fn update_draft_persists_request_id_across_reload() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("draft_request_id.db");
    let store = DesktopStore::open(&db_path).unwrap();

    let job = make_job(Platform::Mostaql, "draft-req-1");
    let saved_job = store
        .insert_incoming_job(
            &job,
            JobSource::Server,
            Some(1),
            &[],
            NotificationState::NotMatched,
        )
        .unwrap()
        .unwrap();

    let mut draft = ProposalDraft {
        id: 0,
        job_id: Some(saved_job.id),
        platform: Platform::Mostaql,
        external_job_id: Some("draft-req-1".into()),
        system_prompt_id: None,
        template_id: None,
        prompt_template_id: None,
        draft_text: "Initial saved composer draft".into(),
        model_name: None,
        execution_mode: None,
        provider: None,
        prompt_snapshot: None,
        suggested_bid: Some(150.0),
        suggested_days: Some(5),
        currency: Some("USD".into()),
        request_id: None,
        error_reason: None,
        expires_at: None,
        user_edited: true,
        style_example_ids: vec![],
        linter_flags: vec![],
        persona_id: None,
        persona_name: None,
        status: DraftStatus::Draft,
        created_at: Utc::now(),
        updated_at: Utc::now(),
    };

    let mut created = store.create_draft(&draft).unwrap();
    assert_eq!(created.request_id, None);

    // Updating request_id + status must persist across list_drafts() and DB reopen.
    created.status = DraftStatus::Prefilled;
    created.request_id = Some("req-composer-102".into());
    store.update_draft(&created).unwrap();

    let reloaded = store.list_drafts().unwrap();
    let found = reloaded.iter().find(|d| d.id == created.id).unwrap();
    assert_eq!(found.status, DraftStatus::Prefilled);
    assert_eq!(found.request_id.as_deref(), Some("req-composer-102"));

    let by_job = store.list_drafts_for_job(saved_job.id).unwrap();
    assert_eq!(by_job[0].request_id.as_deref(), Some("req-composer-102"));

    drop(store);
    let reopened = DesktopStore::open(&db_path).unwrap();
    let persisted = reopened
        .list_drafts()
        .unwrap()
        .into_iter()
        .find(|d| d.id == created.id)
        .unwrap();
    assert_eq!(persisted.request_id.as_deref(), Some("req-composer-102"));

    // Subsequent update to a new request_id and clearing to None both persist cleanly.
    draft = persisted;
    draft.request_id = Some("req-composer-102-v2".into());
    reopened.update_draft(&draft).unwrap();
    assert_eq!(
        reopened
            .list_drafts_for_job(saved_job.id)
            .unwrap()
            .first()
            .and_then(|d| d.request_id.as_deref()),
        Some("req-composer-102-v2")
    );

    draft.request_id = None;
    reopened.update_draft(&draft).unwrap();
    assert_eq!(
        reopened
            .list_drafts_for_job(saved_job.id)
            .unwrap()
            .first()
            .and_then(|d| d.request_id.as_deref()),
        None
    );
}

use chrono::Utc;
use radar_core::{
    DraftStatus, ExecutionMode, FilterProfile, JobSource, KeywordMode, NotificationState, Platform,
    ProposalDraft, ProposalOrigin, ProposalOutcome, ProposalRecord, ProposalStatus, ScrapedJob,
};
use radar_storage::{DesktopStore, JobListFilter, ServerStore};
use rusqlite::{Connection, params};
use tempfile::tempdir;

fn make_job(
    platform: Platform,
    external_id: &str,
    title: &str,
    description: &str,
    skills: &[&str],
) -> ScrapedJob {
    ScrapedJob {
        platform,
        external_id: external_id.to_string(),
        title: title.to_string(),
        description: description.to_string(),
        url: format!("https://{}.com/project/{external_id}", platform.as_str()),
        budget_min: Some(100.0),
        budget_max: Some(300.0),
        currency: Some("USD".to_string()),
        budget_raw: Some("$100 - $300".to_string()),
        category: Some("Development".to_string()),
        skills: skills.iter().map(|s| (*s).to_string()).collect(),
        offers_count: Some(2),
        project_type: None,
        renew_every: None,
        renew_raw: None,
        duration_raw: None,
        duration_days: None,
        project_status: None,
        client_metrics_json: None,
        posted_at: None,
        posted_raw: Some("now".to_string()),
        scraped_at: Utc::now(),
    }
}

fn check_fts_integrity(db_path: &std::path::Path) {
    let conn = Connection::open(db_path).unwrap();
    conn.execute(
        "INSERT INTO jobs_fts(jobs_fts) VALUES('integrity-check')",
        [],
    )
    .expect("jobs_fts integrity-check must pass");
}

#[test]
fn bundled_sqlite_has_fts5_trigram_and_server_store_omits_fts5() {
    let dir = tempdir().unwrap();
    let desktop_path = dir.path().join("desktop.db");
    let server_path = dir.path().join("server.db");

    let desktop = DesktopStore::open(&desktop_path).unwrap();
    let tables = desktop.table_names().unwrap();
    assert!(tables.iter().any(|t| t == "jobs_fts"));
    check_fts_integrity(&desktop_path);

    let conn = Connection::open(&desktop_path).unwrap();
    let compile_opts: Vec<String> = conn
        .prepare("PRAGMA compile_options")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert!(
        compile_opts.iter().any(|o| o.contains("ENABLE_FTS5")),
        "expected ENABLE_FTS5 in compile_options, got {compile_opts:?}"
    );

    let user_version: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert!(
        user_version >= 6,
        "expected DesktopStore user_version >= 6, got {user_version}"
    );

    let triggers: Vec<String> = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'trigger' ORDER BY name")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(triggers, vec!["jobs_fts_ad", "jobs_fts_ai", "jobs_fts_au"]);

    let _server = ServerStore::open(&server_path).unwrap();
    let server_conn = Connection::open(&server_path).unwrap();
    let server_tables: Vec<String> = server_conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert!(
        !server_tables.iter().any(|t| t.contains("fts")),
        "ServerStore must not add FTS5 tables in #25: {server_tables:?}"
    );
}

#[test]
fn search_normalizes_arabic_variants_digits_and_english_case_across_fields() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("desktop.db");
    let store = DesktopStore::open(&db_path).unwrap();

    store
        .insert_incoming_job(
            &make_job(
                Platform::Mostaql,
                "ar-1",
                "تَطْـوِير مَنَصَّة إلكترونية",
                "مطلوب خبرة في قواعد البيانات وبناء واجهة عالية الأداء لعدد ٢٥٠ مستخدم",
                &["أتمتة", "PostgreSQL"],
            ),
            JobSource::Server,
            Some(1),
            &[],
            NotificationState::NotMatched,
        )
        .unwrap();
    store
        .insert_incoming_job(
            &make_job(
                Platform::Khamsat,
                "ar-2",
                "مطلوب مصمم سُكّري على مستوي عالى",
                "خدمة بسيطة لتصميم الشعارات",
                &["Figma"],
            ),
            JobSource::Server,
            Some(2),
            &[],
            NotificationState::NotMatched,
        )
        .unwrap();

    // Diacritics + tatweel + alef/hamza + teh marbuta in title
    let hits = store
        .search_jobs(JobListFilter::AllVisible, None, "تطوير منصه الكترونيه", 50)
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].job.external_id, "ar-1");

    // Eastern Arabic digits in description folded to ASCII 250
    let hits = store
        .search_jobs(JobListFilter::AllVisible, None, "250", 50)
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].job.external_id, "ar-1");

    // Alef maksura / yeh normalization
    let hits = store
        .search_jobs(JobListFilter::AllVisible, None, "مستوى عالي", 50)
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].job.external_id, "ar-2");

    // Arabic skill + English case-insensitive skill
    let hits = store
        .search_jobs(JobListFilter::AllVisible, None, "اتمته postgresql", 50)
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].job.external_id, "ar-1");

    check_fts_integrity(&db_path);
}

#[test]
fn search_handles_short_and_mixed_length_tokens_and_platform_names() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("desktop.db");
    let store = DesktopStore::open(&db_path).unwrap();

    store
        .insert_incoming_job(
            &make_job(
                Platform::Mostaql,
                "s-1",
                "Create AI Agent backend",
                "Production Rust + Go microservice",
                &["AI", "Rust", "Go"],
            ),
            JobSource::Server,
            Some(1),
            &[],
            NotificationState::NotMatched,
        )
        .unwrap();
    store
        .insert_incoming_job(
            &make_job(
                Platform::Nafezly,
                "s-2",
                "Desktop app in C# and Rust",
                "Modern UI design",
                &["C#", "UI"],
            ),
            JobSource::Server,
            Some(2),
            &[],
            NotificationState::NotMatched,
        )
        .unwrap();
    store
        .insert_incoming_job(
            &make_job(
                Platform::Kafiil,
                "s-3",
                "Python automation script",
                "Only python needed",
                &["Python"],
            ),
            JobSource::Server,
            Some(3),
            &[],
            NotificationState::NotMatched,
        )
        .unwrap();

    for (q, expected_id) in [
        ("AI", "s-1"),
        ("Go", "s-1"),
        ("UI", "s-2"),
        ("C#", "s-2"),
        ("ai agent", "s-1"),
        ("c# rust", "s-2"),
        ("mostaql rust", "s-1"),
        ("nafezly", "s-2"),
        ("kafiil python", "s-3"),
    ] {
        let hits = store
            .search_jobs(JobListFilter::AllVisible, None, q, 50)
            .unwrap();
        assert_eq!(
            hits.len(),
            1,
            "query {q:?} expected 1 hit ({expected_id}), got {}",
            hits.len()
        );
        assert_eq!(hits[0].job.external_id, expected_id, "query {q:?}");
    }

    // Mixed query where one token is absent must return zero results.
    assert!(
        store
            .search_jobs(JobListFilter::AllVisible, None, "ai python", 50)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn search_treats_punctuation_wildcards_and_fts_operators_as_literals() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("desktop.db");
    let store = DesktopStore::open(&db_path).unwrap();

    store
        .insert_incoming_job(
            &make_job(
                Platform::Mostaql,
                "lit-1",
                "Optimize C++ parser with 100% speed_up",
                r#"Handles C:\path "quoted" 'single' foo"bar -flag AND OR NOT"#,
                &["C++"],
            ),
            JobSource::Server,
            Some(1),
            &[],
            NotificationState::NotMatched,
        )
        .unwrap();
    store
        .insert_incoming_job(
            &make_job(
                Platform::Mostaql,
                "lit-2",
                "Regular web design 1000 speedup",
                "Plain listing with no special punctuation",
                &["CSS"],
            ),
            JobSource::Server,
            Some(2),
            &[],
            NotificationState::NotMatched,
        )
        .unwrap();

    for q in [
        "%", "_", "\\", "\"", "'", "C++", "-", "AND", "OR", "NOT", "foo\"bar", "100%", "speed_up",
        r"c:\path",
    ] {
        let hits = store
            .search_jobs(JobListFilter::AllVisible, None, q, 50)
            .unwrap_or_else(|e| panic!("query {q:?} failed: {e}"));
        assert_eq!(
            hits.len(),
            1,
            "literal query {q:?} must match only lit-1, got {:?}",
            hits.iter().map(|j| &j.job.external_id).collect::<Vec<_>>()
        );
        assert_eq!(hits[0].job.external_id, "lit-1", "query {q:?}");
    }
}

#[test]
fn search_covers_full_archive_beyond_500_rows_with_all_filters() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("desktop.db");
    let store = DesktopStore::open(&db_path).unwrap();

    let profile = store
        .create_filter_profile(&FilterProfile {
            id: 0,
            name: "Needle".into(),
            enabled: true,
            platforms: vec![],
            categories: vec![],
            allow_missing_category: true,
            include_keywords: vec!["needle".into()],
            include_mode: KeywordMode::Any,
            exclude_keywords: vec![],
            tags: vec![],
            min_budget: None,
            max_budget: None,
            allow_missing_budget: true,
            max_offers: None,
            ..Default::default()
        })
        .unwrap();

    // Insert 620 rows; the oldest rows (1..=3) carry our unique search terms.
    let old_inbox = store
        .insert_incoming_job(
            &make_job(
                Platform::Mostaql,
                "old-1",
                "Needle vintage quantumarchive project",
                "Oldest matched unread job",
                &["Rust"],
            ),
            JobSource::Server,
            Some(1),
            &[profile.id],
            NotificationState::NotMatched,
        )
        .unwrap()
        .unwrap();

    let old_bookmarked = store
        .insert_incoming_job(
            &make_job(
                Platform::Khamsat,
                "old-2",
                "Vintage quantumarchive bookmark",
                "Oldest bookmarked unmatched job",
                &["SQL"],
            ),
            JobSource::Server,
            Some(2),
            &[],
            NotificationState::NotMatched,
        )
        .unwrap()
        .unwrap();
    store.set_job_bookmarked(old_bookmarked.id, true).unwrap();
    store.set_job_read(old_bookmarked.id, true).unwrap();

    let old_applied = store
        .insert_incoming_job(
            &make_job(
                Platform::Nafezly,
                "old-3",
                "Vintage quantumarchive proposal",
                "Oldest applied job",
                &["TypeScript"],
            ),
            JobSource::Server,
            Some(3),
            &[],
            NotificationState::NotMatched,
        )
        .unwrap()
        .unwrap();
    store.set_job_applied(old_applied.id, true).unwrap();

    let old_hidden = store
        .insert_incoming_job(
            &make_job(
                Platform::Mostaql,
                "old-4",
                "Needle vintage quantumarchive hidden",
                "Must stay hidden from visible views",
                &[],
            ),
            JobSource::Server,
            Some(4),
            &[profile.id],
            NotificationState::NotMatched,
        )
        .unwrap()
        .unwrap();
    store.set_job_hidden(old_hidden.id, true).unwrap();

    for i in 5..=620 {
        store
            .insert_incoming_job(
                &make_job(
                    Platform::Kafiil,
                    &format!("filler-{i}"),
                    &format!("Filler job {i}"),
                    "Unrelated description",
                    &["Design"],
                ),
                JobSource::Server,
                Some(i),
                &[],
                NotificationState::NotMatched,
            )
            .unwrap();
    }

    assert_eq!(
        store
            .search_jobs(JobListFilter::Inbox, None, "quantumarchive", 50)
            .unwrap()
            .into_iter()
            .map(|j| j.id)
            .collect::<Vec<_>>(),
        vec![old_inbox.id]
    );
    assert_eq!(
        store
            .search_jobs(JobListFilter::Unread, None, "quantumarchive", 50)
            .unwrap()
            .into_iter()
            .map(|j| j.id)
            .collect::<Vec<_>>(),
        vec![old_inbox.id]
    );
    assert_eq!(
        store
            .search_jobs(JobListFilter::Bookmarked, None, "quantumarchive", 50)
            .unwrap()
            .into_iter()
            .map(|j| j.id)
            .collect::<Vec<_>>(),
        vec![old_bookmarked.id]
    );
    assert_eq!(
        store
            .search_jobs(JobListFilter::Proposals, None, "quantumarchive", 50)
            .unwrap()
            .into_iter()
            .map(|j| j.id)
            .collect::<Vec<_>>(),
        vec![old_applied.id]
    );
    assert_eq!(
        store
            .search_jobs(JobListFilter::AllVisible, None, "quantumarchive", 50)
            .unwrap()
            .len(),
        3
    );
    assert_eq!(
        store
            .search_jobs(JobListFilter::All, None, "quantumarchive", 50)
            .unwrap()
            .len(),
        4
    );
    assert_eq!(
        store
            .search_jobs(
                JobListFilter::AllVisible,
                Some(Platform::Khamsat),
                "quantumarchive",
                50
            )
            .unwrap()
            .len(),
        1
    );

    check_fts_integrity(&db_path);
}

#[test]
fn pre_migration_v4_database_backfills_and_triggers_stay_in_sync() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("legacy_v4.db");

    // Create a pre-v5 schema with existing rows lacking `search_text_norm` and `jobs_fts`.
    {
        let conn = Connection::open(&db_path).unwrap();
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
            CREATE TABLE sync_state (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                server_base_url TEXT NOT NULL DEFAULT 'http://100.64.0.1:8787',
                signalr_server_url TEXT NOT NULL DEFAULT '',
                monitoring_mode TEXT NOT NULL DEFAULT 'radar',
                local_paused INTEGER NOT NULL DEFAULT 0,
                local_window_start_eet TEXT NOT NULL DEFAULT '00:00',
                local_window_end_eet TEXT NOT NULL DEFAULT '00:00',
                last_synced_seq_id INTEGER NOT NULL DEFAULT 0,
                last_event_seq_id INTEGER NOT NULL DEFAULT 0,
                alerts_paused INTEGER NOT NULL DEFAULT 0,
                sidebar_collapsed INTEGER NOT NULL DEFAULT 0,
                theme_mode TEXT NOT NULL DEFAULT 'auto',
                prompts_seeded INTEGER NOT NULL DEFAULT 1,
                last_used_template_id INTEGER
            );
            INSERT INTO sync_state (id) VALUES (1);
            INSERT INTO jobs (
                source, platform, external_id, title, description, url, skills_json, scraped_at
            ) VALUES (
                'server', 'mostaql', 'leg-1',
                'تَطْوير أداة قديمة', 'Legacy cobaltengine backend', 'https://mostaql.com/project/leg-1',
                '[\"Rust\"]', '2026-12-01T00:00:00Z'
            );
            PRAGMA user_version = 4;",
        )
        .unwrap();
    }

    let store = DesktopStore::open(&db_path).unwrap();
    check_fts_integrity(&db_path);

    // Backfilled legacy row is immediately searchable with Arabic normalization.
    let hits = store
        .search_jobs(JobListFilter::AllVisible, None, "تطوير اداه قديمه", 50)
        .unwrap();
    assert_eq!(hits.len(), 1);
    let legacy_id = hits[0].id;

    // Update via mandated DesktopStore helper: new term matches, old term does not.
    assert!(
        store
            .update_job_searchable_text(
                legacy_id,
                "Updated emeraldengine tool",
                "Refreshed description text",
                &["TypeScript".into()],
            )
            .unwrap()
    );
    check_fts_integrity(&db_path);
    assert!(
        store
            .search_jobs(JobListFilter::AllVisible, None, "cobaltengine", 50)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        store
            .search_jobs(JobListFilter::AllVisible, None, "emeraldengine", 50)
            .unwrap()
            .len(),
        1
    );

    // Insert a second row, verify integrity, then delete and verify removal from FTS5.
    let second = store
        .insert_incoming_job(
            &make_job(
                Platform::Kafiil,
                "new-2",
                "Ephemeral ambertoken listing",
                "Will be deleted",
                &[],
            ),
            JobSource::Server,
            Some(9),
            &[],
            NotificationState::NotMatched,
        )
        .unwrap()
        .unwrap();
    check_fts_integrity(&db_path);
    assert_eq!(
        store
            .search_jobs(JobListFilter::AllVisible, None, "ambertoken", 50)
            .unwrap()
            .len(),
        1
    );

    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute("DELETE FROM jobs WHERE id = ?1", params![second.id])
            .unwrap();
    }
    check_fts_integrity(&db_path);
    assert!(
        store
            .search_jobs(JobListFilter::AllVisible, None, "ambertoken", 50)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn applications_search_uses_normalized_matching_without_polluting_jobs_fts() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("desktop.db");
    let store = DesktopStore::open(&db_path).unwrap();
    let now = Utc::now();

    let job = store
        .insert_incoming_job(
            &make_job(
                Platform::Mostaql,
                "app-job-1",
                "مشروع تطوير API",
                "Job description only",
                &["Rust"],
            ),
            JobSource::Server,
            Some(1),
            &[],
            NotificationState::NotMatched,
        )
        .unwrap()
        .unwrap();

    store
        .create_proposal(&ProposalRecord {
            id: 0,
            job_id: Some(job.id),
            platform: Platform::Mostaql,
            external_job_id: Some("app-job-1".into()),
            external_bid_id: None,
            source: ProposalOrigin::Manual,
            project_title: "بَناء مَنَصَّة مَدفوعات".into(),
            project_url: "https://mostaql.com/project/app-job-1".into(),
            status: ProposalStatus::Pending,
            raw_status: None,
            bid_amount: Some(500.0),
            currency: Some("USD".into()),
            duration_days: Some(10),
            body: Some("SecretProposalPhrase AI integration".into()),
            notes: None,
            submitted_at: Some(now),
            last_seen_at: None,
            is_hidden: false,
            is_pinned: false,
            language: Some("ar".into()),
            skills: vec!["AI".into()],
            category: None,
            outcome: Some(ProposalOutcome::Won),
            created_at: now,
            updated_at: now,
        })
        .unwrap();

    store
        .create_draft(&ProposalDraft {
            id: 0,
            job_id: Some(job.id),
            platform: Platform::Mostaql,
            external_job_id: Some("app-job-1".into()),
            system_prompt_id: None,
            template_id: None,
            prompt_template_id: None,
            draft_text: "SecretDraftPhrase for C# service".into(),
            model_name: None,
            execution_mode: Some(ExecutionMode::WebBridge),
            provider: None,
            prompt_snapshot: None,
            suggested_bid: None,
            suggested_days: None,
            currency: None,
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

    // Proposal & draft search work with Arabic normalization and short tokens.
    assert_eq!(
        store
            .search_proposals(false, None, "بناء منصه ai")
            .unwrap()
            .len(),
        1
    );
    assert_eq!(store.search_drafts(None, "c# تطوير").unwrap().len(), 1);

    // Private proposal & draft bodies must NOT appear inside jobs_fts.
    assert!(
        store
            .search_jobs(JobListFilter::All, None, "SecretProposalPhrase", 50)
            .unwrap()
            .is_empty()
    );
    assert!(
        store
            .search_jobs(JobListFilter::All, None, "SecretDraftPhrase", 50)
            .unwrap()
            .is_empty()
    );
}

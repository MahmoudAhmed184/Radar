use chrono::Utc;
use radar_core::{
    FilterProfile, JobSource, KeywordMode, NotificationState, Platform, QuietHoursConfig,
    ScrapedJob, ThemeMode,
};
use radar_storage::{DesktopStore, JobListFilter, ServerStore};
use tempfile::tempdir;

fn make_job(platform: Platform, id: &str, title: &str) -> ScrapedJob {
    ScrapedJob {
        platform,
        external_id: id.to_string(),
        title: title.to_string(),
        description: "Full description".to_string(),
        url: format!("https://{}.com/project/{id}", platform.as_str()),
        budget_min: Some(100.0),
        budget_max: Some(250.0),
        currency: Some("USD".to_string()),
        category: Some("Development".to_string()),
        skills: vec!["Rust".to_string(), "SQLite".to_string()],
        offers_count: Some(2),
        posted_at: None,
        posted_raw: Some("now".to_string()),
        scraped_at: Utc::now(),
    }
}

#[test]
fn server_store_uses_wal_monotonic_seq_id_dedup_and_persists_across_reopen() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("server.db");

    {
        let store = ServerStore::open(&db_path).unwrap();
        assert_eq!(store.journal_mode().unwrap().to_lowercase(), "wal");

        let j1 = store
            .insert_job_if_unseen(&make_job(Platform::Mostaql, "101", "Job 1"))
            .unwrap()
            .expect("first insert");
        let dup = store
            .insert_job_if_unseen(&make_job(Platform::Mostaql, "101", "Duplicate"))
            .unwrap();
        let j2 = store
            .insert_job_if_unseen(&make_job(Platform::Kafiil, "101", "Same ID Other Platform"))
            .unwrap()
            .expect("different platform insert");

        assert!(dup.is_none());
        assert_eq!(j1.seq_id, 1);
        assert!(j2.seq_id > j1.seq_id);
        assert_eq!(store.jobs_since(j1.seq_id, 100).unwrap().len(), 1);

        store.update_schedule("10:00", "22:00").unwrap();
        store.set_global_paused(true).unwrap();
        store
            .set_platform_enabled(Platform::Khamsat, false)
            .unwrap();
    }

    let reopened = ServerStore::open(&db_path).unwrap();
    assert_eq!(reopened.total_jobs().unwrap(), 2);
    let cfg = reopened.get_config().unwrap();
    assert_eq!(cfg.window_start_eet, "10:00");
    assert_eq!(cfg.window_end_eet, "22:00");
    assert!(cfg.global_paused);
    assert!(!cfg.is_platform_enabled(Platform::Khamsat));
}

#[test]
fn desktop_store_uses_wal_creates_reserved_v2_tables_and_tracks_triage_and_cursor() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("desktop.db");
    let store = DesktopStore::open(&db_path).unwrap();

    assert_eq!(store.journal_mode().unwrap().to_lowercase(), "wal");

    let tables = store.table_names().unwrap();
    for reserved in [
        "past_proposals",
        "default_templates",
        "system_prompts",
        "drafts",
    ] {
        assert!(
            tables.iter().any(|t| t == reserved),
            "missing reserved v2 table {reserved} in {tables:?}"
        );
    }

    let profile = store
        .create_filter_profile(&FilterProfile {
            name: "Rust Backend".into(),
            enabled: true,
            include_keywords: vec!["rust".into()],
            include_mode: KeywordMode::Any,
            ..FilterProfile::default()
        })
        .unwrap();
    assert!(profile.id > 0);
    assert_eq!(store.list_filter_profiles().unwrap().len(), 1);

    let inserted = store
        .insert_incoming_job(
            &make_job(Platform::Mostaql, "55", "Rust API"),
            JobSource::Server,
            Some(7),
            &[profile.id],
            NotificationState::Dispatched,
        )
        .unwrap()
        .unwrap();
    assert_eq!(store.get_sync_state().unwrap().last_synced_seq_id, 7);
    assert_eq!(store.unread_matched_count().unwrap(), 1);

    // Duplicate insert with higher seq_id does not create a second row, still advances cursor.
    let dup = store
        .insert_incoming_job(
            &make_job(Platform::Mostaql, "55", "Rust API"),
            JobSource::Server,
            Some(9),
            &[profile.id],
            NotificationState::Dispatched,
        )
        .unwrap();
    assert!(dup.is_none());
    assert_eq!(store.get_sync_state().unwrap().last_synced_seq_id, 9);
    assert_eq!(
        store.list_jobs(JobListFilter::All, None, 50).unwrap().len(),
        1
    );

    store.set_job_read(inserted.id, true).unwrap();
    store.set_job_bookmarked(inserted.id, true).unwrap();
    assert_eq!(store.unread_matched_count().unwrap(), 0);
    assert_eq!(
        store
            .list_jobs(JobListFilter::Bookmarked, None, 50)
            .unwrap()
            .len(),
        1
    );

    store.set_job_applied(inserted.id, true).unwrap();
    assert_eq!(
        store
            .list_jobs(JobListFilter::Proposals, None, 50)
            .unwrap()
            .len(),
        1
    );

    // Soft-hide excludes job from Inbox & Bookmarked, and duplicate sync won't re-insert it.
    store.set_job_hidden(inserted.id, true).unwrap();
    assert_eq!(
        store
            .list_jobs(JobListFilter::Inbox, None, 50)
            .unwrap()
            .len(),
        0
    );
    assert_eq!(
        store
            .list_jobs(JobListFilter::Bookmarked, None, 50)
            .unwrap()
            .len(),
        0
    );
    let hidden_dup = store
        .insert_incoming_job(
            &make_job(Platform::Mostaql, "55", "Rust API"),
            JobSource::Server,
            Some(11),
            &[profile.id],
            NotificationState::Dispatched,
        )
        .unwrap();
    assert!(hidden_dup.is_none());
    assert_eq!(store.get_sync_state().unwrap().last_synced_seq_id, 11);

    // Restore from Undo brings job back intact.
    store.set_job_hidden(inserted.id, false).unwrap();
    assert_eq!(
        store
            .list_jobs(JobListFilter::Inbox, None, 50)
            .unwrap()
            .len(),
        1
    );

    store
        .update_quiet_hours(&QuietHoursConfig {
            enabled: true,
            start_eet: "22:30".into(),
            end_eet: "06:30".into(),
        })
        .unwrap();
    assert_eq!(store.get_quiet_hours().unwrap().start_eet, "22:30");

    store.set_local_fallback(Platform::Nafezly, true).unwrap();
    let fallbacks = store.list_local_fallback().unwrap();
    assert!(
        fallbacks
            .iter()
            .find(|e| e.platform == Platform::Nafezly)
            .unwrap()
            .enabled
    );
}

#[test]
fn desktop_store_persists_sidebar_collapsed_theme_mode_and_migrates_legacy_triage_db() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("desktop.db");
    {
        let store = DesktopStore::open(&db_path).unwrap();
        assert!(!store.get_sync_state().unwrap().sidebar_collapsed);
        assert_eq!(store.get_sync_state().unwrap().theme_mode, ThemeMode::Auto);
        store.set_sidebar_collapsed(true).unwrap();
        store.set_theme_mode(ThemeMode::Light).unwrap();
        assert!(store.get_sync_state().unwrap().sidebar_collapsed);
        assert_eq!(store.get_sync_state().unwrap().theme_mode, ThemeMode::Light);
    }
    let reopened = DesktopStore::open(&db_path).unwrap();
    assert!(reopened.get_sync_state().unwrap().sidebar_collapsed);
    assert_eq!(
        reopened.get_sync_state().unwrap().theme_mode,
        ThemeMode::Light
    );
    reopened.set_sidebar_collapsed(false).unwrap();
    reopened.set_theme_mode(ThemeMode::Dark).unwrap();
    assert!(!reopened.get_sync_state().unwrap().sidebar_collapsed);
    assert_eq!(
        reopened.get_sync_state().unwrap().theme_mode,
        ThemeMode::Dark
    );

    let legacy_path = dir.path().join("legacy.db");
    {
        let conn = rusqlite::Connection::open(&legacy_path).unwrap();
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
                triage_status TEXT NOT NULL DEFAULT 'unread',
                is_matched INTEGER NOT NULL DEFAULT 0,
                matched_profile_ids_json TEXT NOT NULL DEFAULT '[]',
                notification_state TEXT NOT NULL DEFAULT 'not_matched',
                UNIQUE(platform, external_id)
            );
            INSERT INTO jobs (source, platform, external_id, title, description, url, skills_json, scraped_at, triage_status, is_matched)
            VALUES
                ('server', 'mostaql', '1', 'Unread', '', 'https://mostaql.com/1', '[]', '2026-12-23T10:00:00Z', 'unread', 1),
                ('server', 'mostaql', '2', 'Saved', '', 'https://mostaql.com/2', '[]', '2026-12-23T10:00:00Z', 'saved', 1),
                ('server', 'mostaql', '3', 'Applied', '', 'https://mostaql.com/3', '[]', '2026-12-23T10:00:00Z', 'applied', 1),
                ('server', 'mostaql', '4', 'Dismissed', '', 'https://mostaql.com/4', '[]', '2026-12-23T10:00:00Z', 'dismissed', 1);
            CREATE TABLE sync_state (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                server_base_url TEXT NOT NULL DEFAULT 'http://100.64.0.1:8787',
                last_synced_seq_id INTEGER NOT NULL DEFAULT 0,
                alerts_paused INTEGER NOT NULL DEFAULT 0
            );
            INSERT INTO sync_state (id, server_base_url, last_synced_seq_id, alerts_paused)
            VALUES (1, 'http://100.64.0.2:8787', 12, 1);",
        )
        .unwrap();
    }
    let migrated = DesktopStore::open(&legacy_path).unwrap();
    let sync = migrated.get_sync_state().unwrap();
    assert_eq!(sync.server_base_url, "http://100.64.0.2:8787");
    assert_eq!(sync.last_synced_seq_id, 12);
    assert!(sync.alerts_paused);
    assert!(!sync.sidebar_collapsed);
    assert_eq!(sync.theme_mode, ThemeMode::Auto);

    let j1 = migrated
        .get_job_by_composite_key(Platform::Mostaql, "1")
        .unwrap()
        .unwrap();
    let j2 = migrated
        .get_job_by_composite_key(Platform::Mostaql, "2")
        .unwrap()
        .unwrap();
    let j3 = migrated
        .get_job_by_composite_key(Platform::Mostaql, "3")
        .unwrap()
        .unwrap();
    let j4 = migrated
        .get_job_by_composite_key(Platform::Mostaql, "4")
        .unwrap()
        .unwrap();
    assert!(!j1.is_read && !j1.is_bookmarked && !j1.is_applied && !j1.is_hidden);
    assert!(j2.is_read && j2.is_bookmarked && !j2.is_applied && !j2.is_hidden);
    assert!(j3.is_read && !j3.is_bookmarked && j3.is_applied && !j3.is_hidden);
    assert!(j4.is_read && !j4.is_bookmarked && !j4.is_applied && j4.is_hidden);
}

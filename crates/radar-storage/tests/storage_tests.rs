use chrono::{TimeZone, Utc};
use radar_core::{
    FilterProfile, HealthStatus, JobCategory, JobSource, KeywordMode, MonitoringMode,
    NotificationState, Platform, PlatformHealth, ProjectTypeFilter, QuietHoursConfig, ScrapedJob,
    ThemeMode,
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
        budget_raw: Some("$100 - $250".to_string()),
        category: Some("Development".to_string()),
        skills: vec!["Rust".to_string(), "SQLite".to_string()],
        offers_count: Some(2),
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

        let now = Utc::now();
        let mut h = PlatformHealth::new(Platform::Mostaql);
        h.last_new_job_at = Some(now);
        h.coverage_warning = Some(radar_core::CoverageWarning {
            kind: radar_core::CoverageGapKind::OutageGap,
            platform: Platform::Mostaql,
            detected_at: now,
            previous_success_at: Some(now - chrono::Duration::minutes(10)),
            gap_secs: Some(600),
            message: "Possible gap on Mostaql: 10m".into(),
            acknowledged: false,
        });
        h.last_listing_ids = vec!["1".into(), "2".into(), "3".into()];
        store.save_platform_health(&h).unwrap();
    }

    let reopened = ServerStore::open(&db_path).unwrap();
    assert_eq!(reopened.total_jobs().unwrap(), 2);
    let cfg = reopened.get_config().unwrap();
    assert_eq!(cfg.window_start_eet, "10:00");
    assert_eq!(cfg.window_end_eet, "22:00");
    assert!(cfg.global_paused);
    assert!(!cfg.is_platform_enabled(Platform::Khamsat));
    let h = reopened.get_platform_health(Platform::Mostaql).unwrap();
    assert_eq!(h.last_listing_ids, vec!["1", "2", "3"]);
    assert!(!h.coverage_warning.as_ref().unwrap().acknowledged);
    let ack = reopened
        .acknowledge_coverage_gap(Platform::Mostaql)
        .unwrap();
    assert!(ack.coverage_warning.as_ref().unwrap().acknowledged);
    assert!(ack.unacknowledged_coverage_warning().is_none());
}

#[test]
fn desktop_store_uses_wal_creates_reserved_v2_tables_and_tracks_triage_and_cursor() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("desktop.db");
    let store = DesktopStore::open(&db_path).unwrap();

    assert_eq!(store.journal_mode().unwrap().to_lowercase(), "wal");

    let tables = store.table_names().unwrap();
    for reserved in [
        "proposals",
        "proposal_sync_state",
        "default_templates",
        "prompt_templates",
        "system_prompts",
        "drafts",
        "ai_settings",
    ] {
        assert!(
            tables.iter().any(|t| t == reserved),
            "missing reserved v2 table {reserved} in {tables:?}"
        );
    }
    assert!(
        !tables.iter().any(|t| t == "past_proposals"),
        "past_proposals must be replaced by proposals"
    );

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
    assert_eq!(store.unread_inbox_count().unwrap(), 1);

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
    assert_eq!(store.unread_inbox_count().unwrap(), 0);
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

    store
        .set_local_scraper_enabled(MonitoringMode::Radar, Platform::Nafezly, true)
        .unwrap();
    let fallbacks = store
        .list_local_scraper_state(MonitoringMode::Radar)
        .unwrap();
    assert!(
        fallbacks
            .iter()
            .find(|e| e.platform == Platform::Nafezly)
            .unwrap()
            .enabled
    );

    // Notification state round-trips, preserves user flags, and unknown DB strings decode safely.
    let j1 = store
        .insert_incoming_job(
            &make_job(Platform::Mostaql, "201", "Job 1"),
            JobSource::Server,
            Some(21),
            &[42],
            NotificationState::SuppressedCatchUp,
        )
        .unwrap()
        .unwrap();
    let j2 = store
        .insert_incoming_job(
            &make_job(Platform::Khamsat, "202", "Job 2"),
            JobSource::LocalFallback,
            None,
            &[],
            NotificationState::Failed,
        )
        .unwrap()
        .unwrap();
    let j3 = store
        .insert_incoming_job(
            &make_job(Platform::Nafezly, "203", "Job 3"),
            JobSource::LocalFallback,
            None,
            &[7],
            NotificationState::Dispatched,
        )
        .unwrap()
        .unwrap();
    assert_eq!(
        store
            .get_job_by_composite_key(Platform::Mostaql, "201")
            .unwrap()
            .unwrap()
            .notification_state,
        NotificationState::SuppressedCatchUp
    );
    assert_eq!(
        store
            .get_job_by_composite_key(Platform::Khamsat, "202")
            .unwrap()
            .unwrap()
            .notification_state,
        NotificationState::Failed
    );
    assert_eq!(
        store
            .get_job_by_composite_key(Platform::Nafezly, "203")
            .unwrap()
            .unwrap()
            .notification_state,
        NotificationState::Dispatched
    );
    store.set_job_read(j1.id, true).unwrap();
    store.set_job_bookmarked(j1.id, true).unwrap();
    store.set_job_applied(j1.id, true).unwrap();
    store
        .set_notification_state(j1.id, NotificationState::Failed)
        .unwrap();
    let after_j1 = store
        .get_job_by_composite_key(Platform::Mostaql, "201")
        .unwrap()
        .unwrap();
    assert_eq!(after_j1.notification_state, NotificationState::Failed);
    assert!(
        after_j1.is_read && after_j1.is_bookmarked && after_j1.is_applied && after_j1.is_matched
    );
    assert_eq!(after_j1.matched_profile_ids, vec![42]);

    store.set_job_bookmarked(j3.id, true).unwrap();
    assert_eq!(
        store
            .set_notification_state_batch(&[], NotificationState::Dispatched)
            .unwrap(),
        0
    );
    assert_eq!(
        store
            .set_notification_state_batch(&[j2.id, j3.id], NotificationState::SuppressedCatchUp)
            .unwrap(),
        2
    );
    let after_j2 = store
        .get_job_by_composite_key(Platform::Khamsat, "202")
        .unwrap()
        .unwrap();
    let after_j3 = store
        .get_job_by_composite_key(Platform::Nafezly, "203")
        .unwrap()
        .unwrap();
    assert_eq!(
        after_j2.notification_state,
        NotificationState::SuppressedCatchUp
    );
    assert!(!after_j2.is_read && !after_j2.is_matched);
    assert_eq!(
        after_j3.notification_state,
        NotificationState::SuppressedCatchUp
    );
    store
        .set_notification_state(j3.id, NotificationState::SuppressedLowQuality)
        .unwrap();
    assert_eq!(
        store
            .get_job_by_composite_key(Platform::Nafezly, "203")
            .unwrap()
            .unwrap()
            .notification_state,
        NotificationState::SuppressedLowQuality
    );
    assert!(!after_j3.is_read && after_j3.is_bookmarked && after_j3.is_matched);
    assert_eq!(after_j3.matched_profile_ids, vec![7]);
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute(
            "UPDATE jobs SET notification_state = 'legacy_unknown_state' WHERE id = ?1",
            rusqlite::params![j2.id],
        )
        .unwrap();
    }
    assert_eq!(
        store
            .get_job_by_composite_key(Platform::Khamsat, "202")
            .unwrap()
            .unwrap()
            .notification_state,
        NotificationState::NotMatched
    );

    // Coverage warning ack & mode-switch baseline reset.
    let cov_now = Utc::now();
    let mut h = PlatformHealth::new(Platform::Khamsat);
    h.last_new_job_at = Some(cov_now);
    h.coverage_warning = Some(radar_core::CoverageWarning {
        kind: radar_core::CoverageGapKind::OutageGap,
        platform: Platform::Khamsat,
        detected_at: cov_now,
        previous_success_at: Some(cov_now - chrono::Duration::minutes(10)),
        gap_secs: Some(600),
        message: "Possible gap on Khamsat: 10m".into(),
        acknowledged: false,
    });
    h.last_listing_ids = vec!["10".into(), "11".into()];
    store
        .save_local_scraper_health(MonitoringMode::Local, &h)
        .unwrap();
    let saved = store
        .list_local_scraper_state(MonitoringMode::Local)
        .unwrap()
        .into_iter()
        .find(|e| e.platform == Platform::Khamsat)
        .unwrap();
    assert_eq!(saved.health.last_listing_ids, vec!["10", "11"]);
    assert!(saved.health.unacknowledged_coverage_warning().is_some());
    store
        .acknowledge_local_coverage_gap(MonitoringMode::Local, Platform::Khamsat)
        .unwrap();
    let acked = store
        .list_local_scraper_state(MonitoringMode::Local)
        .unwrap()
        .into_iter()
        .find(|e| e.platform == Platform::Khamsat)
        .unwrap();
    assert!(acked.health.unacknowledged_coverage_warning().is_none());
    store.set_monitoring_mode(MonitoringMode::Radar).unwrap();
    let after_switch = store
        .list_local_scraper_state(MonitoringMode::Local)
        .unwrap()
        .into_iter()
        .find(|e| e.platform == Platform::Khamsat)
        .unwrap();
    assert!(after_switch.health.last_listing_ids.is_empty());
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

#[test]
fn desktop_store_inbox_unread_all_and_live_reevaluation_on_profile_mutations() {
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();

    // Insert 3 jobs before any filter profiles exist (all start is_matched = 0, unread).
    let mut j1 = make_job(Platform::Mostaql, "1", "Rust desktop tool");
    j1.skills = vec!["Rust".to_string()];
    let mut j2 = make_job(Platform::Kafiil, "2", "Brand identity design");
    j2.skills = vec!["Design".to_string()];
    let mut j3 = make_job(Platform::Khamsat, "3", "SQLite optimization");
    j3.skills = vec!["SQLite".to_string()];

    let rust_job = store
        .insert_incoming_job(
            &j1,
            JobSource::Server,
            Some(1),
            &[],
            NotificationState::NotMatched,
        )
        .unwrap()
        .unwrap();
    let design_job = store
        .insert_incoming_job(
            &j2,
            JobSource::Server,
            Some(2),
            &[],
            NotificationState::NotMatched,
        )
        .unwrap()
        .unwrap();
    let sql_job = store
        .insert_incoming_job(
            &j3,
            JobSource::Server,
            Some(3),
            &[],
            NotificationState::NotMatched,
        )
        .unwrap()
        .unwrap();

    // Mark sql_job read and hide nothing yet.
    store.set_job_read(sql_job.id, true).unwrap();

    // With ZERO active filter profiles, Inbox & Unread show all visible / all visible unread.
    assert!(!store.has_active_filter_profiles().unwrap());
    assert_eq!(
        store
            .list_jobs(JobListFilter::Inbox, None, 50)
            .unwrap()
            .len(),
        3
    );
    assert_eq!(
        store
            .list_jobs(JobListFilter::Unread, None, 50)
            .unwrap()
            .len(),
        2
    );
    assert_eq!(store.unread_inbox_count().unwrap(), 2);

    // 1. Create an enabled profile matching only "Rust" -> existing jobs re-evaluate immediately,
    //    notification_state stays untouched.
    let mut profile = store
        .create_filter_profile(&FilterProfile {
            name: "Rust only".into(),
            enabled: true,
            include_keywords: vec!["rust".into()],
            include_mode: KeywordMode::Any,
            ..FilterProfile::default()
        })
        .unwrap();
    assert!(store.has_active_filter_profiles().unwrap());

    let rust_after = store
        .get_job_by_composite_key(Platform::Mostaql, "1")
        .unwrap()
        .unwrap();
    let design_after = store
        .get_job_by_composite_key(Platform::Kafiil, "2")
        .unwrap()
        .unwrap();
    assert!(rust_after.is_matched);
    assert_eq!(rust_after.matched_profile_ids, vec![profile.id]);
    assert_eq!(rust_after.notification_state, NotificationState::NotMatched);
    assert!(!design_after.is_matched);

    let inbox = store.list_jobs(JobListFilter::Inbox, None, 50).unwrap();
    assert_eq!(inbox.len(), 1);
    assert_eq!(inbox[0].id, rust_job.id);
    assert_eq!(store.unread_inbox_count().unwrap(), 1);
    assert_eq!(
        store
            .list_jobs(JobListFilter::AllVisible, None, 50)
            .unwrap()
            .len(),
        3
    );

    // 2. Edit profile to also include "design" -> design_job matches immediately.
    profile.include_keywords = vec!["rust".into(), "design".into()];
    store.update_filter_profile(&profile).unwrap();
    assert_eq!(
        store
            .list_jobs(JobListFilter::Inbox, None, 50)
            .unwrap()
            .len(),
        2
    );
    assert_eq!(store.unread_inbox_count().unwrap(), 2);

    // 3. Disable the only profile -> zero active filters -> Inbox shows all 3 visible jobs again,
    //    and stored is_matched is reset to false.
    profile.enabled = false;
    store.update_filter_profile(&profile).unwrap();
    assert!(!store.has_active_filter_profiles().unwrap());
    assert!(
        !store
            .get_job_by_composite_key(Platform::Mostaql, "1")
            .unwrap()
            .unwrap()
            .is_matched
    );
    assert_eq!(
        store
            .list_jobs(JobListFilter::Inbox, None, 50)
            .unwrap()
            .len(),
        3
    );
    assert_eq!(store.unread_inbox_count().unwrap(), 2);

    // 4. Re-enable and then delete -> re-evaluates back to unmatched, Inbox still shows all 3 visible.
    profile.enabled = true;
    store.update_filter_profile(&profile).unwrap();
    assert_eq!(
        store
            .list_jobs(JobListFilter::Inbox, None, 50)
            .unwrap()
            .len(),
        2
    );
    store.delete_filter_profile(profile.id).unwrap();
    assert!(!store.has_active_filter_profiles().unwrap());
    assert!(
        !store
            .get_job_by_composite_key(Platform::Kafiil, "2")
            .unwrap()
            .unwrap()
            .is_matched
    );
    assert_eq!(
        store
            .list_jobs(JobListFilter::Inbox, None, 50)
            .unwrap()
            .len(),
        3
    );
    assert_eq!(store.unread_inbox_count().unwrap(), 2);

    // Soft-hidden job is excluded from Inbox, Unread, AllVisible, and badge count.
    store.set_job_hidden(design_job.id, true).unwrap();
    assert_eq!(
        store
            .list_jobs(JobListFilter::Inbox, None, 50)
            .unwrap()
            .len(),
        2
    );
    assert_eq!(store.unread_inbox_count().unwrap(), 1);

    // Category filter profile also triggers live re-evaluation (and allow_missing_category works).
    let mut uncat_job = make_job(Platform::Khamsat, "4", "Legacy post");
    uncat_job.category = Some("community_requests".into());
    store
        .insert_incoming_job(
            &uncat_job,
            JobSource::Server,
            Some(4),
            &[],
            NotificationState::NotMatched,
        )
        .unwrap();
    let cat_profile = store
        .create_filter_profile(&FilterProfile {
            name: "Dev Cat".into(),
            enabled: true,
            categories: vec![JobCategory::ProgrammingDevelopment],
            allow_missing_category: false,
            ..FilterProfile::default()
        })
        .unwrap();
    assert!(
        !store
            .get_job_by_composite_key(Platform::Khamsat, "4")
            .unwrap()
            .unwrap()
            .is_matched
    );
    let mut cat_updated = cat_profile;
    cat_updated.allow_missing_category = true;
    store.update_filter_profile(&cat_updated).unwrap();
    assert!(
        store
            .get_job_by_composite_key(Platform::Khamsat, "4")
            .unwrap()
            .unwrap()
            .is_matched
    );
    store.delete_filter_profile(cat_updated.id).unwrap();
    assert!(!store.has_active_filter_profiles().unwrap());
}

#[test]
fn desktop_store_persists_categories_migrates_legacy_profiles_and_handles_bad_json() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("desktop.db");

    // 1. Round-trip create, list, and update of categories and allow_missing_category.
    {
        let store = DesktopStore::open(&db_path).unwrap();
        let mut created = store
            .create_filter_profile(&FilterProfile {
                name: "Dev & AI".into(),
                enabled: true,
                categories: vec![
                    JobCategory::ProgrammingDevelopment,
                    JobCategory::AiMachineLearning,
                ],
                allow_missing_category: true,
                ..FilterProfile::default()
            })
            .unwrap();
        let listed = store.list_filter_profiles().unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(
            listed[0].categories,
            vec![
                JobCategory::ProgrammingDevelopment,
                JobCategory::AiMachineLearning
            ]
        );
        assert!(listed[0].allow_missing_category);

        created.categories = vec![JobCategory::WritingTranslation];
        created.allow_missing_category = false;
        store.update_filter_profile(&created).unwrap();
    }
    let reopened = DesktopStore::open(&db_path).unwrap();
    let listed = reopened.list_filter_profiles().unwrap();
    assert_eq!(listed[0].categories, vec![JobCategory::WritingTranslation]);
    assert!(!listed[0].allow_missing_category);

    // 2. Unknown-key skipping, deduplication preserving first occurrence order, and malformed JSON fallback.
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute(
            "UPDATE filter_profiles SET categories_json = ?1 WHERE id = ?2",
            rusqlite::params![
                r#"["programming_development","unknown_future_cat","ai_machine_learning","programming_development"]"#,
                listed[0].id
            ],
        )
        .unwrap();
    }
    let cleaned = reopened.list_filter_profiles().unwrap();
    assert_eq!(
        cleaned[0].categories,
        vec![
            JobCategory::ProgrammingDevelopment,
            JobCategory::AiMachineLearning
        ]
    );

    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute(
            "UPDATE filter_profiles SET categories_json = '{not-valid-json' WHERE id = ?1",
            rusqlite::params![listed[0].id],
        )
        .unwrap();
    }
    let fallback = reopened.list_filter_profiles().unwrap();
    assert!(fallback[0].categories.is_empty());

    // 3. Migrate a legacy filter_profiles table missing both new columns.
    let legacy_path = dir.path().join("legacy_profiles.db");
    {
        let conn = rusqlite::Connection::open(&legacy_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE filter_profiles (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                name TEXT NOT NULL,
                enabled INTEGER NOT NULL DEFAULT 1,
                platforms_json TEXT NOT NULL,
                include_keywords_json TEXT NOT NULL,
                include_mode TEXT NOT NULL DEFAULT 'any',
                exclude_keywords_json TEXT NOT NULL,
                tags_json TEXT NOT NULL,
                min_budget REAL,
                max_budget REAL,
                allow_missing_budget INTEGER NOT NULL DEFAULT 1,
                max_offers INTEGER
            );
            INSERT INTO filter_profiles (
                name, enabled, platforms_json, include_keywords_json, include_mode,
                exclude_keywords_json, tags_json, allow_missing_budget
            ) VALUES (
                'Legacy Profile', 1, '[\"mostaql\"]', '[\"rust\"]', 'any', '[]', '[]', 1
            );",
        )
        .unwrap();
    }
    let migrated = DesktopStore::open(&legacy_path).unwrap();
    let profiles = migrated.list_filter_profiles().unwrap();
    assert_eq!(profiles.len(), 1);
    assert_eq!(profiles[0].name, "Legacy Profile");
    assert!(profiles[0].categories.is_empty());
    assert!(!profiles[0].allow_missing_category);
}

#[test]
fn server_and_desktop_migrations_preserve_rows_roundtrip_metadata_and_sort_nullable_posted_at() {
    use chrono::TimeZone;
    use radar_core::{
        ClientMetrics, MetricValue, ProjectStatus, ProjectType, ProjectTypeFilter, RenewalPeriod,
    };

    let dir = tempdir().unwrap();

    // 1. ServerStore v1 -> v2 additive migration preserves legacy row and bumps user_version.
    let srv_path = dir.path().join("server_v1.db");
    {
        let conn = rusqlite::Connection::open(&srv_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE jobs (
                seq_id INTEGER PRIMARY KEY AUTOINCREMENT,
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
                UNIQUE(platform, external_id)
            );
            INSERT INTO jobs (platform, external_id, title, description, url, skills_json, scraped_at)
            VALUES ('mostaql', 'old-1', 'Old Job', 'desc', 'https://mostaql.com/old-1', '[]', '2026-12-20T10:00:00Z');
            CREATE TABLE server_config (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                window_start_eet TEXT NOT NULL,
                window_end_eet TEXT NOT NULL,
                global_paused INTEGER NOT NULL DEFAULT 0,
                enabled_platforms_json TEXT NOT NULL
            );
            INSERT INTO server_config VALUES (1, '09:00', '21:00', 0, '[\"mostaql\"]');
            CREATE TABLE platform_health (
                platform TEXT PRIMARY KEY,
                status TEXT NOT NULL,
                last_check_at TEXT,
                last_success_at TEXT,
                last_http_status INTEGER,
                consecutive_http_failures INTEGER NOT NULL DEFAULT 0,
                consecutive_zero_parses INTEGER NOT NULL DEFAULT 0,
                backoff_until TEXT,
                last_etag TEXT,
                last_modified TEXT,
                last_error TEXT,
                total_inserted INTEGER NOT NULL DEFAULT 0
            );
            PRAGMA user_version = 1;",
        )
        .unwrap();
    }
    let srv = ServerStore::open(&srv_path).unwrap();
    let ver = srv.user_version().unwrap();
    assert!(
        ver >= 2,
        "expected ServerStore user_version >= 2, got {ver}"
    );
    let legacy_srv = srv.jobs_since(0, 10).unwrap();
    assert_eq!(legacy_srv.len(), 1);
    assert_eq!(legacy_srv[0].job.external_id, "old-1");
    assert_eq!(legacy_srv[0].job.project_type, None);

    let mut rich = make_job(Platform::Mostaql, "rec-1", "Monthly retainer");
    rich.budget_min = Some(300.0);
    rich.budget_max = Some(300.0);
    rich.budget_raw = Some("$300".into());
    rich.project_type = Some(ProjectType::Recurring);
    rich.renew_every = Some(RenewalPeriod::Month);
    rich.renew_raw = Some("شهرياً".into());
    rich.duration_raw = Some("شهر".into());
    rich.duration_days = Some(30);
    rich.project_status = Some(ProjectStatus::Open);
    rich.client_metrics_json = ClientMetrics {
        client_name: Some("Client A".into()),
        hiring_rate: MetricValue::NotCalculated,
        ongoing_communications: MetricValue::Value(2),
        ..Default::default()
    }
    .to_json_if_non_empty();
    rich.posted_at = None;
    rich.posted_raw = Some("تاريخ غير معروف".into());
    rich.scraped_at = Utc.with_ymd_and_hms(2026, 12, 24, 12, 0, 0).unwrap();

    let inserted_srv = srv.insert_job_if_unseen(&rich).unwrap().unwrap();
    assert_eq!(inserted_srv.job.posted_at, None);
    let fetched = srv
        .jobs_since(legacy_srv[0].seq_id, 10)
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(fetched.job.budget_raw.as_deref(), Some("$300"));
    assert_eq!(fetched.job.project_type, Some(ProjectType::Recurring));
    assert_eq!(fetched.job.renew_every, Some(RenewalPeriod::Month));
    assert_eq!(fetched.job.renew_raw.as_deref(), Some("شهرياً"));
    assert_eq!(fetched.job.duration_raw.as_deref(), Some("شهر"));
    assert_eq!(fetched.job.duration_days, Some(30));
    assert_eq!(fetched.job.project_status, Some(ProjectStatus::Open));
    assert_eq!(fetched.job.posted_at, None);
    assert_eq!(fetched.job.posted_raw.as_deref(), Some("تاريخ غير معروف"));

    // Verify stored scraped_at uses fixed-width UTC YYYY-MM-DDTHH:MM:SSZ.
    {
        let conn = rusqlite::Connection::open(&srv_path).unwrap();
        let scraped_str: String = conn
            .query_row(
                "SELECT scraped_at FROM jobs WHERE external_id = 'rec-1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(scraped_str, "2026-12-24T12:00:00Z");
    }

    // 2. DesktopStore v5 persists all metadata, sorts posted_at IS NULL by scraped_at,
    //    and re-evaluates FilterProfile.project_type_filter.
    let desk_path = dir.path().join("desktop_v5.db");
    let desk = DesktopStore::open(&desk_path).unwrap();
    {
        let conn = rusqlite::Connection::open(&desk_path).unwrap();
        let ver: i64 = conn
            .query_row("PRAGMA user_version;", [], |r| r.get(0))
            .unwrap();
        assert!(
            ver >= 5,
            "expected DesktopStore user_version >= 5, got {ver}"
        );
        let idx_exists: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'idx_desktop_jobs_effective_posted_platform'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(idx_exists, 1);
    }

    let mut older_posted = make_job(Platform::Mostaql, "older", "Older");
    older_posted.posted_at = Some(Utc.with_ymd_and_hms(2026, 12, 20, 10, 0, 0).unwrap());
    older_posted.scraped_at = Utc.with_ymd_and_hms(2026, 12, 25, 10, 0, 0).unwrap();
    older_posted.project_type = Some(ProjectType::Fixed);

    let mut newer_scraped_null_posted = make_job(Platform::Mostaql, "null-new", "NullNew");
    newer_scraped_null_posted.posted_at = None;
    newer_scraped_null_posted.posted_raw = Some("raw time".into());
    newer_scraped_null_posted.scraped_at = Utc.with_ymd_and_hms(2026, 12, 24, 10, 0, 0).unwrap();
    newer_scraped_null_posted.project_type = Some(ProjectType::Recurring);
    newer_scraped_null_posted.renew_every = Some(RenewalPeriod::Week);

    desk.insert_incoming_job(
        &older_posted,
        JobSource::Server,
        Some(1),
        &[],
        NotificationState::NotMatched,
    )
    .unwrap();
    desk.insert_incoming_job(
        &newer_scraped_null_posted,
        JobSource::Server,
        Some(2),
        &[],
        NotificationState::NotMatched,
    )
    .unwrap();

    let ordered: Vec<String> = desk
        .list_jobs(JobListFilter::AllVisible, None, 10)
        .unwrap()
        .into_iter()
        .map(|j| j.job.external_id)
        .collect();
    assert_eq!(ordered, vec!["null-new", "older"]);

    let profile = desk
        .create_filter_profile(&FilterProfile {
            name: "Recurring only".into(),
            enabled: true,
            project_type_filter: ProjectTypeFilter::Recurring,
            ..FilterProfile::default()
        })
        .unwrap();
    assert_eq!(profile.project_type_filter, ProjectTypeFilter::Recurring);
    let inbox_ids: Vec<String> = desk
        .list_jobs(JobListFilter::Inbox, None, 10)
        .unwrap()
        .into_iter()
        .map(|j| j.job.external_id)
        .collect();
    assert_eq!(inbox_ids, vec!["null-new"]);
}

#[test]
fn platform_preferences_migration_seeds_all_enabled_ignoring_server_config_and_persists_independently()
 {
    let dir = tempdir().unwrap();
    let legacy_path = dir.path().join("legacy_prefs.db");

    // Simulate an existing DB that has server_config.enabled_platforms omitting 3 platforms
    // and local_fallback_config enabled on Mostaql/Nafezly.
    {
        let conn = rusqlite::Connection::open(&legacy_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE server_config (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                window_start_eet TEXT NOT NULL,
                window_end_eet TEXT NOT NULL,
                global_paused INTEGER NOT NULL DEFAULT 0,
                enabled_platforms_json TEXT NOT NULL
            );
            INSERT INTO server_config (id, window_start_eet, window_end_eet, global_paused, enabled_platforms_json)
            VALUES (1, '09:00', '21:00', 0, '[\"kafiil\"]');

            CREATE TABLE local_fallback_config (
                platform TEXT PRIMARY KEY,
                enabled INTEGER NOT NULL DEFAULT 0,
                status TEXT NOT NULL DEFAULT 'idle',
                last_check_at TEXT,
                last_success_at TEXT,
                last_http_status INTEGER,
                consecutive_http_failures INTEGER NOT NULL DEFAULT 0,
                consecutive_zero_parses INTEGER NOT NULL DEFAULT 0,
                backoff_until TEXT,
                last_etag TEXT,
                last_modified TEXT,
                last_error TEXT,
                total_inserted INTEGER NOT NULL DEFAULT 0
            );
            INSERT INTO local_fallback_config (platform, enabled, status) VALUES
                ('mostaql', 1, 'healthy'),
                ('khamsat', 0, 'idle'),
                ('nafezly', 1, 'healthy'),
                ('kafiil', 0, 'idle');",
        )
        .unwrap();
    }

    let store = DesktopStore::open(&legacy_path).unwrap();
    let prefs = store.list_platform_preferences().unwrap();
    assert_eq!(prefs.len(), 4);
    for p in Platform::ALL {
        assert!(
            store.is_platform_enabled(p).unwrap(),
            "migration must seed {p} enabled regardless of server_config.enabled_platforms"
        );
        let entry = prefs.iter().find(|x| x.platform == p).unwrap();
        assert!(entry.enabled);
        assert!(!entry.alerts_muted);
    }

    // Seed a job and a filter profile to verify disabling leaves both untouched.
    let profile = store
        .create_filter_profile(&FilterProfile {
            name: "Mostaql Rust".into(),
            enabled: true,
            platforms: vec![Platform::Mostaql],
            include_keywords: vec!["rust".into()],
            ..FilterProfile::default()
        })
        .unwrap();
    let saved_job = store
        .insert_incoming_job(
            &make_job(Platform::Mostaql, "777", "Rust migration task"),
            JobSource::Server,
            Some(5),
            &[profile.id],
            NotificationState::Dispatched,
        )
        .unwrap()
        .unwrap();

    // Disable Mostaql: Local IP stays enabled, jobs and filter_profiles stay intact.
    store
        .set_platform_enabled(Platform::Mostaql, false)
        .unwrap();
    assert!(!store.is_platform_enabled(Platform::Mostaql).unwrap());
    assert!(
        store
            .list_local_scraper_state(MonitoringMode::Radar)
            .unwrap()
            .into_iter()
            .find(|e| e.platform == Platform::Mostaql)
            .unwrap()
            .enabled
    );
    assert_eq!(
        store
            .list_jobs(JobListFilter::Inbox, Some(Platform::Mostaql), 10)
            .unwrap(),
        vec![saved_job.clone()]
    );
    assert_eq!(store.list_filter_profiles().unwrap(), vec![profile.clone()]);

    // Toggle Local IP independently while Mostaql stays disabled.
    store
        .set_local_scraper_enabled(MonitoringMode::Radar, Platform::Mostaql, false)
        .unwrap();
    assert!(!store.is_platform_enabled(Platform::Mostaql).unwrap());
    store
        .set_local_scraper_enabled(MonitoringMode::Radar, Platform::Mostaql, true)
        .unwrap();
    assert!(!store.is_platform_enabled(Platform::Mostaql).unwrap());

    // Monotonic cursor advancement works without inserting jobs.
    store.advance_last_synced_seq_id(12).unwrap();
    assert_eq!(store.get_sync_state().unwrap().last_synced_seq_id, 12);
    store.advance_last_synced_seq_id(4).unwrap();
    assert_eq!(store.get_sync_state().unwrap().last_synced_seq_id, 12);

    // Reopen persists independent states and preserves alerts_muted.
    {
        let conn = rusqlite::Connection::open(&legacy_path).unwrap();
        conn.execute(
            "UPDATE platform_preferences SET alerts_muted = 1 WHERE platform = 'mostaql'",
            [],
        )
        .unwrap();
    }
    let reopened = DesktopStore::open(&legacy_path).unwrap();
    reopened
        .set_platform_enabled(Platform::Mostaql, true)
        .unwrap();
    let mostaql_pref = reopened
        .list_platform_preferences()
        .unwrap()
        .into_iter()
        .find(|p| p.platform == Platform::Mostaql)
        .unwrap();
    assert!(mostaql_pref.enabled);
    assert!(mostaql_pref.alerts_muted);
    assert!(
        reopened
            .list_local_scraper_state(MonitoringMode::Radar)
            .unwrap()
            .into_iter()
            .find(|e| e.platform == Platform::Mostaql)
            .unwrap()
            .enabled
    );
}

#[test]
fn v4_migration_splits_legacy_tables_isolates_health_and_freezes_cursors() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("v3_legacy.db");
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE sync_state (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                server_base_url TEXT NOT NULL DEFAULT 'http://100.64.0.99:8787',
                last_synced_seq_id INTEGER NOT NULL DEFAULT 0,
                alerts_paused INTEGER NOT NULL DEFAULT 0
            );
            INSERT INTO sync_state (id, server_base_url, last_synced_seq_id, alerts_paused)
            VALUES (1, 'http://100.64.0.99:8787', 42, 0);

            CREATE TABLE local_fallback_config (
                platform TEXT PRIMARY KEY,
                enabled INTEGER NOT NULL DEFAULT 0,
                status TEXT NOT NULL DEFAULT 'idle',
                last_check_at TEXT,
                last_success_at TEXT,
                last_http_status INTEGER,
                consecutive_http_failures INTEGER NOT NULL DEFAULT 0,
                consecutive_zero_parses INTEGER NOT NULL DEFAULT 0,
                backoff_until TEXT,
                last_etag TEXT,
                last_modified TEXT,
                last_error TEXT,
                total_inserted INTEGER NOT NULL DEFAULT 0
            );
            INSERT INTO local_fallback_config (platform, enabled, status, total_inserted) VALUES
                ('mostaql', 1, 'healthy', 9),
                ('khamsat', 0, 'idle', 0),
                ('nafezly', 1, 'warning', 4),
                ('kafiil', 0, 'idle', 0);",
        )
        .unwrap();
    }

    let store = DesktopStore::open(&db_path).unwrap();
    // Legacy table removed after migration.
    let tables = store.table_names().unwrap();
    assert!(!tables.iter().any(|t| t == "local_fallback_config"));
    assert!(tables.iter().any(|t| t == "platform_preferences"));
    assert!(tables.iter().any(|t| t == "local_scraper_state"));

    let sync = store.get_sync_state().unwrap();
    assert_eq!(sync.monitoring_mode, MonitoringMode::Radar);
    assert_eq!(sync.server_base_url, "http://100.64.0.99:8787");
    assert_eq!(sync.last_synced_seq_id, 42);
    assert_eq!(sync.last_event_seq_id, 0);
    assert!(!sync.local_paused);
    assert_eq!(sync.local_window_start_eet, "00:00");
    assert_eq!(sync.local_window_end_eet, "00:00");

    // Migrated rows under radar preserve enabled + health counters.
    let radar_rows = store
        .list_local_scraper_state(MonitoringMode::Radar)
        .unwrap();
    let mostaql_radar = radar_rows
        .iter()
        .find(|e| e.platform == Platform::Mostaql)
        .unwrap();
    assert!(mostaql_radar.enabled);
    assert_eq!(mostaql_radar.health.status, HealthStatus::Healthy);
    assert_eq!(mostaql_radar.health.total_inserted, 9);

    // Local defaults all four platforms ON.
    let local_rows = store
        .list_local_scraper_state(MonitoringMode::Local)
        .unwrap();
    assert_eq!(local_rows.len(), 4);
    assert!(local_rows.iter().all(|e| e.enabled));

    // (mode, platform) PlatformHealth isolation.
    let mut local_health = PlatformHealth::new(Platform::Mostaql);
    local_health.status = HealthStatus::Backoff;
    local_health.total_inserted = 77;
    store
        .save_local_scraper_health(MonitoringMode::Local, &local_health)
        .unwrap();
    let radar_after = store
        .list_local_scraper_state(MonitoringMode::Radar)
        .unwrap()
        .into_iter()
        .find(|e| e.platform == Platform::Mostaql)
        .unwrap();
    assert_eq!(radar_after.health.status, HealthStatus::Healthy);
    assert_eq!(radar_after.health.total_inserted, 9);

    // Freeze both last_synced_seq_id and last_event_seq_id outside radar mode.
    store.advance_last_event_seq_id(15).unwrap();
    assert_eq!(store.get_sync_state().unwrap().last_event_seq_id, 15);

    // Local mode keeps both cursors frozen.
    store.set_monitoring_mode(MonitoringMode::Local).unwrap();
    store.advance_last_synced_seq_id(200).unwrap();
    store.advance_last_event_seq_id(200).unwrap();
    let local_job = make_job(Platform::Mostaql, "555", "Local job");
    store
        .insert_incoming_job(
            &local_job,
            JobSource::Local,
            Some(123),
            &[],
            NotificationState::Dispatched,
        )
        .unwrap();
    assert_eq!(store.get_sync_state().unwrap().last_synced_seq_id, 42);
    assert_eq!(store.get_sync_state().unwrap().last_event_seq_id, 15);

    // First-seen JobSource preserved on (platform, external_id) conflict.
    let dup = store
        .insert_incoming_job(
            &local_job,
            JobSource::Server,
            None,
            &[],
            NotificationState::Dispatched,
        )
        .unwrap();
    assert!(dup.is_none());
    let stored = store
        .get_job_by_composite_key(Platform::Mostaql, "555")
        .unwrap()
        .unwrap();
    assert_eq!(stored.source, JobSource::Local);

    // count_jobs_by_source reports factual per-platform counts.
    let local_counts = store.count_jobs_by_source(JobSource::Local).unwrap();
    assert_eq!(local_counts.get(&Platform::Mostaql).copied(), Some(1));
    assert_eq!(local_counts.get(&Platform::Kafiil).copied(), None);
}

#[test]
fn platform_alerts_muted_defaults_false_and_persists_independently_across_reopen() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("desktop_alerts.db");

    // Simulate an existing DB without alerts_muted rows populated.
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE local_fallback_config (
                platform TEXT PRIMARY KEY,
                enabled INTEGER NOT NULL DEFAULT 0,
                status TEXT NOT NULL DEFAULT 'idle',
                last_check_at TEXT,
                last_success_at TEXT,
                last_http_status INTEGER,
                consecutive_http_failures INTEGER NOT NULL DEFAULT 0,
                consecutive_zero_parses INTEGER NOT NULL DEFAULT 0,
                backoff_until TEXT,
                last_etag TEXT,
                last_modified TEXT,
                last_error TEXT,
                total_inserted INTEGER NOT NULL DEFAULT 0
            );
            INSERT INTO local_fallback_config (platform, enabled, status, total_inserted) VALUES
                ('mostaql', 1, 'healthy', 12),
                ('khamsat', 0, 'idle', 0);",
        )
        .unwrap();
    }

    let store = DesktopStore::open(&db_path).unwrap();
    for p in Platform::ALL {
        assert!(!store.is_platform_alerts_muted(p).unwrap());
    }
    assert!(store.muted_alert_platforms().unwrap().is_empty());

    // Mute Khamsat and Kafiil without touching enabled or local scraper telemetry.
    store.set_platform_enabled(Platform::Kafiil, false).unwrap();
    store
        .set_platform_alerts_muted(Platform::Khamsat, true)
        .unwrap();
    store
        .set_platform_alerts_muted(Platform::Kafiil, true)
        .unwrap();
    assert!(store.is_platform_alerts_muted(Platform::Khamsat).unwrap());
    assert!(store.is_platform_alerts_muted(Platform::Kafiil).unwrap());
    assert!(!store.is_platform_alerts_muted(Platform::Mostaql).unwrap());
    assert!(store.is_platform_enabled(Platform::Khamsat).unwrap());
    assert!(!store.is_platform_enabled(Platform::Kafiil).unwrap());
    assert_eq!(
        store.muted_alert_platforms().unwrap(),
        vec![Platform::Khamsat, Platform::Kafiil]
    );

    // Health telemetry remains intact.
    let mostaql_scraper = store
        .list_local_scraper_state(MonitoringMode::Radar)
        .unwrap()
        .into_iter()
        .find(|e| e.platform == Platform::Mostaql)
        .unwrap();
    assert!(mostaql_scraper.enabled);
    assert_eq!(mostaql_scraper.health.total_inserted, 12);

    // Reopen preserves mute and enabled flags independently.
    drop(store);
    let reopened = DesktopStore::open(&db_path).unwrap();
    assert_eq!(
        reopened.muted_alert_platforms().unwrap(),
        vec![Platform::Khamsat, Platform::Kafiil]
    );
    assert!(reopened.is_platform_enabled(Platform::Khamsat).unwrap());
    assert!(!reopened.is_platform_enabled(Platform::Kafiil).unwrap());

    // Toggling enabled preserves alerts_muted.
    reopened
        .set_platform_enabled(Platform::Kafiil, true)
        .unwrap();
    assert!(reopened.is_platform_alerts_muted(Platform::Kafiil).unwrap());

    // Unmuting clears only alerts_muted.
    reopened
        .set_platform_alerts_muted(Platform::Khamsat, false)
        .unwrap();
    assert_eq!(
        reopened.muted_alert_platforms().unwrap(),
        vec![Platform::Kafiil]
    );
    assert!(reopened.is_platform_enabled(Platform::Khamsat).unwrap());

    // Switching monitoring mode preserves global alerts_muted.
    reopened.set_monitoring_mode(MonitoringMode::Local).unwrap();
    assert!(reopened.is_platform_alerts_muted(Platform::Kafiil).unwrap());
    reopened.set_monitoring_mode(MonitoringMode::Radar).unwrap();
    assert!(reopened.is_platform_alerts_muted(Platform::Kafiil).unwrap());
}

#[test]
fn detail_refresh_migrations_update_job_detail_and_fts_sync() {
    use chrono::TimeZone;
    use radar_core::{
        DetailFetchMeta, DetailFetchStatus, JobDetailData, ProjectStatus, ProjectType,
        RenewalPeriod,
    };

    let dir = tempdir().unwrap();
    let server_db = dir.path().join("server_v2.db");
    {
        // Build a v2 server DB missing detail_* columns.
        let conn = rusqlite::Connection::open(&server_db).unwrap();
        conn.execute_batch(
            "CREATE TABLE jobs (
                seq_id INTEGER PRIMARY KEY AUTOINCREMENT,
                platform TEXT NOT NULL,
                external_id TEXT NOT NULL,
                title TEXT NOT NULL,
                description TEXT NOT NULL,
                url TEXT NOT NULL,
                budget_min REAL,
                budget_max REAL,
                currency TEXT,
                budget_raw TEXT,
                category TEXT,
                skills_json TEXT NOT NULL,
                offers_count INTEGER,
                project_type TEXT,
                renew_every TEXT,
                renew_raw TEXT,
                duration_raw TEXT,
                duration_days INTEGER,
                project_status TEXT,
                client_metrics_json TEXT,
                posted_at TEXT,
                posted_raw TEXT,
                scraped_at TEXT NOT NULL,
                UNIQUE(platform, external_id)
            );
            CREATE TABLE server_config (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                window_start_eet TEXT NOT NULL,
                window_end_eet TEXT NOT NULL,
                global_paused INTEGER NOT NULL DEFAULT 0,
                enabled_platforms_json TEXT NOT NULL
            );
            INSERT INTO server_config VALUES (1, '09:00', '21:00', 0, '[\"mostaql\"]');
            CREATE TABLE platform_health (
                platform TEXT PRIMARY KEY,
                status TEXT NOT NULL,
                last_check_at TEXT,
                last_success_at TEXT,
                last_http_status INTEGER,
                consecutive_http_failures INTEGER NOT NULL DEFAULT 0,
                consecutive_zero_parses INTEGER NOT NULL DEFAULT 0,
                backoff_until TEXT,
                last_etag TEXT,
                last_modified TEXT,
                last_error TEXT,
                total_inserted INTEGER NOT NULL DEFAULT 0
            );
            INSERT INTO jobs (platform, external_id, title, description, url, skills_json, scraped_at)
            VALUES
                ('mostaql', '1', 'Has desc', 'Full body', 'https://mostaql.com/project/1', '[]', '2026-12-25T10:00:00Z'),
                ('mostaql', '2', 'No desc', '', 'https://mostaql.com/project/2', '[]', '2026-12-25T10:00:00Z');
            PRAGMA user_version = 2;",
        )
        .unwrap();
    }
    let srv = ServerStore::open(&server_db).unwrap();
    assert!(
        srv.user_version().unwrap() >= 4,
        "expected ServerStore user_version >= 4, got {}",
        srv.user_version().unwrap()
    );
    let j1 = srv
        .get_job_by_composite_key(Platform::Mostaql, "1")
        .unwrap()
        .unwrap();
    let j2 = srv
        .get_job_by_composite_key(Platform::Mostaql, "2")
        .unwrap()
        .unwrap();
    assert_eq!(j1.detail_status, DetailFetchStatus::Ready);
    assert_eq!(j2.detail_status, DetailFetchStatus::Failed);
    assert!(j2.detail_last_attempt_at.is_none());

    let t1 = Utc.with_ymd_and_hms(2026, 12, 25, 11, 0, 0).unwrap();
    let updated_srv = srv
        .update_job_detail(
            Platform::Mostaql,
            "2",
            Some(&JobDetailData {
                description: Some("Recovered full text with quantumgraph".into()),
                project_type: Some(ProjectType::Recurring),
                renew_every: Some(RenewalPeriod::Month),
                renew_raw: Some("شهريا".into()),
                project_status: Some(ProjectStatus::Open),
                duration_raw: Some("30 يوما".into()),
                duration_days: Some(30),
                budget_raw: Some("$400".into()),
                client_metrics_json: Some(
                    "{\"schema_version\":1,\"client_name\":\"Nadia\"}".into(),
                ),
                skills: vec!["GraphQL".into()],
                ..JobDetailData::default()
            }),
            &DetailFetchMeta::ready_at(t1),
        )
        .unwrap()
        .unwrap();
    assert_eq!(updated_srv.detail_status, DetailFetchStatus::Ready);
    assert_eq!(updated_srv.detail_fetched_at, Some(t1));
    assert_eq!(updated_srv.detail_last_attempt_at, Some(t1));
    assert!(updated_srv.detail_error.is_none());
    assert_eq!(updated_srv.job.project_type, Some(ProjectType::Recurring));

    // Desktop store: insert excerpt-only job, mark triage flags, then refresh & upsert server job.
    let desk_db = dir.path().join("desktop.db");
    let desk = DesktopStore::open(&desk_db).unwrap();
    let mut initial = make_job(Platform::Mostaql, "2", "No desc");
    initial.description = "Short excerpt".into();
    initial.skills = vec!["Rust".into()];
    let inserted = desk
        .insert_incoming_job_with_detail(
            &initial,
            JobSource::Server,
            Some(2),
            &[],
            NotificationState::Dispatched,
            &DetailFetchMeta::failed_at(t1, "timeout"),
        )
        .unwrap()
        .unwrap();
    desk.set_job_read(inserted.id, true).unwrap();
    desk.set_job_bookmarked(inserted.id, true).unwrap();

    // Newly fetched term must NOT match before refresh.
    assert!(
        desk.search_jobs(JobListFilter::AllVisible, None, "quantumgraph", 50)
            .unwrap()
            .is_empty()
    );

    // Upsert refreshed ServerJob preserves triage flags and updates FTS5 immediately.
    let (upserted, was_inserted) = desk
        .upsert_server_job(
            &updated_srv,
            JobSource::Server,
            &[],
            NotificationState::NotMatched,
        )
        .unwrap();
    assert!(!was_inserted);
    assert!(upserted.is_read);
    assert!(upserted.is_bookmarked);
    assert_eq!(upserted.notification_state, NotificationState::Dispatched);
    assert_eq!(upserted.detail_status, DetailFetchStatus::Ready);
    assert_eq!(upserted.job.skills, vec!["Rust", "GraphQL"]);
    assert_eq!(
        upserted.job.client_metrics_json.as_deref(),
        Some("{\"schema_version\":1,\"client_name\":\"Nadia\"}")
    );

    let hits = desk
        .search_jobs(JobListFilter::AllVisible, None, "quantumgraph", 50)
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].id, inserted.id);

    // Failure after ready preserves previous description & detail_fetched_at.
    let t2 = t1 + chrono::Duration::minutes(2);
    let failed = desk
        .update_job_detail(
            Platform::Mostaql,
            "2",
            None,
            &DetailFetchMeta::failed_at(t2, "HTTP 502"),
        )
        .unwrap()
        .unwrap();
    assert_eq!(failed.detail_status, DetailFetchStatus::Failed);
    assert_eq!(failed.detail_fetched_at, Some(t1));
    assert_eq!(failed.detail_last_attempt_at, Some(t2));
    assert_eq!(failed.detail_error.as_deref(), Some("HTTP 502"));
    assert!(failed.job.description.contains("quantumgraph"));
}

#[test]
fn issue_85_metadata_persists_in_server_desktop_sync_and_reevaluation() {
    use chrono::TimeZone;
    use radar_core::{DetailFetchMeta, ServerJob};

    let dir = tempdir().unwrap();
    let srv = ServerStore::open(dir.path().join("server.db")).unwrap();
    let desk = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    assert_eq!(srv.user_version().unwrap(), 9);

    let ts = Utc.with_ymd_and_hms(2026, 12, 14, 12, 0, 0).unwrap();
    let mut job = make_job(Platform::Mostaql, "5001", "Crowded 50+ job");
    job.offers_count = Some(50);
    job.offers_count_is_lower_bound = true;
    job.attachments_json =
        Some(r#"[{"name":"spec.pdf","url":"https://mostaql.com/uploads/spec.pdf"}]"#.into());
    job.last_activity_at = Some(ts);
    job.agreed_price = Some(25.0);
    job.agreed_duration_days = Some(2);
    job.views_count = Some(3904);
    job.work_started_at = Some(ts);
    job.completed_at = Some(ts);
    job.category_id = Some(202);
    job.client_metrics_json =
        Some(r#"{"schema_version":1,"client_id":"abc","client_profile_url":"https://mostaql.com/u/abc"}"#.into());

    let inserted = srv.insert_job_if_unseen(&job).unwrap().expect("inserted");
    let fetched = srv
        .get_job_by_composite_key(Platform::Mostaql, "5001")
        .unwrap()
        .expect("fetched");
    assert!(fetched.job.offers_count_is_lower_bound);
    assert_eq!(fetched.job.offers_count, Some(50));
    assert_eq!(fetched.job.attachments_json, job.attachments_json);
    assert_eq!(fetched.job.last_activity_at, Some(ts));
    assert_eq!(fetched.job.agreed_price, Some(25.0));
    assert_eq!(fetched.job.agreed_duration_days, Some(2));
    assert_eq!(fetched.job.views_count, Some(3904));
    assert_eq!(fetched.job.work_started_at, Some(ts));
    assert_eq!(fetched.job.completed_at, Some(ts));
    assert_eq!(fetched.job.category_id, Some(202));

    // Round-trip through JSON sync payload (and confirm legacy JSON missing new fields deserializes).
    let wire = serde_json::to_string(&inserted).unwrap();
    let decoded: ServerJob = serde_json::from_str(&wire).unwrap();
    assert!(decoded.job.offers_count_is_lower_bound);
    assert_eq!(decoded.job.views_count, Some(3904));
    assert_eq!(decoded.job.category_id, Some(202));

    let (desk_job, was_inserted) = desk
        .upsert_server_job(
            &decoded,
            JobSource::Server,
            &[],
            NotificationState::NotMatched,
        )
        .unwrap();
    assert!(was_inserted);
    assert!(desk_job.job.offers_count_is_lower_bound);
    assert_eq!(desk_job.job.attachments_json, job.attachments_json);
    assert_eq!(desk_job.job.last_activity_at, Some(ts));
    assert_eq!(desk_job.job.agreed_price, Some(25.0));
    assert_eq!(desk_job.job.agreed_duration_days, Some(2));
    assert_eq!(desk_job.job.views_count, Some(3904));
    assert_eq!(desk_job.job.work_started_at, Some(ts));
    assert_eq!(desk_job.job.completed_at, Some(ts));
    assert_eq!(desk_job.job.category_id, Some(202));

    // Detail merge preserves client_id/client_profile_url from initial client_metrics_json.
    let updated = desk
        .update_job_detail(
            Platform::Mostaql,
            "5001",
            Some(&radar_core::JobDetailData {
                client_metrics_json: Some(r#"{"schema_version":1,"client_name":"Sara"}"#.into()),
                ..Default::default()
            }),
            &DetailFetchMeta::ready_at(ts),
        )
        .unwrap()
        .unwrap();
    let cm = radar_core::ClientMetrics::from_json_str(
        updated.job.client_metrics_json.as_deref().unwrap(),
    )
    .unwrap();
    assert_eq!(cm.client_id.as_deref(), Some("abc"));
    assert_eq!(
        cm.client_profile_url.as_deref(),
        Some("https://mostaql.com/u/abc")
    );
    assert_eq!(cm.client_name.as_deref(), Some("Sara"));

    // Filter profile with max_offers = 50 excludes the persisted 50+ lower-bound job
    // (create_filter_profile triggers reevaluate_all_jobs_conn automatically).
    desk.create_filter_profile(&FilterProfile {
        id: 0,
        name: "Under 50".into(),
        enabled: true,
        platforms: vec![Platform::Mostaql],
        max_offers: Some(50),
        ..FilterProfile::default()
    })
    .unwrap();
    let inbox = desk.list_jobs(JobListFilter::Inbox, None, 50).unwrap();
    assert!(
        inbox.is_empty(),
        "expected 50+ job to be filtered out by max_offers=50"
    );
}

#[test]
fn desktop_store_migrates_v24_to_v25_moli_settings_with_defaults_and_validation() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("moli_v24.db");
    {
        let store = DesktopStore::open(&db_path).unwrap();
        let ver: i64 = rusqlite::Connection::open(&db_path)
            .unwrap()
            .query_row("PRAGMA user_version;", [], |r| r.get(0))
            .unwrap();
        assert!(ver >= 25);
        let sync = store.get_sync_state().unwrap();
        assert!(sync.moli_enabled);
        assert_eq!(sync.moli_path, "moli");
        assert_eq!(sync.moli_readiness_timeout_secs, 30);
        assert_eq!(sync.moli_process_timeout_secs, 40);
    }

    // Downgrade schema to simulate an existing v24 database without moli columns.
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "ALTER TABLE sync_state DROP COLUMN moli_enabled;
             ALTER TABLE sync_state DROP COLUMN moli_path;
             ALTER TABLE sync_state DROP COLUMN moli_readiness_timeout_secs;
             ALTER TABLE sync_state DROP COLUMN moli_process_timeout_secs;
             UPDATE sync_state SET server_base_url = 'http://100.64.5.5:8787' WHERE id = 1;
             PRAGMA user_version = 24;",
        )
        .unwrap();
    }

    let store = DesktopStore::open(&db_path).unwrap();
    let ver: i64 = rusqlite::Connection::open(&db_path)
        .unwrap()
        .query_row("PRAGMA user_version;", [], |r| r.get(0))
        .unwrap();
    assert!(ver >= 26);
    let migrated = store.get_sync_state().unwrap();
    assert_eq!(migrated.server_base_url, "http://100.64.5.5:8787");
    assert!(migrated.moli_enabled);
    assert_eq!(migrated.moli_path, "moli");
    assert_eq!(migrated.moli_readiness_timeout_secs, 30);
    assert_eq!(migrated.moli_process_timeout_secs, 40);

    // Reject invalid timeout bounds / ordering without modifying persisted values.
    assert!(store.set_moli_settings(false, "/opt/moli", 0, 40).is_err());
    assert!(store.set_moli_settings(false, "/opt/moli", 50, 30).is_err());
    assert!(
        store
            .set_moli_settings(false, "/opt/moli", 30, 301)
            .is_err()
    );
    assert!(store.get_sync_state().unwrap().moli_enabled);

    // Persist valid custom values and verify reload via fresh connection (fast-path v25).
    store
        .set_moli_settings(false, "  /opt/bin/moli  ", 15, 25)
        .unwrap();
    drop(store);

    let reopened = DesktopStore::open(&db_path).unwrap();
    let sync = reopened.get_sync_state().unwrap();
    assert!(!sync.moli_enabled);
    assert_eq!(sync.moli_path, "/opt/bin/moli");
    assert_eq!(sync.moli_readiness_timeout_secs, 15);
    assert_eq!(sync.moli_process_timeout_secs, 25);

    let cfg = sync.browser_fallback_config();
    assert!(!cfg.enabled);
    assert_eq!(cfg.moli_path, std::path::PathBuf::from("/opt/bin/moli"));
    assert_eq!(cfg.readiness_timeout, std::time::Duration::from_secs(15));
    assert_eq!(cfg.process_timeout, std::time::Duration::from_secs(25));
}

#[test]
fn desktop_store_migrates_v25_to_v26_proxy_settings_and_rejects_credentials_in_url() {
    use radar_core::{ProxyCredentials, ProxyMode};

    let dir = tempdir().unwrap();
    let db_path = dir.path().join("proxy_v25.db");
    {
        let store = DesktopStore::open(&db_path).unwrap();
        let sync = store.get_sync_state().unwrap();
        assert_eq!(sync.proxy_mode, ProxyMode::Direct);
        assert!(sync.proxy_custom_url.is_empty());
    }

    // Downgrade schema to v25 (without proxy_mode / proxy_custom_url columns).
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "ALTER TABLE sync_state DROP COLUMN proxy_mode;
             ALTER TABLE sync_state DROP COLUMN proxy_custom_url;
             PRAGMA user_version = 25;",
        )
        .unwrap();
    }

    let store = DesktopStore::open(&db_path).unwrap();
    let ver: i64 = rusqlite::Connection::open(&db_path)
        .unwrap()
        .query_row("PRAGMA user_version;", [], |r| r.get(0))
        .unwrap();
    assert!(ver >= 26);
    let migrated = store.get_sync_state().unwrap();
    assert_eq!(migrated.proxy_mode, ProxyMode::Direct);
    assert!(migrated.proxy_custom_url.is_empty());

    // Reject Custom mode without URL, invalid scheme, and embedded credentials.
    assert!(store.set_proxy_settings(ProxyMode::Custom, "").is_err());
    assert!(
        store
            .set_proxy_settings(ProxyMode::Custom, "ftp://proxy.example.com:21")
            .is_err()
    );
    assert!(
        store
            .set_proxy_settings(
                ProxyMode::Custom,
                "http://alice:hunter2@proxy.example.com:8080"
            )
            .is_err()
    );
    assert_eq!(
        store.get_sync_state().unwrap().proxy_mode,
        ProxyMode::Direct
    );

    // Persist valid custom proxy URL and verify reload + credentials injection only in memory.
    let saved = store
        .set_proxy_settings(ProxyMode::Custom, "  SOCKS5H://127.0.0.1:1080/ ")
        .unwrap();
    assert_eq!(saved, "socks5h://127.0.0.1:1080");
    drop(store);

    let reopened = DesktopStore::open(&db_path).unwrap();
    let sync = reopened.get_sync_state().unwrap();
    assert_eq!(sync.proxy_mode, ProxyMode::Custom);
    assert_eq!(sync.proxy_custom_url, "socks5h://127.0.0.1:1080");
    let cfg = sync.proxy_config(Some(ProxyCredentials::new("alice", "secret")));
    assert_eq!(cfg.mode, ProxyMode::Custom);
    assert_eq!(cfg.custom_url.as_deref(), Some("socks5h://127.0.0.1:1080"));
    assert!(cfg.custom_credentials.is_some());

    // Verify SQLite schema has zero proxy credential columns.
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let mut stmt = conn.prepare("PRAGMA table_info(sync_state)").unwrap();
    let cols: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(1))
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    assert!(
        !cols
            .iter()
            .any(|c| c.contains("pass") || c.contains("user") || c.contains("cred")),
        "sync_state must never store proxy credential columns: {cols:?}"
    );
}

#[test]
fn issue_99_upsert_server_job_advances_cursor_on_existing_jobs_in_radar_mode_only() {
    use chrono::TimeZone;
    use radar_core::{DetailFetchMeta, DetailFetchStatus, MonitoringMode, ServerJob};

    let dir = tempdir().unwrap();
    let desk = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let t0 = Utc.with_ymd_and_hms(2026, 12, 29, 10, 0, 0).unwrap();

    // Seed a locally scraped job (e.g. from Local IP fallback) with no server_seq_id.
    let mut local_job = make_job(Platform::Mostaql, "9901", "Local fallback job");
    local_job.description = "Full local Stage 2 description".into();
    desk.insert_incoming_job_with_detail(
        &local_job,
        JobSource::LocalFallback,
        None,
        &[],
        NotificationState::Dispatched,
        &DetailFetchMeta::ready_at(t0),
    )
    .unwrap()
    .expect("inserted local job");
    assert_eq!(desk.get_sync_state().unwrap().last_synced_seq_id, 0);

    // Upserting the same job from ServerEvent::Job in Radar mode advances last_synced_seq_id
    // even though the job already exists locally, and never downgrades Ready -> Failed.
    let mut srv_failed = local_job.clone();
    srv_failed.description = "Short Stage 1 excerpt".into();
    srv_failed.skills = vec!["Docker".into()];
    let sj_radar = ServerJob {
        seq_id: 42,
        job: srv_failed,
        detail_status: DetailFetchStatus::Failed,
        detail_fetched_at: None,
        detail_last_attempt_at: Some(t0 + chrono::Duration::minutes(1)),
        detail_error: Some("HTTP 403".into()),
    };
    let (upserted, was_inserted) = desk
        .upsert_server_job(
            &sj_radar,
            JobSource::Server,
            &[],
            NotificationState::NotMatched,
        )
        .unwrap();
    assert!(!was_inserted);
    assert_eq!(upserted.server_seq_id, Some(42));
    assert_eq!(desk.get_sync_state().unwrap().last_synced_seq_id, 42);
    assert_eq!(upserted.detail_status, DetailFetchStatus::Ready);
    assert_eq!(upserted.detail_error, None);
    assert_eq!(upserted.job.description, "Full local Stage 2 description");
    assert!(upserted.job.skills.contains(&"Docker".to_string()));

    // Switching to Local mode freezes last_synced_seq_id even when seq_id > current cursor.
    desk.set_monitoring_mode(MonitoringMode::Local).unwrap();
    let mut sj_local = sj_radar.clone();
    sj_local.seq_id = 99;
    let (_, was_inserted_local) = desk
        .upsert_server_job(
            &sj_local,
            JobSource::Server,
            &[],
            NotificationState::NotMatched,
        )
        .unwrap();
    assert!(!was_inserted_local);
    assert_eq!(desk.get_sync_state().unwrap().last_synced_seq_id, 42);
}

#[test]
fn issue_99_catch_up_merges_stage2_details_without_downgrading_ready_or_clobbering_triage() {
    use chrono::TimeZone;
    use radar_core::{DetailFetchMeta, DetailFetchStatus, MonitoringMode, ServerJob};
    use radar_storage::CatchUpJobOutcome;

    let dir = tempdir().unwrap();
    let desk = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let t0 = Utc.with_ymd_and_hms(2026, 12, 29, 10, 0, 0).unwrap();
    let t1 = t0 + chrono::Duration::minutes(5);

    // 1. Existing local job with Failed details and user triage/notes.
    let mut failed_local = make_job(Platform::Mostaql, "9910", "Missing details job");
    failed_local.description = "Short excerpt".into();
    failed_local.skills = vec!["Rust".into()];
    failed_local.budget_min = None;
    failed_local.budget_max = None;
    failed_local.client_metrics_json = None;
    let row_a = desk
        .insert_incoming_job_with_detail(
            &failed_local,
            JobSource::LocalFallback,
            None,
            &[7],
            NotificationState::Dispatched,
            &DetailFetchMeta::failed_at(t0, "timeout"),
        )
        .unwrap()
        .expect("inserted failed local job");
    desk.set_job_read(row_a.id, true).unwrap();
    desk.set_job_bookmarked(row_a.id, true).unwrap();
    desk.set_job_note(row_a.id, "Keep private note").unwrap();

    // Catch-up delivers Ready Stage 2 details from radar-server.
    let mut server_ready_job = failed_local.clone();
    server_ready_job.description = "Full Stage 2 description with hypermerge99 token".into();
    server_ready_job.skills = vec!["Tokio".into(), "SQLite".into()];
    server_ready_job.budget_min = Some(500.0);
    server_ready_job.budget_max = Some(1000.0);
    server_ready_job.client_metrics_json =
        Some(r#"{"schema_version":1,"client_name":"Omar"}"#.into());
    server_ready_job.attachments_json =
        Some(r#"[{"name":"brief.pdf","url":"https://mostaql.com/brief.pdf"}]"#.into());
    let sj_a = ServerJob {
        seq_id: 15,
        job: server_ready_job,
        detail_status: DetailFetchStatus::Ready,
        detail_fetched_at: Some(t1),
        detail_last_attempt_at: Some(t1),
        detail_error: None,
    };

    let outcome_a = desk
        .upsert_catch_up_server_job(
            &sj_a,
            JobSource::Server,
            &[],
            NotificationState::SuppressedCatchUp,
        )
        .unwrap();
    let merged_a = match outcome_a {
        CatchUpJobOutcome::Merged(dj) => dj,
        other => panic!("expected Merged for enriched local job, got {other:?}"),
    };
    assert_eq!(merged_a.id, row_a.id);
    assert_eq!(merged_a.server_seq_id, Some(15));
    assert_eq!(merged_a.detail_status, DetailFetchStatus::Ready);
    assert_eq!(merged_a.detail_fetched_at, Some(t1));
    assert_eq!(merged_a.detail_error, None);
    assert!(merged_a.job.description.contains("hypermerge99"));
    assert_eq!(merged_a.job.skills, vec!["Rust", "Tokio", "SQLite"]);
    assert_eq!(merged_a.job.budget_min, Some(500.0));
    assert_eq!(merged_a.job.budget_max, Some(1000.0));
    assert_eq!(
        merged_a.job.client_metrics_json.as_deref(),
        Some(r#"{"schema_version":1,"client_name":"Omar"}"#)
    );
    assert!(merged_a.is_read);
    assert!(merged_a.is_bookmarked);
    assert!(merged_a.is_matched);
    assert_eq!(merged_a.matched_profile_ids, vec![7]);
    assert_eq!(merged_a.notification_state, NotificationState::Dispatched);
    assert_eq!(merged_a.notes.as_deref(), Some("Keep private note"));
    assert_eq!(desk.get_sync_state().unwrap().last_synced_seq_id, 15);

    // FTS5 index reflects newly merged Stage 2 description.
    let fts_hits = desk
        .search_jobs(JobListFilter::AllVisible, None, "hypermerge99", 20)
        .unwrap();
    assert_eq!(fts_hits.len(), 1);
    assert_eq!(fts_hits[0].id, row_a.id);

    // 2. Existing local job already Ready must NEVER be downgraded by Failed or Deferred catch-up.
    let mut ready_local = make_job(Platform::Nafezly, "9911", "Already ready job");
    ready_local.description = "Verified local Stage 2 full details".into();
    ready_local.skills = vec!["Rust".into()];
    ready_local.category = None;
    ready_local.budget_min = Some(300.0);
    desk.insert_incoming_job_with_detail(
        &ready_local,
        JobSource::Local,
        None,
        &[],
        NotificationState::Dispatched,
        &DetailFetchMeta::ready_at(t0),
    )
    .unwrap()
    .expect("inserted ready local job");

    let mut srv_failed_b = ready_local.clone();
    srv_failed_b.description = "Truncated listing excerpt".into();
    srv_failed_b.skills = vec!["Axum".into()];
    srv_failed_b.category = Some("Backend".into());
    srv_failed_b.budget_min = Some(50.0); // must NOT overwrite existing Ready budget_min
    let sj_b_failed = ServerJob {
        seq_id: 20,
        job: srv_failed_b.clone(),
        detail_status: DetailFetchStatus::Failed,
        detail_fetched_at: None,
        detail_last_attempt_at: Some(t1),
        detail_error: Some("HTTP 502".into()),
    };
    let merged_b = match desk
        .upsert_catch_up_server_job(
            &sj_b_failed,
            JobSource::Server,
            &[],
            NotificationState::SuppressedCatchUp,
        )
        .unwrap()
    {
        CatchUpJobOutcome::Merged(dj) => dj,
        other => panic!("expected Merged when filling missing category/skill/seq, got {other:?}"),
    };
    assert_eq!(merged_b.detail_status, DetailFetchStatus::Ready);
    assert_eq!(merged_b.detail_fetched_at, Some(t0));
    assert_eq!(merged_b.detail_last_attempt_at, Some(t0));
    assert_eq!(merged_b.detail_error, None);
    assert_eq!(
        merged_b.job.description,
        "Verified local Stage 2 full details"
    );
    assert_eq!(merged_b.job.budget_min, Some(300.0));
    assert_eq!(merged_b.job.category.as_deref(), Some("Backend"));
    assert_eq!(merged_b.job.skills, vec!["Rust", "Axum"]);
    assert_eq!(merged_b.server_seq_id, Some(20));
    assert_eq!(desk.get_sync_state().unwrap().last_synced_seq_id, 20);

    // Deferred catch-up also never downgrades Ready, and unchanged re-delivery skips redundant UPDATE
    // while still advancing last_synced_seq_id in Radar mode.
    let sj_b_deferred = ServerJob {
        seq_id: 25,
        job: srv_failed_b,
        detail_status: DetailFetchStatus::Deferred,
        detail_fetched_at: None,
        detail_last_attempt_at: Some(t1),
        detail_error: Some("Deferred during quiet hours".into()),
    };
    let outcome_b2 = desk
        .upsert_catch_up_server_job(
            &sj_b_deferred,
            JobSource::Server,
            &[],
            NotificationState::SuppressedCatchUp,
        )
        .unwrap();
    match outcome_b2 {
        CatchUpJobOutcome::Unchanged(dj) => {
            assert_eq!(dj.detail_status, DetailFetchStatus::Ready);
            assert_eq!(dj.detail_error, None);
        }
        other => panic!("expected Unchanged for already-ready row, got {other:?}"),
    }
    assert_eq!(desk.get_sync_state().unwrap().last_synced_seq_id, 25);

    // Cursor remains frozen in Local mode.
    desk.set_monitoring_mode(MonitoringMode::Local).unwrap();
    let mut sj_b_local = sj_b_deferred;
    sj_b_local.seq_id = 80;
    let _ = desk
        .upsert_catch_up_server_job(
            &sj_b_local,
            JobSource::Server,
            &[],
            NotificationState::SuppressedCatchUp,
        )
        .unwrap();
    assert_eq!(desk.get_sync_state().unwrap().last_synced_seq_id, 25);
}

#[test]
fn issue_148_counts_and_unread_past_rank_500_for_zero_and_active_profiles() {
    use chrono::Duration as ChronoDuration;
    use radar_storage::{InboxCounts, InboxTabCounts, JobListQuery, JobRowProjection};

    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let base = Utc.with_ymd_and_hms(2026, 12, 28, 12, 0, 0).unwrap();

    // Seed 620 newer read jobs (ranks 1..=620), 4 older unread jobs (ranks 621..=624, mimicking
    // Kafiil listings scraped recently with older posted_at), and 5 soft-hidden unread jobs.
    for i in 1_i64..=620 {
        let mut job = make_job(
            if i % 2 == 0 {
                Platform::Mostaql
            } else {
                Platform::Kafiil
            },
            &format!("read-{i}"),
            &if i % 10 == 0 {
                format!("Rust backend service #{i}")
            } else {
                format!("General web project #{i}")
            },
        );
        job.description = format!("Full description body for read job #{i}");
        job.skills = if i % 10 == 0 {
            vec!["Rust".into(), "SQLite".into()]
        } else {
            vec!["HTML".into()]
        };
        job.posted_at = Some(base - ChronoDuration::minutes(i));
        job.scraped_at = base;
        let saved = store
            .insert_incoming_job(
                &job,
                JobSource::Server,
                Some(i),
                &[],
                NotificationState::NotMatched,
            )
            .unwrap()
            .unwrap();
        store.set_job_read(saved.id, true).unwrap();
        if i == 615 || i == 618 {
            store.set_job_bookmarked(saved.id, true).unwrap();
        }
        if i == 619 {
            store
                .set_job_note(saved.id, "Old job note past rank 500")
                .unwrap();
        }
    }

    let mut deep_unread_ids = Vec::new();
    let mut deep_rust_unread_ids = Vec::new();
    for (idx, (ext, title)) in [
        ("26829", "Rust CLI deep unread #1"),
        ("26796", "General design deep unread #2"),
        ("26795", "Rust daemon deep unread #3"),
        ("26794", "Translation deep unread #4"),
    ]
    .into_iter()
    .enumerate()
    {
        let mut job = make_job(Platform::Kafiil, ext, title);
        job.description = format!("Detailed payload for deep unread {ext}");
        job.skills = if title.contains("Rust") {
            vec!["Rust".into()]
        } else {
            vec!["Design".into()]
        };
        job.client_metrics_json = Some(r#"{"client_name":"Test Client"}"#.into());
        job.attachments_json = Some(r#"[{"name":"spec.pdf"}]"#.into());
        // Older posted_at forces rank > 620 even though scraped_at is now.
        job.posted_at = Some(base - ChronoDuration::days(14 + idx as i64));
        job.scraped_at = base + ChronoDuration::seconds(idx as i64);
        let saved = store
            .insert_incoming_job(
                &job,
                JobSource::Server,
                Some(700 + idx as i64),
                &[],
                NotificationState::Dispatched,
            )
            .unwrap()
            .unwrap();
        deep_unread_ids.push(saved.id);
        if title.contains("Rust") {
            deep_rust_unread_ids.push(saved.id);
        }
    }

    for i in 1_i64..=5 {
        let mut hidden = make_job(Platform::Mostaql, &format!("hidden-{i}"), "Rust hidden job");
        hidden.posted_at = Some(base + ChronoDuration::minutes(i));
        hidden.scraped_at = base + ChronoDuration::minutes(i);
        let saved = store
            .insert_incoming_job(
                &hidden,
                JobSource::Server,
                Some(800 + i),
                &[],
                NotificationState::NotMatched,
            )
            .unwrap()
            .unwrap();
        store.set_job_hidden(saved.id, true).unwrap();
    }

    // 1. With 0 active filter profiles: counts and Unread list match across all 624 visible rows.
    let counts = store.inbox_counts().unwrap();
    assert_eq!(
        counts,
        InboxCounts {
            inbox: 624,
            unread: 4,
            bookmarked: 2,
            job_notes: 1,
        }
    );
    assert_eq!(store.unread_inbox_count().unwrap(), 4);
    assert_eq!(
        store.count_inbox_tabs(&JobListQuery::default()).unwrap(),
        InboxTabCounts {
            inbox: 624,
            unread: 4,
        }
    );

    let unread_q = JobListQuery {
        filter: JobListFilter::Unread,
        projection: JobRowProjection::ListSummary,
        ..JobListQuery::default()
    };
    let unread_page = store.list_jobs_page(&unread_q, None, 100).unwrap();
    assert!(!unread_page.has_more);
    assert_eq!(
        unread_page.items.iter().map(|j| j.id).collect::<Vec<_>>(),
        deep_unread_ids
    );
    // ListSummary omits description, skills, client_metrics_json, and attachments_json while
    // get_job_by_id hydrates the full row cleanly.
    for row in &unread_page.items {
        assert!(row.job.description.is_empty());
        assert!(row.job.skills.is_empty());
        assert!(row.job.client_metrics_json.is_none());
        assert!(row.job.attachments_json.is_none());
    }
    let hydrated = store.get_job_by_id(deep_unread_ids[0]).unwrap().unwrap();
    assert_eq!(
        hydrated.job.description,
        "Detailed payload for deep unread 26829"
    );
    assert_eq!(hydrated.job.skills, vec!["Rust"]);
    assert!(hydrated.job.client_metrics_json.is_some());
    assert!(hydrated.job.attachments_json.is_some());

    // Bookmarked & Notes past rank 500 are also directly queryable.
    let bmk_q = JobListQuery {
        filter: JobListFilter::Bookmarked,
        projection: JobRowProjection::ListSummary,
        ..JobListQuery::default()
    };
    assert_eq!(
        store.list_jobs_page(&bmk_q, None, 100).unwrap().items.len(),
        2
    );
    assert_eq!(store.list_jobs_with_notes().unwrap().len(), 1);

    // 2. With >0 active filter profiles matching only "Rust":
    //    62 read jobs (i % 10 == 0) + 2 deep unread Rust jobs = 64 matched jobs, 2 unread.
    store
        .create_filter_profile(&FilterProfile {
            name: "Rust only".into(),
            enabled: true,
            include_keywords: vec!["rust".into()],
            include_mode: KeywordMode::Any,
            ..FilterProfile::default()
        })
        .unwrap();

    let matched_counts = store.inbox_counts().unwrap();
    assert_eq!(
        matched_counts,
        InboxCounts {
            inbox: 64,
            unread: 2,
            bookmarked: 2,
            job_notes: 1,
        }
    );
    assert_eq!(store.unread_inbox_count().unwrap(), 2);
    assert_eq!(
        store.count_inbox_tabs(&JobListQuery::default()).unwrap(),
        InboxTabCounts {
            inbox: 64,
            unread: 2,
        }
    );
    let matched_unread_page = store.list_jobs_page(&unread_q, None, 100).unwrap();
    assert!(!matched_unread_page.has_more);
    assert_eq!(
        matched_unread_page
            .items
            .iter()
            .map(|j| j.id)
            .collect::<Vec<_>>(),
        deep_rust_unread_ids
    );
}

#[test]
fn issue_148_keyset_pagination_contiguous_duplicate_free_under_concurrent_inserts() {
    use chrono::Duration as ChronoDuration;
    use radar_core::{ApplyDecisionKind, ApplyDecisionRecord, ScoreTier};
    use radar_storage::{JobListQuery, JobRowProjection, JobSortOrder};
    use std::collections::HashSet;

    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let base = Utc.with_ymd_and_hms(2026, 12, 28, 12, 0, 0).unwrap();

    // Seed 130 jobs with deliberate timestamp ties (groups of 4 sharing identical sort_ts).
    let mut initial_ids = Vec::new();
    for i in 1_i64..=130 {
        let mut job = make_job(
            Platform::Mostaql,
            &format!("page-{i}"),
            &format!("Job #{i}"),
        );
        let group_min = (i - 1) / 4;
        let ts = base - ChronoDuration::minutes(group_min);
        job.posted_at = if i % 5 == 0 { None } else { Some(ts) };
        job.scraped_at = ts;
        let saved = store
            .insert_incoming_job(
                &job,
                JobSource::Server,
                Some(i),
                &[],
                NotificationState::NotMatched,
            )
            .unwrap()
            .unwrap();
        initial_ids.push(saved.id);
    }

    // Snapshot the exact full ordering of the initial 130 rows.
    let expected_initial: Vec<i64> = store
        .list_jobs(JobListFilter::Inbox, None, 200)
        .unwrap()
        .into_iter()
        .map(|j| j.id)
        .collect();
    assert_eq!(expected_initial.len(), 130);

    let q = JobListQuery {
        filter: JobListFilter::Inbox,
        projection: JobRowProjection::ListSummary,
        ..JobListQuery::default()
    };

    // Fetch page 1 (50 rows).
    let p1 = store.list_jobs_page(&q, None, 50).unwrap();
    assert_eq!(p1.items.len(), 50);
    assert!(p1.has_more);
    let cursor1 = p1.next_cursor.clone().unwrap();

    // Concurrently insert 12 brand-new jobs at the TOP of the sort order BEFORE fetching page 2.
    let mut top_inserted = HashSet::new();
    for i in 1_i64..=12 {
        let mut job = make_job(
            Platform::Mostaql,
            &format!("concurrent-new-{i}"),
            &format!("Concurrent New #{i}"),
        );
        job.posted_at = Some(base + ChronoDuration::minutes(i));
        job.scraped_at = base + ChronoDuration::minutes(i);
        let saved = store
            .insert_incoming_job(
                &job,
                JobSource::Server,
                Some(500 + i),
                &[],
                NotificationState::Dispatched,
            )
            .unwrap()
            .unwrap();
        top_inserted.insert(saved.id);
    }

    // Fetch pages 2 and 3 via keyset cursor.
    let p2 = store.list_jobs_page(&q, Some(&cursor1), 50).unwrap();
    assert_eq!(p2.items.len(), 50);
    assert!(p2.has_more);
    let cursor2 = p2.next_cursor.clone().unwrap();

    let p3 = store.list_jobs_page(&q, Some(&cursor2), 50).unwrap();
    assert_eq!(p3.items.len(), 30);
    assert!(!p3.has_more);
    assert!(p3.next_cursor.is_none());

    let walked: Vec<i64> = p1
        .items
        .iter()
        .chain(p2.items.iter())
        .chain(p3.items.iter())
        .map(|j| j.id)
        .collect();
    let unique: HashSet<i64> = walked.iter().copied().collect();
    assert_eq!(walked.len(), 130);
    assert_eq!(
        unique.len(),
        130,
        "keyset pagination must never duplicate rows"
    );
    assert!(
        walked.iter().all(|id| !top_inserted.contains(id)),
        "newer top inserts must not bleed into older keyset pages"
    );
    assert_eq!(
        walked, expected_initial,
        "keyset pages must stay 100% contiguous with zero skips or duplicates"
    );

    // Also verify QualityHighFirst and QualityLowFirst keyset pagination stay exact & duplicate-free.
    for (idx, &jid) in initial_ids.iter().take(30).enumerate() {
        let (score, tier, decision) = match idx % 3 {
            0 => (90_u8, ScoreTier::High, ApplyDecisionKind::Apply),
            1 => (72_u8, ScoreTier::Mid, ApplyDecisionKind::Review),
            _ => (35_u8, ScoreTier::Low, ApplyDecisionKind::Skip),
        };
        store
            .upsert_apply_decision(&ApplyDecisionRecord {
                id: 0,
                job_id: jid,
                rules_version: 1,
                profile_version: 1,
                stage1_passed: true,
                gate_failures: Vec::new(),
                score: Some(score),
                sub_scores: None,
                score_tier: Some(tier),
                decision,
                rationale: None,
                top_reasons: Vec::new(),
                risk_flags: Vec::new(),
                suggested_bid: None,
                suggested_days: None,
                model_name: None,
                job_content_hash: None,
                thinking_level: None,
                llm_refined: false,
                baseline_score: None,
                baseline_sub_scores: None,
                baseline_score_tier: None,
                baseline_decision: None,
                refinement_mode: None,
                evaluated_at: base,
            })
            .unwrap();
    }

    for sort_order in [
        JobSortOrder::QualityHighFirst,
        JobSortOrder::QualityLowFirst,
    ] {
        let sq = JobListQuery {
            filter: JobListFilter::Inbox,
            sort_order,
            projection: JobRowProjection::ListSummary,
            ..JobListQuery::default()
        };
        let full = store.list_jobs_page(&sq, None, 200).unwrap();
        let full_ids: Vec<i64> = full.items.iter().map(|j| j.id).collect();
        let mut paged_ids = Vec::new();
        let mut cur = None;
        loop {
            let page = store.list_jobs_page(&sq, cur.as_ref(), 23).unwrap();
            paged_ids.extend(page.items.iter().map(|j| j.id));
            if !page.has_more {
                break;
            }
            cur = page.next_cursor;
        }
        assert_eq!(
            paged_ids, full_ids,
            "quality keyset pagination ({sort_order:?}) must be contiguous and duplicate-free"
        );
    }
}

#[test]
fn issue_148_explain_query_plan_covering_counts_and_no_temp_btree_lists() {
    use chrono::Duration as ChronoDuration;
    use radar_core::ProjectType;
    use radar_storage::{JobListQuery, JobPageCursor, JobQualityFilter, JobRowProjection};

    let dir = tempdir().unwrap();
    let db_path = dir.path().join("desktop.db");
    let store = DesktopStore::open(&db_path).unwrap();
    let base = Utc.with_ymd_and_hms(2026, 12, 28, 12, 0, 0).unwrap();

    for i in 1_i64..=650 {
        let mut job = make_job(
            if i % 2 == 0 {
                Platform::Mostaql
            } else {
                Platform::Kafiil
            },
            &format!("eqp-{i}"),
            &if i % 4 == 0 {
                format!("Rust job #{i}")
            } else {
                format!("General job #{i}")
            },
        );
        job.project_type = Some(if i % 3 == 0 {
            ProjectType::Recurring
        } else {
            ProjectType::Fixed
        });
        job.posted_at = Some(base - ChronoDuration::minutes(i));
        job.scraped_at = base;
        let saved = store
            .insert_incoming_job(
                &job,
                JobSource::Server,
                Some(i),
                &[],
                NotificationState::NotMatched,
            )
            .unwrap()
            .unwrap();
        if i <= 640 {
            store.set_job_read(saved.id, true).unwrap();
        }
        if i % 50 == 0 {
            store.set_job_bookmarked(saved.id, true).unwrap();
        }
    }

    // Reopen so `PRAGMA optimize=0x10002;` refreshes sqlite_stat1 on the populated 650-row table.
    drop(store);
    let store = DesktopStore::open(&db_path).unwrap();

    let assert_no_temp_btree = |label: &str, plan: &[String]| {
        assert!(!plan.is_empty(), "{label}: empty query plan");
        assert!(
            !plan.iter().any(|line| line
                .to_ascii_uppercase()
                .contains("USE TEMP B-TREE FOR ORDER BY")),
            "{label}: unexpected temp B-tree sort in plan: {plan:?}"
        );
    };

    let sample_cursor = JobPageCursor::Newest {
        sort_ts: "2026-12-28T10:00:00Z".to_string(),
        id: 500,
    };

    // 1. 0 active filter profiles
    let count_plan_0 = store.explain_inbox_counts_plan().unwrap();
    assert!(
        count_plan_0
            .iter()
            .any(|l| l.contains("USING COVERING INDEX idx_jobs_visible_counts")),
        "expected covering index for 0-profile counts, got: {count_plan_0:?}"
    );

    for (label, query, cursor, expected_idx) in [
        (
            "inbox p1 (0 profiles)",
            JobListQuery {
                filter: JobListFilter::Inbox,
                projection: JobRowProjection::ListSummary,
                ..JobListQuery::default()
            },
            None,
            "idx_jobs_visible_sort",
        ),
        (
            "inbox p2 keyset (0 profiles)",
            JobListQuery {
                filter: JobListFilter::Inbox,
                projection: JobRowProjection::ListSummary,
                ..JobListQuery::default()
            },
            Some(&sample_cursor),
            "idx_jobs_visible_sort",
        ),
        (
            "unread p1 (0 profiles)",
            JobListQuery {
                filter: JobListFilter::Unread,
                projection: JobRowProjection::ListSummary,
                ..JobListQuery::default()
            },
            None,
            "idx_jobs_visible_unread_sort",
        ),
        (
            "unread p2 keyset (0 profiles)",
            JobListQuery {
                filter: JobListFilter::Unread,
                projection: JobRowProjection::ListSummary,
                ..JobListQuery::default()
            },
            Some(&sample_cursor),
            "idx_jobs_visible_unread_sort",
        ),
        (
            "bookmarked p1",
            JobListQuery {
                filter: JobListFilter::Bookmarked,
                projection: JobRowProjection::ListSummary,
                ..JobListQuery::default()
            },
            None,
            "idx_jobs_visible_bookmarked_sort",
        ),
        (
            "inbox filtered by project_type + quality + platform",
            JobListQuery {
                filter: JobListFilter::Inbox,
                platforms: vec![Platform::Mostaql],
                project_type: ProjectTypeFilter::Fixed,
                quality_tier: JobQualityFilter::High,
                projection: JobRowProjection::ListSummary,
                ..JobListQuery::default()
            },
            Some(&sample_cursor),
            "idx_jobs_visible_sort",
        ),
    ] {
        let plan = store
            .explain_list_jobs_page_plan(&query, cursor, 100)
            .unwrap();
        assert_no_temp_btree(label, &plan);
        assert!(
            plan.iter().any(|l| l.contains(expected_idx)),
            "{label}: expected index {expected_idx} in plan: {plan:?}"
        );
        if cursor.is_some() {
            assert!(
                plan.iter()
                    .any(|l| l.contains("SEARCH") && l.contains("sort_ts<?")),
                "{label}: expected keyset B-tree SEARCH on sort_ts in plan: {plan:?}"
            );
        }
    }

    // 2. >0 active filter profiles
    let prof = store
        .create_filter_profile(&FilterProfile {
            name: "Rust".into(),
            enabled: true,
            include_keywords: vec!["rust".into()],
            include_mode: KeywordMode::Any,
            ..FilterProfile::default()
        })
        .unwrap();

    let count_plan_1 = store.explain_inbox_counts_plan().unwrap();
    assert!(
        count_plan_1
            .iter()
            .any(|l| l.contains("USING COVERING INDEX idx_jobs_visible_counts")),
        "expected covering index for >0-profile counts, got: {count_plan_1:?}"
    );

    for (label, query, cursor, expected_idx) in [
        (
            "inbox p2 keyset (>0 profiles)",
            JobListQuery {
                filter: JobListFilter::Inbox,
                projection: JobRowProjection::ListSummary,
                ..JobListQuery::default()
            },
            Some(&sample_cursor),
            "idx_jobs_visible_matched_sort",
        ),
        (
            "unread p2 keyset (>0 profiles)",
            JobListQuery {
                filter: JobListFilter::Unread,
                projection: JobRowProjection::ListSummary,
                ..JobListQuery::default()
            },
            Some(&sample_cursor),
            "idx_jobs_visible_matched_unread_sort",
        ),
        (
            "inbox filtered by specific profile_id (>0 profiles)",
            JobListQuery {
                filter: JobListFilter::Inbox,
                profile_id: Some(prof.id),
                projection: JobRowProjection::ListSummary,
                ..JobListQuery::default()
            },
            Some(&sample_cursor),
            "idx_jobs_visible_matched_sort",
        ),
    ] {
        let plan = store
            .explain_list_jobs_page_plan(&query, cursor, 100)
            .unwrap();
        assert_no_temp_btree(label, &plan);
        assert!(
            plan.iter().any(|l| l.contains(expected_idx)),
            "{label}: expected index {expected_idx} in plan: {plan:?}"
        );
    }
}

#[test]
fn issue_148_v37_to_v38_migration_adds_virtual_columns_drops_legacy_indexes_and_runs_optimize() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("legacy_v37.db");

    // Seed a database and roll back schema markers to simulate a real v37 database with legacy indexes.
    {
        let store = DesktopStore::open(&db_path).unwrap();
        let job = make_job(Platform::Kafiil, "legacy-1", "Legacy Kafiil listing");
        let saved = store
            .insert_incoming_job(
                &job,
                JobSource::Server,
                Some(1),
                &[],
                NotificationState::NotMatched,
            )
            .unwrap()
            .unwrap();
        store.set_job_note(saved.id, "Keep this note").unwrap();
        store.checkpoint_and_close().unwrap();
    }
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "DROP INDEX IF EXISTS idx_jobs_platform_client_id;
             DROP INDEX IF EXISTS idx_jobs_visible_counts;
             DROP INDEX IF EXISTS idx_jobs_visible_sort;
             DROP INDEX IF EXISTS idx_jobs_visible_matched_sort;
             DROP INDEX IF EXISTS idx_jobs_visible_unread_sort;
             DROP INDEX IF EXISTS idx_jobs_visible_matched_unread_sort;
             DROP INDEX IF EXISTS idx_jobs_visible_bookmarked_sort;
             DROP INDEX IF EXISTS idx_jobs_visible_notes_sort;
             ALTER TABLE jobs DROP COLUMN client_id_norm;
             ALTER TABLE jobs DROP COLUMN sort_ts;
             ALTER TABLE jobs DROP COLUMN has_note;
             CREATE INDEX idx_desktop_jobs_flags_id ON jobs(is_hidden, is_matched, is_read, is_bookmarked, is_applied, id DESC);
             CREATE INDEX idx_jobs_visible_posted ON jobs(is_hidden, COALESCE(posted_at, scraped_at) DESC, id DESC);
             DELETE FROM sqlite_stat1;
             PRAGMA user_version = 37;",
        )
        .unwrap();
    }

    // Reopen through DesktopStore::open -> runs v37 -> v38 migration + PRAGMA optimize=0x10002.
    let migrated = DesktopStore::open(&db_path).unwrap();
    assert_eq!(migrated.inbox_counts().unwrap().inbox, 1);
    assert_eq!(migrated.inbox_counts().unwrap().job_notes, 1);
    migrated.checkpoint_and_close().unwrap();

    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let ver: i64 = conn
        .query_row("PRAGMA user_version;", [], |r| r.get(0))
        .unwrap();
    assert_eq!(ver, radar_storage::CURRENT_DESKTOP_SCHEMA_VERSION);

    let xcols: Vec<String> = conn
        .prepare("PRAGMA table_xinfo(jobs)")
        .unwrap()
        .query_map([], |r| r.get(1))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert!(xcols.iter().any(|c| c == "sort_ts"));
    assert!(xcols.iter().any(|c| c == "has_note"));

    let idxs: Vec<String> = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'index' AND tbl_name = 'jobs'")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    for dropped in [
        "idx_desktop_jobs_triage",
        "idx_desktop_jobs_flags_id",
        "idx_jobs_visible_posted",
    ] {
        assert!(
            !idxs.iter().any(|n| n == dropped),
            "legacy index {dropped} should be dropped"
        );
    }
    for created in [
        "idx_jobs_visible_counts",
        "idx_jobs_visible_sort",
        "idx_jobs_visible_matched_sort",
        "idx_jobs_visible_unread_sort",
        "idx_jobs_visible_matched_unread_sort",
        "idx_jobs_visible_bookmarked_sort",
        "idx_jobs_visible_notes_sort",
    ] {
        assert!(
            idxs.iter().any(|n| n == created),
            "missing expected index {created}"
        );
    }

    let stat_rows: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_stat1 WHERE tbl = 'jobs'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        stat_rows > 0,
        "PRAGMA optimize should populate sqlite_stat1 for jobs"
    );
}

#[test]
fn issue_148_sql_pushed_filters_and_filtered_tab_counts() {
    use radar_core::{ApplyDecisionKind, ApplyDecisionRecord, ProjectType, ScoreTier};
    use radar_storage::{InboxTabCounts, JobListQuery, JobQualityFilter, JobRowProjection};

    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let base = Utc.with_ymd_and_hms(2026, 12, 28, 12, 0, 0).unwrap();

    // Create 12 filter profiles so profile_id=1 vs profile_id=12 tests exact json_each matching.
    let mut p_ids = Vec::new();
    for idx in 1..=12 {
        let p = store
            .create_filter_profile(&FilterProfile {
                name: format!("P{idx}"),
                enabled: true,
                include_keywords: vec![format!("tok{idx}unique")],
                include_mode: KeywordMode::Any,
                ..FilterProfile::default()
            })
            .unwrap();
        p_ids.push(p.id);
    }

    let mut j1 = make_job(Platform::Mostaql, "f1", "tok1unique fixed high unread");
    j1.project_type = Some(ProjectType::Fixed);
    j1.posted_at = Some(base);
    let d1 = store
        .insert_incoming_job(
            &j1,
            JobSource::Server,
            Some(1),
            &[p_ids[0]],
            NotificationState::NotMatched,
        )
        .unwrap()
        .unwrap();

    let mut j2 = make_job(Platform::Kafiil, "f2", "tok12unique recurring mid read");
    j2.project_type = Some(ProjectType::Recurring);
    j2.posted_at = Some(base);
    let d2 = store
        .insert_incoming_job(
            &j2,
            JobSource::Server,
            Some(2),
            &[p_ids[11]],
            NotificationState::NotMatched,
        )
        .unwrap()
        .unwrap();
    store.set_job_read(d2.id, true).unwrap();

    let mut j3 = make_job(Platform::Mostaql, "f3", "tok1unique fixed low unread");
    j3.project_type = Some(ProjectType::Fixed);
    j3.posted_at = Some(base);
    let d3 = store
        .insert_incoming_job(
            &j3,
            JobSource::Server,
            Some(3),
            &[p_ids[0]],
            NotificationState::NotMatched,
        )
        .unwrap()
        .unwrap();
    store.set_job_note(d3.id, "Has private note").unwrap();

    for (jid, score, tier, dec) in [
        (
            d1.id,
            92_u8,
            Some(ScoreTier::High),
            ApplyDecisionKind::Apply,
        ),
        (d2.id, 70_u8, None, ApplyDecisionKind::Review), // tests score-threshold fallback
        (d3.id, 30_u8, Some(ScoreTier::Low), ApplyDecisionKind::Skip),
    ] {
        store
            .upsert_apply_decision(&ApplyDecisionRecord {
                id: 0,
                job_id: jid,
                rules_version: 1,
                profile_version: 1,
                stage1_passed: true,
                gate_failures: Vec::new(),
                score: Some(score),
                sub_scores: None,
                score_tier: tier,
                decision: dec,
                rationale: None,
                top_reasons: Vec::new(),
                risk_flags: Vec::new(),
                suggested_bid: None,
                suggested_days: None,
                model_name: None,
                job_content_hash: None,
                thinking_level: None,
                llm_refined: false,
                baseline_score: None,
                baseline_sub_scores: None,
                baseline_score_tier: None,
                baseline_decision: None,
                refinement_mode: None,
                evaluated_at: base,
            })
            .unwrap();
    }

    // Base counts: all 3 matched, 2 unread (d1, d3).
    assert_eq!(store.inbox_counts().unwrap().inbox, 3);
    assert_eq!(store.inbox_counts().unwrap().unread, 2);

    // Profile 1 must NOT match profile 12 (`json_each` exact integer match).
    let p1_q = JobListQuery {
        filter: JobListFilter::Inbox,
        profile_id: Some(p_ids[0]),
        projection: JobRowProjection::ListSummary,
        ..JobListQuery::default()
    };
    assert_eq!(
        store.list_jobs_page(&p1_q, None, 50).unwrap().items.len(),
        2
    );
    assert_eq!(
        store.count_inbox_tabs(&p1_q).unwrap(),
        InboxTabCounts {
            inbox: 2,
            unread: 2
        }
    );

    // Fixed + High -> only d1; Recurring + Mid -> only d2 (read -> unread=0); has_note_only -> only d3.
    let fixed_high_q = JobListQuery {
        filter: JobListFilter::Inbox,
        project_type: ProjectTypeFilter::Fixed,
        quality_tier: JobQualityFilter::High,
        projection: JobRowProjection::ListSummary,
        ..JobListQuery::default()
    };
    assert_eq!(
        store
            .list_jobs_page(&fixed_high_q, None, 50)
            .unwrap()
            .items
            .iter()
            .map(|j| j.id)
            .collect::<Vec<_>>(),
        vec![d1.id]
    );
    assert_eq!(
        store.count_inbox_tabs(&fixed_high_q).unwrap(),
        InboxTabCounts {
            inbox: 1,
            unread: 1
        }
    );

    let recurring_mid_q = JobListQuery {
        filter: JobListFilter::Inbox,
        project_type: ProjectTypeFilter::Recurring,
        quality_tier: JobQualityFilter::Mid,
        projection: JobRowProjection::ListSummary,
        ..JobListQuery::default()
    };
    assert_eq!(
        store
            .list_jobs_page(&recurring_mid_q, None, 50)
            .unwrap()
            .items
            .iter()
            .map(|j| j.id)
            .collect::<Vec<_>>(),
        vec![d2.id]
    );
    assert_eq!(
        store.count_inbox_tabs(&recurring_mid_q).unwrap(),
        InboxTabCounts {
            inbox: 1,
            unread: 0
        }
    );

    let note_q = JobListQuery {
        filter: JobListFilter::Inbox,
        has_note_only: true,
        projection: JobRowProjection::ListSummary,
        ..JobListQuery::default()
    };
    assert_eq!(
        store
            .list_jobs_page(&note_q, None, 50)
            .unwrap()
            .items
            .iter()
            .map(|j| j.id)
            .collect::<Vec<_>>(),
        vec![d3.id]
    );
}

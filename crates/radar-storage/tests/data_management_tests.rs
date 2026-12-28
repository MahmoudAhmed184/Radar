use chrono::{DateTime, Duration, Utc};
use radar_core::{
    AutoVacuumMode, DraftStatus, FilterProfile, JobSource, KeywordMode, MAX_SETTINGS_IMPORT_BYTES,
    MonitoringMode, NotificationState, Platform, ProjectTypeFilter, QuietHoursConfig, ScrapedJob,
    SettingsImportMode, ThemeMode,
};
use radar_storage::{
    DesktopStore, ServerStore, StorageError, available_disk_bytes, parse_settings_import_json,
    sweep_stale_backup_temps,
};
use rusqlite::{Connection, params};
use std::fs;
use tempfile::tempdir;

fn make_job(ext_id: &str, title: &str, scraped_at: DateTime<Utc>) -> ScrapedJob {
    ScrapedJob {
        platform: Platform::Mostaql,
        external_id: ext_id.to_string(),
        title: title.to_string(),
        description: format!("Description for {title}"),
        url: format!("https://mostaql.com/project/{ext_id}"),
        budget_min: Some(200.0),
        budget_max: Some(500.0),
        currency: Some("USD".to_string()),
        budget_raw: None,
        category: None,
        skills: vec!["rust".to_string()],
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
        posted_at: Some(scraped_at),
        posted_raw: None,
        scraped_at,
    }
}

fn make_profile(id: i64, name: &str, include_keyword: &str) -> FilterProfile {
    FilterProfile {
        id,
        name: name.to_string(),
        enabled: true,
        platforms: vec![Platform::Mostaql],
        categories: Vec::new(),
        allow_missing_category: true,
        project_type_filter: ProjectTypeFilter::All,
        include_keywords: vec![include_keyword.to_string()],
        include_mode: KeywordMode::Any,
        exclude_keywords: Vec::new(),
        tags: Vec::new(),
        min_budget: None,
        max_budget: None,
        allow_missing_budget: true,
        max_offers: None,
    }
}

#[test]
fn settings_export_import_omits_secrets_server_url_and_resets_proposal_sync_state() {
    let dir = tempdir().unwrap();
    let src = DesktopStore::open(dir.path().join("src.db")).unwrap();
    src.set_server_base_url("http://100.64.9.9:8787").unwrap();
    src.set_bridge_pinned_origin(Some("chrome-extension://secret-origin"))
        .unwrap();
    src.set_theme_mode(ThemeMode::Dark).unwrap();
    src.set_alerts_paused(true).unwrap();
    src.set_monitoring_mode(MonitoringMode::Local).unwrap();
    src.set_platform_enabled(Platform::Khamsat, false).unwrap();
    src.set_platform_alerts_muted(Platform::Nafezly, true)
        .unwrap();
    src.update_quiet_hours(&QuietHoursConfig {
        enabled: false,
        start_eet: "01:00".into(),
        end_eet: "06:30".into(),
    })
    .unwrap();
    src.set_prefill_settings(radar_core::PrefillPricingConfig {
        price_position_pct: 50,
        extra_days: 4,
    })
    .unwrap();
    let mut pol = src.get_apply_policy().unwrap();
    pol.high_score_threshold = 76;
    pol.mid_score_threshold = 54;
    pol.weight_client_trust = 25;
    pol.weight_fit = 50;
    pol.weight_budget = 25;
    src.save_apply_policy(&pol, Utc::now()).unwrap();
    src.set_moli_settings(false, "/custom/machine/moli", 22, 33)
        .unwrap();
    src.create_filter_profile(&make_profile(0, "Rust Jobs", "rust"))
        .unwrap();

    // Mark source proposal_sync_state dirty so we ensure it's never exported.
    {
        let conn = Connection::open(dir.path().join("src.db")).unwrap();
        conn.execute(
            "UPDATE proposal_sync_state
             SET auth_status = 'ok', last_synced_at = '2026-12-01T10:00:00Z',
                 last_error = 'stale cursor', available_bids = 7, active_projects_count = 2
             WHERE platform = 'mostaql'",
            [],
        )
        .unwrap();
    }

    let exported_json = src.export_settings_json().unwrap();
    for forbidden in [
        "server_base_url",
        "100.64.9.9",
        "moli_path",
        "/custom/machine/moli",
        "bridge_pinned_origin",
        "secret-origin",
        "proposal_sync_state",
        "stale cursor",
        "gemini_api_key",
    ] {
        assert!(
            !exported_json.contains(forbidden),
            "forbidden secret/endpoint field leaked into export JSON: {forbidden}"
        );
    }

    // Import into a destination DB with its own server_base_url and dirty proposal_sync_state.
    let dst_path = dir.path().join("dst.db");
    let dst = DesktopStore::open(&dst_path).unwrap();
    dst.set_server_base_url("http://100.64.2.2:8787").unwrap();
    dst.set_moli_settings(true, "/dst/local/moli", 30, 40)
        .unwrap();
    {
        let conn = Connection::open(&dst_path).unwrap();
        conn.execute(
            "UPDATE proposal_sync_state
             SET auth_status = 'expired', last_attempted_at = '2026-12-10T00:00:00Z',
                 last_synced_at = '2026-12-09T00:00:00Z', last_error = 'old error',
                 available_bids = 4, active_projects_count = 1,
                 quota_fetched_at = '2026-12-09T00:00:00Z', quota_warning = 'low'
             WHERE platform = 'mostaql'",
            [],
        )
        .unwrap();
    }

    let parsed = parse_settings_import_json(exported_json.as_bytes()).unwrap();
    let result = dst
        .import_settings(&parsed, SettingsImportMode::Replace)
        .unwrap();
    assert!(result.proposal_sync_reset);

    let sync = dst.get_sync_state().unwrap();
    assert_eq!(sync.server_base_url, "http://100.64.2.2:8787");
    assert_eq!(sync.theme_mode, ThemeMode::Dark);
    assert!(sync.alerts_paused);
    assert_eq!(sync.monitoring_mode, MonitoringMode::Local);
    assert!(!sync.moli_enabled);
    assert_eq!(sync.moli_path, "/dst/local/moli");
    assert_eq!(sync.moli_readiness_timeout_secs, 22);
    assert_eq!(sync.moli_process_timeout_secs, 33);

    let qh = dst.get_quiet_hours().unwrap();
    assert!(!qh.enabled);
    assert_eq!(qh.start_eet, "01:00");
    assert_eq!(qh.end_eet, "06:30");

    let prefs = dst.list_platform_preferences().unwrap();
    let khamsat = prefs
        .iter()
        .find(|p| p.platform == Platform::Khamsat)
        .unwrap();
    let nafezly = prefs
        .iter()
        .find(|p| p.platform == Platform::Nafezly)
        .unwrap();
    assert!(!khamsat.enabled);
    assert!(nafezly.alerts_muted);

    assert_eq!(
        dst.get_prefill_settings().unwrap(),
        radar_core::PrefillPricingConfig {
            price_position_pct: 50,
            extra_days: 4,
        }
    );
    let imported_pol = dst.get_apply_policy().unwrap();
    assert_eq!(imported_pol.high_score_threshold, 76);
    assert_eq!(imported_pol.mid_score_threshold, 54);
    assert_eq!(imported_pol.weight_client_trust, 25);
    assert_eq!(imported_pol.weight_fit, 50);
    assert_eq!(imported_pol.weight_budget, 25);

    // Out-of-range imported values clamp cleanly to 0..=100, 0..=90, and 1..=300 (process >= readiness).
    let mut unclamped = parsed;
    unclamped.price_position_pct = 150;
    unclamped.extra_days = 120;
    unclamped.moli_readiness_timeout_secs = 0;
    unclamped.moli_process_timeout_secs = 999;
    dst.import_settings(&unclamped, SettingsImportMode::Merge)
        .unwrap();
    assert_eq!(
        dst.get_prefill_settings().unwrap(),
        radar_core::PrefillPricingConfig {
            price_position_pct: 100,
            extra_days: 90,
        }
    );
    let clamped_sync = dst.get_sync_state().unwrap();
    assert_eq!(clamped_sync.moli_readiness_timeout_secs, 1);
    assert_eq!(clamped_sync.moli_process_timeout_secs, 300);

    // Legacy JSON omitting moli_* and proxy_* fields deserializes to defaults.
    let legacy_json = r#"{
        "schema_version": 1,
        "exported_at": "2026-12-25T10:00:00Z",
        "theme_mode": "auto",
        "alerts_paused": false,
        "quiet_hours_config": { "enabled": true, "start_eet": "23:00", "end_eet": "07:00" },
        "monitoring_mode": "radar",
        "platform_preferences": [],
        "filter_profiles": []
    }"#;
    let legacy = parse_settings_import_json(legacy_json.as_bytes()).unwrap();
    assert!(legacy.moli_enabled);
    assert_eq!(legacy.moli_readiness_timeout_secs, 30);
    assert_eq!(legacy.moli_process_timeout_secs, 40);
    assert_eq!(legacy.proxy_mode, radar_core::ProxyMode::Direct);
    assert!(legacy.proxy_custom_url.is_none());
    assert_eq!(legacy.high_score_threshold, 80);
    assert_eq!(legacy.mid_score_threshold, 65);
    assert_eq!(legacy.weight_client_trust, 35);
    assert_eq!(legacy.weight_fit, 40);
    assert_eq!(legacy.weight_budget, 25);

    // Reject inverted High/Mid thresholds in settings import JSON.
    let bad_bands = r#"{
        "schema_version": 1,
        "exported_at": "2026-12-25T10:00:00Z",
        "theme_mode": "auto",
        "alerts_paused": false,
        "quiet_hours_config": { "enabled": true, "start_eet": "23:00", "end_eet": "07:00" },
        "monitoring_mode": "radar",
        "platform_preferences": [],
        "filter_profiles": [],
        "high_score_threshold": 50,
        "mid_score_threshold": 70
    }"#;
    assert!(parse_settings_import_json(bad_bands.as_bytes()).is_err());

    // Proxy export includes non-credential mode/URL, never credentials, and import rejects
    // crafted JSON containing embedded proxy credentials.
    dst.set_proxy_settings(
        radar_core::ProxyMode::Custom,
        "socks5h://proxy.example.com:1080",
    )
    .unwrap();
    let proxy_exported = dst.export_settings_json().unwrap();
    assert!(proxy_exported.contains("\"proxy_mode\": \"custom\""));
    assert!(proxy_exported.contains("socks5h://proxy.example.com:1080"));
    assert!(!proxy_exported.contains("password"));
    assert!(!proxy_exported.contains("username"));
    assert!(!proxy_exported.contains("credentials"));

    let crafted_with_creds = r#"{
        "schema_version": 1,
        "exported_at": "2026-12-25T10:00:00Z",
        "theme_mode": "auto",
        "alerts_paused": false,
        "quiet_hours_config": { "enabled": true, "start_eet": "23:00", "end_eet": "07:00" },
        "monitoring_mode": "radar",
        "platform_preferences": [],
        "filter_profiles": [],
        "proxy_mode": "custom",
        "proxy_custom_url": "http://alice:hunter2@proxy.example.com:8080"
    }"#;
    assert!(parse_settings_import_json(crafted_with_creds.as_bytes()).is_err());

    // Verify proposal_sync_state was completely reset so stale cursors cannot break #13.
    let conn = Connection::open(&dst_path).unwrap();
    let (auth_status, last_synced, last_err, avail_bids): (
        String,
        Option<String>,
        Option<String>,
        Option<i64>,
    ) = conn
        .query_row(
            "SELECT auth_status, last_synced_at, last_error, available_bids
             FROM proposal_sync_state WHERE platform = 'mostaql'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap();
    assert_eq!(auth_status, "not_connected");
    assert!(last_synced.is_none());
    assert!(last_err.is_none());
    assert!(avail_bids.is_none());

    // Reject future/zero schema versions and oversized payloads.
    let future = r#"{
        "schema_version": 99,
        "exported_at": "2026-12-25T10:00:00Z",
        "theme_mode": "auto",
        "alerts_paused": false,
        "quiet_hours_config": { "enabled": true, "start_eet": "23:00", "end_eet": "07:00" },
        "monitoring_mode": "radar",
        "platform_preferences": [],
        "filter_profiles": []
    }"#;
    assert!(matches!(
        parse_settings_import_json(future.as_bytes()).unwrap_err(),
        StorageError::SettingsImport(_)
    ));
    assert!(matches!(
        parse_settings_import_json(future.replace("99", "0").as_bytes()).unwrap_err(),
        StorageError::SettingsImport(_)
    ));
    assert!(matches!(
        parse_settings_import_json(&vec![b' '; MAX_SETTINGS_IMPORT_BYTES + 1]).unwrap_err(),
        StorageError::SettingsImport(_)
    ));
}

#[test]
fn settings_import_merge_replace_and_reevaluate_jobs() {
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let now = Utc::now();

    let p1 = store
        .create_filter_profile(&make_profile(0, "Old Rust", "rust"))
        .unwrap();
    let p2 = store
        .create_filter_profile(&make_profile(0, "Keep Local", "python"))
        .unwrap();

    store
        .insert_incoming_job(
            &make_job("j-rust", "Rust CLI tool", now),
            JobSource::LocalFallback,
            None,
            &[],
            NotificationState::NotMatched,
        )
        .unwrap();
    store
        .insert_incoming_job(
            &make_job("j-go", "Go microservice", now),
            JobSource::LocalFallback,
            None,
            &[],
            NotificationState::NotMatched,
        )
        .unwrap();

    let mut export = store.export_settings().unwrap();
    export.filter_profiles = vec![
        make_profile(p1.id, "Updated Go", "microservice"),
        make_profile(99, "New Profile", "typescript"),
    ];

    let preview = store.preview_settings_import(&export).unwrap();
    assert_eq!(preview.incoming_profile_count, 2);
    assert_eq!(preview.merge_replaced_count, 1);
    assert_eq!(preview.merge_added_count, 1);
    assert_eq!(preview.replace_removed_count, 1);

    // Merge keeps p2, replaces p1, adds 99.
    store
        .import_settings(&export, SettingsImportMode::Merge)
        .unwrap();
    let profiles = store.list_filter_profiles().unwrap();
    assert_eq!(profiles.len(), 3);
    assert!(
        profiles
            .iter()
            .any(|p| p.id == p1.id && p.name == "Updated Go")
    );
    assert!(
        profiles
            .iter()
            .any(|p| p.id == p2.id && p.name == "Keep Local")
    );
    assert!(
        profiles
            .iter()
            .any(|p| p.id == 99 && p.name == "New Profile")
    );

    // Jobs re-evaluated atomically without notifications: j-go now matches!
    let all_jobs = store
        .list_jobs(radar_storage::JobListFilter::All, None, 50)
        .unwrap();
    assert!(
        all_jobs
            .iter()
            .find(|j| j.job.external_id == "j-go")
            .unwrap()
            .is_matched
    );
    assert!(
        !all_jobs
            .iter()
            .find(|j| j.job.external_id == "j-rust")
            .unwrap()
            .is_matched
    );

    // Replace wipes p2 and leaves only the 2 incoming profiles.
    store
        .import_settings(&export, SettingsImportMode::Replace)
        .unwrap();
    let profiles_after = store.list_filter_profiles().unwrap();
    assert_eq!(profiles_after.len(), 2);
    assert!(!profiles_after.iter().any(|p| p.id == p2.id));
}

#[test]
fn backup_to_produces_verified_wal_snapshot_and_checks_disk_and_existing() {
    let dir = tempdir().unwrap();
    let desktop_db = dir.path().join("desktop.db");
    let desktop = DesktopStore::open(&desktop_db).unwrap();
    let now = Utc::now();
    desktop
        .insert_incoming_job(
            &make_job("wal-1", "WAL committed job", now),
            JobSource::LocalFallback,
            None,
            &[],
            NotificationState::NotMatched,
        )
        .unwrap();

    let backup_path = dir.path().join("desktop-backup.db");
    let result = desktop.backup_to(&backup_path).unwrap();
    assert!(result.size_bytes > 0);

    // Rejects overwriting an existing file.
    let dup = desktop.backup_to(&backup_path).unwrap_err();
    assert!(matches!(dup, StorageError::BackupExists(_)));

    // Rejects insufficient disk space.
    let no_space_path = dir.path().join("too-big.db");
    let err = desktop
        .backup_to_with_min_free_bytes(&no_space_path, u64::MAX)
        .unwrap_err();
    assert!(matches!(err, StorageError::InsufficientDiskSpace { .. }));
    assert!(!no_space_path.exists());

    // Verify integrity and contents of snapshot.
    let snap = Connection::open(&backup_path).unwrap();
    let integrity: String = snap
        .query_row("PRAGMA integrity_check;", [], |r| r.get(0))
        .unwrap();
    assert_eq!(integrity, "ok");
    let count: i64 = snap
        .query_row(
            "SELECT COUNT(*) FROM jobs WHERE external_id = 'wal-1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count, 1);

    // Verify stale temp sweep on ServerStore::open only deletes matching temp files.
    let srv_dir = tempdir().unwrap();
    let srv_db = srv_dir.path().join("server.db");
    let stale = srv_dir.path().join("radar-backup-abc123.db.tmp");
    let keep = srv_dir.path().join("notes.txt");
    fs::write(&stale, b"stale").unwrap();
    fs::write(&keep, b"keep").unwrap();
    let _srv = ServerStore::open(&srv_db).unwrap();
    assert!(!stale.exists());
    assert!(keep.exists());

    fs::write(&stale, b"stale-again").unwrap();
    assert_eq!(sweep_stale_backup_temps(&srv_db), 1);
    assert!(!stale.exists());
}

#[test]
fn available_disk_bytes_queries_filesystem_and_errors_on_missing_dir() {
    let dir = tempdir().unwrap();
    let free = available_disk_bytes(dir.path()).expect("tempdir disk space check");
    assert!(free > 0, "expected positive available disk space");

    let cwd_free =
        available_disk_bytes(std::path::Path::new("")).expect("empty path defaults to .");
    assert!(cwd_free > 0);

    let missing = dir.path().join("does-not-exist-nested").join("leaf");
    let err = available_disk_bytes(&missing).expect_err("missing dir must fail disk space check");
    assert!(matches!(err, StorageError::DiskSpaceCheck(_)));
}

#[test]
fn history_cleanup_protects_all_work_including_active_drafts_and_syncs_fts5() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("desktop.db");
    let store = DesktopStore::open(&db_path).unwrap();
    assert_eq!(
        store.auto_vacuum_mode().unwrap(),
        AutoVacuumMode::Incremental
    );

    let now = Utc::now();
    let old = now - Duration::days(120);
    let recent = now - Duration::days(10);

    let insert = |ext: &str, title: &str, ts: DateTime<Utc>| {
        store
            .insert_incoming_job(
                &make_job(ext, title, ts),
                JobSource::LocalFallback,
                None,
                &[],
                NotificationState::NotMatched,
            )
            .unwrap()
            .unwrap()
    };

    let eligible = insert("old-del", "Disposable listing", old);
    let bookmarked = insert("old-bm", "Bookmarked job", old);
    let applied = insert("old-app", "Applied job", old);
    let noted = insert("old-note", "Noted job", old);
    let tracked = insert("old-trk", "Tracked job", old);
    let proposed = insert("old-prop", "Proposal linked job", old);
    let draft_active = insert("old-draft", "Active draft job", old);
    let draft_final = insert("old-final", "Final draft job", old);
    let draft_queued = insert("old-queued", "Queued draft job", old);
    let draft_archived = insert("old-arch", "Archived draft job", old);
    let fresh = insert("new-keep", "Recent job", recent);

    store.set_job_bookmarked(bookmarked.id, true).unwrap();
    store.set_job_note(noted.id, "Keep this note").unwrap();

    // Direct SQLite setup for remaining protection links.
    let conn = Connection::open(&db_path).unwrap();
    conn.execute(
        "UPDATE jobs SET is_applied = 1 WHERE id = ?1",
        params![applied.id],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO tracked_jobs (platform, external_id, is_tracked, tracking_state, client_updated_at, first_seen_at)
         VALUES ('mostaql', ?1, 1, 'active', '2026-09-01T00:00:00Z', '2026-09-01T00:00:00Z')",
        params![tracked.job.external_id],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO proposals (job_id, platform, external_job_id, source, project_title, project_url, status, created_at, updated_at)
         VALUES (?1, 'mostaql', ?2, 'manual', 'Proposal job', 'https://mostaql.com/project/old-prop', 'pending', '2026-09-01T00:00:00Z', '2026-09-01T00:00:00Z')",
        params![proposed.id, proposed.job.external_id],
    )
    .unwrap();
    for (job_id, status) in [
        (draft_active.id, DraftStatus::Draft.as_str()),
        (draft_final.id, DraftStatus::Final.as_str()),
        (draft_queued.id, DraftStatus::Queued.as_str()),
        (draft_archived.id, DraftStatus::Archived.as_str()),
    ] {
        conn.execute(
            "INSERT INTO drafts (job_id, platform, draft_text, status, created_at, updated_at)
             VALUES (?1, 'mostaql', 'body', ?2, '2026-09-01T00:00:00Z', '2026-09-01T00:00:00Z')",
            params![job_id, status],
        )
        .unwrap();
    }

    let preview = store.preview_history_cleanup_at(90, now).unwrap();
    assert_eq!(preview.eligible_to_delete, 2); // eligible + draft_archived
    assert_eq!(preview.protected_old_count, 8);
    assert_eq!(preview.protected_bookmarked, 1);
    assert_eq!(preview.protected_applied, 1);
    assert_eq!(preview.protected_noted, 1);
    assert_eq!(preview.protected_tracked, 1);
    assert_eq!(preview.protected_proposal_linked, 1);
    assert_eq!(preview.protected_active_draft, 3);
    assert_eq!(preview.auto_vacuum, AutoVacuumMode::Incremental);

    let result = store.run_history_cleanup_at(90, now).unwrap();
    assert_eq!(result.deleted_count, 2);
    assert_eq!(result.protected_count, 8);

    // Deleted jobs gone; protected & fresh remain.
    for gone_id in [eligible.id, draft_archived.id] {
        assert!(store.get_job_by_id(gone_id).unwrap().is_none());
    }
    for kept_id in [
        bookmarked.id,
        applied.id,
        noted.id,
        tracked.id,
        proposed.id,
        draft_active.id,
        draft_final.id,
        draft_queued.id,
        fresh.id,
    ] {
        assert!(store.get_job_by_id(kept_id).unwrap().is_some());
    }

    // Archived draft row survives with job_id set to NULL.
    let archived_job_id: Option<i64> = conn
        .query_row(
            "SELECT job_id FROM drafts WHERE status = 'archived'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(archived_job_id.is_none());

    // FTS5 integrity check passes after atomic deletion via triggers.
    conn.execute(
        "INSERT INTO jobs_fts(jobs_fts) VALUES('integrity-check')",
        [],
    )
    .unwrap();
}

#[test]
fn history_cleanup_on_legacy_auto_vacuum_none_db_leaves_mode_unchanged() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("legacy.db");
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "PRAGMA auto_vacuum = NONE; CREATE TABLE sentinel(id INTEGER PRIMARY KEY);",
        )
        .unwrap();
    }
    let store = DesktopStore::open(&db_path).unwrap();
    assert_eq!(store.auto_vacuum_mode().unwrap(), AutoVacuumMode::None);

    let old = Utc::now() - Duration::days(120);
    store
        .insert_incoming_job(
            &make_job("legacy-old", "Old listing", old),
            JobSource::LocalFallback,
            None,
            &[],
            NotificationState::NotMatched,
        )
        .unwrap();

    let res = store.run_history_cleanup(90).unwrap();
    assert_eq!(res.deleted_count, 1);
    assert_eq!(res.auto_vacuum, AutoVacuumMode::None);
    assert_eq!(store.auto_vacuum_mode().unwrap(), AutoVacuumMode::None);
}

#[test]
fn notification_and_proposal_auto_sync_settings_persist_validate_and_migrate_from_v27() {
    use radar_core::{
        DEFAULT_NOTIFICATION_BATCH_THRESHOLD, DEFAULT_PROPOSAL_AUTO_SYNC_INTERVAL_MINS,
        DEFAULT_PROPOSAL_POST_PREFILL_DELAY_SECS, NotificationClickAction, NotificationPreferences,
    };

    let dir = tempdir().unwrap();
    let db_path = dir.path().join("notif-sync.db");
    let store = DesktopStore::open(&db_path).unwrap();

    // Fresh DB exposes safe defaults preserving legacy behavior.
    let sync_default = store.get_sync_state().unwrap();
    let np_default = sync_default.notification_preferences();
    assert!(np_default.tracked_alerts_enabled);
    assert!(np_default.health_warnings_enabled);
    assert!(!np_default.coverage_gap_os_alerts);
    assert!(np_default.sound_enabled);
    assert!(np_default.tray_unread_badge_enabled);
    assert_eq!(
        np_default.batch_summary_threshold,
        DEFAULT_NOTIFICATION_BATCH_THRESHOLD
    );
    assert_eq!(
        np_default.default_click_action,
        NotificationClickAction::OpenWindow
    );

    let ai_default = store.get_ai_settings().unwrap();
    assert!(ai_default.proposal_auto_sync_enabled);
    assert_eq!(
        ai_default.proposal_auto_sync_interval_mins,
        DEFAULT_PROPOSAL_AUTO_SYNC_INTERVAL_MINS
    );
    assert_eq!(
        ai_default.proposal_post_prefill_delay_secs,
        DEFAULT_PROPOSAL_POST_PREFILL_DELAY_SECS
    );

    // Invalid batch thresholds are rejected without mutating stored state.
    for bad in [0, 1, 51, 999] {
        let mut invalid = np_default;
        invalid.batch_summary_threshold = bad;
        assert!(store.set_notification_preferences(&invalid).is_err());
    }

    // Valid custom notification & proposal auto-sync settings persist across reopen.
    let custom_np = NotificationPreferences {
        tracked_alerts_enabled: false,
        health_warnings_enabled: false,
        coverage_gap_os_alerts: true,
        sound_enabled: false,
        tray_unread_badge_enabled: false,
        batch_summary_threshold: 12,
        default_click_action: NotificationClickAction::OpenJobUrl,
        mute_low_quality_alerts: true,
    };
    store.set_notification_preferences(&custom_np).unwrap();

    let mut custom_ai = ai_default.clone();
    custom_ai.proposal_auto_sync_enabled = false;
    custom_ai.proposal_auto_sync_interval_mins = 30;
    custom_ai.proposal_post_prefill_delay_secs = 240;
    store.update_ai_settings(&custom_ai).unwrap();
    drop(store);

    let reopened = DesktopStore::open(&db_path).unwrap();
    assert_eq!(
        reopened
            .get_sync_state()
            .unwrap()
            .notification_preferences(),
        custom_np
    );
    let reopened_ai = reopened.get_ai_settings().unwrap();
    assert!(!reopened_ai.proposal_auto_sync_enabled);
    assert_eq!(reopened_ai.proposal_auto_sync_interval_mins, 30);
    assert_eq!(reopened_ai.proposal_post_prefill_delay_secs, 240);

    // Out-of-bounds values passed straight to update_ai_settings are clamped safely.
    let mut clamped_ai = reopened_ai;
    clamped_ai.proposal_auto_sync_interval_mins = 1;
    clamped_ai.proposal_post_prefill_delay_secs = 9999;
    reopened.update_ai_settings(&clamped_ai).unwrap();
    let after_clamp = reopened.get_ai_settings().unwrap();
    assert_eq!(after_clamp.proposal_auto_sync_interval_mins, 5);
    assert_eq!(after_clamp.proposal_post_prefill_delay_secs, 600);
    drop(reopened);

    // Simulate upgrading an existing v27 DB missing all 10 new columns.
    {
        let conn = Connection::open(&db_path).unwrap();
        for (table, col) in [
            ("sync_state", "tracked_alerts_enabled"),
            ("sync_state", "health_warnings_enabled"),
            ("sync_state", "coverage_gap_os_alerts"),
            ("sync_state", "notification_sound_enabled"),
            ("sync_state", "tray_unread_badge_enabled"),
            ("sync_state", "notification_batch_threshold"),
            ("sync_state", "notification_click_action"),
            ("sync_state", "mute_low_quality_alerts"),
            ("ai_settings", "proposal_auto_sync_enabled"),
            ("ai_settings", "proposal_auto_sync_interval_mins"),
            ("ai_settings", "proposal_post_prefill_delay_secs"),
        ] {
            conn.execute(&format!("ALTER TABLE {table} DROP COLUMN {col}"), [])
                .unwrap();
        }
        conn.pragma_update(None, "user_version", 27_i64).unwrap();
    }
    let migrated = DesktopStore::open(&db_path).unwrap();
    let conn = Connection::open(&db_path).unwrap();
    let ver: i64 = conn
        .query_row("PRAGMA user_version;", [], |r| r.get(0))
        .unwrap();
    assert!(ver >= 31, "expected user_version >= 31, got {ver}");
    assert_eq!(
        migrated
            .get_sync_state()
            .unwrap()
            .notification_preferences(),
        np_default
    );
    let mig_ai = migrated.get_ai_settings().unwrap();
    assert!(mig_ai.proposal_auto_sync_enabled);
    assert_eq!(mig_ai.proposal_auto_sync_interval_mins, 15);
    assert_eq!(mig_ai.proposal_post_prefill_delay_secs, 90);
    drop(migrated);

    // Simulate upgrading an existing v30 DB missing only `mute_low_quality_alerts` (#64).
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute(
            "ALTER TABLE sync_state DROP COLUMN mute_low_quality_alerts",
            [],
        )
        .unwrap();
        conn.pragma_update(None, "user_version", 30_i64).unwrap();
    }
    let migrated_v31 = DesktopStore::open(&db_path).unwrap();
    let conn_v31 = Connection::open(&db_path).unwrap();
    let ver_v31: i64 = conn_v31
        .query_row("PRAGMA user_version;", [], |r| r.get(0))
        .unwrap();
    assert!(ver_v31 >= 31, "expected user_version >= 31, got {ver_v31}");
    assert!(
        !migrated_v31
            .get_sync_state()
            .unwrap()
            .mute_low_quality_alerts
    );
    assert!(
        !migrated_v31
            .get_sync_state()
            .unwrap()
            .notification_preferences()
            .mute_low_quality_alerts
    );
}

#[test]
fn settings_export_round_trips_notification_and_auto_sync_and_accepts_legacy_v1() {
    use radar_core::{NotificationClickAction, NotificationPreferences};

    let dir = tempdir().unwrap();
    let src = DesktopStore::open(dir.path().join("src.db")).unwrap();
    let custom_np = NotificationPreferences {
        tracked_alerts_enabled: false,
        health_warnings_enabled: false,
        coverage_gap_os_alerts: true,
        sound_enabled: false,
        tray_unread_badge_enabled: false,
        batch_summary_threshold: 9,
        default_click_action: NotificationClickAction::OpenJobUrl,
        mute_low_quality_alerts: true,
    };
    src.set_notification_preferences(&custom_np).unwrap();
    let mut ai = src.get_ai_settings().unwrap();
    ai.proposal_auto_sync_enabled = false;
    ai.proposal_auto_sync_interval_mins = 45;
    ai.proposal_post_prefill_delay_secs = 180;
    src.update_ai_settings(&ai).unwrap();

    let json = src.export_settings_json().unwrap();
    let parsed = parse_settings_import_json(json.as_bytes()).unwrap();
    assert!(!parsed.tracked_alerts_enabled);
    assert!(!parsed.health_warnings_enabled);
    assert!(parsed.coverage_gap_os_alerts);
    assert!(!parsed.notification_sound_enabled);
    assert!(!parsed.tray_unread_badge_enabled);
    assert_eq!(parsed.notification_batch_threshold, 9);
    assert_eq!(
        parsed.notification_click_action,
        NotificationClickAction::OpenJobUrl
    );
    assert!(parsed.mute_low_quality_alerts);
    assert!(!parsed.proposal_auto_sync_enabled);
    assert_eq!(parsed.proposal_auto_sync_interval_mins, 45);
    assert_eq!(parsed.proposal_post_prefill_delay_secs, 180);

    let dst = DesktopStore::open(dir.path().join("dst.db")).unwrap();
    dst.import_settings(&parsed, SettingsImportMode::Replace)
        .unwrap();
    assert_eq!(
        dst.get_sync_state().unwrap().notification_preferences(),
        custom_np
    );
    let dst_ai = dst.get_ai_settings().unwrap();
    assert!(!dst_ai.proposal_auto_sync_enabled);
    assert_eq!(dst_ai.proposal_auto_sync_interval_mins, 45);
    assert_eq!(dst_ai.proposal_post_prefill_delay_secs, 180);

    // Strip all 10 new keys to simulate a legacy v1 export.
    let mut legacy_val: serde_json::Value = serde_json::from_str(&json).unwrap();
    let obj = legacy_val.as_object_mut().unwrap();
    for key in [
        "tracked_alerts_enabled",
        "health_warnings_enabled",
        "coverage_gap_os_alerts",
        "notification_sound_enabled",
        "tray_unread_badge_enabled",
        "notification_batch_threshold",
        "notification_click_action",
        "mute_low_quality_alerts",
        "proposal_auto_sync_enabled",
        "proposal_auto_sync_interval_mins",
        "proposal_post_prefill_delay_secs",
    ] {
        obj.remove(key);
    }
    let legacy_bytes = serde_json::to_vec(&legacy_val).unwrap();
    let legacy_parsed = parse_settings_import_json(&legacy_bytes).unwrap();
    assert!(legacy_parsed.tracked_alerts_enabled);
    assert!(legacy_parsed.health_warnings_enabled);
    assert!(!legacy_parsed.coverage_gap_os_alerts);
    assert!(legacy_parsed.notification_sound_enabled);
    assert!(legacy_parsed.tray_unread_badge_enabled);
    assert_eq!(legacy_parsed.notification_batch_threshold, 4);
    assert_eq!(
        legacy_parsed.notification_click_action,
        NotificationClickAction::OpenWindow
    );
    assert!(legacy_parsed.proposal_auto_sync_enabled);
    assert_eq!(legacy_parsed.proposal_auto_sync_interval_mins, 15);
    assert_eq!(legacy_parsed.proposal_post_prefill_delay_secs, 90);

    // Out-of-range values in crafted imports must be rejected.
    for (field, val) in [
        ("notification_batch_threshold", 1_i64),
        ("notification_batch_threshold", 51_i64),
        ("proposal_auto_sync_interval_mins", 4_i64),
        ("proposal_auto_sync_interval_mins", 121_i64),
        ("proposal_post_prefill_delay_secs", 14_i64),
        ("proposal_post_prefill_delay_secs", 601_i64),
    ] {
        let mut tampered: serde_json::Value = serde_json::from_str(&json).unwrap();
        tampered[field] = serde_json::json!(val);
        let bytes = serde_json::to_vec(&tampered).unwrap();
        assert!(
            parse_settings_import_json(&bytes).is_err(),
            "expected import validation failure for {field}={val}"
        );
    }
}

#[test]
fn v31_to_v32_migration_and_issue_95_export_round_trip_omit_preferred_browser() {
    use radar_core::{AnalyticsTimeRange, AnalyticsTimezone, HistoryAutoPruneSchedule};

    let dir = tempdir().unwrap();
    let src_path = dir.path().join("src.db");
    let dst_path = dir.path().join("dst.db");
    let srv_path = dir.path().join("server.db");

    // 1. ServerStore v6 -> v7 adds tracked_event_retention_days = 90 and validates bounds.
    let srv = radar_storage::ServerStore::open(&srv_path).unwrap();
    assert_eq!(srv.user_version().unwrap(), 7);
    assert_eq!(srv.get_config().unwrap().tracked_event_retention_days, 90);
    assert_eq!(
        srv.update_retention_days(45)
            .unwrap()
            .tracked_event_retention_days,
        45
    );
    assert!(srv.update_retention_days(0).is_err());

    // 2. DesktopStore v31 -> v32 upgrade preserves defaults cleanly.
    {
        let _seed = DesktopStore::open(&src_path).unwrap();
        let conn = Connection::open(&src_path).unwrap();
        for col in [
            "ui_zoom",
            "start_minimized",
            "preferred_browser",
            "inbox_auto_mark_read",
            "inbox_show_deferred_banner",
            "analytics_timezone",
            "analytics_time_range",
            "cleanup_cutoff_days",
            "history_auto_prune_schedule",
            "last_history_prune_at",
            "tracked_event_retention_days",
        ] {
            conn.execute(&format!("ALTER TABLE sync_state DROP COLUMN {col}"), [])
                .unwrap();
        }
        for col in ["default_include_style_examples", "close_cold_launched_tab"] {
            conn.execute(&format!("ALTER TABLE ai_settings DROP COLUMN {col}"), [])
                .unwrap();
        }
        conn.pragma_update(None, "user_version", 31_i64).unwrap();
    }

    let src = DesktopStore::open(&src_path).unwrap();
    let ver: i64 = Connection::open(&src_path)
        .unwrap()
        .query_row("PRAGMA user_version;", [], |r| r.get(0))
        .unwrap();
    assert!(ver >= 32, "expected user_version >= 32, got {ver}");

    let sync_def = src.get_sync_state().unwrap();
    assert!((sync_def.ui_zoom - 1.25).abs() < f32::EPSILON);
    assert!(!sync_def.start_minimized);
    assert_eq!(sync_def.preferred_browser, "");
    assert!(sync_def.inbox_auto_mark_read);
    assert!(sync_def.inbox_show_deferred_banner);
    assert_eq!(sync_def.analytics_timezone, AnalyticsTimezone::UtcPlus2);
    assert_eq!(sync_def.analytics_time_range, AnalyticsTimeRange::Days30);
    assert_eq!(sync_def.cleanup_cutoff_days, 90);
    assert_eq!(
        sync_def.history_auto_prune_schedule,
        HistoryAutoPruneSchedule::Off
    );
    assert_eq!(sync_def.tracked_event_retention_days, 90);
    let ai_def = src.get_ai_settings().unwrap();
    assert!(!ai_def.default_include_style_examples);
    assert!(ai_def.close_cold_launched_tab);

    // 3. Customize every new field + machine-local preferred_browser; verify export omits browser.
    src.set_ui_zoom(1.5).unwrap();
    src.set_start_minimized(true).unwrap();
    src.set_preferred_browser("/opt/custom/my-browser").unwrap();
    src.set_inbox_auto_mark_read(false).unwrap();
    src.set_inbox_show_deferred_banner(false).unwrap();
    src.set_analytics_timezone(AnalyticsTimezone::AfricaCairo)
        .unwrap();
    src.set_analytics_time_range(AnalyticsTimeRange::Days90)
        .unwrap();
    src.set_cleanup_cutoff_days(42).unwrap();
    src.set_history_auto_prune_schedule(HistoryAutoPruneSchedule::Weekly)
        .unwrap();
    src.set_tracked_event_retention_days(120).unwrap();
    let mut ai = src.get_ai_settings().unwrap();
    ai.default_include_style_examples = true;
    ai.close_cold_launched_tab = false;
    src.update_ai_settings(&ai).unwrap();

    let json = src.export_settings_json().unwrap();
    assert!(
        !json.contains("preferred_browser") && !json.contains("/opt/custom/my-browser"),
        "machine-local preferred_browser must be omitted from SettingsExport"
    );

    let dst = DesktopStore::open(&dst_path).unwrap();
    dst.set_preferred_browser("/usr/bin/firefox").unwrap();
    let parsed = parse_settings_import_json(json.as_bytes()).unwrap();
    dst.import_settings(&parsed, SettingsImportMode::Replace)
        .unwrap();

    let imported_sync = dst.get_sync_state().unwrap();
    assert!((imported_sync.ui_zoom - 1.5).abs() < f32::EPSILON);
    assert!(imported_sync.start_minimized);
    assert_eq!(
        imported_sync.preferred_browser, "/usr/bin/firefox",
        "import must preserve local preferred_browser"
    );
    assert!(!imported_sync.inbox_auto_mark_read);
    assert!(!imported_sync.inbox_show_deferred_banner);
    assert_eq!(
        imported_sync.analytics_timezone,
        AnalyticsTimezone::AfricaCairo
    );
    assert_eq!(
        imported_sync.analytics_time_range,
        AnalyticsTimeRange::Days90
    );
    assert_eq!(imported_sync.cleanup_cutoff_days, 42);
    assert_eq!(
        imported_sync.history_auto_prune_schedule,
        HistoryAutoPruneSchedule::Weekly
    );
    assert_eq!(imported_sync.tracked_event_retention_days, 120);
    let imported_ai = dst.get_ai_settings().unwrap();
    assert!(imported_ai.default_include_style_examples);
    assert!(!imported_ai.close_cold_launched_tab);

    // 4. Out-of-range crafted imports fail validation.
    for (field, val) in [
        ("ui_zoom", serde_json::json!(0.5)),
        ("ui_zoom", serde_json::json!(2.5)),
        ("cleanup_cutoff_days", serde_json::json!(0)),
        ("tracked_event_retention_days", serde_json::json!(0)),
    ] {
        let mut tampered: serde_json::Value = serde_json::from_str(&json).unwrap();
        tampered[field] = val;
        assert!(
            parse_settings_import_json(&serde_json::to_vec(&tampered).unwrap()).is_err(),
            "expected validation error for {field}"
        );
    }
}

#[test]
fn desktop_v32_to_v33_migration_preserves_legacy_ai_settings_and_export_round_trips() {
    let dir = tempdir().unwrap();
    let src_path = dir.path().join("v32.db");
    let dst_path = dir.path().join("dst.db");

    // 1. Create a schema and roll it back to exact v32 shape with custom legacy global settings.
    {
        let _seed = DesktopStore::open(&src_path).unwrap();
        let conn = Connection::open(&src_path).unwrap();
        conn.execute(
            "UPDATE ai_settings SET
                default_execution_mode = 'direct_api',
                estimate_execution_mode = 'web_bridge',
                default_bridge_target = 'chatgpt',
                gemini_model_id = 'gemini-custom-legacy',
                gemini_thinking_level = 'high',
                gemini_temperature = 0.72,
                gemini_temperature_enabled = 1,
                gemini_max_output_tokens = 4096,
                gemini_max_tokens_enabled = 1
             WHERE id = 1",
            [],
        )
        .unwrap();
        for col in [
            "drafting_mode",
            "drafting_bridge_target",
            "drafting_gemini_model_id",
            "drafting_thinking_level",
            "drafting_temperature",
            "drafting_temperature_enabled",
            "drafting_max_output_tokens",
            "drafting_max_tokens_enabled",
            "estimate_mode",
            "estimate_bridge_target",
            "estimate_decisions_model_id",
            "estimate_gemini_model_id",
            "estimate_thinking_level",
            "estimate_temperature",
            "estimate_temperature_enabled",
            "estimate_max_output_tokens",
            "estimate_max_tokens_enabled",
            "scoring_model_enabled",
            "scoring_mode",
            "scoring_bridge_target",
            "scoring_decisions_model_id",
            "scoring_gemini_model_id",
            "scoring_thinking_level",
            "scoring_temperature",
            "scoring_temperature_enabled",
            "scoring_max_output_tokens",
            "scoring_max_tokens_enabled",
        ] {
            conn.execute(&format!("ALTER TABLE ai_settings DROP COLUMN {col}"), [])
                .unwrap();
        }
        conn.pragma_update(None, "user_version", 32_i64).unwrap();
    }

    // 2. Reopening upgrades v32 -> v33 and copies legacy globals into every per-feature slot.
    let src = DesktopStore::open(&src_path).unwrap();
    let ver: i64 = Connection::open(&src_path)
        .unwrap()
        .query_row("PRAGMA user_version;", [], |r| r.get(0))
        .unwrap();
    assert_eq!(ver, 33);

    let ai = src.get_ai_settings().unwrap();
    assert_eq!(ai.drafting.mode, radar_core::ExecutionMode::DirectApi);
    assert_eq!(ai.drafting.bridge_target, radar_core::BridgeTarget::Chatgpt);
    assert_eq!(ai.drafting.gemini_model_id, "gemini-custom-legacy");
    assert_eq!(ai.drafting.thinking_level, radar_core::ThinkingLevel::High);
    assert!((ai.drafting.temperature.unwrap() - 0.72).abs() < 1e-6);
    assert_eq!(ai.drafting.max_output_tokens, Some(4096));

    assert_eq!(
        ai.estimates.mode,
        radar_core::EstimateExecutionMode::WebBridge
    );
    assert_eq!(
        ai.estimates.bridge_target,
        radar_core::BridgeTarget::Chatgpt
    );
    assert_eq!(
        ai.estimates.decisions_model_id,
        radar_core::DEFAULT_GEMINI_DECISION_MODEL_ID
    );
    assert_eq!(ai.estimates.gemini_model_id, "gemini-custom-legacy");
    assert_eq!(ai.estimates.thinking_level, radar_core::ThinkingLevel::High);
    assert!((ai.estimates.temperature.unwrap() - 0.72).abs() < 1e-6);
    assert_eq!(ai.estimates.max_output_tokens, Some(4096));

    assert!(!ai.scoring.enabled);
    assert_eq!(ai.scoring.bridge_target, radar_core::BridgeTarget::Chatgpt);
    assert_eq!(ai.scoring.gemini_model_id, "gemini-custom-legacy");

    // 3. Changing Drafting does NOT affect Estimates (and vice versa); Scoring stays disabled.
    let mut updated = ai;
    updated.drafting.mode = radar_core::ExecutionMode::WebBridge;
    updated.drafting.bridge_target = radar_core::BridgeTarget::Gemini;
    updated.drafting.gemini_model_id = "gemini-draft-model".into();
    updated.drafting.thinking_level = radar_core::ThinkingLevel::Minimal;
    updated.drafting.temperature = Some(0.2);
    updated.drafting.max_output_tokens = Some(2048);

    updated.estimates.mode = radar_core::EstimateExecutionMode::GeminiDecisions;
    updated.estimates.bridge_target = radar_core::BridgeTarget::Claude;
    updated.estimates.decisions_model_id = "gemini-decision-custom".into();
    updated.estimates.gemini_model_id = "gemini-estimate-fallback".into();
    updated.estimates.thinking_level = radar_core::ThinkingLevel::Medium;
    updated.estimates.temperature = None;
    updated.estimates.max_output_tokens = Some(1024);

    updated.scoring.enabled = true; // normalized back to false
    src.update_ai_settings(&updated).unwrap();

    let reloaded = src.get_ai_settings().unwrap();
    assert_eq!(reloaded.drafting.mode, radar_core::ExecutionMode::WebBridge);
    assert_eq!(
        reloaded.drafting.bridge_target,
        radar_core::BridgeTarget::Gemini
    );
    assert_eq!(reloaded.drafting.gemini_model_id, "gemini-draft-model");
    assert_eq!(
        reloaded.estimates.mode,
        radar_core::EstimateExecutionMode::GeminiDecisions
    );
    assert_eq!(
        reloaded.estimates.bridge_target,
        radar_core::BridgeTarget::Claude
    );
    assert_eq!(
        reloaded.estimates.decisions_model_id,
        "gemini-decision-custom"
    );
    assert_eq!(
        reloaded.estimates.gemini_model_id,
        "gemini-estimate-fallback"
    );
    assert!(!reloaded.scoring.enabled);

    // 4. SettingsExport round-trips independent per-feature model configs.
    let json = src.export_settings_json().unwrap();
    let dst = DesktopStore::open(&dst_path).unwrap();
    let parsed = parse_settings_import_json(json.as_bytes()).unwrap();
    dst.import_settings(&parsed, SettingsImportMode::Replace)
        .unwrap();
    let dst_ai = dst.get_ai_settings().unwrap();
    assert_eq!(dst_ai.drafting, reloaded.drafting);
    assert_eq!(dst_ai.estimates, reloaded.estimates);
    assert!(!dst_ai.scoring.enabled);

    // 5. Legacy JSON export missing the three new fields defaults cleanly.
    let mut legacy_val: serde_json::Value = serde_json::from_str(&json).unwrap();
    legacy_val
        .as_object_mut()
        .unwrap()
        .remove("drafting_model_config");
    legacy_val
        .as_object_mut()
        .unwrap()
        .remove("estimate_model_config");
    legacy_val
        .as_object_mut()
        .unwrap()
        .remove("scoring_model_config");
    let legacy_parsed =
        parse_settings_import_json(&serde_json::to_vec(&legacy_val).unwrap()).unwrap();
    assert_eq!(
        legacy_parsed.drafting_model_config,
        radar_core::DraftingModelConfig::default()
    );
    assert_eq!(
        legacy_parsed.estimate_model_config,
        radar_core::EstimateModelConfig::default()
    );
    assert_eq!(
        legacy_parsed.scoring_model_config,
        radar_core::ScoringModelConfig::default()
    );
}

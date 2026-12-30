use chrono::{Duration, TimeZone, Utc};
use radar_core::{
    DEFAULT_TEMPLATE_MAX_CHARS, DetailFetchStatus, DraftStatus, JobSource, NotificationState,
    Platform, PrefillPricingConfig, ScrapedJob, ServerJob, TemplateMatchReason,
};
use radar_storage::{DesktopStore, QueuePrefillDraftParams, QueuePrefillResult, StorageError};
use rusqlite::Connection;
use tempfile::TempDir;

fn temp_store() -> (TempDir, DesktopStore) {
    let dir = TempDir::new().unwrap();
    let db = dir.path().join("desktop.db");
    let store = DesktopStore::open(&db).unwrap();
    (dir, store)
}

fn insert_job(
    store: &DesktopStore,
    platform: Platform,
    ext_id: &str,
    category: Option<&str>,
) -> i64 {
    let now = Utc.with_ymd_and_hms(2026, 12, 25, 10, 0, 0).unwrap();
    let job = ScrapedJob {
        platform,
        external_id: ext_id.into(),
        title: format!("Job {ext_id}"),
        description: "Test job description".into(),
        url: format!("https://{}.com/project/{ext_id}", platform.as_str()),
        budget_min: Some(120.0),
        budget_max: Some(300.0),
        currency: Some("USD".into()),
        budget_raw: Some("$120 - $300".into()),
        category: category.map(ToOwned::to_owned),
        skills: vec!["Rust".into()],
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
        posted_at: Some(now),
        posted_raw: None,
        scraped_at: now,
    };
    let sj = ServerJob {
        seq_id: ext_id.parse().unwrap_or(1),
        job,
        detail_status: DetailFetchStatus::Ready,
        detail_fetched_at: None,
        detail_last_attempt_at: None,
        detail_error: None,
    };
    let (saved, _) = store
        .upsert_server_job(&sj, JobSource::Server, &[], NotificationState::NotMatched)
        .unwrap();
    saved.id
}

#[test]
fn v10_to_v11_migration_backfills_normalized_categories_and_creates_partial_unique_indexes() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("legacy_v10.db");

    // Create a genuine v10-shaped database via DesktopStore, then downgrade to v10 without the new columns.
    {
        let _store = DesktopStore::open(&db_path).unwrap();
    }
    let conn = Connection::open(&db_path).unwrap();
    conn.execute_batch(
        "DROP INDEX IF EXISTS idx_default_templates_single_default;
         DROP INDEX IF EXISTS idx_default_templates_normalized_category;
         DROP TABLE default_templates;
         CREATE TABLE default_templates (
             id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL UNIQUE,
             category TEXT, body TEXT NOT NULL, updated_at TEXT NOT NULL
         );
         INSERT INTO default_templates (name, category, body, updated_at) VALUES
             ('Dev AR', 'برمجة، تطوير المواقع والتطبيقات', 'مرحباً', '2026-12-25T10:00:00Z'),
             ('Blank Cat', '   ', 'Hello', '2026-12-25T10:00:00Z'),
             ('Custom', 'Data، Mining', 'Hi', '2026-12-25T10:00:00Z');
         PRAGMA user_version = 10;",
    )
    .unwrap();
    drop(conn);

    let store = DesktopStore::open(&db_path).unwrap();
    let list = store.list_default_templates().unwrap();
    assert_eq!(list.len(), 3);
    let dev = list.iter().find(|t| t.name == "Dev AR").unwrap();
    assert_eq!(
        dev.normalized_category.as_deref(),
        Some("programming_development")
    );
    let blank = list.iter().find(|t| t.name == "Blank Cat").unwrap();
    assert_eq!(blank.normalized_category, None);
    let custom = list.iter().find(|t| t.name == "Custom").unwrap();
    assert_eq!(custom.normalized_category.as_deref(), Some("data, mining"));

    let verify = Connection::open(&db_path).unwrap();
    let version: i64 = verify
        .query_row("PRAGMA user_version;", [], |r| r.get(0))
        .unwrap();
    assert!(version >= 13, "expected user_version >= 13, got {version}");
    for idx in [
        "idx_default_templates_single_default",
        "idx_default_templates_normalized_category",
        "idx_drafts_request_id",
        "idx_drafts_queued_job",
    ] {
        let found: Option<String> = verify
            .query_row(
                "SELECT name FROM sqlite_master WHERE type='index' AND name=?1",
                [idx],
                |r| r.get(0),
            )
            .ok();
        assert!(found.is_some(), "missing partial unique index {idx}");
    }
}

#[test]
fn template_crud_auto_default_uniqueness_resolution_and_delete_behavior() {
    let (_dir, store) = temp_store();

    // First template auto-becomes default even when is_default=false.
    let t1 = store
        .create_default_template("General", None, "Hello {title}", false)
        .unwrap();
    assert!(t1.is_default);
    assert_eq!(t1.body, "Hello {title}"); // no interpolation

    // Second template with Arabic category does not displace default.
    let t2 = store
        .create_default_template(
            "Dev",
            Some("برمجة، تطوير المواقع والتطبيقات"),
            "أهلاً، سأنفذ المشروع.",
            false,
        )
        .unwrap();
    assert!(!t2.is_default);
    assert_eq!(
        t2.normalized_category.as_deref(),
        Some("programming_development")
    );

    // Duplicate normalized category across English/Arabic variants is rejected.
    let dup = store.create_default_template("Dev EN", Some("Programming, Web & Apps"), "Hi", false);
    assert!(matches!(dup, Err(StorageError::Validation(_))));

    // Unicode scalar count validation (16,000 accepted, 16,001 rejected).
    let ok_body = "م".repeat(DEFAULT_TEMPLATE_MAX_CHARS);
    assert!(
        store
            .create_default_template("Exact Max", None, &ok_body, false)
            .is_ok()
    );
    let too_long = "م".repeat(DEFAULT_TEMPLATE_MAX_CHARS + 1);
    assert!(matches!(
        store.create_default_template("Too Long", None, &too_long, false),
        Err(StorageError::Validation(_))
    ));

    // Resolution: Khamsat Arabic dev label matches t2; unknown falls back to t1.
    let resolved_dev = store
        .resolve_default_template_for_job(Platform::Khamsat, Some("برمجه وتطوير"))
        .unwrap()
        .unwrap();
    assert_eq!(resolved_dev.template.id, t2.id);
    assert_eq!(resolved_dev.reason, TemplateMatchReason::CategoryMatch);

    let resolved_fallback = store
        .resolve_default_template_for_job(Platform::Mostaql, Some("أعمال"))
        .unwrap()
        .unwrap();
    assert_eq!(resolved_fallback.template.id, t1.id);
    assert_eq!(resolved_fallback.reason, TemplateMatchReason::GlobalDefault);

    // Switching default clears previous default cleanly.
    store.set_default_template(t2.id).unwrap();
    assert!(
        store
            .get_default_template(t2.id)
            .unwrap()
            .unwrap()
            .is_default
    );
    assert!(
        !store
            .get_default_template(t1.id)
            .unwrap()
            .unwrap()
            .is_default
    );

    // Queue a draft referencing t2, then delete t2: zero defaults remain and template_id becomes NULL.
    let job_id = insert_job(
        &store,
        Platform::Mostaql,
        "777",
        Some("برمجة، تطوير المواقع والتطبيقات"),
    );
    let now = Utc.with_ymd_and_hms(2026, 12, 25, 11, 0, 0).unwrap();
    let QueuePrefillResult::Queued(draft) = store
        .queue_prefill_draft(QueuePrefillDraftParams {
            job_id,
            platform: Platform::Mostaql,
            external_job_id: "777".into(),
            template_id: Some(t2.id),
            proposal_text: t2.body.clone(),
            suggested_bid: Some(120.0),
            suggested_days: Some(9),
            currency: Some("USD".into()),
            request_id: "req-del-tpl".into(),
            now,
            expires_at: now + Duration::seconds(300),
            allow_overwrite_user_edited: false,
            mark_job_read: true,
        })
        .unwrap()
    else {
        panic!("expected queued draft");
    };
    assert_eq!(draft.template_id, Some(t2.id));
    assert_eq!(draft.suggested_days, Some(9));

    store.delete_default_template(t2.id).unwrap();
    let remaining = store.list_default_templates().unwrap();
    assert!(remaining.iter().all(|t| !t.is_default));
    let drafts = store.list_drafts_for_job(job_id).unwrap();
    assert_eq!(drafts[0].template_id, None);
    assert!(
        store
            .resolve_default_template_for_job(Platform::Mostaql, None)
            .unwrap()
            .is_none()
    );
}

#[test]
fn begin_immediate_supersede_respects_user_edited_leaves_is_applied_and_guards_terminals() {
    let (_dir, store) = temp_store();
    let job_id = insert_job(&store, Platform::Mostaql, "901", None);
    let t0 = Utc.with_ymd_and_hms(2026, 12, 25, 12, 0, 0).unwrap();

    // First queue marks job read while leaving is_applied false.
    let QueuePrefillResult::Queued(d1) = store
        .queue_prefill_draft(QueuePrefillDraftParams {
            job_id,
            platform: Platform::Mostaql,
            external_job_id: "901".into(),
            template_id: None,
            proposal_text: "First text".into(),
            suggested_bid: Some(120.0),
            suggested_days: Some(9),
            currency: Some("USD".into()),
            request_id: "req-1".into(),
            now: t0,
            expires_at: t0 + Duration::seconds(300),
            allow_overwrite_user_edited: false,
            mark_job_read: true,
        })
        .unwrap()
    else {
        panic!("expected queued");
    };
    let job = store.get_job_by_id(job_id).unwrap().unwrap();
    assert!(job.is_read);
    assert!(!job.is_applied);

    // Second queue supersedes d1 atomically.
    let t1 = t0 + Duration::seconds(20);
    let QueuePrefillResult::Queued(d2) = store
        .queue_prefill_draft(QueuePrefillDraftParams {
            job_id,
            platform: Platform::Mostaql,
            external_job_id: "901".into(),
            template_id: None,
            proposal_text: "Second text".into(),
            suggested_bid: Some(120.0),
            suggested_days: Some(9),
            currency: Some("USD".into()),
            request_id: "req-2".into(),
            now: t1,
            expires_at: t1 + Duration::seconds(300),
            allow_overwrite_user_edited: false,
            mark_job_read: true,
        })
        .unwrap()
    else {
        panic!("expected queued");
    };
    let all = store.list_drafts_for_job(job_id).unwrap();
    assert_eq!(
        all.iter().find(|d| d.id == d1.id).unwrap().status,
        DraftStatus::Superseded
    );
    assert_eq!(
        all.iter().find(|d| d.id == d2.id).unwrap().status,
        DraftStatus::Queued
    );

    // Late callback for superseded req-1 must NOT overwrite status.
    assert!(
        !store
            .apply_prefill_outcome(
                "req-1",
                DraftStatus::Prefilled,
                None,
                t1 + Duration::seconds(5)
            )
            .unwrap()
    );
    let all = store.list_drafts_for_job(job_id).unwrap();
    assert_eq!(
        all.iter().find(|d| d.id == d1.id).unwrap().status,
        DraftStatus::Superseded
    );

    // Mark d2 as user_edited = 1; re-queue without confirmation must block.
    let mut edited = d2.clone();
    edited.user_edited = true;
    edited.draft_text = "My hand-tuned draft".into();
    store.update_draft(&edited).unwrap();

    let blocked = store
        .queue_prefill_draft(QueuePrefillDraftParams {
            job_id,
            platform: Platform::Mostaql,
            external_job_id: "901".into(),
            template_id: None,
            proposal_text: "Overwrite text".into(),
            suggested_bid: Some(120.0),
            suggested_days: Some(9),
            currency: Some("USD".into()),
            request_id: "req-3".into(),
            now: t1 + Duration::seconds(30),
            expires_at: t1 + Duration::seconds(330),
            allow_overwrite_user_edited: false,
            mark_job_read: true,
        })
        .unwrap();
    assert!(matches!(blocked, QueuePrefillResult::BlockedByUserEdit(prev) if prev.id == d2.id));

    // Lazy expiry transitions overdue queued drafts strictly using whole-second UTC Z comparison.
    let t_after_ttl = t1 + Duration::seconds(301);
    let expired_count = store.expire_overdue_queued_drafts(t_after_ttl).unwrap();
    assert_eq!(expired_count, 1);
    assert!(
        !store
            .apply_prefill_outcome("req-2", DraftStatus::Prefilled, None, t_after_ttl)
            .unwrap()
    );
    let all = store.list_drafts_for_job(job_id).unwrap();
    assert_eq!(
        all.iter().find(|d| d.id == d2.id).unwrap().status,
        DraftStatus::Expired
    );
}

#[test]
fn v11_to_v13_prefill_settings_defaults_migration_and_clamping() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("legacy_v11.db");
    {
        let _store = DesktopStore::open(&db_path).unwrap();
    }
    let conn = Connection::open(&db_path).unwrap();
    conn.execute_batch(
        "DROP TABLE IF EXISTS prefill_settings;
         PRAGMA user_version = 11;",
    )
    .unwrap();
    drop(conn);

    // Migrated DB starts at defaults (0, 0) and advances to user_version >= 13.
    let store = DesktopStore::open(&db_path).unwrap();
    assert_eq!(
        store.get_prefill_settings().unwrap(),
        PrefillPricingConfig {
            price_position_pct: 0,
            extra_days: 0,
        }
    );
    let verify = Connection::open(&db_path).unwrap();
    let version: i64 = verify
        .query_row("PRAGMA user_version;", [], |r| r.get(0))
        .unwrap();
    assert!(version >= 13, "expected user_version >= 13, got {version}");

    // Clamping on save.
    let saved = store
        .set_prefill_settings(PrefillPricingConfig {
            price_position_pct: 180,
            extra_days: 200,
        })
        .unwrap();
    assert_eq!(saved.price_position_pct, 100);
    assert_eq!(saved.extra_days, 90);
    assert_eq!(store.get_prefill_settings().unwrap(), saved);

    // Clamping on load if raw out-of-range values were written directly to SQLite.
    verify
        .execute(
            "UPDATE prefill_settings SET price_position_pct = -15, extra_days = 999 WHERE id = 1",
            [],
        )
        .unwrap();
    assert_eq!(
        store.get_prefill_settings().unwrap(),
        PrefillPricingConfig {
            price_position_pct: 0,
            extra_days: 90,
        }
    );
    drop(verify);
    drop(store);

    // Simulate a live v12 DB with `quick_apply_settings` and `drafts.execution_mode = 'quick_apply'`.
    let conn = Connection::open(&db_path).unwrap();
    conn.execute_batch(
        "ALTER TABLE prefill_settings RENAME TO quick_apply_settings;
         UPDATE quick_apply_settings SET price_position_pct = 50, extra_days = 3 WHERE id = 1;
         INSERT INTO drafts (platform, external_job_id, draft_text, execution_mode, status, created_at, updated_at)
         VALUES ('mostaql', '123', 'Legacy draft', 'quick_apply', 'prefilled', '2026-12-25T10:00:00Z', '2026-12-25T10:00:00Z');
         PRAGMA user_version = 12;",
    )
    .unwrap();
    drop(conn);

    let migrated = DesktopStore::open(&db_path).unwrap();
    assert_eq!(
        migrated.get_prefill_settings().unwrap(),
        PrefillPricingConfig {
            price_position_pct: 50,
            extra_days: 3,
        }
    );
    let check = Connection::open(&db_path).unwrap();
    let mode: String = check
        .query_row(
            "SELECT execution_mode FROM drafts WHERE external_job_id = '123'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(mode, "prefill");
}

#[test]
fn notification_proposal_lookup_honors_status_job_id_and_template_priority() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("desktop.db");
    let store = DesktopStore::open(&db_path).unwrap();

    let job_id = insert_job(
        &store,
        Platform::Mostaql,
        "901",
        Some("برمجة، تطوير المواقع والتطبيقات"),
    );
    let job = store.get_job_by_id(job_id).unwrap().unwrap();

    // 1. Empty DB returns no reusable draft and no default template.
    assert!(store.find_reusable_draft_for_job(&job).unwrap().is_none());
    assert!(
        store
            .resolve_apply_settings_for_job(&job)
            .unwrap()
            .default_template
            .is_none()
    );

    // 2. Global default template used when no draft or category template matches.
    let global_tpl = store
        .create_default_template("Global", None, "Global fallback body", true)
        .unwrap();
    let resolved = store.resolve_apply_settings_for_job(&job).unwrap();
    assert_eq!(
        resolved.default_template.as_ref().map(|r| r.value.id),
        Some(global_tpl.id)
    );
    assert_eq!(
        resolved
            .default_template
            .as_ref()
            .map(|r| r.value.body.as_str()),
        Some("Global fallback body")
    );

    // 3. Unrelated category template does not shadow global default; matching normalized category wins.
    let _unrelated = store
        .create_default_template("Design", Some("تصميم"), "Design body", false)
        .unwrap();
    let resolved_still_global = store.resolve_apply_settings_for_job(&job).unwrap();
    assert_eq!(
        resolved_still_global
            .default_template
            .as_ref()
            .map(|r| r.value.id),
        Some(global_tpl.id)
    );

    let dev_tpl = store
        .create_default_template(
            "Dev",
            Some("برمجة، تطوير المواقع والتطبيقات"),
            "Dev category body",
            false,
        )
        .unwrap();
    let resolved_cat = store.resolve_apply_settings_for_job(&job).unwrap();
    assert_eq!(
        resolved_cat.default_template.as_ref().map(|r| r.value.id),
        Some(dev_tpl.id)
    );
    assert_eq!(
        resolved_cat
            .default_template
            .as_ref()
            .map(|r| r.value.body.as_str()),
        Some("Dev category body")
    );

    // Blank body in default_templates is ignored (simulate legacy direct SQLite row).
    let conn = Connection::open(&db_path).unwrap();
    conn.execute(
        "UPDATE default_templates SET body = '   ' WHERE id = ?1",
        [dev_tpl.id],
    )
    .unwrap();
    let resolved_after_blank_cat = store.resolve_apply_settings_for_job(&job).unwrap();
    assert_eq!(
        resolved_after_blank_cat
            .default_template
            .as_ref()
            .map(|r| r.value.id),
        Some(global_tpl.id)
    );

    // 4. Draft lookup priority: queued -> final -> draft; within same status job_id beats external_job_id;
    //    blank draft_text is skipped.
    let insert_draft =
        |j_id: Option<i64>, ext_id: &str, status: &str, body: &str, updated_at: &str| -> i64 {
            conn.execute(
                "INSERT INTO drafts (
                job_id, platform, external_job_id, draft_text, status, created_at, updated_at
             ) VALUES (?1, 'mostaql', ?2, ?3, ?4, ?5, ?5)",
                rusqlite::params![j_id, ext_id, body, status, updated_at],
            )
            .unwrap();
            conn.last_insert_rowid()
        };

    // Blank queued draft must be ignored.
    insert_draft(
        Some(job_id),
        "901",
        "queued",
        "   \n  ",
        "2026-12-25T10:10:00Z",
    );
    assert!(store.find_reusable_draft_for_job(&job).unwrap().is_none());

    // Draft by external id is found.
    let draft_ext = insert_draft(
        None,
        "901",
        "draft",
        "Draft by external id",
        "2026-12-25T10:01:00Z",
    );
    assert_eq!(
        store
            .find_reusable_draft_for_job(&job)
            .unwrap()
            .map(|d| d.id),
        Some(draft_ext)
    );

    // Within same status (`draft`), job_id match beats newer external_job_id match.
    let draft_job = insert_draft(
        Some(job_id),
        "901",
        "draft",
        "Draft by job id",
        "2026-12-25T10:00:00Z",
    );
    assert_eq!(
        store
            .find_reusable_draft_for_job(&job)
            .unwrap()
            .map(|d| d.id),
        Some(draft_job)
    );

    // `final` beats `draft` even when matched by external_job_id and older.
    let final_ext = insert_draft(
        None,
        "901",
        "final",
        "Final by external id",
        "2026-12-25T09:50:00Z",
    );
    assert_eq!(
        store
            .find_reusable_draft_for_job(&job)
            .unwrap()
            .map(|d| d.id),
        Some(final_ext)
    );

    // `final` matched by job_id beats `final` matched by external_job_id.
    let final_job = insert_draft(
        Some(job_id),
        "901",
        "final",
        "Final by job id",
        "2026-12-25T09:40:00Z",
    );
    assert_eq!(
        store
            .find_reusable_draft_for_job(&job)
            .unwrap()
            .map(|d| d.id),
        Some(final_job)
    );

    // `queued` beats `final` even when matched by external_job_id and older.
    let queued_ext = insert_draft(
        None,
        "901",
        "queued",
        "Queued by external id",
        "2026-12-25T09:30:00Z",
    );
    assert_eq!(
        store
            .find_reusable_draft_for_job(&job)
            .unwrap()
            .map(|d| d.id),
        Some(queued_ext)
    );

    // Non-blank `queued` matched by job_id wins above all (replace the blank queued row).
    conn.execute(
        "DELETE FROM drafts WHERE job_id = ?1 AND status = 'queued'",
        [job_id],
    )
    .unwrap();
    let queued_job = insert_draft(
        Some(job_id),
        "901",
        "queued",
        "Queued by job id",
        "2026-12-25T09:20:00Z",
    );
    let found = store.find_reusable_draft_for_job(&job).unwrap().unwrap();
    assert_eq!(found.id, queued_job);
    assert_eq!(found.draft_text, "Queued by job id");
}

#[test]
fn historical_duration_aggregation_combines_won_proposals_and_completed_kafiil_with_dedup() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("hist_dur.db");
    let store = DesktopStore::open(&db_path).unwrap();
    let now = Utc.with_ymd_and_hms(2026, 12, 25, 12, 0, 0).unwrap();

    // Helper to insert a Kafiil job with explicit status, agreed price & agreed duration.
    let insert_kafiil = |ext_id: &str,
                         cat: Option<&str>,
                         status: radar_core::ProjectStatus,
                         agreed_price: Option<f64>,
                         agreed_days: Option<u32>,
                         bmin: Option<f64>,
                         bmax: Option<f64>| {
        let sj = ServerJob {
            seq_id: ext_id.parse().unwrap_or(1),
            job: ScrapedJob {
                platform: Platform::Kafiil,
                external_id: ext_id.into(),
                title: format!("Kafiil {ext_id}"),
                description: "Test".into(),
                url: format!("https://kafiil.com/project/{ext_id}"),
                budget_min: bmin,
                budget_max: bmax,
                currency: Some("USD".into()),
                budget_raw: None,
                category: cat.map(ToOwned::to_owned),
                skills: vec![],
                offers_count: None,
                offers_count_is_lower_bound: false,
                project_type: Some(radar_core::ProjectType::Fixed),
                renew_every: None,
                renew_raw: None,
                duration_raw: None,
                duration_days: None,
                project_status: Some(status),
                client_metrics_json: None,
                attachments_json: None,
                last_activity_at: None,
                agreed_price,
                agreed_duration_days: agreed_days,
                views_count: None,
                work_started_at: None,
                completed_at: None,
                category_id: None,
                posted_at: Some(now),
                posted_raw: None,
                scraped_at: now,
            },
            detail_status: DetailFetchStatus::Ready,
            detail_fetched_at: None,
            detail_last_attempt_at: None,
            detail_error: None,
        };
        store
            .upsert_server_job(&sj, JobSource::Server, &[], NotificationState::NotMatched)
            .unwrap()
            .0
            .id
    };

    // 1. Completed Kafiil job with agreed_duration_days = 8, agreed_price = $300 ($250-$499 band).
    let kf1_id = insert_kafiil(
        "5001",
        Some("برمجه وتطوير"),
        radar_core::ProjectStatus::Completed,
        Some(300.0),
        Some(8),
        Some(200.0),
        Some(500.0),
    );
    // 2. Completed Kafiil job with agreed_duration_days = 12, agreed_price = $400 ($250-$499 band).
    let _kf2_id = insert_kafiil(
        "5002",
        Some("Programming, Web & Apps"),
        radar_core::ProjectStatus::Completed,
        Some(400.0),
        Some(12),
        Some(250.0),
        Some(450.0),
    );
    // 3. In-progress Kafiil job must NOT be counted as completed Kafiil agreed duration.
    let _kf_inprog = insert_kafiil(
        "5003",
        Some("programming_development"),
        radar_core::ProjectStatus::InProgress,
        Some(350.0),
        Some(99),
        Some(300.0),
        Some(400.0),
    );
    // 4. Completed Kafiil job in a different budget band ($50-$99) must not skew $250-$499.
    let _kf_cheap = insert_kafiil(
        "5004",
        Some("programming_development"),
        radar_core::ProjectStatus::Completed,
        Some(75.0),
        Some(2),
        Some(50.0),
        Some(100.0),
    );

    let conn = Connection::open(&db_path).unwrap();
    let insert_proposal = |job_id: Option<i64>,
                           platform: &str,
                           ext_job: &str,
                           status: &str,
                           outcome: Option<&str>,
                           bid: Option<f64>,
                           days: Option<u32>,
                           cat: Option<&str>| {
        conn.execute(
            "INSERT INTO proposals (
                job_id, platform, external_job_id, external_bid_id, source,
                project_title, project_url, status, bid_amount, currency,
                duration_days, body, category, outcome, created_at, updated_at
             ) VALUES (
                ?1, ?2, ?3, ?4, 'manual',
                ?5, ?6, ?7, ?8, 'USD',
                ?9, 'Proposal text', ?10, ?11, '2026-12-25T12:00:00Z', '2026-12-25T12:00:00Z'
             )",
            rusqlite::params![
                job_id,
                platform,
                ext_job,
                format!("bid-{ext_job}"),
                format!("Proj {ext_job}"),
                format!("https://{platform}.com/project/{ext_job}"),
                status,
                bid,
                days.map(i64::from),
                cat,
                outcome,
            ],
        )
        .unwrap();
    };

    // 5. Won proposal linked to kf1_id -> must DEDUPLICATE against kf1_id so it counts ONCE!
    // Category is NULL on the proposal and inherited from linked job kf1_id.
    insert_proposal(
        Some(kf1_id),
        "kafiil",
        "5001",
        "completed",
        Some("won"),
        Some(300.0),
        Some(8),
        None,
    );

    // Lost and pending proposals must be excluded.
    insert_proposal(
        None,
        "mostaql",
        "8001",
        "excluded",
        Some("lost"),
        Some(300.0),
        Some(1),
        Some("programming_development"),
    );
    insert_proposal(
        None,
        "mostaql",
        "8002",
        "pending",
        None,
        Some(300.0),
        Some(1),
        Some("programming_development"),
    );

    // Target job: missing duration, Arabic category, $250-$450 USD (band $250-$499).
    let target_job = ScrapedJob {
        platform: Platform::Mostaql,
        external_id: "target-1".into(),
        title: "Need Rust backend".into(),
        description: "Build API".into(),
        url: "https://mostaql.com/project/9999".into(),
        budget_min: Some(250.0),
        budget_max: Some(450.0),
        currency: Some("USD".into()),
        budget_raw: Some("$250 - $450".into()),
        category: Some("برمجة، تطوير المواقع والتطبيقات".into()),
        skills: vec!["Rust".into()],
        offers_count: Some(2),
        offers_count_is_lower_bound: false,
        project_type: Some(radar_core::ProjectType::Fixed),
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
        posted_at: Some(now),
        posted_raw: None,
        scraped_at: now,
    };

    // Only 2 deduplicated matching samples so far (kf1 won proposal = 8, kf2 completed Kafiil = 12) -> None.
    assert!(
        store
            .estimate_historical_duration_for_job(&target_job)
            .unwrap()
            .is_none()
    );

    // Add 3rd matching won proposal (in_progress with NULL outcome -> inferred won, duration = 20).
    insert_proposal(
        None,
        "nafezly",
        "9001",
        "in_progress",
        None,
        Some(320.0),
        Some(20),
        Some("Programming, Web & Apps"),
    );

    // Now 3 deduplicated matching samples: [8, 12, 20] -> median = 12!
    let stats = store
        .estimate_historical_duration_for_job(&target_job)
        .unwrap()
        .expect("expected historical duration stats");
    assert_eq!(stats.sample_count, 3);
    assert_eq!(stats.won_proposals_count, 2);
    assert_eq!(stats.completed_kafiil_count, 1);
    assert_eq!(stats.median_days, 12);
    assert_eq!(stats.budget_band, Some(radar_core::BudgetBand::Usd250To499));
}

#[test]
fn v28_to_v30_migration_persists_estimate_mode_confidence_score_and_cascade_delete() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("v30_estimates.db");
    let store = DesktopStore::open(&db_path).unwrap();

    // Default estimate mode is GeminiDecisions and persists independently from drafting mode.
    let mut ai = store.get_ai_settings().unwrap();
    assert_eq!(ai.drafting.mode, radar_core::ExecutionMode::WebBridge);
    assert_eq!(
        ai.estimates.mode,
        radar_core::EstimateExecutionMode::GeminiDecisions
    );
    for mode in radar_core::EstimateExecutionMode::ALL {
        ai.estimates.mode = mode;
        store.update_ai_settings(&ai).unwrap();
        let reloaded = store.get_ai_settings().unwrap();
        assert_eq!(reloaded.estimates.mode, mode);
    }

    // Upsert, list, update, and cascade-delete job_estimates with numeric confidence_score.
    let job_id = insert_job(&store, Platform::Khamsat, "7001", Some("تسويق رقمي"));
    let now = Utc.with_ymd_and_hms(2026, 12, 28, 12, 0, 0).unwrap();
    let est = radar_core::JobOfferEstimate {
        job_id,
        delivery_days: Some(7),
        bid_min_usd: Some(25),
        bid_max_usd: Some(60),
        rationale: "Small campaign across targeted channels.".into(),
        confidence: radar_core::DeliveryEstimateConfidence::Medium,
        confidence_score: Some(74),
        estimated_at: now,
    };
    store.upsert_job_estimate(&est).unwrap();
    assert_eq!(store.get_job_estimate(job_id).unwrap(), Some(est.clone()));
    assert_eq!(store.list_job_estimates().unwrap().get(&job_id), Some(&est));

    // Delete estimate explicitly works.
    assert!(store.delete_job_estimate(job_id).unwrap());
    assert!(store.get_job_estimate(job_id).unwrap().is_none());

    // Re-insert and delete the job row -> ON DELETE CASCADE cleans up job_estimates.
    store.upsert_job_estimate(&est).unwrap();
    let conn = Connection::open(&db_path).unwrap();
    conn.execute("PRAGMA foreign_keys = ON;", []).unwrap();
    conn.execute("DELETE FROM jobs WHERE id = ?1", [job_id])
        .unwrap();
    drop(conn);
    assert!(store.get_job_estimate(job_id).unwrap().is_none());
}

#[test]
fn reopening_existing_v28_db_upgrades_ai_settings_and_job_estimates_without_error() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("legacy_v28.db");

    // Seed a database, then downgrade it to the exact v28 shape (missing estimate_execution_mode
    // and job_estimates, with PRAGMA user_version = 28) to regress the fast-path version bug.
    {
        let _seed = DesktopStore::open(&db_path).unwrap();
    }
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "DROP TABLE IF EXISTS job_estimates;
             ALTER TABLE ai_settings DROP COLUMN estimate_execution_mode;
             PRAGMA user_version = 28;",
        )
        .unwrap();
    }

    let reopened = DesktopStore::open(&db_path).unwrap();
    let conn = Connection::open(&db_path).unwrap();
    let legacy_est_mode: String = conn
        .query_row(
            "SELECT estimate_execution_mode FROM ai_settings WHERE id = 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(legacy_est_mode, "gemini_decisions");
    drop(conn);
    let mut ai = reopened.get_ai_settings().unwrap();
    assert_eq!(
        ai.estimates.mode,
        radar_core::EstimateExecutionMode::GeminiDecisions
    );
    ai.estimates.mode = radar_core::EstimateExecutionMode::WebBridge;
    reopened.update_ai_settings(&ai).unwrap();
    assert_eq!(
        reopened.get_ai_settings().unwrap().estimates.mode,
        radar_core::EstimateExecutionMode::WebBridge
    );
    let job_id = insert_job(&reopened, Platform::Mostaql, "7099", None);
    let est = radar_core::JobOfferEstimate {
        job_id,
        delivery_days: Some(5),
        bid_min_usd: Some(50),
        bid_max_usd: Some(100),
        rationale: "Upgraded cleanly from v28.".into(),
        confidence: radar_core::DeliveryEstimateConfidence::High,
        confidence_score: Some(82),
        estimated_at: Utc.with_ymd_and_hms(2026, 12, 28, 13, 0, 0).unwrap(),
    };
    reopened.upsert_job_estimate(&est).unwrap();
    assert_eq!(reopened.get_job_estimate(job_id).unwrap(), Some(est));
}

#[test]
fn observed_platform_price_stats_aggregates_local_jobs_and_won_proposals() {
    let dir = TempDir::new().unwrap();
    let store = DesktopStore::open(dir.path().join("observed_prices.db")).unwrap();
    let now = Utc.with_ymd_and_hms(2026, 12, 28, 12, 0, 0).unwrap();

    for (idx, (lo, hi)) in [
        (50.0, 100.0),
        (100.0, 250.0),
        (250.0, 500.0),
        (150.0, 250.0),
    ]
    .into_iter()
    .enumerate()
    {
        let job = ScrapedJob {
            platform: Platform::Mostaql,
            external_id: format!("m-{idx}"),
            title: format!("Project {idx}"),
            description: "Build web app".into(),
            url: format!("https://mostaql.com/project/{idx}"),
            budget_min: Some(lo),
            budget_max: Some(hi),
            currency: Some("USD".into()),
            budget_raw: None,
            category: Some("برمجة، تطوير المواقع والتطبيقات".into()),
            skills: vec![],
            offers_count: None,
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
            posted_at: Some(now),
            posted_raw: None,
            scraped_at: now,
        };
        store
            .insert_incoming_job(
                &job,
                JobSource::Server,
                None,
                &[],
                NotificationState::NotMatched,
            )
            .unwrap();
    }

    let target = ScrapedJob {
        platform: Platform::Mostaql,
        external_id: "m-target".into(),
        title: "Flutter MVP".into(),
        description: "Simple app".into(),
        url: "https://mostaql.com/project/target".into(),
        budget_min: None,
        budget_max: None,
        currency: None,
        budget_raw: None,
        category: Some("برمجة، تطوير المواقع والتطبيقات".into()),
        skills: vec![],
        offers_count: None,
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
        posted_at: Some(now),
        posted_raw: None,
        scraped_at: now,
    };

    let stats = store
        .observe_platform_price_stats_for_job(&target)
        .unwrap()
        .expect("expected observed price stats");
    assert_eq!(stats.sample_count, 4);
    assert!(stats.same_platform);
    assert_eq!(stats.p25_usd, 175);
    assert_eq!(stats.median_usd, 200);
    assert_eq!(stats.p75_usd, 200);
}

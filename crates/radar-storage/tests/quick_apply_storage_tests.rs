use chrono::{Duration, TimeZone, Utc};
use radar_core::{
    DEFAULT_TEMPLATE_MAX_CHARS, DetailFetchStatus, DraftStatus, JobSource, NotificationState,
    Platform, QuickApplyPricingConfig, ScrapedJob, ServerJob, TemplateMatchReason,
};
use radar_storage::{
    DesktopStore, QueueQuickApplyDraftParams, QueueQuickApplyResult, StorageError,
};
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
        project_type: None,
        renew_every: None,
        renew_raw: None,
        duration_raw: None,
        duration_days: None,
        project_status: None,
        client_metrics_json: None,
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
    assert_eq!(version, 12);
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
    let QueueQuickApplyResult::Queued(draft) = store
        .queue_quick_apply_draft(QueueQuickApplyDraftParams {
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
    let QueueQuickApplyResult::Queued(d1) = store
        .queue_quick_apply_draft(QueueQuickApplyDraftParams {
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
    let QueueQuickApplyResult::Queued(d2) = store
        .queue_quick_apply_draft(QueueQuickApplyDraftParams {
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
            .apply_quick_apply_outcome(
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
        .queue_quick_apply_draft(QueueQuickApplyDraftParams {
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
    assert!(matches!(blocked, QueueQuickApplyResult::BlockedByUserEdit(prev) if prev.id == d2.id));

    // Lazy expiry transitions overdue queued drafts strictly using whole-second UTC Z comparison.
    let t_after_ttl = t1 + Duration::seconds(301);
    let expired_count = store.expire_overdue_queued_drafts(t_after_ttl).unwrap();
    assert_eq!(expired_count, 1);
    assert!(
        !store
            .apply_quick_apply_outcome("req-2", DraftStatus::Prefilled, None, t_after_ttl)
            .unwrap()
    );
    let all = store.list_drafts_for_job(job_id).unwrap();
    assert_eq!(
        all.iter().find(|d| d.id == d2.id).unwrap().status,
        DraftStatus::Expired
    );
}

#[test]
fn v11_to_v12_quick_apply_settings_defaults_and_clamping() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("legacy_v11.db");
    {
        let _store = DesktopStore::open(&db_path).unwrap();
    }
    let conn = Connection::open(&db_path).unwrap();
    conn.execute_batch(
        "DROP TABLE IF EXISTS quick_apply_settings;
         PRAGMA user_version = 11;",
    )
    .unwrap();
    drop(conn);

    // Migrated DB starts at defaults (0, 0) and advances to user_version = 12.
    let store = DesktopStore::open(&db_path).unwrap();
    assert_eq!(
        store.get_quick_apply_settings().unwrap(),
        QuickApplyPricingConfig {
            price_position_pct: 0,
            extra_days: 0,
        }
    );
    let verify = Connection::open(&db_path).unwrap();
    let version: i64 = verify
        .query_row("PRAGMA user_version;", [], |r| r.get(0))
        .unwrap();
    assert_eq!(version, 12);

    // Clamping on save.
    let saved = store
        .set_quick_apply_settings(QuickApplyPricingConfig {
            price_position_pct: 180,
            extra_days: 200,
        })
        .unwrap();
    assert_eq!(saved.price_position_pct, 100);
    assert_eq!(saved.extra_days, 90);
    assert_eq!(store.get_quick_apply_settings().unwrap(), saved);

    // Clamping on load if raw out-of-range values were written directly to SQLite.
    verify
        .execute(
            "UPDATE quick_apply_settings SET price_position_pct = -15, extra_days = 999 WHERE id = 1",
            [],
        )
        .unwrap();
    assert_eq!(
        store.get_quick_apply_settings().unwrap(),
        QuickApplyPricingConfig {
            price_position_pct: 0,
            extra_days: 90,
        }
    );
}

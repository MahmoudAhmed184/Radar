use chrono::{DateTime, Duration, TimeZone, Utc};
use radar_core::{
    ClientMetrics, JobSource, MetricValue, NotificationState, Platform, ProjectStatus,
    ProposalOutcome, ProposalStatus, ProposalSyncOutcome, ProposalSyncPayload, ScrapedJob,
    SyncedProposal, TrackStopReason, TrackedJob, TrackedSnapshot, TrackingState,
};
use radar_storage::{
    CURRENT_DESKTOP_SCHEMA_VERSION, DesktopStore, PriorHireState, normalize_title_for_repost,
    title_repost_similarity,
};
use rusqlite::{Connection, params};
use tempfile::tempdir;

fn ts(y: i32, m: u32, d: u32, h: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(y, m, d, h, 0, 0).unwrap()
}

fn make_job(
    platform: Platform,
    external_id: &str,
    title: &str,
    client_id: Option<&str>,
    posted_at: DateTime<Utc>,
    status: Option<ProjectStatus>,
) -> ScrapedJob {
    let client_metrics_json = client_id.map(|cid| {
        ClientMetrics {
            client_id: Some(cid.to_string()),
            client_name: Some("Test Client".to_string()),
            hiring_rate: MetricValue::Value(50.0),
            ..ClientMetrics::default()
        }
        .to_json_if_non_empty()
        .unwrap()
    });
    ScrapedJob {
        platform,
        external_id: external_id.to_string(),
        title: title.to_string(),
        description: "Detailed project scope for client history testing.".to_string(),
        url: format!("https://{}/project/{external_id}", platform.host()),
        budget_min: Some(100.0),
        budget_max: Some(250.0),
        currency: Some("USD".to_string()),
        budget_raw: Some("$100 - $250".to_string()),
        category: Some("Programming".to_string()),
        skills: vec!["Rust".to_string()],
        offers_count: Some(4),
        offers_count_is_lower_bound: false,
        project_type: None,
        renew_every: None,
        renew_raw: None,
        duration_raw: None,
        duration_days: Some(7),
        project_status: status,
        client_metrics_json,
        attachments_json: None,
        last_activity_at: None,
        agreed_price: None,
        agreed_duration_days: None,
        views_count: None,
        work_started_at: None,
        completed_at: None,
        category_id: None,
        posted_at: Some(posted_at),
        posted_raw: None,
        scraped_at: posted_at,
    }
}

fn insert_job(store: &DesktopStore, job: &ScrapedJob) -> i64 {
    store
        .insert_incoming_job(
            job,
            JobSource::LocalFallback,
            None,
            &[],
            NotificationState::NotMatched,
        )
        .unwrap()
        .expect("inserted job")
        .id
}

fn sync_proposal(
    store: &DesktopStore,
    platform: Platform,
    ext_job_id: &str,
    title: &str,
    status: ProposalStatus,
    bid_amount: f64,
    submitted_at: DateTime<Utc>,
) -> i64 {
    let ext_bid_id = format!("bid-{ext_job_id}");
    let payload = ProposalSyncPayload {
        platform,
        proposals: vec![SyncedProposal {
            external_bid_id: Some(ext_bid_id.clone()),
            external_job_id: Some(ext_job_id.to_string()),
            project_title: Some(title.to_string()),
            project_url: Some(format!("https://{}/project/{ext_job_id}", platform.host())),
            status,
            raw_status: None,
            bid_amount: Some(bid_amount),
            currency: Some("USD".to_string()),
            duration_days: Some(5),
            body: Some("Proposal text".to_string()),
            submitted_at: Some(submitted_at),
        }],
        quota: None,
        outcome: ProposalSyncOutcome::Full,
        quota_warning: None,
    };
    store.ingest_synced_proposals(&payload).unwrap();
    store
        .list_proposals(true)
        .unwrap()
        .into_iter()
        .find(|p| p.platform == platform && p.external_bid_id.as_deref() == Some(&ext_bid_id))
        .expect("synced proposal")
        .id
}

#[test]
fn repeat_client_matching_works_across_all_platforms_without_cross_platform_collision() {
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();

    for platform in Platform::ALL {
        let old_id = insert_job(
            &store,
            &make_job(
                platform,
                "100",
                "Build inventory dashboard with analytics",
                Some("shared_client_42"),
                ts(2026, 12, 1, 10),
                Some(ProjectStatus::Completed),
            ),
        );
        let cur_id = insert_job(
            &store,
            &make_job(
                platform,
                "200",
                "Develop mobile push notification service",
                Some(" shared_client_42 "),
                ts(2026, 12, 15, 10),
                Some(ProjectStatus::Open),
            ),
        );

        let history = store
            .get_client_history_for_job(cur_id)
            .unwrap()
            .expect("repeat client history");
        assert_eq!(history.platform, platform);
        assert_eq!(history.client_id, "shared_client_42");
        assert_eq!(
            history.prior_jobs.len(),
            1,
            "platform {platform:?} must not collide with other platforms"
        );
        assert_eq!(history.prior_jobs[0].job_id, old_id);
        assert_eq!(history.prior_jobs[0].hire_state, PriorHireState::Hired);
        assert_eq!(history.repost_count, 0);
        // Self-exclusion check
        assert!(!history.prior_jobs.iter().any(|j| j.job_id == cur_id));
    }
}

#[test]
fn missing_empty_whitespace_malformed_and_invalid_client_ids_are_safely_ignored() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("desktop.db");
    let store = DesktopStore::open(&db_path).unwrap();

    let id_missing = insert_job(
        &store,
        &make_job(
            Platform::Mostaql,
            "m1",
            "Missing client id job one",
            None,
            ts(2026, 12, 1, 9),
            Some(ProjectStatus::Open),
        ),
    );
    let id_empty = insert_job(
        &store,
        &make_job(
            Platform::Mostaql,
            "m2",
            "Empty client id job two",
            Some(""),
            ts(2026, 12, 2, 9),
            Some(ProjectStatus::Open),
        ),
    );
    let id_ws = insert_job(
        &store,
        &make_job(
            Platform::Mostaql,
            "m3",
            "Whitespace client id job three",
            Some("   \t\n  "),
            ts(2026, 12, 3, 9),
            Some(ProjectStatus::Open),
        ),
    );
    let mut bad_json = make_job(
        Platform::Mostaql,
        "m4",
        "Malformed JSON client metrics job",
        None,
        ts(2026, 12, 4, 9),
        Some(ProjectStatus::Open),
    );
    bad_json.client_metrics_json = Some("{not valid json".to_string());
    let id_bad = insert_job(&store, &bad_json);

    let mut bool_json = make_job(
        Platform::Mostaql,
        "m5",
        "Boolean client id job",
        None,
        ts(2026, 12, 5, 9),
        Some(ProjectStatus::Open),
    );
    bool_json.client_metrics_json = Some(r#"{"schema_version":1,"client_id":true}"#.to_string());
    let id_bool = insert_job(&store, &bool_json);

    let mut int_a = make_job(
        Platform::Kafiil,
        "k1",
        "Integer client id earlier listing",
        None,
        ts(2026, 12, 1, 9),
        Some(ProjectStatus::Closed),
    );
    int_a.client_metrics_json = Some(r#"{"schema_version":1,"client_id":98765}"#.to_string());
    let id_int_a = insert_job(&store, &int_a);

    let id_int_b = insert_job(
        &store,
        &make_job(
            Platform::Kafiil,
            "k2",
            "Integer client id earlier listing",
            Some("98765"),
            ts(2026, 12, 10, 9),
            Some(ProjectStatus::Open),
        ),
    );

    for id in [id_missing, id_empty, id_ws, id_bad, id_bool] {
        assert_eq!(store.get_client_history_for_job(id).unwrap(), None);
    }

    let int_hist = store
        .get_client_history_for_job(id_int_b)
        .unwrap()
        .expect("numeric client_id matches stringified client_id");
    assert_eq!(int_hist.prior_jobs.len(), 1);
    assert_eq!(int_hist.prior_jobs[0].job_id, id_int_a);
    assert_eq!(int_hist.repost_count, 1);
}

#[test]
fn prior_bids_manual_outcome_overrides_and_notes_merge_cleanly() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("desktop.db");
    let store = DesktopStore::open(&db_path).unwrap();

    // Job 1: linked proposal overridden from Completed -> Lost, plus job note.
    let job1 = insert_job(
        &store,
        &make_job(
            Platform::Mostaql,
            "101",
            "Build Rust webhook processor service",
            Some("client-alpha"),
            ts(2026, 11, 10, 12),
            Some(ProjectStatus::Closed),
        ),
    );
    store
        .set_job_note(job1, "Client stopped replying after scoping call.")
        .unwrap();
    let prop1 = sync_proposal(
        &store,
        Platform::Mostaql,
        "101",
        "Build Rust webhook processor service",
        ProposalStatus::Completed,
        320.0,
        ts(2026, 11, 10, 14),
    );
    store
        .set_proposal_outcome(prop1, Some(ProposalOutcome::Lost))
        .unwrap();

    // Job 2: unlinked proposal matched via (platform, external_job_id) with distinct note.
    let job2 = insert_job(
        &store,
        &make_job(
            Platform::Mostaql,
            "102",
            "Audit PostgreSQL indexing performance",
            Some("client-alpha"),
            ts(2026, 11, 20, 12),
            Some(ProjectStatus::Open),
        ),
    );
    store.set_job_note(job2, "Job note line.").unwrap();
    let conn = Connection::open(&db_path).unwrap();
    conn.execute(
        "INSERT INTO proposals (
            job_id, platform, external_job_id, external_bid_id, source,
            project_title, project_url, status, bid_amount, currency,
            notes, submitted_at, is_hidden, is_pinned, skills_json,
            outcome, outcome_is_manual, created_at, updated_at
         ) VALUES (
            NULL, 'mostaql', '102', 'bid-102', 'manual',
            'Audit PostgreSQL indexing performance', 'https://mostaql.com/project/102',
            'pending', 180.0, 'USD',
            'Proposal follow-up note.', ?1, 0, 0, '[]',
            'won', 1, ?1, ?1
         )",
        params![radar_core::format_utc_secs(ts(2026, 11, 20, 15))],
    )
    .unwrap();
    // Hidden proposal on job 3 should be ignored.
    let job3 = insert_job(
        &store,
        &make_job(
            Platform::Mostaql,
            "103",
            "Write deployment automation scripts",
            Some("client-alpha"),
            ts(2026, 11, 25, 12),
            Some(ProjectStatus::Open),
        ),
    );
    store.set_job_hidden(job3, true).unwrap();
    let prop3 = sync_proposal(
        &store,
        Platform::Mostaql,
        "103",
        "Write deployment automation scripts",
        ProposalStatus::Excluded,
        90.0,
        ts(2026, 11, 25, 13),
    );
    store.set_proposal_hidden(prop3, true).unwrap();
    drop(conn);

    // Current job (job 4)
    let cur = insert_job(
        &store,
        &make_job(
            Platform::Mostaql,
            "104",
            "Create Kubernetes monitoring alerts dashboard",
            Some("client-alpha"),
            ts(2026, 12, 1, 12),
            Some(ProjectStatus::Open),
        ),
    );

    let hist = store
        .get_client_history_for_job(cur)
        .unwrap()
        .expect("repeat client history");
    assert_eq!(hist.prior_jobs.len(), 3);
    assert_eq!(hist.prior_bids_count, 2);
    assert_eq!(hist.won_count, 1);
    assert_eq!(hist.lost_count, 1);
    assert_eq!(hist.notes_count, 2);
    assert_eq!(
        hist.compact_summary_line(),
        "3 prior jobs · 2 bids (1 won, 1 lost) · 2 notes"
    );

    let item1 = hist.prior_jobs.iter().find(|j| j.job_id == job1).unwrap();
    assert_eq!(item1.hire_state, PriorHireState::ClosedNoHire);
    let bid1 = item1.bid.as_ref().unwrap();
    assert_eq!(bid1.outcome, Some(ProposalOutcome::Lost));
    assert!(bid1.outcome_is_manual);
    assert_eq!(bid1.effective_label(), "Lost");
    assert_eq!(bid1.formatted_amount().as_deref(), Some("$320"));
    assert_eq!(
        item1.notes.as_deref(),
        Some("Client stopped replying after scoping call.")
    );

    let item2 = hist.prior_jobs.iter().find(|j| j.job_id == job2).unwrap();
    assert_eq!(item2.hire_state, PriorHireState::Hired);
    let bid2 = item2.bid.as_ref().unwrap();
    assert_eq!(bid2.outcome, Some(ProposalOutcome::Won));
    assert_eq!(bid2.effective_label(), "Won");
    assert_eq!(
        item2.notes.as_deref(),
        Some("Job note line.\n\n---\nProposal follow-up note.")
    );

    // Hidden job is still archived in client history; hidden proposal is excluded.
    let item3 = hist.prior_jobs.iter().find(|j| j.job_id == job3).unwrap();
    assert!(item3.is_hidden);
    assert!(item3.bid.is_none());
}

#[test]
fn repost_detection_distinguishes_hired_vs_non_hired_arabic_and_english_and_chronology() {
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();

    // 1. Khamsat: earlier Arabic listing with NULL status (no hire recorded) + tatweel/diacritics.
    let kh_old = insert_job(
        &store,
        &make_job(
            Platform::Khamsat,
            "kh-1",
            "مَطْلُوبْ تَطْـــوِير مَتْجَر إلكتروني متكامل باستخدام ووكومرس",
            Some("%D8%A3%D8%AD%D9%85%D8%AF"),
            ts(2026, 12, 1, 8),
            None,
        ),
    );
    let kh_new = insert_job(
        &store,
        &make_job(
            Platform::Khamsat,
            "kh-2",
            "تطوير متجر الكتروني متكامل باستخدام ووكوميرس!",
            Some("%D8%A3%D8%AD%D9%85%D8%AF"),
            ts(2026, 12, 12, 8),
            None,
        ),
    );

    let kh_hist_new = store.get_client_history_for_job(kh_new).unwrap().unwrap();
    assert_eq!(kh_hist_new.repost_count, 1);
    let r = kh_hist_new.reposts().next().unwrap();
    assert_eq!(r.job_id, kh_old);
    assert_eq!(r.hire_state, PriorHireState::UnknownNoHire);

    // Reverse chronology: viewing the earlier job does NOT flag the later job as an earlier repost.
    let kh_hist_old = store.get_client_history_for_job(kh_old).unwrap().unwrap();
    assert_eq!(kh_hist_old.prior_jobs.len(), 1);
    assert_eq!(kh_hist_old.repost_count, 0);

    // 2. Mostaql: earlier Closed listing flagged, earlier Completed/InProgress/tracked-hired NOT flagged.
    let ms_closed = insert_job(
        &store,
        &make_job(
            Platform::Mostaql,
            "ms-1",
            "Urgent: Build a REST API scraper service in Rust!",
            Some("ms-client"),
            ts(2026, 11, 1, 10),
            Some(ProjectStatus::Closed),
        ),
    );
    let ms_completed = insert_job(
        &store,
        &make_job(
            Platform::Mostaql,
            "ms-2",
            "Build a REST API scraper service in Rust",
            Some("ms-client"),
            ts(2026, 11, 5, 10),
            Some(ProjectStatus::Completed),
        ),
    );
    let ms_tracked_hired = insert_job(
        &store,
        &make_job(
            Platform::Mostaql,
            "ms-3",
            "Build REST API scraper service in Rust",
            Some("ms-client"),
            ts(2026, 11, 8, 10),
            Some(ProjectStatus::Open),
        ),
    );
    let tracked = TrackedJob {
        platform: Platform::Mostaql,
        external_id: "ms-3".to_string(),
        is_tracked: false,
        tracking_state: TrackingState::Stopped,
        stop_reason: Some(TrackStopReason::TerminalStatus),
        is_applied: false,
        manual_retrack_on_closed: false,
        next_poll_at: None,
        last_poll_at: Some(ts(2026, 11, 9, 10)),
        last_change_at: Some(ts(2026, 11, 9, 10)),
        last_manual_check_at: None,
        consecutive_not_found: 0,
        consecutive_poll_failures: 0,
        ownership_epoch: 0,
        client_updated_at: ts(2026, 11, 9, 10),
        first_seen_at: ts(2026, 11, 8, 10),
        latest_snapshot: Some(TrackedSnapshot {
            project_status: Some(ProjectStatus::InProgress),
            ..TrackedSnapshot::default()
        }),
        sync_pending: false,
        has_unread_high_signal: false,
    };
    store
        .replace_tracked_snapshot(&[tracked], 1, false)
        .unwrap();

    // Kafiil agreed_price counts as hired too.
    let mut kf_deal = make_job(
        Platform::Kafiil,
        "kf-1",
        "Build custom WordPress WooCommerce checkout plugin",
        Some("kf-buyer"),
        ts(2026, 11, 1, 10),
        Some(ProjectStatus::Open),
    );
    kf_deal.agreed_price = Some(150.0);
    insert_job(&store, &kf_deal);
    let kf_new = insert_job(
        &store,
        &make_job(
            Platform::Kafiil,
            "kf-2",
            "Build custom WordPress WooCommerce checkout plugin",
            Some("kf-buyer"),
            ts(2026, 11, 15, 10),
            Some(ProjectStatus::Open),
        ),
    );
    let kf_hist = store.get_client_history_for_job(kf_new).unwrap().unwrap();
    assert_eq!(kf_hist.repost_count, 0);
    assert_eq!(kf_hist.prior_jobs[0].hire_state, PriorHireState::Hired);

    // Mostaql current repost check: only ms_closed should be flagged.
    let ms_cur = insert_job(
        &store,
        &make_job(
            Platform::Mostaql,
            "ms-4",
            "Need build REST API scraper service in Rust",
            Some("ms-client"),
            ts(2026, 12, 1, 10),
            Some(ProjectStatus::Open),
        ),
    );
    let ms_hist = store.get_client_history_for_job(ms_cur).unwrap().unwrap();
    assert_eq!(ms_hist.prior_jobs.len(), 3);
    assert_eq!(ms_hist.repost_count, 1);
    let flagged_ids: Vec<i64> = ms_hist.reposts().map(|j| j.job_id).collect();
    assert_eq!(flagged_ids, vec![ms_closed]);
    assert_eq!(
        ms_hist
            .prior_jobs
            .iter()
            .find(|j| j.job_id == ms_completed)
            .unwrap()
            .hire_state,
        PriorHireState::Hired
    );
    assert_eq!(
        ms_hist
            .prior_jobs
            .iter()
            .find(|j| j.job_id == ms_tracked_hired)
            .unwrap()
            .hire_state,
        PriorHireState::Hired
    );

    // Sanity check normalization helper exports
    assert_eq!(
        normalize_title_for_repost("تطـــوير — تطبيق Flutter!"),
        "تطوير تطبيق flutter"
    );
    assert!(title_repost_similarity("تصميم شعار", "تصميم شعار").is_none());
}

#[test]
fn migration_v45_creates_partial_index_and_uses_index_seek_query_plan() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("desktop.db");
    let store = DesktopStore::open(&db_path).unwrap();

    let conn = Connection::open(&db_path).unwrap();
    let ver: i64 = conn
        .query_row("PRAGMA user_version;", [], |r| r.get(0))
        .unwrap();
    assert_eq!(ver, CURRENT_DESKTOP_SCHEMA_VERSION);
    assert_eq!(ver, 45);

    // Seed enough jobs that a planner would prefer the index.
    let base = ts(2026, 10, 1, 0);
    for i in 0..50 {
        let cid = if i % 10 == 0 { "repeat-u" } else { "other-u" };
        insert_job(
            &store,
            &make_job(
                Platform::Nafezly,
                &format!("nf-{i}"),
                &format!("Nafezly project number {i} for web automation"),
                Some(&format!("{cid}-{i}")),
                base + Duration::hours(i),
                Some(ProjectStatus::Open),
            ),
        );
    }

    let plan: Vec<String> = conn
        .prepare(
            "EXPLAIN QUERY PLAN
             SELECT j.id, j.external_id, j.title, j.url, j.sort_ts, j.is_hidden,
                    j.project_status, j.work_started_at, j.completed_at, j.agreed_price,
                    j.notes, t.stop_reason, t.latest_snapshot_json
             FROM jobs j
             LEFT JOIN tracked_jobs t
               ON t.platform = j.platform AND t.external_id = j.external_id
             WHERE j.platform = ?1
               AND j.client_id_norm = ?2
               AND j.id != ?3
             ORDER BY j.sort_ts DESC, j.id DESC
             LIMIT 200",
        )
        .unwrap()
        .query_map(params!["nafezly", "repeat-u-0", 999_i64], |r| {
            r.get::<_, String>(3)
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    let joined = plan.join(" | ");
    assert!(
        joined.contains("idx_jobs_platform_client_id"),
        "expected query plan to use idx_jobs_platform_client_id, got: {joined}"
    );
    assert!(
        !joined.contains("TEMP B-TREE FOR ORDER BY"),
        "expected zero sort temp B-tree, got: {joined}"
    );
}

#[test]
fn v44_database_upgrades_cleanly_to_v45_preserving_existing_jobs() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("legacy_v44.db");
    {
        let store = DesktopStore::open(&db_path).unwrap();
        insert_job(
            &store,
            &make_job(
                Platform::Khamsat,
                "kh-10",
                "Build automated invoice processing script in Python",
                Some("legacy_buyer"),
                ts(2026, 12, 1, 9),
                Some(ProjectStatus::Closed),
            ),
        );
        insert_job(
            &store,
            &make_job(
                Platform::Khamsat,
                "kh-11",
                "Build automated invoice processing script in Python",
                Some("legacy_buyer"),
                ts(2026, 12, 10, 9),
                Some(ProjectStatus::Open),
            ),
        );
    }
    // Simulate a pre-issue-7 v44 database by removing v45 artifacts and resetting user_version.
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "DROP INDEX IF EXISTS idx_jobs_platform_client_id;
             ALTER TABLE jobs DROP COLUMN client_id_norm;
             PRAGMA user_version = 44;",
        )
        .unwrap();
    }

    let upgraded = DesktopStore::open(&db_path).unwrap();
    let conn = Connection::open(&db_path).unwrap();
    let ver: i64 = conn
        .query_row("PRAGMA user_version;", [], |r| r.get(0))
        .unwrap();
    assert_eq!(ver, 45);
    let idx_exists: Option<String> = conn
        .query_row(
            "SELECT name FROM sqlite_master WHERE type='index' AND name='idx_jobs_platform_client_id'",
            [],
            |r| r.get(0),
        )
        .ok();
    assert_eq!(idx_exists.as_deref(), Some("idx_jobs_platform_client_id"));

    let cur_id: i64 = conn
        .query_row(
            "SELECT id FROM jobs WHERE platform = 'khamsat' AND external_id = 'kh-11'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let hist = upgraded
        .get_client_history_for_job(cur_id)
        .unwrap()
        .expect("repeat client history after upgrade");
    assert_eq!(hist.prior_jobs.len(), 1);
    assert_eq!(hist.repost_count, 1);
}

#[test]
#[ignore = "synthetic 5k-job performance benchmark; run with --ignored --nocapture"]
fn benchmark_client_history_lookup_on_5k_jobs() {
    use std::time::Instant;
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("bench_5k.db");
    let store = DesktopStore::open(&db_path).unwrap();
    let base = ts(2026, 1, 1, 0);
    let mut target_id = 0_i64;
    for i in 0..5_000 {
        let cid = if i % 1000 == 0 {
            "heavy-repeat-client".to_string()
        } else {
            format!("client-{i}")
        };
        let title = if i % 1000 == 0 {
            "Build Rust API service with PostgreSQL analytics".to_string()
        } else {
            format!("Project {i} web backend development")
        };
        let id = insert_job(
            &store,
            &make_job(
                Platform::Mostaql,
                &format!("b-{i}"),
                &title,
                Some(&cid),
                base + Duration::minutes(i),
                Some(if i % 2 == 0 {
                    ProjectStatus::Closed
                } else {
                    ProjectStatus::Open
                }),
            ),
        );
        if i == 4_000 {
            target_id = id;
        }
    }

    // Measure indexed lookup via DesktopStore::get_client_history_for_job.
    let iters = 50;
    let start = Instant::now();
    let mut last_count = 0usize;
    for _ in 0..iters {
        let res = store
            .get_client_history_for_job(target_id)
            .unwrap()
            .unwrap();
        last_count = res.prior_jobs.len();
    }
    let avg_us = start.elapsed().as_micros() as f64 / iters as f64;
    println!(
        "INDEXED get_client_history_for_job (5k jobs, repeat client={last_count}): {avg_us:.1} µs/call"
    );

    // Compare against unindexed full-scan query (before v45 index).
    let conn = Connection::open(&db_path).unwrap();
    let start_scan = Instant::now();
    let mut scan_count = 0usize;
    for _ in 0..iters {
        let mut stmt = conn
            .prepare_cached(
                "SELECT id, external_id, title, url, sort_ts, is_hidden,
                        project_status, work_started_at, completed_at, agreed_price, notes
                 FROM jobs
                 WHERE platform = ?1
                   AND json_valid(client_metrics_json)
                   AND TRIM(COALESCE(json_extract(client_metrics_json, '$.client_id'), '')) = ?2
                   AND id != ?3
                 ORDER BY sort_ts DESC, id DESC
                 LIMIT 200",
            )
            .unwrap();
        let rows: Vec<i64> = stmt
            .query_map(params!["mostaql", "heavy-repeat-client", target_id], |r| {
                r.get(0)
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        scan_count = rows.len();
    }
    let avg_scan_us = start_scan.elapsed().as_micros() as f64 / iters as f64;
    println!(
        "UNINDEXED full-scan baseline (5k jobs, repeat client={scan_count}): {avg_scan_us:.1} µs/call"
    );
}

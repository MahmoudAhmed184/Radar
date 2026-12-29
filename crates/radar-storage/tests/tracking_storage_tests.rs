use chrono::{DateTime, Duration, Utc};
use radar_core::{
    ClientMetrics, DetailFetchMeta, DetailFetchStatus, JobDetailData, JobSource, MetricValue,
    MonitoringMode, NotificationState, Platform, ProjectStatus, ScrapedJob,
    TRACKED_ACTIVE_HARD_CAP, TRACKED_ACTIVE_POLL_MAX_SECS, TRACKED_ACTIVE_POLL_MIN_SECS,
    TrackStopReason, TrackedEvent, TrackedEventKind, TrackedFieldChange, TrackedSnapshot,
    TrackingState, UpsertTrackedRequest, format_utc_secs,
};
use radar_storage::{DesktopStore, ServerStore, StorageError};
use rusqlite::Connection;
use tempfile::tempdir;

fn sample_job(platform: Platform, external_id: &str, now: DateTime<Utc>) -> ScrapedJob {
    let metrics = ClientMetrics {
        project_status_raw: Some("مفتوح".into()),
        ongoing_communications: MetricValue::Value(0),
        hiring_rate: MetricValue::Value(75.0),
        open_projects: MetricValue::Value(1),
        in_progress_projects: MetricValue::Value(0),
        avg_offer_amount: MetricValue::Value(200.0),
        client_name: Some("Sara".into()),
        client_joined: Some("2023-01-01".into()),
        ..ClientMetrics::default()
    };
    ScrapedJob {
        platform,
        external_id: external_id.into(),
        title: format!("Job {external_id}"),
        description: "Full description".into(),
        url: format!("https://mostaql.com/project/{external_id}"),
        budget_min: Some(100.0),
        budget_max: Some(300.0),
        currency: Some("USD".into()),
        budget_raw: None,
        category: Some("Programming".into()),
        skills: vec!["Rust".into()],
        offers_count: Some(5),
        offers_count_is_lower_bound: false,
        project_type: None,
        renew_every: None,
        renew_raw: None,
        duration_raw: Some("7 أيام".into()),
        duration_days: Some(7),
        project_status: Some(ProjectStatus::Open),
        client_metrics_json: metrics.to_json_if_non_empty(),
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
    }
}

#[test]
fn server_store_enforces_cap_guards_stale_writes_and_persists_prune_watermark() {
    let dir = tempdir().unwrap();
    let store = ServerStore::open(dir.path().join("server.db")).unwrap();
    assert_eq!(store.user_version().unwrap(), 8);
    let t0 = DateTime::parse_from_rfc3339("2026-06-01T10:00:00Z")
        .unwrap()
        .with_timezone(&Utc);

    // 1. Stale client_updated_at cannot resurrect an auto-stopped job, and prune watermark persists.
    // Run first so job "500" ends stopped and does not consume one of the 25 active slots.
    let job500 = sample_job(Platform::Mostaql, "500", t0);
    store.insert_job_if_unseen(&job500).unwrap();
    let (mut tracked, baseline, _) = store
        .upsert_tracked(
            Platform::Mostaql,
            "500",
            &UpsertTrackedRequest {
                client_updated_at: t0,
                baseline_snapshot: Some(TrackedSnapshot::from_job(&job500)),
                ..UpsertTrackedRequest::default()
            },
            t0,
        )
        .unwrap();
    assert!(baseline.is_some());

    let t_stop = t0 + Duration::minutes(10);
    tracked.tracking_state = TrackingState::Stopped;
    tracked.stop_reason = Some(TrackStopReason::TerminalStatus);
    tracked.last_poll_at = Some(t_stop);
    tracked.next_poll_at = None;
    let ev = TrackedEvent {
        event_seq_id: 0,
        platform: Platform::Mostaql,
        external_id: "500".into(),
        event_kind: TrackedEventKind::StatusChanged,
        changed_fields: Vec::new(),
        is_high_signal: true,
        snapshot: tracked.latest_snapshot.clone().unwrap_or_default(),
        recorded_at: t_stop,
        job_title: Some("Job 500".into()),
    };
    let stored_ev = store
        .record_tracked_poll_result(&tracked, Some(&ev), None)
        .unwrap()
        .unwrap();
    assert!(stored_ev.event_seq_id >= 2);

    let (after_stale, _, rejected) = store
        .upsert_tracked(
            Platform::Mostaql,
            "500",
            &UpsertTrackedRequest {
                client_updated_at: t0 + Duration::minutes(2),
                is_tracked: Some(true),
                ..UpsertTrackedRequest::default()
            },
            t0 + Duration::minutes(15),
        )
        .unwrap();
    assert!(rejected);
    assert_eq!(after_stale.tracking_state, TrackingState::Stopped);
    assert_eq!(
        after_stale.stop_reason,
        Some(TrackStopReason::TerminalStatus)
    );

    let watermark = store
        .prune_tracked_events(t0 + Duration::days(100))
        .unwrap();
    assert_eq!(watermark, stored_ev.event_seq_id);
    assert!(matches!(
        store.list_tracked_events_since(0, 100),
        Err(StorageError::CursorExpired { pruned_through_seq, latest_seq_id })
            if pruned_through_seq == stored_ev.event_seq_id && latest_seq_id == stored_ev.event_seq_id
    ));

    // 2. Enforce 25 active cap and exclude stopped watches.
    let now = Utc::now();
    for i in 0..=TRACKED_ACTIVE_HARD_CAP {
        let id = format!("{i}");
        store
            .insert_job_if_unseen(&sample_job(Platform::Mostaql, &id, now))
            .unwrap();
    }
    for i in 0..TRACKED_ACTIVE_HARD_CAP {
        let id = format!("{i}");
        let req = UpsertTrackedRequest {
            client_updated_at: now,
            baseline_snapshot: Some(TrackedSnapshot::from_job(&sample_job(
                Platform::Mostaql,
                &id,
                now,
            ))),
            ..UpsertTrackedRequest::default()
        };
        store
            .upsert_tracked(Platform::Mostaql, &id, &req, now)
            .unwrap();
    }
    assert_eq!(store.count_active_tracked().unwrap(), 25);

    let err = store
        .upsert_tracked(
            Platform::Mostaql,
            "25",
            &UpsertTrackedRequest {
                client_updated_at: now,
                ..UpsertTrackedRequest::default()
            },
            now,
        )
        .unwrap_err();
    assert!(matches!(err, StorageError::TrackCapExceeded(_)));

    let (updated, _, rejected) = store
        .upsert_tracked(
            Platform::Mostaql,
            "0",
            &UpsertTrackedRequest {
                is_applied: true,
                client_updated_at: now + Duration::seconds(5),
                ..UpsertTrackedRequest::default()
            },
            now + Duration::seconds(5),
        )
        .unwrap();
    assert!(!rejected);
    assert!(updated.is_applied);

    store
        .delete_tracked(Platform::Mostaql, "1", now + Duration::seconds(10), None)
        .unwrap();
    assert_eq!(store.count_active_tracked().unwrap(), 24);
    store
        .upsert_tracked(
            Platform::Mostaql,
            "25",
            &UpsertTrackedRequest {
                client_updated_at: now + Duration::seconds(15),
                ..UpsertTrackedRequest::default()
            },
            now + Duration::seconds(15),
        )
        .unwrap();
    assert_eq!(store.count_active_tracked().unwrap(), 25);
}

#[test]
fn desktop_store_freezes_cursor_dedups_and_replaces_optimistic_baseline() {
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let now = Utc::now();
    let job = sample_job(Platform::Mostaql, "77", now);
    store
        .insert_incoming_job(
            &job,
            JobSource::Server,
            Some(1),
            &[],
            NotificationState::NotMatched,
        )
        .unwrap();

    // Outside `radar` mode (`local`), `last_event_seq_id` must stay frozen at 0.
    store.set_monitoring_mode(MonitoringMode::Local).unwrap();
    let ev = TrackedEvent {
        event_seq_id: 42,
        platform: Platform::Mostaql,
        external_id: "77".into(),
        event_kind: TrackedEventKind::CommsIncreased,
        changed_fields: Vec::new(),
        is_high_signal: true,
        snapshot: TrackedSnapshot::from_job(&job),
        recorded_at: now,
        job_title: Some(job.title.clone()),
    };
    assert!(
        store
            .apply_server_tracked_event(None, Some(&ev), true)
            .unwrap()
    );
    assert_eq!(store.get_sync_state().unwrap().last_event_seq_id, 0);

    // Back in `radar` mode, duplicate event_seq_id is ignored while cursor advances cleanly.
    store.set_monitoring_mode(MonitoringMode::Radar).unwrap();
    assert!(
        !store
            .apply_server_tracked_event(None, Some(&ev), true)
            .unwrap()
    );
    let ev2 = TrackedEvent {
        event_seq_id: 43,
        ..ev
    };
    assert!(
        store
            .apply_server_tracked_event(None, Some(&ev2), true)
            .unwrap()
    );
    assert_eq!(store.get_sync_state().unwrap().last_event_seq_id, 43);

    // Server baseline replaces optimistic local baseline on disjoint job "1300906".
    let job2 = sample_job(Platform::Mostaql, "1300906", now);
    store
        .insert_incoming_job(
            &job2,
            JobSource::Server,
            Some(2),
            &[],
            NotificationState::NotMatched,
        )
        .unwrap();
    let (local_tracked, _) = store
        .set_tracked_local(
            Platform::Mostaql,
            "1300906",
            true,
            false,
            Some(TrackedSnapshot::from_job(&job2)),
            now,
            now,
            true,
        )
        .unwrap();
    assert_eq!(
        store
            .list_tracked_events(Platform::Mostaql, "1300906", 20)
            .unwrap()
            .len(),
        1
    );
    let srv_baseline = TrackedEvent {
        event_seq_id: 44,
        platform: Platform::Mostaql,
        external_id: "1300906".into(),
        event_kind: TrackedEventKind::Baseline,
        changed_fields: Vec::new(),
        is_high_signal: false,
        snapshot: TrackedSnapshot::from_job(&job2),
        recorded_at: now,
        job_title: Some(job2.title.clone()),
    };
    assert!(
        store
            .apply_server_tracked_event(Some(&local_tracked), Some(&srv_baseline), true)
            .unwrap()
    );
    let events = store
        .list_tracked_events(Platform::Mostaql, "1300906", 20)
        .unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].event_seq_id, 44);
}

#[test]
fn desktop_store_v23_to_v24_migration_adds_recorded_at_index_and_prunes_using_index() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("desktop_migrate_v24.db");
    let now = DateTime::parse_from_rfc3339("2026-06-01T12:00:00Z")
        .unwrap()
        .with_timezone(&Utc);

    // 1. Fresh DB reaches user_version >= 24 with idx_desktop_tracked_events_recorded.
    {
        let store = DesktopStore::open(&db_path).unwrap();
        let job = sample_job(Platform::Mostaql, "501", now);
        store
            .insert_incoming_job(
                &job,
                JobSource::Local,
                None,
                &[],
                NotificationState::NotMatched,
            )
            .unwrap();
    }

    // Simulate a pre-v24 (v22 and v23) database missing the index.
    for old_ver in [22_i64, 23_i64] {
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch("DROP INDEX IF EXISTS idx_desktop_tracked_events_recorded;")
                .unwrap();
            conn.pragma_update(None, "user_version", old_ver).unwrap();
        }
        let store = DesktopStore::open(&db_path).unwrap();
        drop(store);

        let conn = Connection::open(&db_path).unwrap();
        let ver: i64 = conn
            .query_row("PRAGMA user_version;", [], |r| r.get(0))
            .unwrap();
        assert!(
            ver >= 24,
            "expected user_version >= 24 from v{old_ver}, got {ver}"
        );
        let idx_exists: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master
                 WHERE type = 'index' AND name = 'idx_desktop_tracked_events_recorded'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(idx_exists, 1, "index must be created by v23->v24 migration");

        // Verify SQLite uses the recorded_at index for pruning deletes.
        let mut stmt = conn
            .prepare("EXPLAIN QUERY PLAN DELETE FROM tracked_events WHERE recorded_at < ?1")
            .unwrap();
        let plan_lines: Vec<String> = stmt
            .query_map([format_utc_secs(now)], |r| r.get::<_, String>(3))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert!(
            plan_lines
                .iter()
                .any(|line| line.contains("idx_desktop_tracked_events_recorded")),
            "expected DELETE plan to use idx_desktop_tracked_events_recorded, got: {plan_lines:?}"
        );
    }

    // 2. Verify prune_tracked_events deletes strictly `< cutoff`, returns exact count, and keeps cursor untouched.
    let store = DesktopStore::open(&db_path).unwrap();
    let job = sample_job(Platform::Mostaql, "501", now);
    let snap = TrackedSnapshot::from_job(&job);
    let mk_ev = |seq: i64, days_ago: i64| TrackedEvent {
        event_seq_id: seq,
        platform: Platform::Mostaql,
        external_id: "501".into(),
        event_kind: TrackedEventKind::FieldChanged,
        changed_fields: vec![],
        is_high_signal: false,
        snapshot: snap.clone(),
        recorded_at: now - Duration::days(days_ago),
        job_title: Some(job.title.clone()),
    };

    // Two old events (120d and 91d ago) and two retained events (90d exact boundary and 5d ago).
    store
        .apply_server_tracked_event(None, Some(&mk_ev(10, 120)), true)
        .unwrap();
    store
        .apply_server_tracked_event(None, Some(&mk_ev(11, 91)), true)
        .unwrap();
    store
        .apply_server_tracked_event(None, Some(&mk_ev(12, 90)), true)
        .unwrap();
    store
        .apply_server_tracked_event(None, Some(&mk_ev(13, 5)), true)
        .unwrap();
    assert_eq!(store.get_sync_state().unwrap().last_event_seq_id, 13);

    let cutoff = now - Duration::days(90);
    let deleted = store.prune_tracked_events(cutoff).unwrap();
    assert_eq!(deleted, 2);
    let remaining = store
        .list_tracked_events(Platform::Mostaql, "501", 20)
        .unwrap();
    assert_eq!(remaining.len(), 2);
    assert!(remaining.iter().all(|e| e.recorded_at >= cutoff));
    assert_eq!(store.get_sync_state().unwrap().last_event_seq_id, 13);
}

#[test]
fn desktop_store_stagger_tracked_next_polls_spreads_active_and_slow_poll_only() {
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop_stagger.db")).unwrap();
    let now = DateTime::parse_from_rfc3339("2026-06-01T12:00:00Z")
        .unwrap()
        .with_timezone(&Utc);

    // 2 active watches, 1 slow_poll watch (closed Mostaql applied), 1 stopped watch.
    for (id, closed, enabled) in [
        ("10", false, true),
        ("20", false, true),
        ("30", true, true),
        ("40", false, false),
    ] {
        let mut job = sample_job(Platform::Mostaql, id, now);
        if closed {
            job.project_status = Some(ProjectStatus::Closed);
            job.client_metrics_json = ClientMetrics {
                project_status_raw: Some("مغلق".into()),
                ..ClientMetrics::default()
            }
            .to_json_if_non_empty();
        }
        store
            .insert_incoming_job(
                &job,
                JobSource::Local,
                None,
                &[],
                NotificationState::NotMatched,
            )
            .unwrap();
        store
            .set_tracked_local(
                Platform::Mostaql,
                id,
                enabled,
                closed,
                Some(TrackedSnapshot::from_job(&job)),
                now,
                now,
                false,
            )
            .unwrap();
    }

    assert_eq!(
        store
            .get_tracked(Platform::Mostaql, "30")
            .unwrap()
            .unwrap()
            .tracking_state,
        TrackingState::SlowPoll
    );

    let staggered = store.stagger_tracked_next_polls(now).unwrap();
    assert_eq!(staggered, 3);

    let t10 = store
        .get_tracked(Platform::Mostaql, "10")
        .unwrap()
        .unwrap()
        .next_poll_at
        .unwrap();
    let t20 = store
        .get_tracked(Platform::Mostaql, "20")
        .unwrap()
        .unwrap()
        .next_poll_at
        .unwrap();
    let t30 = store
        .get_tracked(Platform::Mostaql, "30")
        .unwrap()
        .unwrap()
        .next_poll_at
        .unwrap();
    let t40 = store
        .get_tracked(Platform::Mostaql, "40")
        .unwrap()
        .unwrap()
        .next_poll_at;

    assert_eq!(
        (t10 - now).num_seconds(),
        TRACKED_ACTIVE_POLL_MIN_SECS as i64
    );
    assert_eq!(
        (t20 - now).num_seconds(),
        ((TRACKED_ACTIVE_POLL_MIN_SECS + TRACKED_ACTIVE_POLL_MAX_SECS) / 2) as i64
    );
    assert_eq!(
        (t30 - now).num_seconds(),
        TRACKED_ACTIVE_POLL_MAX_SECS as i64
    );
    assert!(t40.is_none(), "stopped watch must remain unscheduled");
}

#[test]
fn desktop_store_record_local_tracked_poll_with_detail_is_atomic() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("desktop_atomic_poll.db");
    let store = DesktopStore::open(&db_path).unwrap();
    let t0 = DateTime::parse_from_rfc3339("2026-06-01T10:00:00Z")
        .unwrap()
        .with_timezone(&Utc);
    let t1 = t0 + Duration::minutes(10);

    let job = sample_job(Platform::Mostaql, "801", t0);
    store
        .insert_incoming_job(
            &job,
            JobSource::Local,
            None,
            &[],
            NotificationState::NotMatched,
        )
        .unwrap();
    let (mut tracked, _) = store
        .set_tracked_local(
            Platform::Mostaql,
            "801",
            true,
            false,
            Some(TrackedSnapshot::from_job(&job)),
            t0,
            t0,
            false,
        )
        .unwrap();

    // 1. Happy path commits tracked_jobs, tracked_events, and jobs detail + FTS in one transaction.
    let mut new_snap = TrackedSnapshot::from_job(&job);
    new_snap.ongoing_communications = Some(3);
    new_snap.offers_count = Some(14);
    tracked.last_poll_at = Some(t1);
    tracked.latest_snapshot = Some(new_snap.clone());
    let ev = TrackedEvent {
        event_seq_id: 0,
        platform: Platform::Mostaql,
        external_id: "801".into(),
        event_kind: TrackedEventKind::CommsIncreased,
        changed_fields: vec![TrackedFieldChange {
            field: "ongoing_communications".into(),
            label: "Ongoing comms".into(),
            old_value: Some("0".into()),
            new_value: Some("3".into()),
            is_high_signal: true,
        }],
        is_high_signal: true,
        snapshot: new_snap,
        recorded_at: t1,
        job_title: Some(job.title.clone()),
    };
    let detail = JobDetailData {
        description: Some("Atomic detail merge with unique_token_76".into()),
        offers_count: Some(14),
        ..JobDetailData::default()
    };
    let meta = DetailFetchMeta::ready_at(t1);

    let updated_job = store
        .record_local_tracked_poll_with_detail(&tracked, Some(&ev), Some((&detail, &meta)))
        .unwrap()
        .expect("job row must be updated");
    assert_eq!(updated_job.job.offers_count, Some(14));
    assert_eq!(
        updated_job.job.description,
        "Atomic detail merge with unique_token_76"
    );
    assert_eq!(updated_job.detail_status, DetailFetchStatus::Ready);

    let persisted_tracked = store
        .get_tracked(Platform::Mostaql, "801")
        .unwrap()
        .unwrap();
    assert!(persisted_tracked.has_unread_high_signal);
    assert_eq!(
        persisted_tracked
            .latest_snapshot
            .as_ref()
            .unwrap()
            .ongoing_communications,
        Some(3)
    );
    let stored_events = store
        .list_tracked_events(Platform::Mostaql, "801", 20)
        .unwrap();
    assert_eq!(
        stored_events.len(),
        2 // baseline + comms_increased
    );
    let comms_ev = stored_events
        .iter()
        .find(|e| e.event_kind == TrackedEventKind::CommsIncreased)
        .expect("persisted CommsIncreased event");
    assert_eq!(
        comms_ev.comms_alert_confidence(),
        Some(radar_core::CommsAlertConfidence::Confident),
        "persisted Mostaql CommsIncreased derives confidence without schema changes"
    );
    assert!(
        !comms_ev
            .summary_line()
            .contains("chat may belong to another listing")
    );
    // Server cursors remain untouched in local poll path.
    let sync = store.get_sync_state().unwrap();
    assert_eq!(sync.last_event_seq_id, 0);
    assert_eq!(sync.last_synced_seq_id, 0);

    // 2. Rollback proof: if updating `jobs` fails mid-transaction, NEITHER `tracked_jobs` NOR
    // `tracked_events` commits.
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TRIGGER abort_jobs_update BEFORE UPDATE ON jobs
             BEGIN
                 SELECT RAISE(ABORT, 'simulated jobs update failure');
             END;",
        )
        .unwrap();
    }

    let t2 = t1 + Duration::minutes(10);
    let mut failing_tracked = persisted_tracked.clone();
    failing_tracked.last_poll_at = Some(t2);
    failing_tracked.consecutive_poll_failures = 9;
    let failing_ev = TrackedEvent {
        recorded_at: t2,
        ..ev
    };
    let failing_detail = JobDetailData {
        offers_count: Some(99),
        ..JobDetailData::default()
    };
    let failing_meta = DetailFetchMeta::ready_at(t2);

    let err = store
        .record_local_tracked_poll_with_detail(
            &failing_tracked,
            Some(&failing_ev),
            Some((&failing_detail, &failing_meta)),
        )
        .unwrap_err();
    assert!(err.to_string().contains("simulated jobs update failure"));

    // Confirm complete rollback across all three tables.
    let after_fail_tracked = store
        .get_tracked(Platform::Mostaql, "801")
        .unwrap()
        .unwrap();
    assert_eq!(after_fail_tracked.last_poll_at, Some(t1));
    assert_eq!(after_fail_tracked.consecutive_poll_failures, 0);
    assert_eq!(
        store
            .list_tracked_events(Platform::Mostaql, "801", 20)
            .unwrap()
            .len(),
        2
    );
    let after_fail_job = store
        .get_job_by_composite_key(Platform::Mostaql, "801")
        .unwrap()
        .unwrap();
    assert_eq!(after_fail_job.job.offers_count, Some(14));
}

#[test]
fn desktop_queue_active_tracked_for_remote_sync_and_clear_sync_pending() {
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop_remote_queue.db")).unwrap();
    let t0 = DateTime::parse_from_rfc3339("2026-06-01T10:00:00Z")
        .unwrap()
        .with_timezone(&Utc);

    let j_active = sample_job(Platform::Mostaql, "901", t0);
    let mut j_closed_applied = sample_job(Platform::Mostaql, "902", t0);
    j_closed_applied.project_status = Some(radar_core::ProjectStatus::Closed);
    let j_stopped = sample_job(Platform::Mostaql, "903", t0);

    for (job, applied) in [
        (&j_active, false),
        (&j_closed_applied, true),
        (&j_stopped, false),
    ] {
        store
            .insert_incoming_job(
                job,
                JobSource::Local,
                None,
                &[],
                NotificationState::NotMatched,
            )
            .unwrap();
        store
            .set_tracked_local(
                job.platform,
                &job.external_id,
                true,
                applied,
                Some(TrackedSnapshot::from_job(job)),
                t0,
                t0,
                false,
            )
            .unwrap();
    }
    // Untrack 903 so it is stopped.
    store
        .set_tracked_local(Platform::Mostaql, "903", false, false, None, t0, t0, false)
        .unwrap();

    // Active (901) + slow_poll (902) get queued with bumped ownership_epoch; stopped (903) is untouched.
    let queued = store.queue_active_tracked_for_remote_sync().unwrap();
    assert_eq!(queued, 2);

    let r901 = store
        .get_tracked(Platform::Mostaql, "901")
        .unwrap()
        .unwrap();
    let r902 = store
        .get_tracked(Platform::Mostaql, "902")
        .unwrap()
        .unwrap();
    let r903 = store
        .get_tracked(Platform::Mostaql, "903")
        .unwrap()
        .unwrap();
    assert!(r901.sync_pending && r901.ownership_epoch == 1);
    assert!(r902.sync_pending && r902.ownership_epoch == 1);
    assert!(!r903.sync_pending && r903.ownership_epoch == 0);

    // Clearing sync_pending with stale timestamp preserves newer local writes.
    let t1 = t0 + Duration::seconds(30);
    store
        .set_tracked_applied_local(Platform::Mostaql, "901", true, t1, true)
        .unwrap();
    assert!(
        !store
            .clear_tracked_sync_pending(Platform::Mostaql, "901", t0)
            .unwrap()
    );
    assert!(
        store
            .get_tracked(Platform::Mostaql, "901")
            .unwrap()
            .unwrap()
            .sync_pending
    );

    // Clearing with matching timestamp clears sync_pending = 0.
    assert!(
        store
            .clear_tracked_sync_pending(Platform::Mostaql, "901", t1)
            .unwrap()
    );
    assert!(
        !store
            .get_tracked(Platform::Mostaql, "901")
            .unwrap()
            .unwrap()
            .sync_pending
    );
}

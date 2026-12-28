use chrono::{DateTime, Duration, Utc};
use radar_core::{
    ClientMetrics, JobSource, MetricValue, MonitoringMode, NotificationState, Platform,
    ProjectStatus, ScrapedJob, TRACKED_ACTIVE_HARD_CAP, TrackStopReason, TrackedEvent,
    TrackedEventKind, TrackedSnapshot, TrackingState, UpsertTrackedRequest,
};
use radar_storage::{DesktopStore, ServerStore, StorageError};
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
    assert_eq!(store.user_version().unwrap(), 6);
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

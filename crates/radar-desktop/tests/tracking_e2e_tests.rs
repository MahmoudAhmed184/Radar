use chrono::{DateTime, Duration, Utc};
use radar_core::{
    BoxFuture, ClientMetrics, Clock, HealthWarning, HttpRequest, HttpResponse, HttpTransport,
    JobSource, MetricValue, MonitoringMode, NotificationState, NotificationTraySink, Platform,
    ProjectStatus, QuietHoursConfig, ScrapedJob, TrackedEvent, TrackedEventKind,
    TrackedFieldChange, TrackedSnapshot, TransportError, UpsertTrackedRequest,
};
use radar_desktop::DesktopEngine;
use radar_server::{AppState, build_router};
use radar_storage::{DesktopStore, ServerStore};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use tempfile::tempdir;
use tokio::net::TcpListener;

struct FixedClock(Mutex<DateTime<Utc>>);
impl Clock for FixedClock {
    fn now_utc(&self) -> DateTime<Utc> {
        *self.0.lock().unwrap()
    }
}

struct NoopTransport;
impl HttpTransport for NoopTransport {
    fn get(&self, req: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
        Box::pin(async move {
            Ok(HttpResponse {
                status: 200,
                url: req.url,
                headers: BTreeMap::new(),
                body: String::new(),
            })
        })
    }
}

#[derive(Default)]
struct TrackingSink {
    single_events: Mutex<Vec<TrackedEvent>>,
    summaries: Mutex<Vec<Vec<TrackedEvent>>>,
}

impl NotificationTraySink for TrackingSink {
    fn notify_job(&self, _: &ScrapedJob, _: &[String]) -> Result<(), String> {
        Ok(())
    }
    fn notify_job_summary(&self, _: Platform, _: usize) -> Result<(), String> {
        Ok(())
    }
    fn notify_health_warning(&self, _: &HealthWarning) -> Result<(), String> {
        Ok(())
    }
    fn notify_admin_message(&self, _: &str, _: &str, _: Option<&str>) -> Result<(), String> {
        Ok(())
    }
    fn notify_tracked_event(&self, event: &TrackedEvent, _: &str) -> Result<(), String> {
        self.single_events.lock().unwrap().push(event.clone());
        Ok(())
    }
    fn notify_tracked_summary(&self, events: &[TrackedEvent]) -> Result<(), String> {
        self.summaries.lock().unwrap().push(events.to_vec());
        Ok(())
    }
    fn notify_test(&self) -> Result<(), String> {
        Ok(())
    }
    fn set_unread_badge(&self, _: u32) {}
}

fn sample_job(id: &str, now: DateTime<Utc>) -> ScrapedJob {
    ScrapedJob {
        platform: Platform::Mostaql,
        external_id: id.into(),
        title: format!("Project {id}"),
        description: "Desc".into(),
        url: format!("https://mostaql.com/project/{id}"),
        budget_min: Some(100.0),
        budget_max: Some(300.0),
        currency: Some("USD".into()),
        budget_raw: None,
        category: None,
        skills: vec![],
        offers_count: Some(2),
        offers_count_is_lower_bound: false,
        project_type: None,
        renew_every: None,
        renew_raw: None,
        duration_raw: None,
        duration_days: None,
        project_status: Some(ProjectStatus::Open),
        client_metrics_json: ClientMetrics {
            project_status_raw: Some("مفتوح".into()),
            ongoing_communications: MetricValue::Value(0),
            ..ClientMetrics::default()
        }
        .to_json_if_non_empty(),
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

#[tokio::test]
async fn reconnect_coalesces_missed_high_signal_events_and_respects_quiet_hours() {
    let dir = tempdir().unwrap();
    let srv_store = ServerStore::open(dir.path().join("server.db")).unwrap();
    let dsk_store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    // 12:00 UTC = 14:00 Cairo (outside default 23:00-07:00 quiet hours).
    let now = DateTime::parse_from_rfc3339("2026-06-01T12:00:00Z")
        .unwrap()
        .with_timezone(&Utc);
    let clock = Arc::new(FixedClock(Mutex::new(now)));
    let srv_state = Arc::new(AppState::new(
        srv_store.clone(),
        Arc::new(NoopTransport),
        clock.clone(),
    ));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server_url = format!("http://{addr}");
    let router = build_router(srv_state);
    let srv_handle = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });

    for id in ["1", "2"] {
        let j = sample_job(id, now);
        srv_store.insert_job_if_unseen(&j).unwrap();
        dsk_store
            .insert_incoming_job(
                &j,
                JobSource::Server,
                Some(1),
                &[],
                NotificationState::NotMatched,
            )
            .unwrap();
        let (tracked, _, _) = srv_store
            .upsert_tracked(
                Platform::Mostaql,
                id,
                &UpsertTrackedRequest {
                    client_updated_at: now,
                    baseline_snapshot: Some(TrackedSnapshot::from_job(&j)),
                    ..UpsertTrackedRequest::default()
                },
                now,
            )
            .unwrap();
        // Record one high-signal comms increase and one silent offers change per job.
        let high_ev = TrackedEvent {
            event_seq_id: 0,
            platform: Platform::Mostaql,
            external_id: id.into(),
            event_kind: TrackedEventKind::CommsIncreased,
            changed_fields: vec![TrackedFieldChange {
                field: "ongoing_communications".into(),
                label: "Ongoing comms".into(),
                old_value: Some("0".into()),
                new_value: Some("2".into()),
                is_high_signal: true,
            }],
            is_high_signal: true,
            snapshot: tracked.latest_snapshot.clone().unwrap_or_default(),
            recorded_at: now + Duration::minutes(1),
            job_title: Some(j.title.clone()),
        };
        let silent_ev = TrackedEvent {
            event_kind: TrackedEventKind::FieldChanged,
            is_high_signal: false,
            changed_fields: vec![TrackedFieldChange {
                field: "offers_count".into(),
                label: "Offers".into(),
                old_value: Some("2".into()),
                new_value: Some("9".into()),
                is_high_signal: false,
            }],
            ..high_ev.clone()
        };
        srv_store
            .record_tracked_poll_result(&tracked, Some(&high_ev), None)
            .unwrap();
        srv_store
            .record_tracked_poll_result(&tracked, Some(&silent_ev), None)
            .unwrap();
    }

    let sink = Arc::new(TrackingSink::default());
    let engine = DesktopEngine::new(
        dsk_store.clone(),
        Arc::new(NoopTransport),
        clock.clone(),
        sink.clone(),
    );
    let (generation, url) = engine.set_server_url(&server_url).unwrap();

    let applied = engine
        .catch_up_tracked_events_for_generation(generation, &url)
        .await
        .unwrap();
    assert!(applied >= 4);

    // Must coalesce both missed high-signal events into ONE summary call (no burst!).
    assert_eq!(sink.single_events.lock().unwrap().len(), 0);
    let summaries = sink.summaries.lock().unwrap().clone();
    assert_eq!(summaries.len(), 1);
    assert_eq!(summaries[0].len(), 2);

    // Mode isolation: in `local` mode, catch_up_tracked_events does nothing and cursor freezes.
    let seq_before = dsk_store.get_sync_state().unwrap().last_event_seq_id;
    engine.set_monitoring_mode(MonitoringMode::Local).unwrap();
    let local_applied = engine
        .catch_up_tracked_events_for_generation(generation, &url)
        .await
        .unwrap();
    assert_eq!(local_applied, 0);
    assert_eq!(
        dsk_store.get_sync_state().unwrap().last_event_seq_id,
        seq_before
    );
    assert!(engine.should_poll_tracked_locally(MonitoringMode::Local, Platform::Mostaql));
    assert!(!engine.should_poll_tracked_locally(MonitoringMode::Radar, Platform::Mostaql));

    // Quiet Hours suppress popup with no replay.
    engine.set_monitoring_mode(MonitoringMode::Radar).unwrap();
    dsk_store
        .update_quiet_hours(&QuietHoursConfig {
            enabled: true,
            start_eet: "00:00".into(),
            end_eet: "00:00".into(),
        })
        .unwrap();
    let tracked = srv_store
        .get_tracked(Platform::Mostaql, "1")
        .unwrap()
        .unwrap();
    srv_store
        .record_tracked_poll_result(
            &tracked,
            Some(&TrackedEvent {
                event_seq_id: 0,
                platform: Platform::Mostaql,
                external_id: "1".into(),
                event_kind: TrackedEventKind::StatusChanged,
                changed_fields: vec![],
                is_high_signal: true,
                snapshot: tracked.latest_snapshot.clone().unwrap_or_default(),
                recorded_at: now + Duration::minutes(5),
                job_title: Some("Project 1".into()),
            }),
            None,
        )
        .unwrap();
    let (gen2, url2) = engine.set_server_url(&server_url).unwrap();
    engine
        .catch_up_tracked_events_for_generation(gen2, &url2)
        .await
        .unwrap();
    assert_eq!(sink.summaries.lock().unwrap().len(), 1); // still 1: suppressed during quiet hours!

    srv_handle.abort();
}

#[tokio::test]
async fn single_owner_fallback_handoff_pushes_baseline_without_duplicate_events() {
    let dir = tempdir().unwrap();
    let srv_store = ServerStore::open(dir.path().join("server.db")).unwrap();
    let dsk_store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let now = Utc::now();
    let clock = Arc::new(FixedClock(Mutex::new(now)));
    let srv_state = Arc::new(AppState::new(
        srv_store.clone(),
        Arc::new(NoopTransport),
        clock.clone(),
    ));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let server_url = format!("http://{}", listener.local_addr().unwrap());
    let router = build_router(srv_state);
    let srv_handle = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });

    let job = sample_job("900", now);
    srv_store.insert_job_if_unseen(&job).unwrap();
    dsk_store
        .insert_incoming_job(
            &job,
            JobSource::Server,
            Some(1),
            &[],
            NotificationState::NotMatched,
        )
        .unwrap();

    // Track locally while desktop owns Mostaql in local fallback mode.
    dsk_store
        .set_tracked_local(
            Platform::Mostaql,
            "900",
            true,
            false,
            Some(TrackedSnapshot {
                offers_count: Some(12),
                ongoing_communications: Some(3),
                project_status: Some(ProjectStatus::Open),
                project_status_raw: Some("مفتوح".into()),
                ..TrackedSnapshot::default()
            }),
            now,
            now,
            false,
        )
        .unwrap();

    let engine = DesktopEngine::new(
        dsk_store.clone(),
        Arc::new(NoopTransport),
        clock,
        Arc::new(TrackingSink::default()),
    );
    engine.set_server_url(&server_url).unwrap();

    let pushed = engine
        .handoff_tracked_platform_to_server(Platform::Mostaql)
        .await
        .unwrap();
    assert_eq!(pushed, 1);

    let srv_tracked = srv_store
        .get_tracked(Platform::Mostaql, "900")
        .unwrap()
        .unwrap();
    assert_eq!(srv_tracked.ownership_epoch, 1);
    assert_eq!(
        srv_tracked.latest_snapshot.unwrap().ongoing_communications,
        Some(3)
    );
    // Handoff must NOT emit a duplicate baseline/change event on the server.
    let (events, _, _) = srv_store.list_tracked_events_since(0, 50).unwrap();
    assert!(events.is_empty());

    srv_handle.abort();
}

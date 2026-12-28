use chrono::{DateTime, Duration, Utc};
use radar_core::{
    BoxFuture, ClientMetrics, Clock, HealthStatus, HealthWarning, HttpRequest, HttpResponse,
    HttpTransport, JobSource, MetricValue, MonitoringMode, NotificationState, NotificationTraySink,
    Platform, ProjectStatus, QuietHoursConfig, ScrapedJob, TRACKED_ACTIVE_POLL_MAX_SECS,
    TRACKED_ACTIVE_POLL_MIN_SECS, TrackStopReason, TrackedEvent, TrackedEventKind,
    TrackedFieldChange, TrackedSnapshot, TrackingState, TransportError, UpsertTrackedRequest,
    WarningKind,
};
use radar_desktop::{DesktopEngine, LocalTrackingLoopState};
use radar_server::{AppState, build_router};
use radar_storage::{DesktopStore, ServerStore};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use tempfile::tempdir;
use tokio::net::TcpListener;

struct FixedClock(Mutex<DateTime<Utc>>);
impl FixedClock {
    fn advance(&self, delta: Duration) {
        *self.0.lock().unwrap() += delta;
    }

    fn set(&self, ts: DateTime<Utc>) {
        *self.0.lock().unwrap() = ts;
    }
}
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
    health_warnings: Mutex<Vec<HealthWarning>>,
}

impl NotificationTraySink for TrackingSink {
    fn notify_job(&self, _: &ScrapedJob, _: &[String]) -> Result<(), String> {
        Ok(())
    }
    fn notify_job_summary(&self, _: Platform, _: usize) -> Result<(), String> {
        Ok(())
    }
    fn notify_health_warning(&self, warning: &HealthWarning) -> Result<(), String> {
        self.health_warnings.lock().unwrap().push(warning.clone());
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

struct ScriptedTransport {
    responses: Mutex<VecDeque<HttpResponse>>,
    requests: AtomicUsize,
}

impl ScriptedTransport {
    fn new(responses: Vec<HttpResponse>) -> Self {
        Self {
            responses: Mutex::new(responses.into()),
            requests: AtomicUsize::new(0),
        }
    }

    fn hits(&self) -> usize {
        self.requests.load(Ordering::SeqCst)
    }
}

impl HttpTransport for ScriptedTransport {
    fn get(&self, req: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
        self.requests.fetch_add(1, Ordering::SeqCst);
        let next = self.responses.lock().unwrap().pop_front();
        Box::pin(async move {
            match next {
                Some(mut resp) => {
                    if resp.url.is_empty() {
                        resp.url = req.url;
                    }
                    Ok(resp)
                }
                None => Ok(HttpResponse {
                    status: 200,
                    url: req.url,
                    headers: BTreeMap::new(),
                    body: mostaql_detail_html(2, 9, "Default detail description"),
                }),
            }
        })
    }
}

fn mostaql_detail_html(comms: u32, offers: u32, desc: &str) -> String {
    format!(
        r#"<html><body>
        <div id="projectDetailsTab">
            <div class="carda__content"><p>{desc}</p></div>
            <div class="meta-row"><span>حالة المشروع</span><span class="meta-value">مفتوح</span></div>
            <div class="meta-row"><span>التواصلات الجارية</span><span class="meta-value">{comms}</span></div>
            <div class="meta-row"><span>عدد العروض</span><span class="meta-value">{offers}</span></div>
        </div>
        </body></html>"#
    )
}

fn blocked_response(status: u16, retry_after: Option<&str>) -> HttpResponse {
    let mut headers = BTreeMap::new();
    if let Some(ra) = retry_after {
        headers.insert("retry-after".to_string(), ra.to_string());
    }
    HttpResponse {
        status,
        url: String::new(),
        headers,
        body: "blocked".to_string(),
    }
}

#[tokio::test]
async fn local_tracking_skips_backoff_and_feeds_403_429_202_into_health_and_3_strike_warning() {
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop_backoff.db")).unwrap();
    // 12:00 UTC = 14:00 Cairo (outside default quiet hours).
    let now = DateTime::parse_from_rfc3339("2026-06-01T12:00:00Z")
        .unwrap()
        .with_timezone(&Utc);
    let clock = Arc::new(FixedClock(Mutex::new(now)));
    let sink = Arc::new(TrackingSink::default());

    store.set_monitoring_mode(MonitoringMode::Local).unwrap();
    store.set_local_window("00:00", "00:00").unwrap();
    store
        .update_quiet_hours(&QuietHoursConfig {
            enabled: false,
            start_eet: "23:00".into(),
            end_eet: "07:00".into(),
        })
        .unwrap();

    for id in ["201", "202"] {
        let j = sample_job(id, now);
        store
            .insert_incoming_job(
                &j,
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
                true,
                false,
                Some(TrackedSnapshot::from_job(&j)),
                now,
                now,
                false,
            )
            .unwrap();
    }

    let transport = Arc::new(ScriptedTransport::new(vec![
        blocked_response(429, Some("90")),
        blocked_response(403, None),
        blocked_response(202, None),
        blocked_response(429, Some("120")),
    ]));
    let engine = DesktopEngine::new(
        store.clone(),
        transport.clone(),
        clock.clone(),
        sink.clone(),
    );

    // Strike 1 (HTTP 429): job 201 triggers platform backoff, halting job 202 in the same pass!
    let polled = engine
        .poll_local_tracked_once(MonitoringMode::Local, Platform::Mostaql)
        .await
        .unwrap();
    assert_eq!(polled, 1);
    assert_eq!(transport.hits(), 1);
    let health1 = store
        .get_local_scraper_health(MonitoringMode::Local, Platform::Mostaql)
        .unwrap();
    assert_eq!(health1.consecutive_http_failures, 1);
    assert_eq!(health1.last_http_status, Some(429));
    assert_eq!(health1.status, HealthStatus::Backoff);
    assert_eq!(health1.backoff_until, Some(now + Duration::seconds(90)));
    assert!(sink.health_warnings.lock().unwrap().is_empty());

    // While backoff_until is active, poll_local_tracked_once skips completely (0 network calls).
    let skipped = engine
        .poll_local_tracked_once(MonitoringMode::Local, Platform::Mostaql)
        .await
        .unwrap();
    assert_eq!(skipped, 0);
    assert_eq!(transport.hits(), 1);

    // Manual Check now is also blocked by platform backoff.
    let err = engine
        .check_tracked_now(Platform::Mostaql, "202")
        .await
        .unwrap_err();
    assert!(err.contains("cooldown active"));
    assert_eq!(transport.hits(), 1);

    // Advance past strike-1 backoff -> strike 2 (HTTP 403).
    clock.advance(Duration::seconds(91));
    engine
        .poll_local_tracked_once(MonitoringMode::Local, Platform::Mostaql)
        .await
        .unwrap();
    assert_eq!(transport.hits(), 2);
    let health2 = store
        .get_local_scraper_health(MonitoringMode::Local, Platform::Mostaql)
        .unwrap();
    assert_eq!(health2.consecutive_http_failures, 2);
    assert_eq!(health2.last_http_status, Some(403));
    assert_eq!(health2.status, HealthStatus::Backoff);
    let backoff2_until = health2.backoff_until.expect("backoff2_until");
    assert!(backoff2_until > clock.now_utc());
    assert!(sink.health_warnings.lock().unwrap().is_empty());

    // Advance past strike-2 backoff and make job 201 due again -> strike 3 (HTTP 202) emits warning!
    let t3 = backoff2_until + Duration::seconds(1);
    clock.set(t3);
    let mut t201 = store
        .get_tracked(Platform::Mostaql, "201")
        .unwrap()
        .unwrap();
    t201.next_poll_at = Some(t3);
    store.record_local_tracked_poll(&t201, None).unwrap();

    engine
        .poll_local_tracked_once(MonitoringMode::Local, Platform::Mostaql)
        .await
        .unwrap();
    assert_eq!(transport.hits(), 3);
    let health3 = store
        .get_local_scraper_health(MonitoringMode::Local, Platform::Mostaql)
        .unwrap();
    assert_eq!(health3.consecutive_http_failures, 3);
    assert_eq!(health3.last_http_status, Some(202));
    assert_eq!(health3.status, HealthStatus::Warning);
    let warnings = sink.health_warnings.lock().unwrap().clone();
    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0].platform, Platform::Mostaql);
    assert_eq!(warnings[0].kind, WarningKind::ConsecutiveHttpBlocks);
    assert_eq!(warnings[0].consecutive_count, 3);
    assert_eq!(warnings[0].last_http_status, Some(202));
    assert!(warnings[0].from_local_fallback);

    // Also verify Radar mode with Local IP fallback updates the `Radar` mode local_scraper_state row.
    engine.set_monitoring_mode(MonitoringMode::Radar).unwrap();
    store
        .set_local_scraper_enabled(MonitoringMode::Radar, Platform::Mostaql, true)
        .unwrap();
    let t4 = t3 + Duration::hours(2);
    clock.set(t4);
    let mut t202 = store
        .get_tracked(Platform::Mostaql, "202")
        .unwrap()
        .unwrap();
    t202.next_poll_at = Some(t4);
    store.record_local_tracked_poll(&t202, None).unwrap();

    engine
        .poll_local_tracked_once(MonitoringMode::Radar, Platform::Mostaql)
        .await
        .unwrap();
    assert_eq!(transport.hits(), 4);
    let radar_health = store
        .get_local_scraper_health(MonitoringMode::Radar, Platform::Mostaql)
        .unwrap();
    assert_eq!(radar_health.consecutive_http_failures, 1);
    assert_eq!(radar_health.last_http_status, Some(429));
    assert_eq!(
        radar_health.backoff_until,
        Some(t4 + Duration::seconds(120))
    );
}

#[tokio::test]
async fn local_tracking_age_caps_stop_background_without_network_while_check_now_runs() {
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop_caps.db")).unwrap();
    let now = DateTime::parse_from_rfc3339("2026-06-01T12:00:00Z")
        .unwrap()
        .with_timezone(&Utc);
    let clock = Arc::new(FixedClock(Mutex::new(now)));
    let sink = Arc::new(TrackingSink::default());

    store.set_monitoring_mode(MonitoringMode::Local).unwrap();
    store.set_local_window("00:00", "00:00").unwrap();

    // Job 301: 46 days old -> MaxAgeCap.
    let mut j_max_age = sample_job("301", now - Duration::days(46));
    j_max_age.posted_at = Some(now - Duration::days(46));
    store
        .insert_incoming_job(
            &j_max_age,
            JobSource::Local,
            None,
            &[],
            NotificationState::NotMatched,
        )
        .unwrap();
    store
        .set_tracked_local(
            Platform::Mostaql,
            "301",
            true,
            false,
            Some(TrackedSnapshot::from_job(&j_max_age)),
            now - Duration::days(46),
            now,
            false,
        )
        .unwrap();

    // Job 302: 20 days old, inactive for 15 days -> InactivityCap.
    let mut j_idle = sample_job("302", now - Duration::days(20));
    j_idle.posted_at = Some(now - Duration::days(20));
    store
        .insert_incoming_job(
            &j_idle,
            JobSource::Local,
            None,
            &[],
            NotificationState::NotMatched,
        )
        .unwrap();
    let (mut t_idle, _) = store
        .set_tracked_local(
            Platform::Mostaql,
            "302",
            true,
            false,
            Some(TrackedSnapshot::from_job(&j_idle)),
            now - Duration::days(20),
            now - Duration::days(15),
            false,
        )
        .unwrap();
    t_idle.last_change_at = Some(now - Duration::days(15));
    t_idle.next_poll_at = Some(now);
    store.record_local_tracked_poll(&t_idle, None).unwrap();

    let transport = Arc::new(ScriptedTransport::new(vec![HttpResponse {
        status: 200,
        url: String::new(),
        headers: BTreeMap::new(),
        body: mostaql_detail_html(3, 11, "Fresh manual check detail"),
    }]));
    let engine = DesktopEngine::new(
        store.clone(),
        transport.clone(),
        clock.clone(),
        sink.clone(),
    );

    // Background poll must stop BOTH expired/idle watches with ZERO network hits.
    let polled = engine
        .poll_local_tracked_once(MonitoringMode::Local, Platform::Mostaql)
        .await
        .unwrap();
    assert_eq!(polled, 2);
    assert_eq!(
        transport.hits(),
        0,
        "expired/inactive background watches must not make network requests"
    );

    let after_301 = store
        .get_tracked(Platform::Mostaql, "301")
        .unwrap()
        .unwrap();
    assert_eq!(after_301.tracking_state, TrackingState::Stopped);
    assert_eq!(after_301.stop_reason, Some(TrackStopReason::MaxAgeCap));
    assert!(after_301.next_poll_at.is_none());
    let evs_301 = store
        .list_tracked_events(Platform::Mostaql, "301", 10)
        .unwrap();
    assert_eq!(evs_301[0].event_kind, TrackedEventKind::AutoStopped);

    let after_302 = store
        .get_tracked(Platform::Mostaql, "302")
        .unwrap()
        .unwrap();
    assert_eq!(after_302.tracking_state, TrackingState::Stopped);
    assert_eq!(after_302.stop_reason, Some(TrackStopReason::InactivityCap));
    assert!(after_302.next_poll_at.is_none());
    let evs_302 = store
        .list_tracked_events(Platform::Mostaql, "302", 10)
        .unwrap();
    assert_eq!(evs_302[0].event_kind, TrackedEventKind::AutoStopped);

    // Manual Check now on an expired watch still executes over the network and merges detail atomically.
    let mut j_manual = sample_job("303", now - Duration::days(46));
    j_manual.posted_at = Some(now - Duration::days(46));
    store
        .insert_incoming_job(
            &j_manual,
            JobSource::Local,
            None,
            &[],
            NotificationState::NotMatched,
        )
        .unwrap();
    store
        .set_tracked_local(
            Platform::Mostaql,
            "303",
            true,
            false,
            Some(TrackedSnapshot::from_job(&j_manual)),
            now - Duration::days(46),
            now,
            false,
        )
        .unwrap();

    let checked = engine
        .check_tracked_now(Platform::Mostaql, "303")
        .await
        .unwrap();
    assert_eq!(
        transport.hits(),
        1,
        "manual Check now must still execute over the network"
    );
    assert_eq!(
        checked
            .tracked
            .latest_snapshot
            .as_ref()
            .and_then(|s| s.ongoing_communications),
        Some(3)
    );
    let merged_job = store
        .get_job_by_composite_key(Platform::Mostaql, "303")
        .unwrap()
        .unwrap();
    assert_eq!(merged_job.job.offers_count, Some(11));
    assert_eq!(merged_job.job.description, "Fresh manual check detail");
}

#[tokio::test]
async fn local_tracking_loop_staggers_startup_and_window_open_and_prunes_hourly() {
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop_loop.db")).unwrap();
    // 02:00 UTC = 05:00 Cairo (DST in June, outside 09:00-21:00 Cairo window).
    let start_night = DateTime::parse_from_rfc3339("2026-06-01T02:00:00Z")
        .unwrap()
        .with_timezone(&Utc);
    let clock = Arc::new(FixedClock(Mutex::new(start_night)));
    let sink = Arc::new(TrackingSink::default());

    store.set_monitoring_mode(MonitoringMode::Local).unwrap();
    store.set_local_window("09:00", "21:00").unwrap();

    // Insert 3 active tracked jobs all immediately due at start_night.
    for id in ["401", "402", "403"] {
        let j = sample_job(id, start_night);
        store
            .insert_incoming_job(
                &j,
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
                true,
                false,
                Some(TrackedSnapshot::from_job(&j)),
                start_night,
                start_night - Duration::minutes(1),
                false,
            )
            .unwrap();
    }

    // Seed 2 old events (95d old) and 1 recent event (10d old) on job 401.
    let snap = TrackedSnapshot::from_job(&sample_job("401", start_night));
    let t401 = store
        .get_tracked(Platform::Mostaql, "401")
        .unwrap()
        .unwrap();
    for (days_ago, label) in [(95, "old-1"), (92, "old-2"), (10, "recent")] {
        let ev = TrackedEvent {
            event_seq_id: 0,
            platform: Platform::Mostaql,
            external_id: "401".into(),
            event_kind: TrackedEventKind::FieldChanged,
            changed_fields: vec![TrackedFieldChange {
                field: "offers_count".into(),
                label: label.into(),
                old_value: Some("2".into()),
                new_value: Some("3".into()),
                is_high_signal: false,
            }],
            is_high_signal: false,
            snapshot: snap.clone(),
            recorded_at: start_night - Duration::days(days_ago),
            job_title: Some("Project 401".into()),
        };
        store.record_local_tracked_poll(&t401, Some(&ev)).unwrap();
    }

    let transport = Arc::new(ScriptedTransport::new(vec![HttpResponse {
        status: 200,
        url: String::new(),
        headers: BTreeMap::new(),
        body: mostaql_detail_html(1, 7, "Staggered poll detail"),
    }]));
    let engine = DesktopEngine::new(
        store.clone(),
        transport.clone(),
        clock.clone(),
        sink.clone(),
    );

    let mut loop_state = LocalTrackingLoopState::new();

    // 1. Startup tick (outside window): staggers next_poll_at across [5m, 10m], prunes 90d+ events, 0 HTTP calls.
    let polled = engine
        .run_local_tracking_tick(MonitoringMode::Local, &mut loop_state)
        .await
        .unwrap();
    assert_eq!(polled, 0);
    assert_eq!(transport.hits(), 0);
    let n1 = store
        .get_tracked(Platform::Mostaql, "401")
        .unwrap()
        .unwrap()
        .next_poll_at
        .unwrap();
    let n3 = store
        .get_tracked(Platform::Mostaql, "403")
        .unwrap()
        .unwrap()
        .next_poll_at
        .unwrap();
    assert_eq!(
        (n1 - start_night).num_seconds(),
        TRACKED_ACTIVE_POLL_MIN_SECS as i64
    );
    assert_eq!(
        (n3 - start_night).num_seconds(),
        TRACKED_ACTIVE_POLL_MAX_SECS as i64
    );
    // Initial prune deleted the 2 events > 90d old (baseline + 10d-old remain).
    assert_eq!(
        store
            .list_tracked_events(Platform::Mostaql, "401", 20)
            .unwrap()
            .len(),
        2
    );

    // 2. Insert another expired event and tick after 30 minutes (< 1h): prune must NOT run yet.
    let mid_night = start_night + Duration::minutes(30);
    clock.set(mid_night);
    let extra_old = TrackedEvent {
        event_seq_id: 0,
        platform: Platform::Mostaql,
        external_id: "401".into(),
        event_kind: TrackedEventKind::FieldChanged,
        changed_fields: vec![],
        is_high_signal: false,
        snapshot: snap,
        recorded_at: start_night - Duration::days(100),
        job_title: Some("Project 401".into()),
    };
    let t401_cur = store
        .get_tracked(Platform::Mostaql, "401")
        .unwrap()
        .unwrap();
    store
        .record_local_tracked_poll(&t401_cur, Some(&extra_old))
        .unwrap();
    engine
        .run_local_tracking_tick(MonitoringMode::Local, &mut loop_state)
        .await
        .unwrap();
    assert_eq!(
        store
            .list_tracked_events(Platform::Mostaql, "401", 20)
            .unwrap()
            .len(),
        3,
        "pruning must wait for the 1-hour cadence"
    );

    // 3. Scrape window opens (07:00 UTC = 10:00 Cairo, inside 09:00-21:00) and > 1h elapsed:
    // re-staggers all 3 watches from open_time (0 immediate stampede hits) AND prunes the old event!
    let open_time = DateTime::parse_from_rfc3339("2026-06-01T07:00:00Z")
        .unwrap()
        .with_timezone(&Utc);
    clock.set(open_time);
    let open_polled = engine
        .run_local_tracking_tick(MonitoringMode::Local, &mut loop_state)
        .await
        .unwrap();
    assert_eq!(
        open_polled, 0,
        "window open must stagger watches instead of stampeding"
    );
    assert_eq!(transport.hits(), 0);
    let open_n1 = store
        .get_tracked(Platform::Mostaql, "401")
        .unwrap()
        .unwrap()
        .next_poll_at
        .unwrap();
    let open_n3 = store
        .get_tracked(Platform::Mostaql, "403")
        .unwrap()
        .unwrap()
        .next_poll_at
        .unwrap();
    assert_eq!(
        (open_n1 - open_time).num_seconds(),
        TRACKED_ACTIVE_POLL_MIN_SECS as i64
    );
    assert_eq!(
        (open_n3 - open_time).num_seconds(),
        TRACKED_ACTIVE_POLL_MAX_SECS as i64
    );
    // Hourly prune deleted the extra 100d-old event!
    assert_eq!(
        store
            .list_tracked_events(Platform::Mostaql, "401", 20)
            .unwrap()
            .len(),
        2
    );

    // 4. Advance 5 minutes so ONLY the first staggered watch (401) is due -> polls exactly 1 job!
    clock.set(open_time + Duration::seconds(TRACKED_ACTIVE_POLL_MIN_SECS as i64));
    let due_polled = engine
        .run_local_tracking_tick(MonitoringMode::Local, &mut loop_state)
        .await
        .unwrap();
    assert_eq!(due_polled, 1);
    assert_eq!(transport.hits(), 1);
    let updated_401_job = store
        .get_job_by_composite_key(Platform::Mostaql, "401")
        .unwrap()
        .unwrap();
    assert_eq!(updated_401_job.job.offers_count, Some(7));
    assert_eq!(updated_401_job.job.description, "Staggered poll detail");
}

#[tokio::test]
async fn local_to_remote_queues_active_watches_with_bumped_epoch_and_clears_404_sync_pending() {
    use radar_desktop::PowerEvent;

    let dir = tempdir().unwrap();
    let server_store = ServerStore::open(dir.path().join("server_handoff.db")).unwrap();
    let desktop_store = DesktopStore::open(dir.path().join("desktop_handoff.db")).unwrap();
    let t0 = DateTime::parse_from_rfc3339("2026-06-01T12:00:00Z")
        .unwrap()
        .with_timezone(&Utc);
    let clock = Arc::new(FixedClock(Mutex::new(t0)));

    // Server only knows job "501"; job "502" was scraped locally in Local mode and is absent from server.
    let job_shared = sample_job("501", t0);
    let job_local_only = sample_job("502", t0);
    server_store.insert_job_if_unseen(&job_shared).unwrap();

    let app_state = Arc::new(AppState::new(
        server_store.clone(),
        Arc::new(NoopTransport),
        clock.clone(),
    ));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}");
    let srv_handle = tokio::spawn(async move {
        axum::serve(listener, build_router(app_state))
            .await
            .unwrap();
    });

    desktop_store.set_server_base_url(&base_url).unwrap();
    desktop_store
        .set_monitoring_mode(MonitoringMode::Local)
        .unwrap();
    desktop_store.set_local_window("00:00", "00:00").unwrap();
    desktop_store
        .insert_incoming_job(
            &job_shared,
            JobSource::Local,
            None,
            &[],
            NotificationState::NotMatched,
        )
        .unwrap();
    desktop_store
        .insert_incoming_job(
            &job_local_only,
            JobSource::Local,
            None,
            &[],
            NotificationState::NotMatched,
        )
        .unwrap();

    let sink = Arc::new(TrackingSink::default());
    let engine = DesktopEngine::new(
        desktop_store.clone(),
        Arc::new(NoopTransport),
        clock.clone(),
        sink,
    );

    // 1. Track both jobs during Local mode -> both start with sync_pending = false, ownership_epoch = 0.
    let (t501, _) = engine
        .toggle_job_tracked(Platform::Mostaql, "501", true)
        .await
        .unwrap();
    let (t502, _) = engine
        .toggle_job_tracked(Platform::Mostaql, "502", true)
        .await
        .unwrap();
    assert!(!t501.sync_pending);
    assert_eq!(t501.ownership_epoch, 0);
    assert!(!t502.sync_pending);
    assert_eq!(t502.ownership_epoch, 0);

    // 2. Suspend + 2h sleep + Resume staggers overdue tracked polls across 5–10m from wake time!
    engine.handle_power_event(PowerEvent::Suspend);
    let wake_at = t0 + Duration::hours(2);
    clock.set(wake_at);
    engine.handle_power_event(PowerEvent::Resume);
    let w501 = desktop_store
        .get_tracked(Platform::Mostaql, "501")
        .unwrap()
        .unwrap()
        .next_poll_at
        .unwrap();
    let w502 = desktop_store
        .get_tracked(Platform::Mostaql, "502")
        .unwrap()
        .unwrap()
        .next_poll_at
        .unwrap();
    assert!(
        w501 > wake_at && w502 > w501,
        "wake must stagger tracked next_poll_at: {w501:?} vs {w502:?}"
    );

    // 3. Switch Local -> Radar: queues active local watches with sync_pending = 1 and bumped ownership_epoch.
    let gen_id = engine.set_monitoring_mode(MonitoringMode::Radar).unwrap();
    let q501 = desktop_store
        .get_tracked(Platform::Mostaql, "501")
        .unwrap()
        .unwrap();
    let q502 = desktop_store
        .get_tracked(Platform::Mostaql, "502")
        .unwrap()
        .unwrap();
    assert!(q501.sync_pending);
    assert_eq!(q501.ownership_epoch, 1);
    assert!(q502.sync_pending);
    assert_eq!(q502.ownership_epoch, 1);

    // 4. Flush pending sync:
    //    - 501 (present on server) syncs cleanly with bumped ownership_epoch and NO duplicate baseline event.
    //    - 502 (absent from server -> HTTP 404) clears sync_pending = 0 instead of retrying forever.
    let flushed = engine
        .flush_pending_tracked_sync_for_generation(gen_id, &base_url)
        .await
        .unwrap();
    assert_eq!(flushed, 1);

    let srv_501 = server_store
        .get_tracked(Platform::Mostaql, "501")
        .unwrap()
        .expect("501 should be synced onto radar-server");
    assert_eq!(srv_501.ownership_epoch, 1);
    assert!(
        server_store
            .list_tracked_events_since(0, 50)
            .unwrap()
            .0
            .is_empty(),
        "bumped ownership_epoch handoff must not emit duplicate server baseline event"
    );

    assert!(
        desktop_store
            .list_pending_sync_tracked()
            .unwrap()
            .is_empty(),
        "HTTP 404 on server-missing job 502 must clear sync_pending instead of retrying forever"
    );
    let after_502 = desktop_store
        .get_tracked(Platform::Mostaql, "502")
        .unwrap()
        .unwrap();
    assert!(!after_502.sync_pending);

    srv_handle.abort();
}

#[tokio::test]
async fn catch_up_tracked_events_paginates_past_500_without_skipping_rows() {
    use std::collections::BTreeSet;

    let dir = tempdir().unwrap();
    let srv_store = ServerStore::open(dir.path().join("server_paginate.db")).unwrap();
    let dsk_store = DesktopStore::open(dir.path().join("desktop_paginate.db")).unwrap();
    // 12:00 UTC = 14:00 Cairo (outside default quiet hours).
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
    let server_url = format!("http://{}", listener.local_addr().unwrap());
    let srv_handle = tokio::spawn(async move {
        axum::serve(listener, build_router(srv_state))
            .await
            .unwrap();
    });

    // Track 10 jobs and generate 1,150 additional events (1,160 total including 10 baselines),
    // spanning 3 pages at the 500-event page limit (500 + 500 + 160).
    let mut expected_seqs = BTreeSet::new();
    let mut tracked_jobs = Vec::new();
    for idx in 1..=10usize {
        let id = format!("pg-{idx}");
        let j = sample_job(&id, now);
        srv_store.insert_job_if_unseen(&j).unwrap();
        dsk_store
            .insert_incoming_job(
                &j,
                JobSource::Server,
                Some(idx as i64),
                &[],
                NotificationState::NotMatched,
            )
            .unwrap();
        let (tracked, baseline_ev, _) = srv_store
            .upsert_tracked(
                Platform::Mostaql,
                &id,
                &UpsertTrackedRequest {
                    client_updated_at: now,
                    baseline_snapshot: Some(TrackedSnapshot::from_job(&j)),
                    ..UpsertTrackedRequest::default()
                },
                now,
            )
            .unwrap();
        if let Some(ev) = baseline_ev {
            expected_seqs.insert(ev.event_seq_id);
        }
        tracked_jobs.push(tracked);
    }

    // Add 115 events per job (1,150 events), placing 1 high-signal event on each of the 3 pages.
    let high_signal_indices = [10usize, 600usize, 1100usize];
    for step in 0..1_150usize {
        let tracked = &tracked_jobs[step % tracked_jobs.len()];
        let is_high = high_signal_indices.contains(&step);
        let ev = TrackedEvent {
            event_seq_id: 0,
            platform: tracked.platform,
            external_id: tracked.external_id.clone(),
            event_kind: if is_high {
                TrackedEventKind::CommsIncreased
            } else {
                TrackedEventKind::FieldChanged
            },
            changed_fields: vec![TrackedFieldChange {
                field: if is_high {
                    "ongoing_communications".into()
                } else {
                    "offers_count".into()
                },
                label: if is_high {
                    "Ongoing comms".into()
                } else {
                    "Offers".into()
                },
                old_value: Some(step.to_string()),
                new_value: Some((step + 1).to_string()),
                is_high_signal: is_high,
            }],
            is_high_signal: is_high,
            snapshot: tracked.latest_snapshot.clone().unwrap_or_default(),
            recorded_at: now + Duration::seconds((step as i64) + 1),
            job_title: Some(format!("Project {}", tracked.external_id)),
        };
        let stored = srv_store
            .record_tracked_poll_result(tracked, Some(&ev), None)
            .unwrap()
            .expect("expected stored tracked event");
        expected_seqs.insert(stored.event_seq_id);
    }
    assert_eq!(expected_seqs.len(), 1_160);
    let expected_latest = *expected_seqs.iter().max().unwrap();

    let sink = Arc::new(TrackingSink::default());
    let engine = DesktopEngine::new(
        dsk_store.clone(),
        Arc::new(NoopTransport),
        clock,
        sink.clone(),
    );
    let (generation, url) = engine.set_server_url(&server_url).unwrap();

    let applied = engine
        .catch_up_tracked_events_for_generation(generation, &url)
        .await
        .unwrap();
    assert_eq!(
        applied, 1_160,
        "must paginate and apply all 1,160 missed events across 3 pages"
    );
    assert_eq!(
        dsk_store.get_sync_state().unwrap().last_event_seq_id,
        expected_latest
    );

    // Every single event sequence ID across all 10 watches must be present in DesktopStore.
    let mut actual_seqs = BTreeSet::new();
    for idx in 1..=10usize {
        let id = format!("pg-{idx}");
        let evs = dsk_store
            .list_tracked_events(Platform::Mostaql, &id, 200)
            .unwrap();
        assert_eq!(evs.len(), 116, "watch {id} must have baseline + 115 events");
        for ev in evs {
            actual_seqs.insert(ev.event_seq_id);
        }
    }
    assert_eq!(actual_seqs, expected_seqs);

    // All 3 high-signal events (spanning pages 1, 2, and 3) coalesce into ONE summary notification.
    let summaries = sink.summaries.lock().unwrap().clone();
    assert_eq!(summaries.len(), 1);
    assert_eq!(summaries[0].len(), 3);

    // A follow-up catch-up sees zero new events and leaves the cursor unchanged.
    let again = engine
        .catch_up_tracked_events_for_generation(generation, &url)
        .await
        .unwrap();
    assert_eq!(again, 0);
    assert_eq!(
        dsk_store.get_sync_state().unwrap().last_event_seq_id,
        expected_latest
    );

    srv_handle.abort();
}

#[tokio::test]
async fn untrack_204_clears_sync_pending_in_flush_and_toggle_without_retrying() {
    use axum::extract::Request;
    use axum::http::Method;
    use axum::middleware::{self, Next};

    let dir = tempdir().unwrap();
    let srv_store = ServerStore::open(dir.path().join("server_204.db")).unwrap();
    let dsk_store = DesktopStore::open(dir.path().join("desktop_204.db")).unwrap();
    let t0 = DateTime::parse_from_rfc3339("2026-06-01T12:00:00Z")
        .unwrap()
        .with_timezone(&Utc);
    let clock = Arc::new(FixedClock(Mutex::new(t0)));

    // Jobs exist on both server and desktop, but NEITHER is tracked on radar-server so
    // DELETE /tracked/mostaql/{id} returns HTTP 204 No Content.
    for id in ["u1", "u2"] {
        let j = sample_job(id, t0);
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
    }

    let delete_hits = Arc::new(AtomicUsize::new(0));
    let hits_for_mw = Arc::clone(&delete_hits);
    let srv_state = Arc::new(AppState::new(
        srv_store,
        Arc::new(NoopTransport),
        clock.clone(),
    ));
    let router =
        build_router(srv_state).layer(middleware::from_fn(move |req: Request, next: Next| {
            let hits = Arc::clone(&hits_for_mw);
            async move {
                if req.method() == Method::DELETE && req.uri().path().starts_with("/tracked/") {
                    hits.fetch_add(1, Ordering::SeqCst);
                }
                next.run(req).await
            }
        }));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let server_url = format!("http://{}", listener.local_addr().unwrap());
    let srv_handle = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });

    let sink = Arc::new(TrackingSink::default());
    let engine = DesktopEngine::new(
        dsk_store.clone(),
        Arc::new(NoopTransport),
        clock.clone(),
        sink,
    );

    // Case 1 (offline flush path): job "u1" is tracked then untracked while offline (unreachable URL),
    // leaving `is_tracked = false, sync_pending = true`.
    engine.set_server_url("http://127.0.0.1:1").unwrap();
    let (tracked_offline, _) = engine
        .toggle_job_tracked(Platform::Mostaql, "u1", true)
        .await
        .unwrap();
    assert!(tracked_offline.is_tracked);
    assert!(tracked_offline.sync_pending);

    clock.advance(Duration::seconds(5));
    let (untracked_offline, _) = engine
        .toggle_job_tracked(Platform::Mostaql, "u1", false)
        .await
        .unwrap();
    assert!(!untracked_offline.is_tracked);
    assert!(untracked_offline.sync_pending);
    assert_eq!(dsk_store.list_pending_sync_tracked().unwrap().len(), 1);

    // Reconnect to live radar-server and flush pending sync -> DELETE returns 204 and clears sync_pending.
    let (generation, url) = engine.set_server_url(&server_url).unwrap();
    let flushed_first = engine
        .flush_pending_tracked_sync_for_generation(generation, &url)
        .await
        .unwrap();
    assert_eq!(flushed_first, 1);
    assert_eq!(delete_hits.load(Ordering::SeqCst), 1);
    assert!(
        dsk_store.list_pending_sync_tracked().unwrap().is_empty(),
        "HTTP 204 from DELETE /tracked must clear sync_pending in flush"
    );
    assert!(
        !dsk_store
            .get_tracked(Platform::Mostaql, "u1")
            .unwrap()
            .unwrap()
            .sync_pending
    );

    // Subsequent reconnect flush must send ZERO additional DELETE requests.
    let flushed_second = engine
        .flush_pending_tracked_sync_for_generation(generation, &url)
        .await
        .unwrap();
    assert_eq!(flushed_second, 0);
    assert_eq!(delete_hits.load(Ordering::SeqCst), 1);

    // Case 2 (direct toggle_job_tracked path): job "u2" was tracked offline (absent from server),
    // then untracked online via toggle_job_tracked -> DELETE returns 204 and clears sync_pending immediately.
    dsk_store
        .set_tracked_local(
            Platform::Mostaql,
            "u2",
            true,
            false,
            None,
            t0,
            clock.now_utc(),
            true,
        )
        .unwrap();
    clock.advance(Duration::seconds(5));
    let (untracked_online, _) = engine
        .toggle_job_tracked(Platform::Mostaql, "u2", false)
        .await
        .unwrap();
    assert!(!untracked_online.is_tracked);
    assert!(
        !untracked_online.sync_pending,
        "toggle_job_tracked must clear sync_pending after HTTP 204 DELETE"
    );
    assert_eq!(delete_hits.load(Ordering::SeqCst), 2);
    assert!(dsk_store.list_pending_sync_tracked().unwrap().is_empty());

    // Subsequent flush must NOT resend DELETE for "u2".
    let flushed_after_toggle = engine
        .flush_pending_tracked_sync_for_generation(generation, &url)
        .await
        .unwrap();
    assert_eq!(flushed_after_toggle, 0);
    assert_eq!(delete_hits.load(Ordering::SeqCst), 2);

    srv_handle.abort();
}

#[tokio::test]
async fn remote_detail_refresh_and_check_now_timeouts_exceed_moli_process_timeout() {
    use axum::Json;
    use axum::Router;
    use axum::routing::{get, post};
    use radar_core::{
        DEFAULT_MOLI_PROCESS_TIMEOUT_SECS, DEFAULT_MOLI_READINESS_TIMEOUT_SECS, DetailFetchStatus,
        ServerJob, TrackedCheckResponse, TrackedJob,
    };
    use radar_desktop::{REMOTE_MOLI_ACTION_TIMEOUT, ServerClient, SyncClientError};
    use std::time::Duration as StdDuration;

    // Static budget invariants: remote timeout must exceed server moli readiness & process timeouts.
    assert!(
        REMOTE_MOLI_ACTION_TIMEOUT > StdDuration::from_secs(DEFAULT_MOLI_READINESS_TIMEOUT_SECS),
        "remote timeout {:?} must exceed moli readiness timeout ({}s)",
        REMOTE_MOLI_ACTION_TIMEOUT,
        DEFAULT_MOLI_READINESS_TIMEOUT_SECS
    );
    assert!(
        REMOTE_MOLI_ACTION_TIMEOUT > StdDuration::from_secs(DEFAULT_MOLI_PROCESS_TIMEOUT_SECS),
        "remote timeout {:?} must exceed moli process timeout ({}s)",
        REMOTE_MOLI_ACTION_TIMEOUT,
        DEFAULT_MOLI_PROCESS_TIMEOUT_SECS
    );

    // Runtime check: a client with a short default timeout (50ms) times out on /health (which has
    // no per-request override), while refresh_job_detail and check_tracked_now both succeed past
    // 150ms because their per-request `.timeout(REMOTE_MOLI_ACTION_TIMEOUT)` overrides the client
    // default.
    let now = Utc::now();
    let sample = sample_job("slow-1", now);
    let server_job = ServerJob {
        seq_id: 1,
        job: sample.clone(),
        detail_status: DetailFetchStatus::Ready,
        detail_fetched_at: Some(now),
        detail_last_attempt_at: Some(now),
        detail_error: None,
    };
    let tracked_resp = TrackedCheckResponse {
        tracked: TrackedJob {
            platform: Platform::Mostaql,
            external_id: "slow-1".into(),
            is_tracked: true,
            tracking_state: TrackingState::Active,
            stop_reason: None,
            is_applied: false,
            manual_retrack_on_closed: false,
            next_poll_at: Some(now + Duration::minutes(5)),
            last_poll_at: Some(now),
            last_change_at: Some(now),
            last_manual_check_at: Some(now),
            consecutive_not_found: 0,
            consecutive_poll_failures: 0,
            ownership_epoch: 0,
            client_updated_at: now,
            first_seen_at: now,
            latest_snapshot: Some(TrackedSnapshot::from_job(&sample)),
            sync_pending: false,
            has_unread_high_signal: false,
        },
        event: None,
    };

    let router = Router::new()
        .route(
            "/health",
            get(|| async {
                tokio::time::sleep(StdDuration::from_millis(150)).await;
                Json(serde_json::json!({}))
            }),
        )
        .route(
            "/jobs/{platform}/{external_id}/refresh-detail",
            post({
                let job = server_job.clone();
                move || {
                    let job = job.clone();
                    async move {
                        tokio::time::sleep(StdDuration::from_millis(150)).await;
                        Json(job)
                    }
                }
            }),
        )
        .route(
            "/tracked/{platform}/{external_id}/check",
            post({
                let resp = tracked_resp.clone();
                move || {
                    let resp = resp.clone();
                    async move {
                        tokio::time::sleep(StdDuration::from_millis(150)).await;
                        Json(resp)
                    }
                }
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let srv_handle = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });

    let short_default_client = wreq::Client::builder()
        .no_proxy()
        .timeout(StdDuration::from_millis(50))
        .build()
        .unwrap();
    let client = ServerClient::with_client(short_default_client, &base_url);

    // Control: default client timeout (50ms) fires on 150ms /health response.
    let health_err = client
        .fetch_health()
        .await
        .expect_err("expected default client timeout to fire on /health");
    assert!(matches!(health_err, SyncClientError::Http(_)));

    // Both moli-backed remote endpoints override the client default timeout and succeed at 150ms.
    let refreshed = client
        .refresh_job_detail(Platform::Mostaql, "slow-1")
        .await
        .expect("refresh_job_detail must override short client timeout");
    assert_eq!(refreshed.job.external_id, "slow-1");

    let checked = client
        .check_tracked_now(Platform::Mostaql, "slow-1")
        .await
        .expect("check_tracked_now must override short client timeout");
    assert_eq!(checked.tracked.external_id, "slow-1");

    srv_handle.abort();
}

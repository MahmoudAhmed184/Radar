use chrono::{DateTime, Duration, Utc};
use eventsource_stream::Eventsource;
use futures_util::StreamExt;
use radar_core::{
    BoxFuture, ClientMetrics, Clock, CursorExpiredPayload, HealthStatus, HttpRequest, HttpResponse,
    HttpTransport, MetricValue, Platform, ProjectStatus, ScrapedJob, ServerEvent,
    TRACKED_ACTIVE_HARD_CAP, TrackedCheckResponse, TrackedEventsResponse, TrackedJob,
    TrackedListResponse, TransportError, UpsertTrackedRequest,
};
use radar_server::{AppState, build_router};
use radar_storage::ServerStore;
use std::collections::BTreeMap;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use tempfile::tempdir;
use tokio::net::TcpListener;

struct ManualClock {
    now: Mutex<DateTime<Utc>>,
}

impl ManualClock {
    fn new(now: DateTime<Utc>) -> Self {
        Self {
            now: Mutex::new(now),
        }
    }

    fn advance(&self, delta: Duration) {
        *self.now.lock().unwrap() += delta;
    }
}

impl Clock for ManualClock {
    fn now_utc(&self) -> DateTime<Utc> {
        *self.now.lock().unwrap()
    }
}

struct StaticHtmlTransport {
    html: Mutex<String>,
}

impl StaticHtmlTransport {
    fn new(html: impl Into<String>) -> Self {
        Self {
            html: Mutex::new(html.into()),
        }
    }
}

impl HttpTransport for StaticHtmlTransport {
    fn get(&self, req: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
        let body = self.html.lock().unwrap().clone();
        let url = req.url;
        Box::pin(async move {
            Ok(HttpResponse {
                status: 200,
                url,
                headers: BTreeMap::new(),
                body,
            })
        })
    }
}

fn sample_job(id: &str, now: DateTime<Utc>) -> ScrapedJob {
    ScrapedJob {
        platform: Platform::Mostaql,
        external_id: id.into(),
        title: format!("Tracked job {id}"),
        description: "Build a Rust API".into(),
        url: format!("https://mostaql.com/project/{id}"),
        budget_min: Some(100.0),
        budget_max: Some(300.0),
        currency: Some("USD".into()),
        budget_raw: None,
        category: None,
        skills: vec!["Rust".into()],
        offers_count: Some(5),
        offers_count_is_lower_bound: false,
        project_type: None,
        renew_every: None,
        renew_raw: None,
        duration_raw: Some("10 أيام".into()),
        duration_days: Some(10),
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
async fn tracked_api_enforces_25_cap_409_410_cursor_expired_and_60s_check_cooldown() {
    let dir = tempdir().unwrap();
    let store = ServerStore::open(dir.path().join("server.db")).unwrap();
    let now = DateTime::parse_from_rfc3339("2026-06-01T02:00:00Z") // outside default 09:00-21:00 Cairo window!
        .unwrap()
        .with_timezone(&Utc);
    let clock = Arc::new(ManualClock::new(now));
    let html = r#"
        <html><body>
        <div id="projectDetailsTab">
            <div class="carda__content"><p>Updated Rust project description</p></div>
            <div class="meta-row"><span>حالة المشروع</span><span class="meta-value">مفتوح</span></div>
            <div class="meta-row"><span>التواصلات الجارية</span><span class="meta-value">2</span></div>
            <div class="meta-row"><span>العروض</span><span class="meta-value">9</span></div>
        </div>
        </body></html>
    "#;
    let transport = Arc::new(StaticHtmlTransport::new(html));
    let state = Arc::new(AppState::new(store.clone(), transport, clock.clone()));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let router = build_router(state);
    let srv = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    let client = wreq::Client::builder().no_proxy().build().unwrap();

    for i in 0..=TRACKED_ACTIVE_HARD_CAP {
        store
            .insert_job_if_unseen(&sample_job(&i.to_string(), now))
            .unwrap();
    }

    // Track 25 jobs -> all 200 OK.
    for i in 0..TRACKED_ACTIVE_HARD_CAP {
        let resp = client
            .put(format!("{base}/tracked/mostaql/{i}"))
            .json(&UpsertTrackedRequest {
                client_updated_at: now,
                ..UpsertTrackedRequest::default()
            })
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);
    }

    // 26th job -> 409 Conflict.
    let resp = client
        .put(format!("{base}/tracked/mostaql/25"))
        .json(&UpsertTrackedRequest {
            client_updated_at: now,
            ..UpsertTrackedRequest::default()
        })
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 409);

    // GET /tracked returns snapshot + active_count = 25.
    let list: TrackedListResponse = client
        .get(format!("{base}/tracked"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(list.active_count, 25);

    // POST /tracked/mostaql/0/check bypasses sleeping schedule window (02:00 UTC) and returns event.
    let resp = client
        .post(format!("{base}/tracked/mostaql/0/check"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let checked: TrackedCheckResponse = resp.json().await.unwrap();
    let ev = checked.event.expect("expected comms_increased event");
    assert!(ev.is_high_signal);
    assert_eq!(ev.snapshot.ongoing_communications, Some(2));

    // Immediate second check hits 60s cooldown -> 429 + Retry-After.
    let resp = client
        .post(format!("{base}/tracked/mostaql/0/check"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 429);
    assert!(resp.headers().contains_key("retry-after"));

    // After 60s cooldown expires, check succeeds again.
    clock.advance(Duration::seconds(61));
    let resp = client
        .post(format!("{base}/tracked/mostaql/0/check"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);

    // GET /tracked/events?since_seq=0 returns events.
    let evs: TrackedEventsResponse = client
        .get(format!("{base}/tracked/events?since_seq=0"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(evs.events.len() >= 25);

    // Prune ALL events -> table is empty, watermark stays durable, HTTP 410 Gone returned.
    let watermark = store
        .prune_tracked_events(now + Duration::days(100))
        .unwrap();
    assert!(watermark >= 25);
    let resp = client
        .get(format!("{base}/tracked/events?since_seq=0"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 410);
    let expired: CursorExpiredPayload = resp.json().await.unwrap();
    assert_eq!(expired.reason, "cursor_expired");
    assert_eq!(expired.pruned_through_seq, watermark);

    // SSE /events with expired Last-Event-ID keeps HTTP 200 text/event-stream open and emits `event: cursor_expired`.
    let resp = client
        .get(format!("{base}/events"))
        .header("last-event-id", "0")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    assert!(
        resp.headers()
            .get("content-type")
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("text/event-stream")
    );
    let mut sse = resp.bytes_stream().eventsource();
    let ev = tokio::time::timeout(std::time::Duration::from_secs(5), sse.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(ev.event, "cursor_expired");
    let sse_payload: CursorExpiredPayload = serde_json::from_str(&ev.data).unwrap();
    assert_eq!(sse_payload.reason, "cursor_expired");
    assert_eq!(sse_payload.pruned_through_seq, watermark);

    // DELETE /tracked/mostaql/0 is idempotent.
    let resp = client
        .delete(format!("{base}/tracked/mostaql/0"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let deleted: TrackedJob = resp.json().await.unwrap();
    assert!(!deleted.is_tracked);

    srv.abort();
}

#[tokio::test]
async fn check_tracked_now_allowed_while_global_paused_and_rejects_disabled_platform() {
    let dir = tempdir().unwrap();
    let store = ServerStore::open(dir.path().join("server.db")).unwrap();
    let now = DateTime::parse_from_rfc3339("2026-06-01T10:00:00Z")
        .unwrap()
        .with_timezone(&Utc);
    let clock = Arc::new(ManualClock::new(now));
    let html = r#"
        <html><body>
        <div id="projectDetailsTab">
            <div class="carda__content"><p>Paused check now detail</p></div>
            <div class="meta-row"><span>حالة المشروع</span><span class="meta-value">مفتوح</span></div>
            <div class="meta-row"><span>التواصلات الجارية</span><span class="meta-value">1</span></div>
        </div>
        </body></html>
    "#;
    let transport = Arc::new(StaticHtmlTransport::new(html));
    let state = Arc::new(AppState::new(store.clone(), transport, clock));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let router = build_router(state);
    let srv = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    let client = wreq::Client::builder().no_proxy().build().unwrap();

    let job = sample_job("500", now);
    store.insert_job_if_unseen(&job).unwrap();
    let track_resp = client
        .put(format!("{base}/tracked/mostaql/500"))
        .json(&UpsertTrackedRequest {
            client_updated_at: now,
            ..UpsertTrackedRequest::default()
        })
        .send()
        .await
        .unwrap();
    assert_eq!(track_resp.status().as_u16(), 200);

    // Pause background polling globally.
    let pause_resp = client
        .post(format!("{base}/control/pause"))
        .send()
        .await
        .unwrap();
    assert_eq!(pause_resp.status().as_u16(), 200);
    assert!(store.get_config().unwrap().global_paused);

    // Explicit Check now still succeeds while global_paused is true.
    let check_resp = client
        .post(format!("{base}/tracked/mostaql/500/check"))
        .send()
        .await
        .unwrap();
    assert_eq!(check_resp.status().as_u16(), 200);
    let checked: TrackedCheckResponse = check_resp.json().await.unwrap();
    assert_eq!(
        checked
            .tracked
            .latest_snapshot
            .and_then(|s| s.ongoing_communications),
        Some(1)
    );

    // Immediate retry still hits 60s cooldown while paused.
    let cd_resp = client
        .post(format!("{base}/tracked/mostaql/500/check"))
        .send()
        .await
        .unwrap();
    assert_eq!(cd_resp.status().as_u16(), 429);

    // Disabled platform is rejected with 409 Conflict even while paused.
    store
        .set_platform_enabled(Platform::Mostaql, false)
        .unwrap();
    let disabled_resp = client
        .post(format!("{base}/tracked/mostaql/500/check"))
        .send()
        .await
        .unwrap();
    assert_eq!(disabled_resp.status().as_u16(), 409);

    srv.abort();
}

struct PlatformAwareTransport {
    mostaql_hits: AtomicUsize,
    khamsat_hits: AtomicUsize,
}

impl PlatformAwareTransport {
    fn new() -> Self {
        Self {
            mostaql_hits: AtomicUsize::new(0),
            khamsat_hits: AtomicUsize::new(0),
        }
    }
}

impl HttpTransport for PlatformAwareTransport {
    fn get(&self, req: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
        let url = req.url;
        if url.contains("mostaql.com") {
            self.mostaql_hits.fetch_add(1, Ordering::SeqCst);
            let mut headers = BTreeMap::new();
            headers.insert("retry-after".to_string(), "120".to_string());
            Box::pin(async move {
                Ok(HttpResponse {
                    status: 429,
                    url,
                    headers,
                    body: "rate limited".to_string(),
                })
            })
        } else {
            self.khamsat_hits.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                Ok(HttpResponse {
                    status: 200,
                    url,
                    headers: BTreeMap::new(),
                    body: r#"
                        <html><body>
                        <section class="topic-main">
                            <article class="replace_urls"><p>Khamsat request detail body</p></article>
                        </section>
                        </body></html>
                    "#
                    .to_string(),
                })
            })
        }
    }
}

#[tokio::test]
async fn tracking_pass_halts_remaining_watches_for_blocked_platform_in_same_pass() {
    let dir = tempdir().unwrap();
    let store = ServerStore::open(dir.path().join("server_backoff.db")).unwrap();
    // 10:00 UTC = 13:00 Cairo (DST in June, inside default 09:00-21:00 Cairo window).
    let now = DateTime::parse_from_rfc3339("2026-06-01T10:00:00Z")
        .unwrap()
        .with_timezone(&Utc);
    let clock = Arc::new(ManualClock::new(now));
    let transport = Arc::new(PlatformAwareTransport::new());
    let state = Arc::new(AppState::new(
        store.clone(),
        transport.clone(),
        clock.clone(),
    ));
    let mut events_rx = state.events_tx.subscribe();

    // Seed 5 due Mostaql watches + 1 due Khamsat watch so all 6 are returned in the same pass.
    for i in 1..=5 {
        let job = sample_job(&format!("m{i}"), now);
        store.insert_job_if_unseen(&job).unwrap();
        store
            .upsert_tracked(
                Platform::Mostaql,
                &job.external_id,
                &UpsertTrackedRequest {
                    client_updated_at: now,
                    ..UpsertTrackedRequest::default()
                },
                now,
            )
            .unwrap();
    }
    let mut khamsat_job = sample_job("k1", now);
    khamsat_job.platform = Platform::Khamsat;
    khamsat_job.url = "https://khamsat.com/community/requests/k1".into();
    store.insert_job_if_unseen(&khamsat_job).unwrap();
    store
        .upsert_tracked(
            Platform::Khamsat,
            "k1",
            &UpsertTrackedRequest {
                client_updated_at: now,
                ..UpsertTrackedRequest::default()
            },
            now,
        )
        .unwrap();

    let config = store.get_config().unwrap();
    let polled = state
        .run_tracking_pass_with_config(&config, now)
        .await
        .unwrap();

    // Exactly 1 Mostaql watch was attempted (then blocked -> halting the remaining 4 Mostaql watches),
    // while the 1 Khamsat watch on a different platform still polled cleanly.
    assert_eq!(polled, 2);
    assert_eq!(
        transport.mostaql_hits.load(Ordering::SeqCst),
        1,
        "remaining Mostaql watches in the same pass must skip immediately after first block"
    );
    assert_eq!(
        transport.khamsat_hits.load(Ordering::SeqCst),
        1,
        "other platforms must not be halted by Mostaql backoff"
    );

    let health = store.get_platform_health(Platform::Mostaql).unwrap();
    assert_eq!(health.consecutive_http_failures, 1);
    assert_eq!(health.last_http_status, Some(429));
    assert_eq!(health.status, HealthStatus::Backoff);
    assert_eq!(health.backoff_until, Some(now + Duration::seconds(120)));

    // Verify no false 3-strike warning was broadcast during the pass.
    while let Ok(ev) = events_rx.try_recv() {
        if let ServerEvent::Health { warning, .. } = ev {
            assert!(
                warning.is_none(),
                "single blocked pass must not escalate to 3-strike warning: {warning:?}"
            );
        }
    }

    // Immediate subsequent pass while backoff_until is active makes zero Mostaql calls.
    let polled_again = state
        .run_tracking_pass_with_config(&config, now + Duration::seconds(30))
        .await
        .unwrap();
    assert_eq!(polled_again, 0);
    assert_eq!(transport.mostaql_hits.load(Ordering::SeqCst), 1);
}

use chrono::{DateTime, Duration, Utc};
use eventsource_stream::Eventsource;
use futures_util::StreamExt;
use radar_core::{
    BoxFuture, ClientMetrics, Clock, CursorExpiredPayload, HttpRequest, HttpResponse,
    HttpTransport, MetricValue, Platform, ProjectStatus, ScrapedJob, TRACKED_ACTIVE_HARD_CAP,
    TrackedCheckResponse, TrackedEventsResponse, TrackedJob, TrackedListResponse, TransportError,
    UpsertTrackedRequest,
};
use radar_server::{AppState, build_router};
use radar_storage::ServerStore;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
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

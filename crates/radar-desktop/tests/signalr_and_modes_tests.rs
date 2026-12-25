use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, TimeZone, Utc};
use futures_util::StreamExt;
use radar_core::{
    BoxFuture, Clock, HealthWarning, HttpRequest, HttpResponse, HttpTransport, JobSource,
    MonitoringMode, NotificationTraySink, Platform, QuietHoursConfig, ScrapedJob, TransportError,
};
use radar_desktop::{
    DesktopEngine, SIGNALR_RS, SignalRClientConfig, SignalRConnectionState, SignalREvent,
    build_signalr_ws_url, connect_and_handshake, fetch_health_hub_path, fetch_providers,
    map_signalr_job_value, negotiate_signalr, parse_signalr_record, split_signalr_records,
    validate_hub_path,
};
use radar_storage::{DesktopStore, JobListFilter};
use serde_json::json;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::tempdir;
use tokio::net::TcpListener;
use tokio::sync::watch;

struct FakeClock(Mutex<DateTime<Utc>>);
impl FakeClock {
    fn new(dt: DateTime<Utc>) -> Arc<Self> {
        Arc::new(Self(Mutex::new(dt)))
    }
    fn set(&self, dt: DateTime<Utc>) {
        *self.0.lock().unwrap() = dt;
    }
}
impl Clock for FakeClock {
    fn now_utc(&self) -> DateTime<Utc> {
        *self.0.lock().unwrap()
    }
}

const NAFEZLY_LIST: &str = include_str!("../../../fixtures/nafezly/list.html");
const NAFEZLY_DETAIL: &str = include_str!("../../../fixtures/nafezly/detail.html");

struct NafezlyTransport;
impl HttpTransport for NafezlyTransport {
    fn get(&self, req: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
        let (status, body) = if req.url == Platform::Nafezly.listing_url() {
            (200, NAFEZLY_LIST)
        } else if req.url.contains("nafezly.com/project/902") {
            (200, NAFEZLY_DETAIL)
        } else {
            (404, "")
        };
        let mut headers = BTreeMap::new();
        headers.insert("content-type".into(), "text/html; charset=UTF-8".into());
        Box::pin(async move {
            Ok(HttpResponse {
                status,
                url: req.url,
                headers,
                body: body.to_string(),
            })
        })
    }
}

#[derive(Default)]
struct RecordingSink {
    jobs: Mutex<Vec<String>>,
    admin_messages: Mutex<Vec<(String, String, Option<String>)>>,
    badge_updates: Mutex<Vec<u32>>,
}

impl NotificationTraySink for RecordingSink {
    fn notify_job(&self, job: &ScrapedJob, _: &[String]) -> Result<(), String> {
        self.jobs.lock().unwrap().push(job.composite_key());
        Ok(())
    }
    fn notify_job_summary(&self, _: Platform, _: usize) -> Result<(), String> {
        Ok(())
    }
    fn notify_health_warning(&self, _: &HealthWarning) -> Result<(), String> {
        Ok(())
    }
    fn notify_admin_message(
        &self,
        title: &str,
        body: &str,
        url: Option<&str>,
    ) -> Result<(), String> {
        self.admin_messages.lock().unwrap().push((
            title.to_string(),
            body.to_string(),
            url.map(ToOwned::to_owned),
        ));
        Ok(())
    }
    fn notify_test(&self) -> Result<(), String> {
        Ok(())
    }
    fn set_unread_badge(&self, count: u32) {
        self.badge_updates.lock().unwrap().push(count);
    }
}

#[derive(Clone)]
struct MockSignalRState {
    hub_path: Option<String>,
    providers_status: u16,
    providers_body: String,
    negotiate_body: serde_json::Value,
    handshake_response: String,
    extra_frames: Vec<String>,
    stall_after_handshake: bool,
    seen_ws_ids: Arc<Mutex<Vec<String>>>,
}

async fn spawn_mock_signalr(state: MockSignalRState) -> (String, tokio::task::JoinHandle<()>) {
    let app = Router::new()
        .route(
            "/health",
            get(|State(st): State<MockSignalRState>| async move {
                let body = match st.hub_path {
                    Some(p) => json!({ "status": "ok", "hubPath": p }),
                    None => json!({ "status": "ok" }),
                };
                Json(body)
            }),
        )
        .route(
            "/api/providers",
            get(|State(st): State<MockSignalRState>| async move {
                (
                    axum::http::StatusCode::from_u16(st.providers_status).unwrap(),
                    st.providers_body,
                )
            }),
        )
        .route(
            "/jobNotificationHub/negotiate",
            post(|State(st): State<MockSignalRState>| async move { Json(st.negotiate_body) }),
        )
        .route(
            "/customHub/negotiate",
            post(|State(st): State<MockSignalRState>| async move { Json(st.negotiate_body) }),
        )
        .route(
            "/jobNotificationHub",
            get(
                |ws: WebSocketUpgrade,
                 Query(q): Query<HashMap<String, String>>,
                 State(st): State<MockSignalRState>| async move {
                    if let Some(id) = q.get("id") {
                        st.seen_ws_ids.lock().unwrap().push(id.clone());
                    }
                    ws.on_upgrade(move |socket| handle_mock_ws(socket, st))
                },
            ),
        )
        .route(
            "/customHub",
            get(
                |ws: WebSocketUpgrade,
                 Query(q): Query<HashMap<String, String>>,
                 State(st): State<MockSignalRState>| async move {
                    if let Some(id) = q.get("id") {
                        st.seen_ws_ids.lock().unwrap().push(id.clone());
                    }
                    ws.on_upgrade(move |socket| handle_mock_ws(socket, st))
                },
            ),
        )
        .with_state(state);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), handle)
}

async fn handle_mock_ws(mut socket: WebSocket, st: MockSignalRState) {
    // Wait for SignalR handshake frame.
    let _ = socket.recv().await;
    let _ = socket
        .send(Message::Text(st.handshake_response.into()))
        .await;
    for frame in st.extra_frames {
        let _ = socket.send(Message::Text(frame.into())).await;
    }
    if st.stall_after_handshake {
        // Hold socket open silently to trigger inactivity timeout reconnect.
        tokio::time::sleep(Duration::from_secs(5)).await;
    } else {
        while let Some(Ok(_)) = socket.next().await {}
    }
}

#[test]
fn hub_path_validation_and_ws_url_encoding() {
    assert_eq!(validate_hub_path(Some("/customHub")), "/customHub");
    assert_eq!(validate_hub_path(Some("/customHub/")), "/customHub");
    assert_eq!(
        validate_hub_path(Some("//evil.com/hub")),
        "/jobNotificationHub"
    );
    assert_eq!(validate_hub_path(Some("/../secret")), "/jobNotificationHub");
    assert_eq!(
        validate_hub_path(Some("/hub?foo=bar")),
        "/jobNotificationHub"
    );
    assert_eq!(validate_hub_path(Some("/hub#frag")), "/jobNotificationHub");
    assert_eq!(validate_hub_path(Some("no-slash")), "/jobNotificationHub");
    assert_eq!(validate_hub_path(None), "/jobNotificationHub");

    let url_tok = build_signalr_ws_url(
        "https://signalr.example:5000",
        "/customHub",
        Some("tok+1/2=="),
        Some("conn-id"),
    )
    .unwrap();
    assert!(url_tok.starts_with("wss://signalr.example:5000/customHub?id="));
    assert!(url_tok.contains("tok%2B1%2F2%3D%3D"));

    let url_fallback = build_signalr_ws_url(
        "http://127.0.0.1:5000",
        "/jobNotificationHub",
        None,
        Some("cid-9"),
    )
    .unwrap();
    assert_eq!(
        url_fallback,
        "ws://127.0.0.1:5000/jobNotificationHub?id=cid-9"
    );
}

#[test]
fn signalr_record_splitting_handshake_and_malformed_job_filtering() {
    let coalesced = format!(
        "{{}}{rs}{{\"type\":6}}{rs}{{\"type\":7,\"error\":\"bye\",\"allowReconnect\":true}}{rs}",
        rs = SIGNALR_RS
    );
    let parts = split_signalr_records(&coalesced);
    assert_eq!(parts.len(), 3);
    assert!(matches!(
        parse_signalr_record(parts[0], true),
        radar_desktop::SignalRRecord::HandshakeOk
    ));
    assert!(matches!(
        parse_signalr_record(parts[1], false),
        radar_desktop::SignalRRecord::Event(SignalREvent::Ping)
    ));
    assert!(matches!(
        parse_signalr_record(parts[2], false),
        radar_desktop::SignalRRecord::Event(SignalREvent::Close { .. })
    ));

    let err_rec = parse_signalr_record(r#"{"error":"protocol mismatch"}"#, true);
    assert!(matches!(
        err_rec,
        radar_desktop::SignalRRecord::HandshakeError(_)
    ));

    let scraped_at = Utc.with_ymd_and_hms(2026, 12, 25, 10, 0, 0).unwrap();
    // Valid job with unparseable postedAt -> posted_at stays None (C6).
    let valid = map_signalr_job_value(
        &json!({
            "id": "12345",
            "platformId": "MOSTAQL",
            "title": "Build Rust tool",
            "url": "https://mostaql.com/project/12345",
            "budget": "$100 - $250",
            "bidsText": "5 offers",
            "postedAt": "nonsense-date",
            "tags": ["Rust", "SQLite"]
        }),
        scraped_at,
    )
    .expect("valid job should parse");
    assert_eq!(valid.platform, Platform::Mostaql);
    assert_eq!(valid.external_id, "12345");
    assert_eq!(valid.budget_min, Some(100.0));
    assert_eq!(valid.budget_max, Some(250.0));
    assert_eq!(valid.offers_count, Some(5));
    assert_eq!(valid.posted_at, None);
    assert_eq!(valid.skills, vec!["Rust", "SQLite"]);

    // Unknown platform & non-http(s) url skipped.
    assert!(
        map_signalr_job_value(
            &json!({
                "id": "1",
                "platformId": "upwork",
                "title": "Unknown",
                "url": "https://example.com/1"
            }),
            scraped_at
        )
        .is_none()
    );
    assert!(
        map_signalr_job_value(
            &json!({
                "id": "2",
                "platformId": "mostaql",
                "title": "Bad scheme",
                "url": "javascript:alert(1)"
            }),
            scraped_at
        )
        .is_none()
    );
}

#[tokio::test]
async fn mock_signalr_negotiate_handshake_coalesced_frames_and_provider_fallback() {
    let seen_ids = Arc::new(Mutex::new(Vec::new()));
    let coalesced = format!(
        "{{}}{rs}{{\"type\":1,\"target\":\"NewJobsDetected\",\"arguments\":[{{\"timestamp\":\"2026-12-25T10:00:00Z\",\"jobs\":[{{\"id\":\"9001\",\"platformId\":\"Mostaql\",\"title\":\"Valid SignalR Job\",\"url\":\"https://mostaql.com/project/9001\",\"description\":\"Verbatim\"}},{{\"id\":\"9002\",\"platformId\":\"unknown_plat\",\"title\":\"Skip Me\",\"url\":\"https://example.com/2\"}}]}}]}}{rs}{{\"type\":1,\"target\":\"AdminMessageReceived\",\"arguments\":[{{\"title\":\"Notice\",\"body\":\"Maintenance\",\"url\":\"https://example.com/status\"}}]}}{rs}",
        rs = SIGNALR_RS
    );
    let (url, server) = spawn_mock_signalr(MockSignalRState {
        hub_path: Some("/customHub".into()),
        providers_status: 500,
        providers_body: "oops".into(),
        negotiate_body: json!({
            "connectionToken": "tok-abc",
            "connectionId": "cid-fallback",
            "availableTransports": [{ "transport": "WebSockets" }]
        }),
        handshake_response: coalesced,
        extra_frames: vec![],
        stall_after_handshake: false,
        seen_ws_ids: Arc::clone(&seen_ids),
    })
    .await;

    let client = wreq::Client::builder().no_proxy().build().unwrap();
    let hub = fetch_health_hub_path(&client, &url, Duration::from_secs(3))
        .await
        .unwrap();
    assert_eq!(hub, "/customHub");

    // Failed /api/providers falls back to Mostaql, Khamsat, Nafezly.
    let providers = fetch_providers(&client, &url, Duration::from_secs(3)).await;
    assert_eq!(providers.len(), 3);
    assert!(providers.contains(&Platform::Mostaql));
    assert!(providers.contains(&Platform::Khamsat));
    assert!(providers.contains(&Platform::Nafezly));
    assert!(!providers.contains(&Platform::Kafiil));

    let ws_url = negotiate_signalr(&client, &url, &hub, Duration::from_secs(3))
        .await
        .unwrap();
    let (_ws, trailing) = connect_and_handshake(&client, &ws_url, Duration::from_secs(3))
        .await
        .unwrap();
    assert_eq!(seen_ids.lock().unwrap().as_slice(), &["tok-abc"]);
    assert_eq!(trailing.len(), 2);

    // Feed trailing events into DesktopEngine in SignalR mode.
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    store.set_monitoring_mode(MonitoringMode::SignalR).unwrap();
    store
        .update_quiet_hours(&QuietHoursConfig {
            enabled: false,
            ..QuietHoursConfig::default()
        })
        .unwrap();
    let sink = Arc::new(RecordingSink::default());
    let engine = DesktopEngine::new(
        store.clone(),
        Arc::new(NafezlyTransport),
        FakeClock::new(Utc.with_ymd_and_hms(2026, 12, 25, 10, 0, 0).unwrap()),
        sink.clone(),
    );
    let generation = engine.set_signalr_server_url(&url).unwrap().0;
    for ev in trailing {
        assert!(!engine.handle_signalr_event(generation, ev));
    }
    let stored = store.list_jobs(JobListFilter::All, None, 10).unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].source, JobSource::SignalR);
    assert_eq!(stored[0].job.external_id, "9001");
    assert_eq!(sink.jobs.lock().unwrap().len(), 1);
    assert_eq!(
        sink.admin_messages.lock().unwrap().as_slice(),
        &[(
            "Notice".to_string(),
            "Maintenance".to_string(),
            Some("https://example.com/status".to_string()),
        )]
    );

    // Blank and unsafe-scheme AdminMessageReceived handling.
    engine.handle_signalr_event(
        generation,
        SignalREvent::AdminMessageReceived {
            title: "  ".into(),
            body: "".into(),
            url: Some("https://example.com".into()),
        },
    );
    assert_eq!(sink.admin_messages.lock().unwrap().len(), 1);
    engine.handle_signalr_event(
        generation,
        SignalREvent::AdminMessageReceived {
            title: "Unsafe".into(),
            body: "Click".into(),
            url: Some("javascript:alert(1)".into()),
        },
    );
    assert_eq!(sink.admin_messages.lock().unwrap()[1].2, None);

    // Missing WebSockets transport produces clear error.
    let (no_ws_url, no_ws_server) = spawn_mock_signalr(MockSignalRState {
        hub_path: None,
        providers_status: 200,
        providers_body: r#"["mostaql"]"#.into(),
        negotiate_body: json!({
            "connectionId": "cid-only",
            "availableTransports": [{ "transport": "ServerSentEvents" }]
        }),
        handshake_response: format!("{{}}{SIGNALR_RS}"),
        extra_frames: vec![],
        stall_after_handshake: false,
        seen_ws_ids: Arc::new(Mutex::new(Vec::new())),
    })
    .await;
    let err = negotiate_signalr(
        &client,
        &no_ws_url,
        "/jobNotificationHub",
        Duration::from_secs(3),
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("WebSockets"));

    // Handshake error rejected.
    let (bad_hs_url, bad_hs_server) = spawn_mock_signalr(MockSignalRState {
        hub_path: None,
        providers_status: 200,
        providers_body: r#"["mostaql"]"#.into(),
        negotiate_body: json!({
            "connectionId": "cid-only",
            "availableTransports": [{ "transport": "WebSockets" }]
        }),
        handshake_response: format!("{{\"error\":\"denied\"}}{SIGNALR_RS}"),
        extra_frames: vec![],
        stall_after_handshake: false,
        seen_ws_ids: Arc::new(Mutex::new(Vec::new())),
    })
    .await;
    let bad_ws_url = negotiate_signalr(
        &client,
        &bad_hs_url,
        "/jobNotificationHub",
        Duration::from_secs(3),
    )
    .await
    .unwrap();
    let hs_err = connect_and_handshake(&client, &bad_ws_url, Duration::from_secs(3))
        .await
        .unwrap_err();
    assert!(hs_err.to_string().contains("denied"));

    server.abort();
    no_ws_server.abort();
    bad_hs_server.abort();
}

#[tokio::test]
async fn mode_switch_coordinator_cycles_and_inactivity_timeout_reconnects() {
    let seen_ids = Arc::new(Mutex::new(Vec::new()));
    let (url, server) = spawn_mock_signalr(MockSignalRState {
        hub_path: None,
        providers_status: 200,
        providers_body: r#"["mostaql","khamsat"]"#.into(),
        negotiate_body: json!({
            "connectionId": "cid-reconnect",
            "availableTransports": [{ "transport": "WebSockets" }]
        }),
        handshake_response: format!("{{}}{SIGNALR_RS}"),
        extra_frames: vec![],
        stall_after_handshake: true,
        seen_ws_ids: Arc::clone(&seen_ids),
    })
    .await;

    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let clock = FakeClock::new(Utc.with_ymd_and_hms(2026, 12, 25, 10, 0, 0).unwrap());
    let sink = Arc::new(RecordingSink::default());
    let engine = DesktopEngine::new(
        store.clone(),
        Arc::new(NafezlyTransport),
        clock.clone(),
        sink,
    );
    engine.set_signalr_client_config(SignalRClientConfig {
        connect_timeout: Duration::from_secs(2),
        request_timeout: Duration::from_secs(2),
        inactivity_timeout: Duration::from_millis(120),
        min_backoff: Duration::from_millis(40),
        max_backoff: Duration::from_millis(80),
    });
    engine.set_local_stagger_step(Duration::from_millis(10));

    let (stop_tx, stop_rx) = watch::channel(false);
    let coord_engine = engine.clone();
    let coord_task = tokio::spawn(async move {
        coord_engine.run_mode_coordinator(stop_rx).await;
    });

    // Empty SignalR server URL stays NotConfigured with no reconnect loop.
    engine.set_monitoring_mode(MonitoringMode::SignalR).unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        engine.signalr_state(),
        SignalRConnectionState::NotConfigured
    );

    // Setting valid URL connects and reconnects after inactivity timeout.
    engine.set_signalr_server_url(&url).unwrap();
    tokio::time::sleep(Duration::from_millis(450)).await;
    assert!(
        seen_ids.lock().unwrap().len() >= 2,
        "expected inactivity timeout reconnect to open >= 2 WS connections, got {:?}",
        *seen_ids.lock().unwrap()
    );

    // Cycle to Local -> Cairo window & pause gating.
    engine.set_monitoring_mode(MonitoringMode::Local).unwrap();
    engine.set_local_paused(true).unwrap();
    assert_eq!(
        engine
            .poll_local_scraper_once(MonitoringMode::Local, Platform::Nafezly)
            .await
            .unwrap(),
        0
    );
    engine.set_local_paused(false).unwrap();
    // Outside window (12:00 Cairo vs 23:00–07:00) skips poll.
    clock.set(Utc.with_ymd_and_hms(2026, 12, 25, 10, 0, 0).unwrap());
    engine.set_local_window("23:00", "07:00").unwrap();
    assert_eq!(
        engine
            .poll_local_scraper_once(MonitoringMode::Local, Platform::Nafezly)
            .await
            .unwrap(),
        0
    );
    // 00:00–00:00 spans 24h and tags jobs as JobSource::Local.
    engine.set_local_window("00:00", "00:00").unwrap();
    let inserted = engine
        .poll_local_scraper_once(MonitoringMode::Local, Platform::Nafezly)
        .await
        .unwrap();
    assert!(inserted > 0);
    assert!(
        store
            .list_jobs(JobListFilter::All, Some(Platform::Nafezly), 100)
            .unwrap()
            .iter()
            .all(|j| j.source == JobSource::Local)
    );

    // Cycle back to Radar server cleanly with zero leaked tasks.
    engine.set_monitoring_mode(MonitoringMode::Radar).unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    let _ = stop_tx.send(true);
    coord_task.await.unwrap();
    server.abort();
}

use chrono::{DateTime, TimeZone, Utc};
use eventsource_stream::Eventsource;
use futures_util::StreamExt;
use radar_core::{
    BoxFuture, Clock, HttpRequest, HttpResponse, HttpTransport, JobsPage, Platform, ServerConfig,
    ServerEvent, ServerHealthSnapshot, TransportError,
};
use radar_server::{AppState, build_router, validate_tailscale_ip};
use radar_storage::ServerStore;
use std::collections::BTreeMap;
use std::net::IpAddr;
use std::sync::Arc;
use tempfile::tempdir;
use tokio::net::TcpListener;

const NAFEZLY_LIST: &str = include_str!("../../../fixtures/nafezly/list.html");
const NAFEZLY_DETAIL: &str = include_str!("../../../fixtures/nafezly/detail.html");

struct FixedClock(DateTime<Utc>);
impl Clock for FixedClock {
    fn now_utc(&self) -> DateTime<Utc> {
        self.0
    }
}

struct FixtureTransport;
impl HttpTransport for FixtureTransport {
    fn get(&self, req: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
        let (status, body) = if req.url == Platform::Nafezly.listing_url() {
            (200, NAFEZLY_LIST)
        } else if req.url.contains("/project/902") {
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

#[test]
fn tailscale_ip_validator_accepts_only_tailscale_ranges() {
    let ok_ips = [
        "100.64.0.1",
        "100.100.100.100",
        "100.127.255.254",
        "fd7a:115c:a1e0::1",
    ];
    for s in ok_ips {
        let ip: IpAddr = s.parse().unwrap();
        assert!(
            validate_tailscale_ip(ip).is_ok(),
            "expected {ip} to be accepted"
        );
    }

    let bad_ips = [
        "0.0.0.0",
        "::",
        "127.0.0.1",
        "192.168.1.5",
        "10.0.0.1",
        "8.8.8.8",
        "100.63.255.255",
        "100.128.0.1",
    ];
    for s in bad_ips {
        let ip: IpAddr = s.parse().unwrap();
        assert!(
            validate_tailscale_ip(ip).is_err(),
            "expected {ip} to be rejected"
        );
    }
}

#[tokio::test]
async fn axum_server_exposes_catchup_sse_stream_and_control_endpoints() {
    let dir = tempdir().unwrap();
    let store = ServerStore::open(dir.path().join("server.db")).unwrap();
    let clock = Arc::new(FixedClock(
        Utc.with_ymd_and_hms(2026, 12, 22, 10, 0, 0).unwrap(),
    )); // 12:00 EET
    let state = Arc::new(AppState::new(store, Arc::new(FixtureTransport), clock));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}");
    let app = build_router(Arc::clone(&state));
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let client = wreq::Client::builder().build().unwrap();

    // Subscribe to live SSE stream before running a poll cycle.
    let sse_resp = client.get(format!("{base}/events")).send().await.unwrap();
    assert_eq!(sse_resp.status().as_u16(), 200);
    let mut sse_stream = sse_resp.bytes_stream().eventsource();

    // Trigger scrape -> SQLite -> SSE broadcast.
    state.run_poll_once(Platform::Nafezly).await.unwrap();

    let first_event = tokio::time::timeout(std::time::Duration::from_secs(5), sse_stream.next())
        .await
        .expect("timed out waiting for SSE event")
        .expect("stream ended")
        .expect("valid SSE frame");
    assert_eq!(first_event.event, "job");
    assert_eq!(first_event.id, "1");
    let parsed_ev: ServerEvent = serde_json::from_str(&first_event.data).unwrap();
    match parsed_ev {
        ServerEvent::Job { job } => {
            assert_eq!(job.seq_id, 1);
            assert_eq!(job.job.platform, Platform::Nafezly);
            assert_eq!(job.job.external_id, "902");
            assert_eq!(job.job.budget_raw.as_deref(), Some("$100"));
            assert_eq!(job.job.duration_raw.as_deref(), Some("7 أيام"));
            assert_eq!(job.job.duration_days, Some(7));
            assert_eq!(
                job.job.project_status,
                Some(radar_core::ProjectStatus::Open)
            );
            assert_eq!(job.job.project_type, None);
            assert!(job.job.client_metrics_json.is_some());
        }
        other => panic!("expected job event, got {other:?}"),
    }

    // Catch-up endpoint returns the persisted job for since_seq=0 and empty for since_seq=1.
    let page0: JobsPage = client
        .get(format!("{base}/jobs?since_seq=0"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(page0.jobs.len(), 1);
    assert_eq!(page0.jobs[0].job.budget_raw.as_deref(), Some("$100"));
    assert_eq!(page0.jobs[0].job.duration_raw.as_deref(), Some("7 أيام"));
    assert_eq!(page0.jobs[0].job.duration_days, Some(7));
    assert_eq!(
        page0.jobs[0].job.project_status,
        Some(radar_core::ProjectStatus::Open)
    );
    assert_eq!(page0.jobs[0].job.project_type, None);
    assert!(page0.jobs[0].job.client_metrics_json.is_some());
    assert_eq!(page0.latest_seq_id, 1);
    assert!(!page0.has_more);

    let page1: JobsPage = client
        .get(format!("{base}/jobs?since_seq=1"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(page1.jobs.is_empty());

    // Control API: schedule update, invalid schedule rejection, pause, resume, platform toggle.
    let bad_sched = client
        .put(format!("{base}/config/schedule"))
        .json(&serde_json::json!({ "window_start_eet": "25:00", "window_end_eet": "07:00" }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_sched.status().as_u16(), 400);

    let updated: ServerConfig = client
        .put(format!("{base}/config/schedule"))
        .json(&serde_json::json!({ "window_start_eet": "08:00", "window_end_eet": "20:00" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(updated.window_start_eet, "08:00");
    assert_eq!(updated.window_end_eet, "20:00");

    let paused: ServerConfig = client
        .post(format!("{base}/control/pause"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(paused.global_paused);

    let resumed: ServerConfig = client
        .post(format!("{base}/control/resume"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(!resumed.global_paused);

    let toggled: ServerConfig = client
        .put(format!("{base}/control/platforms/nafezly"))
        .json(&serde_json::json!({ "enabled": false }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(!toggled.is_platform_enabled(Platform::Nafezly));

    let health: ServerHealthSnapshot = client
        .get(format!("{base}/health"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(health.total_jobs, 1);
    assert!(!health.config.is_platform_enabled(Platform::Nafezly));

    server_task.abort();
}

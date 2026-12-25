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

#[tokio::test]
async fn refresh_detail_enforces_cooldowns_status_codes_deferral_and_sse_upsert() {
    use chrono::Duration as ChronoDuration;
    use radar_core::{DetailFetchMeta, DetailFetchStatus, ScrapedJob, ServerJob};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct MutableClock(Mutex<DateTime<Utc>>);
    impl Clock for MutableClock {
        fn now_utc(&self) -> DateTime<Utc> {
            *self.0.lock().unwrap()
        }
    }

    enum ScriptedResp {
        Ok {
            status: u16,
            body: &'static str,
            retry_after: Option<&'static str>,
        },
        Err(&'static str),
    }

    struct ScriptedTransport {
        calls: AtomicUsize,
        next: Mutex<ScriptedResp>,
    }
    impl HttpTransport for ScriptedTransport {
        fn get(&self, req: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let mut guard = self.next.lock().unwrap();
            let resp = std::mem::replace(
                &mut *guard,
                ScriptedResp::Ok {
                    status: 200,
                    body: NAFEZLY_DETAIL,
                    retry_after: None,
                },
            );
            drop(guard);
            Box::pin(async move {
                match resp {
                    ScriptedResp::Ok {
                        status,
                        body,
                        retry_after,
                    } => {
                        let mut headers = BTreeMap::new();
                        headers.insert("content-type".into(), "text/html; charset=UTF-8".into());
                        if let Some(ra) = retry_after {
                            headers.insert("retry-after".into(), ra.into());
                        }
                        if status == 202 {
                            headers.insert("x-amzn-waf-action".into(), "challenge".into());
                        }
                        Ok(HttpResponse {
                            status,
                            url: req.url,
                            headers,
                            body: body.to_string(),
                        })
                    }
                    ScriptedResp::Err(msg) => Err(TransportError::Network(msg.into())),
                }
            })
        }
    }

    let dir = tempdir().unwrap();
    let store = ServerStore::open(dir.path().join("server.db")).unwrap();
    // 10:00 UTC == 12:00 Cairo time (inside default 09:00..21:00 active window).
    let start_time = Utc.with_ymd_and_hms(2026, 12, 22, 10, 0, 0).unwrap();
    let clock = Arc::new(MutableClock(Mutex::new(start_time)));
    let transport = Arc::new(ScriptedTransport {
        calls: AtomicUsize::new(0),
        next: Mutex::new(ScriptedResp::Ok {
            status: 200,
            body: NAFEZLY_DETAIL,
            retry_after: None,
        }),
    });

    let seed = ScrapedJob {
        platform: Platform::Nafezly,
        external_id: "902".into(),
        title: "Nafezly seed".into(),
        description: "Short excerpt".into(),
        url: "https://nafezly.com/project/902-demo".into(),
        budget_min: None,
        budget_max: None,
        currency: None,
        budget_raw: None,
        category: None,
        skills: vec!["Rust".into()],
        offers_count: None,
        project_type: None,
        renew_every: None,
        renew_raw: None,
        duration_raw: None,
        duration_days: None,
        project_status: None,
        client_metrics_json: None,
        posted_at: None,
        posted_raw: None,
        scraped_at: start_time,
    };
    store
        .insert_job_if_unseen_with_detail(
            &seed,
            &DetailFetchMeta::failed_at(start_time - ChronoDuration::minutes(5), "init timeout"),
        )
        .unwrap();

    let state = Arc::new(AppState::new(
        store.clone(),
        transport.clone(),
        clock.clone(),
    ));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, build_router(state)).await;
    });
    let client = wreq::Client::builder().no_proxy().build().unwrap();
    let endpoint = format!("{base}/jobs/nafezly/902/refresh-detail");

    // 404 for unknown job.
    let miss = client
        .post(format!("{base}/jobs/nafezly/missing/refresh-detail"))
        .send()
        .await
        .unwrap();
    assert_eq!(miss.status().as_u16(), 404);

    // 409 Conflict when platform is disabled on server.
    store
        .set_platform_enabled(Platform::Nafezly, false)
        .unwrap();
    let disabled = client.post(&endpoint).send().await.unwrap();
    assert_eq!(disabled.status().as_u16(), 409);
    assert_eq!(transport.calls.load(Ordering::SeqCst), 0);
    store.set_platform_enabled(Platform::Nafezly, true).unwrap();

    // 200 OK refreshes job, preserves existing skill "Rust", and emits ServerEvent::Job.
    let ok_resp = client.post(&endpoint).send().await.unwrap();
    assert_eq!(ok_resp.status().as_u16(), 200);
    let refreshed: ServerJob = ok_resp.json().await.unwrap();
    assert_eq!(refreshed.detail_status, DetailFetchStatus::Ready);
    assert_eq!(refreshed.job.budget_raw.as_deref(), Some("$100"));
    assert_eq!(refreshed.job.duration_days, Some(7));
    assert!(refreshed.job.skills.iter().any(|s| s == "Rust"));
    assert_eq!(transport.calls.load(Ordering::SeqCst), 1);

    // Repeating immediately within 60s returns 429 job_cooldown with ZERO extra transport calls.
    *clock.0.lock().unwrap() = start_time + ChronoDuration::seconds(20);
    let cd_resp = client.post(&endpoint).send().await.unwrap();
    assert_eq!(cd_resp.status().as_u16(), 429);
    assert_eq!(
        cd_resp
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok()),
        Some("40")
    );
    let cd_json: serde_json::Value = cd_resp.json().await.unwrap();
    assert_eq!(cd_json["reason"], "job_cooldown");
    assert_eq!(cd_json["retry_after_secs"], 40);
    assert_eq!(transport.calls.load(Ordering::SeqCst), 1);

    // After 60s, transient network error returns 502 Bad Gateway and keeps cached fields intact.
    *clock.0.lock().unwrap() = start_time + ChronoDuration::seconds(65);
    *transport.next.lock().unwrap() = ScriptedResp::Err("connection reset");
    let bad_gw = client.post(&endpoint).send().await.unwrap();
    assert_eq!(bad_gw.status().as_u16(), 502);
    let after_err = store
        .get_job_by_composite_key(Platform::Nafezly, "902")
        .unwrap()
        .unwrap();
    assert_eq!(after_err.detail_status, DetailFetchStatus::Failed);
    assert_eq!(after_err.job.budget_raw.as_deref(), Some("$100"));

    // Empty HTML parse also returns 502 Bad Gateway.
    *clock.0.lock().unwrap() = start_time + ChronoDuration::seconds(130);
    *transport.next.lock().unwrap() = ScriptedResp::Ok {
        status: 200,
        body: "<html><body></body></html>",
        retry_after: None,
    };
    let empty_resp = client.post(&endpoint).send().await.unwrap();
    assert_eq!(empty_resp.status().as_u16(), 502);

    // HTTP 202 anti-bot challenge updates platform backoff, sets detail_status=failed, returns 429.
    *clock.0.lock().unwrap() = start_time + ChronoDuration::seconds(200);
    *transport.next.lock().unwrap() = ScriptedResp::Ok {
        status: 202,
        body: "",
        retry_after: Some("180"),
    };
    let challenge = client.post(&endpoint).send().await.unwrap();
    assert_eq!(challenge.status().as_u16(), 429);
    let ch_json: serde_json::Value = challenge.json().await.unwrap();
    assert_eq!(ch_json["reason"], "platform_backoff");
    assert_eq!(ch_json["retry_after_secs"], 180);
    let calls_after_challenge = transport.calls.load(Ordering::SeqCst);

    // Subsequent call 90s later (past job cooldown, still in platform backoff) returns 429 platform_backoff.
    *clock.0.lock().unwrap() = start_time + ChronoDuration::seconds(290);
    let backoff_resp = client.post(&endpoint).send().await.unwrap();
    assert_eq!(backoff_resp.status().as_u16(), 429);
    let bo_json: serde_json::Value = backoff_resp.json().await.unwrap();
    assert_eq!(bo_json["reason"], "platform_backoff");
    assert_eq!(bo_json["retry_after_secs"], 90);
    assert_eq!(
        transport.calls.load(Ordering::SeqCst),
        calls_after_challenge
    );

    // Quiet hours (outside 09:00..21:00 Cairo time) returns 202 Deferred.
    let quiet_time = Utc.with_ymd_and_hms(2026, 12, 22, 22, 0, 0).unwrap(); // 00:00 Cairo
    *clock.0.lock().unwrap() = quiet_time;
    let deferred_resp = client.post(&endpoint).send().await.unwrap();
    assert_eq!(deferred_resp.status().as_u16(), 202);
    let deferred_job: ServerJob = deferred_resp.json().await.unwrap();
    assert_eq!(deferred_job.detail_status, DetailFetchStatus::Deferred);
    assert_eq!(
        transport.calls.load(Ordering::SeqCst),
        calls_after_challenge
    );

    server_task.abort();
}

#[tokio::test]
async fn acknowledge_gap_endpoint_persists_and_broadcasts_health() {
    struct StaticClock(chrono::DateTime<Utc>);
    impl Clock for StaticClock {
        fn now_utc(&self) -> chrono::DateTime<Utc> {
            self.0
        }
    }
    struct NoopTransport;
    impl HttpTransport for NoopTransport {
        fn get(
            &self,
            _req: radar_core::HttpRequest,
        ) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
            Box::pin(async { Err(TransportError::Network("unused".into())) })
        }
    }

    let dir = tempdir().unwrap();
    let db_path = dir.path().join("server_ack.db");
    let now = Utc.with_ymd_and_hms(2026, 12, 22, 10, 0, 0).unwrap();
    let store = ServerStore::open(&db_path).unwrap();
    let mut h = radar_core::PlatformHealth::new(Platform::Mostaql);
    h.status = radar_core::HealthStatus::Healthy;
    h.last_success_at = Some(now - chrono::Duration::minutes(12));
    h.coverage_warning = Some(radar_core::CoverageWarning {
        kind: radar_core::CoverageGapKind::OutageGap,
        platform: Platform::Mostaql,
        detected_at: now,
        previous_success_at: Some(now - chrono::Duration::minutes(12)),
        gap_secs: Some(720),
        message: "Possible gap on Mostaql: 12m".into(),
        acknowledged: false,
    });
    store.save_platform_health(&h).unwrap();

    let state = Arc::new(AppState::new(
        store,
        Arc::new(NoopTransport),
        Arc::new(StaticClock(now)),
    ));
    let mut rx = state.events_tx.subscribe();
    let router = build_router(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    let client = wreq::Client::new();
    let resp = client
        .post(format!("http://{addr}/health/mostaql/acknowledge-gap"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let updated: radar_core::PlatformHealth = resp.json().await.unwrap();
    assert!(updated.coverage_warning.as_ref().unwrap().acknowledged);

    let ev = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
        .await
        .unwrap()
        .unwrap();
    match ev {
        ServerEvent::Health { health, warning } => {
            assert_eq!(health.platform, Platform::Mostaql);
            assert!(health.coverage_warning.as_ref().unwrap().acknowledged);
            assert!(warning.is_none());
        }
        other => panic!("expected ServerEvent::Health, got {other:?}"),
    }

    server_task.abort();

    // Persists across store reopen.
    let reopened = ServerStore::open(&db_path).unwrap();
    let persisted = reopened.get_platform_health(Platform::Mostaql).unwrap();
    assert!(persisted.unacknowledged_coverage_warning().is_none());
}

use chrono::{DateTime, TimeZone, Utc};
use futures_util::StreamExt;
use radar_core::{
    BoxFuture, Clock, HttpRequest, HttpResponse, HttpTransport, IntoSseStream, JobsPage, Platform,
    ServerConfig, ServerEvent, ServerHealthSnapshot, TransportError,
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
    let mut sse_stream = sse_resp.bytes_stream().sse_events();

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
    assert_eq!(page0.jobs[0].seq_id, 1);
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

    // Acknowledge coverage gap endpoint persists state in response and broadcasts ServerEvent::Health.
    let gap_now = Utc.with_ymd_and_hms(2026, 12, 22, 10, 0, 0).unwrap();
    let mut mh = radar_core::PlatformHealth::new(Platform::Mostaql);
    mh.status = radar_core::HealthStatus::Healthy;
    mh.last_success_at = Some(gap_now - chrono::Duration::minutes(12));
    mh.coverage_warning = Some(radar_core::CoverageWarning {
        kind: radar_core::CoverageGapKind::OutageGap,
        platform: Platform::Mostaql,
        detected_at: gap_now,
        previous_success_at: Some(gap_now - chrono::Duration::minutes(12)),
        gap_secs: Some(720),
        message: "Possible gap on Mostaql: 12m".into(),
        acknowledged: false,
    });
    state.store.save_platform_health(&mh).unwrap();
    let mut rx = state.events_tx.subscribe();
    let ack_resp = client
        .post(format!("{base}/health/mostaql/acknowledge-gap"))
        .send()
        .await
        .unwrap();
    assert_eq!(ack_resp.status().as_u16(), 200);
    let updated_h: radar_core::PlatformHealth = ack_resp.json().await.unwrap();
    assert!(updated_h.coverage_warning.as_ref().unwrap().acknowledged);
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
        offers_count_is_lower_bound: false,
        project_type: None,
        renew_every: None,
        renew_raw: None,
        duration_raw: None,
        duration_days: None,
        project_status: None,
        client_metrics_json: None,
        attachments_json: None,
        last_activity_at: None,
        agreed_price: None,
        agreed_duration_days: None,
        views_count: None,
        work_started_at: None,
        completed_at: None,
        category_id: None,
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
async fn graceful_shutdown_closes_connected_sse_streams_promptly() {
    let dir = tempdir().unwrap();
    let store = ServerStore::open(dir.path().join("server.db")).unwrap();
    let clock = Arc::new(FixedClock(
        Utc.with_ymd_and_hms(2026, 12, 22, 10, 0, 0).unwrap(),
    ));
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let state = Arc::new(
        AppState::new(store, Arc::new(FixtureTransport), clock).with_shutdown(shutdown_rx.clone()),
    );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = build_router(Arc::clone(&state));
    let (trigger_tx, trigger_rx) = tokio::sync::oneshot::channel::<()>();
    let server_task = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                let _ = trigger_rx.await;
                let _ = shutdown_tx.send(true);
            })
            .await
    });

    let client = wreq::Client::builder().no_proxy().build().unwrap();

    // Connect two concurrent SSE clients (one plain, one with Last-Event-ID).
    let sse_resp_a = client.get(format!("{base}/events")).send().await.unwrap();
    assert_eq!(sse_resp_a.status().as_u16(), 200);
    let mut sse_stream_a = sse_resp_a.bytes_stream().sse_events();

    let sse_resp_b = client
        .get(format!("{base}/events"))
        .header("last-event-id", "0")
        .send()
        .await
        .unwrap();
    assert_eq!(sse_resp_b.status().as_u16(), 200);
    let mut sse_stream_b = sse_resp_b.bytes_stream().sse_events();

    // Verify both SSE handlers are actively streaming live events before triggering shutdown.
    let _ = state.events_tx.send(ServerEvent::Config {
        config: ServerConfig::default(),
    });
    for stream in [&mut sse_stream_a, &mut sse_stream_b] {
        let ev = tokio::time::timeout(std::time::Duration::from_secs(2), stream.next())
            .await
            .expect("timed out waiting for live SSE frame")
            .expect("SSE stream ended before shutdown")
            .expect("valid SSE frame");
        assert_eq!(ev.event, "config");
    }

    // Trigger graceful shutdown while both SSE clients remain connected.
    trigger_tx.send(()).unwrap();

    // Both SSE clients must see EOF promptly instead of hanging.
    for stream in [&mut sse_stream_a, &mut sse_stream_b] {
        let next = tokio::time::timeout(std::time::Duration::from_secs(2), stream.next())
            .await
            .expect("SSE client hung after graceful shutdown");
        assert!(
            next.is_none(),
            "expected SSE stream EOF after shutdown, got {next:?}"
        );
    }

    // `axum::serve` must return cleanly without waiting for clients to drop connections.
    let serve_result = tokio::time::timeout(std::time::Duration::from_secs(2), server_task)
        .await
        .expect("axum::serve hung during graceful shutdown with connected SSE clients")
        .expect("server task panicked");
    assert!(serve_result.is_ok(), "axum::serve failed: {serve_result:?}");
}

#[tokio::test]
async fn sse_stream_closes_immediately_when_shutdown_is_already_signaled() {
    let dir = tempdir().unwrap();
    let store = ServerStore::open(dir.path().join("server.db")).unwrap();
    let clock = Arc::new(FixedClock(
        Utc.with_ymd_and_hms(2026, 12, 22, 10, 0, 0).unwrap(),
    ));
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    shutdown_tx.send(true).unwrap();

    let state = Arc::new(
        AppState::new(store, Arc::new(FixtureTransport), clock).with_shutdown(shutdown_rx),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, build_router(state)).await;
    });

    let client = wreq::Client::builder().no_proxy().build().unwrap();
    let sse_resp = client.get(format!("{base}/events")).send().await.unwrap();
    assert_eq!(sse_resp.status().as_u16(), 200);
    let mut sse_stream = sse_resp.bytes_stream().sse_events();

    let next = tokio::time::timeout(std::time::Duration::from_secs(2), sse_stream.next())
        .await
        .expect("SSE stream hung despite pre-signaled shutdown");
    assert!(
        next.is_none(),
        "expected immediate EOF when shutdown is already signaled, got {next:?}"
    );

    server_task.abort();
}

#[tokio::test]
async fn refresh_detail_allowed_while_global_paused_when_platform_enabled() {
    use chrono::Duration as ChronoDuration;
    use radar_core::{DetailFetchMeta, DetailFetchStatus, ScrapedJob, ServerJob};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CountingDetailTransport(AtomicUsize);
    impl HttpTransport for CountingDetailTransport {
        fn get(&self, req: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                let mut headers = BTreeMap::new();
                headers.insert("content-type".into(), "text/html; charset=UTF-8".into());
                Ok(HttpResponse {
                    status: 200,
                    url: req.url,
                    headers,
                    body: NAFEZLY_DETAIL.to_string(),
                })
            })
        }
    }

    let dir = tempdir().unwrap();
    let store = ServerStore::open(dir.path().join("server.db")).unwrap();
    // 10:00 UTC == 12:00 Cairo (inside default 09:00..21:00 active window).
    let now = Utc.with_ymd_and_hms(2026, 12, 22, 10, 0, 0).unwrap();
    let clock = Arc::new(FixedClock(now));
    let transport = Arc::new(CountingDetailTransport(AtomicUsize::new(0)));

    let seed = ScrapedJob {
        platform: Platform::Nafezly,
        external_id: "905".into(),
        title: "Paused Refresh Test".into(),
        description: "Short excerpt".into(),
        url: "https://nafezly.com/project/905-demo".into(),
        budget_min: None,
        budget_max: None,
        currency: None,
        budget_raw: None,
        category: None,
        skills: vec![],
        offers_count: None,
        offers_count_is_lower_bound: false,
        project_type: None,
        renew_every: None,
        renew_raw: None,
        duration_raw: None,
        duration_days: None,
        project_status: None,
        client_metrics_json: None,
        attachments_json: None,
        last_activity_at: None,
        agreed_price: None,
        agreed_duration_days: None,
        views_count: None,
        work_started_at: None,
        completed_at: None,
        category_id: None,
        posted_at: None,
        posted_raw: None,
        scraped_at: now,
    };
    store
        .insert_job_if_unseen_with_detail(
            &seed,
            &DetailFetchMeta::failed_at(now - ChronoDuration::minutes(5), "init fail"),
        )
        .unwrap();

    let state = Arc::new(AppState::new(store.clone(), transport.clone(), clock));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, build_router(Arc::clone(&state))).await;
    });

    let client = wreq::Client::builder().no_proxy().build().unwrap();
    let pause_resp = client
        .post(format!("{base}/control/pause"))
        .send()
        .await
        .unwrap();
    assert_eq!(pause_resp.status().as_u16(), 200);
    assert!(store.get_config().unwrap().global_paused);

    // Explicit Refresh details succeeds while background polling is paused.
    let resp = client
        .post(format!("{base}/jobs/nafezly/905/refresh-detail"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let refreshed: ServerJob = resp.json().await.unwrap();
    assert_eq!(refreshed.detail_status, DetailFetchStatus::Ready);
    assert_eq!(transport.0.load(Ordering::SeqCst), 1);

    // Cooldown still applies while paused.
    let cd = client
        .post(format!("{base}/jobs/nafezly/905/refresh-detail"))
        .send()
        .await
        .unwrap();
    assert_eq!(cd.status().as_u16(), 429);
    assert_eq!(transport.0.load(Ordering::SeqCst), 1);

    // Disabled platform is still rejected while paused.
    store
        .set_platform_enabled(Platform::Nafezly, false)
        .unwrap();
    let disabled = client
        .post(format!("{base}/jobs/nafezly/905/refresh-detail"))
        .send()
        .await
        .unwrap();
    assert_eq!(disabled.status().as_u16(), 409);

    server_task.abort();
}

#[tokio::test]
async fn put_retention_validates_persists_and_drives_tracking_prune() {
    use chrono::Duration as ChronoDuration;
    use radar_core::{RetentionUpdateRequest, ServerConfig, ServerHealthSnapshot};

    let dir = tempdir().unwrap();
    let store = ServerStore::open(dir.path().join("server.db")).unwrap();
    let now = Utc.with_ymd_and_hms(2026, 12, 28, 12, 0, 0).unwrap();
    let clock = Arc::new(FixedClock(now));
    let state = Arc::new(AppState::new(
        store.clone(),
        Arc::new(FixtureTransport),
        clock,
    ));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, build_router(state)).await;
    });

    let client = wreq::Client::builder().no_proxy().build().unwrap();

    // Default retention is 90 days.
    let initial: ServerHealthSnapshot = client
        .get(format!("{base}/health"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(initial.config.tracked_event_retention_days, 90);

    // Invalid values return 400 Bad Request.
    for bad in [0_u32, 3651] {
        let resp = client
            .put(format!("{base}/config/retention"))
            .json(&RetentionUpdateRequest {
                tracked_event_retention_days: bad,
            })
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 400);
    }

    // Valid update persists to SQLite and shows up on GET /health.
    let updated: ServerConfig = client
        .put(format!("{base}/config/retention"))
        .json(&RetentionUpdateRequest {
            tracked_event_retention_days: 30,
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(updated.tracked_event_retention_days, 30);
    assert_eq!(store.get_config().unwrap().tracked_event_retention_days, 30);

    // Seed one event 40 days old (older than 30d, newer than 90d) and verify pruning honors 30d.
    let old_ts = now - ChronoDuration::days(40);
    let old_job = radar_core::ScrapedJob {
        platform: Platform::Mostaql,
        external_id: "ret-1".into(),
        title: "Retention test".into(),
        description: "desc".into(),
        url: "https://mostaql.com/project/ret-1".into(),
        budget_min: None,
        budget_max: None,
        currency: None,
        budget_raw: None,
        category: None,
        skills: Vec::new(),
        offers_count: None,
        offers_count_is_lower_bound: false,
        project_type: None,
        renew_every: None,
        renew_raw: None,
        duration_raw: None,
        duration_days: None,
        project_status: None,
        client_metrics_json: None,
        attachments_json: None,
        last_activity_at: None,
        agreed_price: None,
        agreed_duration_days: None,
        views_count: None,
        work_started_at: None,
        completed_at: None,
        category_id: None,
        posted_at: Some(old_ts),
        posted_raw: None,
        scraped_at: old_ts,
    };
    store.insert_job_if_unseen(&old_job).unwrap();
    let req = radar_core::UpsertTrackedRequest {
        is_applied: false,
        manual_retrack_on_closed: None,
        baseline_snapshot: None,
        ownership_epoch: None,
        client_updated_at: old_ts,
        first_seen_at: Some(old_ts),
        is_tracked: Some(true),
        tracking_state: None,
        stop_reason: None,
        last_change_at: Some(old_ts),
    };
    store
        .upsert_tracked(Platform::Mostaql, "ret-1", &req, old_ts)
        .unwrap();
    let cfg = store.get_config().unwrap();
    let cutoff = now - ChronoDuration::days(i64::from(cfg.tracked_event_retention_days));
    let pruned_watermark = store.prune_tracked_events(cutoff).unwrap();
    assert!(
        pruned_watermark >= 1,
        "expected event 40 days old to be pruned at 30d retention, watermark={pruned_watermark}"
    );

    server_task.abort();
}

#[tokio::test]
async fn private_403_on_refresh_and_tracking_does_not_trigger_backoff_or_health_warnings() {
    use chrono::Duration as ChronoDuration;
    use radar_core::{
        DetailFetchStatus, HealthStatus, HttpRequest, HttpResponse, TrackStopReason,
        TrackedEventKind, TrackingState, UpsertTrackedRequest,
    };
    use std::collections::BTreeMap;

    struct Static403Transport {
        nafezly_body: &'static str,
        kafiil_body: &'static str,
    }

    impl HttpTransport for Static403Transport {
        fn get(&self, req: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
            let body = match req.resolve_platform() {
                Some(Platform::Kafiil) => self.kafiil_body,
                _ => self.nafezly_body,
            };
            let url = req.url;
            Box::pin(async move {
                Ok(HttpResponse {
                    status: 403,
                    url,
                    headers: BTreeMap::new(),
                    body: body.to_string(),
                })
            })
        }
    }

    let nafezly_403 = include_str!("../../../fixtures/nafezly/detail_forbidden_403.html");
    let kafiil_403 = include_str!("../../../fixtures/kafiil/detail_forbidden_403.html");
    let dir = tempdir().unwrap();
    let store = ServerStore::open(dir.path().join("server.db")).unwrap();
    let now = Utc.with_ymd_and_hms(2026, 12, 29, 12, 0, 0).unwrap();
    let clock = Arc::new(FixedClock(now));
    let state = Arc::new(AppState::new(
        store.clone(),
        Arc::new(Static403Transport {
            nafezly_body: nafezly_403,
            kafiil_body: kafiil_403,
        }),
        clock,
    ));

    let make_job = |platform: Platform, external_id: &str, url: &str| radar_core::ScrapedJob {
        platform,
        external_id: external_id.into(),
        title: format!("Job {external_id}"),
        description: "desc".into(),
        url: url.into(),
        budget_min: Some(100.0),
        budget_max: Some(200.0),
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
        project_status: None,
        client_metrics_json: None,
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
    };

    store
        .insert_job_if_unseen(&make_job(
            Platform::Nafezly,
            "7901",
            "https://nafezly.com/project/7901-private",
        ))
        .unwrap();
    store
        .insert_job_if_unseen(&make_job(
            Platform::Kafiil,
            "7902",
            "https://kafiil.com/project/7902",
        ))
        .unwrap();

    let mut health_rx = state.events_tx.subscribe();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, build_router(state)).await;
    });

    let client = wreq::Client::builder().no_proxy().build().unwrap();

    // 1. Manual detail refresh on Nafezly private 403 returns HTTP 403 without backoff or health warning.
    let refresh_resp = client
        .post(format!("{base}/jobs/nafezly/7901/refresh-detail"))
        .send()
        .await
        .unwrap();
    assert_eq!(refresh_resp.status().as_u16(), 403);
    let stored_job = store
        .get_job_by_composite_key(Platform::Nafezly, "7901")
        .unwrap()
        .unwrap();
    assert_eq!(stored_job.detail_status, DetailFetchStatus::Failed);
    assert_eq!(
        stored_job.detail_error.as_deref(),
        Some("Listing is private or removed (HTTP 403)")
    );
    let nf_health = store.get_platform_health(Platform::Nafezly).unwrap();
    assert_eq!(nf_health.status, HealthStatus::Idle);
    assert_eq!(nf_health.consecutive_http_failures, 0);
    assert!(nf_health.backoff_until.is_none());

    // 2. Track Kafiil project and hit two consecutive private 403s -> stops with zero backoff/health warnings.
    let track_req = UpsertTrackedRequest {
        is_applied: false,
        manual_retrack_on_closed: None,
        baseline_snapshot: None,
        ownership_epoch: None,
        client_updated_at: now,
        first_seen_at: Some(now),
        is_tracked: Some(true),
        tracking_state: None,
        stop_reason: None,
        last_change_at: Some(now),
    };
    let track_resp = client
        .put(format!("{base}/tracked/kafiil/7902"))
        .json(&track_req)
        .send()
        .await
        .unwrap();
    assert_eq!(track_resp.status().as_u16(), 200);

    // Call check_tracked_now twice (simulating polls beyond manual cooldown by clearing last_manual_check_at).
    let state_check_1 = client
        .post(format!("{base}/tracked/kafiil/7902/check"))
        .send()
        .await
        .unwrap();
    assert_eq!(state_check_1.status().as_u16(), 200);
    let res1: radar_core::TrackedCheckResponse = state_check_1.json().await.unwrap();
    assert_eq!(res1.tracked.tracking_state, TrackingState::Active);
    assert_eq!(res1.tracked.consecutive_not_found, 1);
    assert!(res1.event.is_none());

    // Reset manual check timestamp and poll a 2nd time.
    let mut t1 = store
        .get_tracked(Platform::Kafiil, "7902")
        .unwrap()
        .unwrap();
    t1.last_manual_check_at = Some(now - ChronoDuration::minutes(5));
    store.record_tracked_poll_result(&t1, None, None).unwrap();

    let state_check_2 = client
        .post(format!("{base}/tracked/kafiil/7902/check"))
        .send()
        .await
        .unwrap();
    assert_eq!(state_check_2.status().as_u16(), 200);
    let res2: radar_core::TrackedCheckResponse = state_check_2.json().await.unwrap();
    assert_eq!(res2.tracked.tracking_state, TrackingState::Stopped);
    assert_eq!(res2.tracked.stop_reason, Some(TrackStopReason::Removed404));
    let ev = res2.event.expect("expected Removed event on 2nd 403");
    assert_eq!(ev.event_kind, TrackedEventKind::Removed);
    assert!(ev.is_high_signal);

    let kf_health = store.get_platform_health(Platform::Kafiil).unwrap();
    assert_eq!(kf_health.status, HealthStatus::Idle);
    assert_eq!(kf_health.consecutive_http_failures, 0);
    assert!(kf_health.backoff_until.is_none());

    // Ensure no ServerEvent::Health event was emitted for either platform.
    while let Ok(evt) = health_rx.try_recv() {
        assert!(
            !matches!(evt, ServerEvent::Health { .. }),
            "unexpected Health event emitted for verified private 403: {evt:?}"
        );
    }

    server_task.abort();
}

#[tokio::test]
async fn put_tuning_clamps_persists_broadcasts_and_drives_manual_check_cooldown() {
    use chrono::Duration as ChronoDuration;
    use radar_core::{ScrapedJob, ServerTuning, UpsertTrackedRequest};
    use std::sync::Mutex;

    struct MutableClock(Mutex<DateTime<Utc>>);
    impl Clock for MutableClock {
        fn now_utc(&self) -> DateTime<Utc> {
            *self.0.lock().unwrap()
        }
    }

    let dir = tempdir().unwrap();
    let store = ServerStore::open(dir.path().join("server.db")).unwrap();
    let now = Utc.with_ymd_and_hms(2026, 12, 29, 12, 0, 0).unwrap();
    let clock = Arc::new(MutableClock(Mutex::new(now)));
    let app_state = Arc::new(AppState::new(
        store.clone(),
        Arc::new(FixtureTransport),
        clock.clone(),
    ));
    let mut rx = app_state.events_tx.subscribe();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, build_router(app_state)).await;
    });
    let client = wreq::Client::builder().no_proxy().build().unwrap();

    // Unsafe values are strictly clamped before persisting and returning.
    let put_resp = client
        .put(format!("{base}/config/tuning"))
        .json(&ServerTuning {
            discovery_poll_min_secs: 5,
            discovery_poll_max_secs: 10,
            coverage_gap_outage_mins: 0,
            coverage_gap_min_listings: 1,
            tracked_warning_cap: 50,
            tracked_active_cap: 15,
            tracked_manual_check_cooldown_secs: 1,
            ..ServerTuning::default()
        })
        .send()
        .await
        .unwrap();
    assert_eq!(put_resp.status().as_u16(), 200);
    let updated: ServerConfig = put_resp.json().await.unwrap();
    assert_eq!(updated.tuning.discovery_poll_min_secs, 20);
    assert_eq!(updated.tuning.discovery_poll_max_secs, 20);
    assert_eq!(updated.tuning.coverage_gap_outage_mins, 1);
    assert_eq!(updated.tuning.coverage_gap_min_listings, 3);
    assert_eq!(updated.tuning.tracked_warning_cap, 15);
    assert_eq!(updated.tuning.tracked_active_cap, 15);
    assert_eq!(updated.tuning.tracked_manual_check_cooldown_secs, 10);
    assert_eq!(store.get_config().unwrap().tuning, updated.tuning);

    // SSE broadcasts updated config.
    let evt = rx.try_recv().expect("expected Config SSE event");
    match evt {
        ServerEvent::Config { config } => assert_eq!(config.tuning, updated.tuning),
        other => panic!("unexpected event: {other:?}"),
    }

    // Updated manual check cooldown (10s) governs POST /tracked/{p}/{id}/check.
    let job = ScrapedJob {
        platform: Platform::Mostaql,
        external_id: "9601".into(),
        title: "Tuning cooldown job".into(),
        description: "Test description".into(),
        url: "https://mostaql.com/project/9601".into(),
        budget_min: Some(100.0),
        budget_max: Some(200.0),
        currency: Some("USD".into()),
        budget_raw: Some("$100 - $200".into()),
        category: None,
        skills: Vec::new(),
        offers_count: Some(1),
        offers_count_is_lower_bound: false,
        project_type: None,
        renew_every: None,
        renew_raw: None,
        duration_raw: None,
        duration_days: None,
        project_status: None,
        client_metrics_json: None,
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
    };
    store.insert_job_if_unseen(&job).unwrap();
    store
        .upsert_tracked(
            Platform::Mostaql,
            "9601",
            &UpsertTrackedRequest {
                is_applied: false,
                manual_retrack_on_closed: None,
                baseline_snapshot: None,
                ownership_epoch: None,
                client_updated_at: now,
                first_seen_at: Some(now),
                is_tracked: Some(true),
                tracking_state: None,
                stop_reason: None,
                last_change_at: None,
            },
            now,
        )
        .unwrap();
    let _ = store
        .set_tracked_manual_check_at(Platform::Mostaql, "9601", now)
        .unwrap();
    *clock.0.lock().unwrap() = now + ChronoDuration::seconds(5);
    let cd_resp = client
        .post(format!("{base}/tracked/mostaql/9601/check"))
        .send()
        .await
        .unwrap();
    assert_eq!(cd_resp.status().as_u16(), 429);
    let cd_body: serde_json::Value = cd_resp.json().await.unwrap();
    assert_eq!(cd_body["retry_after_secs"], 5);

    server_task.abort();
}

#[tokio::test]
async fn sse_emits_resync_event_on_broadcast_lag_and_continues_streaming() {
    use radar_core::SseResyncPayload;

    let dir = tempdir().unwrap();
    let store = ServerStore::open(dir.path().join("server.db")).unwrap();
    let clock = Arc::new(FixedClock(
        Utc.with_ymd_and_hms(2026, 12, 29, 10, 0, 0).unwrap(),
    ));
    let state = Arc::new(AppState::new(store, Arc::new(FixtureTransport), clock));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = build_router(Arc::clone(&state));
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let client = wreq::Client::builder().no_proxy().build().unwrap();
    let sse_resp = client.get(format!("{base}/events")).send().await.unwrap();
    assert_eq!(sse_resp.status().as_u16(), 200);
    let mut sse_stream = sse_resp.bytes_stream().sse_events();

    // Verify subscriber is live before triggering broadcast overflow.
    let _ = state.events_tx.send(ServerEvent::Config {
        config: state.store.get_config().unwrap(),
    });
    let initial = tokio::time::timeout(std::time::Duration::from_secs(5), sse_stream.next())
        .await
        .expect("timed out waiting for initial SSE frame")
        .expect("stream ended")
        .expect("valid SSE frame");
    assert_eq!(initial.event, "config");

    // Overflow the 512-slot broadcast buffer synchronously before the SSE stream drains.
    let cfg = state.store.get_config().unwrap();
    for _ in 0..600 {
        let _ = state.events_tx.send(ServerEvent::Config {
            config: cfg.clone(),
        });
    }

    // Stream must emit an explicit `event: resync` frame rather than silently dropping events.
    let resync_frame = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while let Some(item) = sse_stream.next().await {
            let ev = item.expect("valid SSE frame");
            if ev.event == "resync" {
                return ev;
            }
        }
        panic!("SSE stream ended before emitting resync frame");
    })
    .await
    .expect("timed out waiting for resync frame");

    let payload: SseResyncPayload = serde_json::from_str(&resync_frame.data).unwrap();
    assert_eq!(payload.reason, "lagged");
    assert!(
        payload.skipped > 0,
        "expected skipped > 0 in resync payload, got {payload:?}"
    );

    // Subsequent live events continue flowing on the same stream after resync.
    let mut live_job = radar_core::ScrapedJob {
        platform: Platform::Nafezly,
        external_id: "9901".into(),
        title: "Post-lag live job".into(),
        description: "Delivered after resync".into(),
        url: "https://nafezly.com/project/9901".into(),
        budget_min: Some(150.0),
        budget_max: Some(300.0),
        currency: Some("USD".into()),
        budget_raw: Some("$150 - $300".into()),
        category: Some("Development".into()),
        skills: vec!["Rust".into()],
        offers_count: Some(1),
        offers_count_is_lower_bound: false,
        project_type: None,
        renew_every: None,
        renew_raw: None,
        duration_raw: None,
        duration_days: None,
        project_status: None,
        client_metrics_json: None,
        attachments_json: None,
        last_activity_at: None,
        agreed_price: None,
        agreed_duration_days: None,
        views_count: None,
        work_started_at: None,
        completed_at: None,
        category_id: None,
        posted_at: None,
        posted_raw: None,
        scraped_at: Utc.with_ymd_and_hms(2026, 12, 29, 10, 5, 0).unwrap(),
    };
    let sj = state
        .store
        .insert_job_if_unseen(&live_job)
        .unwrap()
        .expect("inserted live job");
    live_job.title = sj.job.title.clone();
    let _ = state.events_tx.send(ServerEvent::Job {
        job: Box::new(sj.clone()),
    });

    let post_lag_job = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while let Some(item) = sse_stream.next().await {
            let ev = item.expect("valid SSE frame");
            if ev.event == "job" {
                let parsed: ServerEvent = serde_json::from_str(&ev.data).unwrap();
                if let ServerEvent::Job { job } = parsed
                    && job.job.external_id == "9901"
                {
                    return *job;
                }
            }
        }
        panic!("SSE stream ended before delivering post-lag job");
    })
    .await
    .expect("timed out waiting for post-lag live job");
    assert_eq!(post_lag_job.seq_id, sj.seq_id);
    assert_eq!(post_lag_job.job.title, live_job.title);

    server_task.abort();
}

#[tokio::test]
async fn listing_source_route_validates_persists_and_broadcasts_config() {
    use radar_core::{ListingSourceMode, ListingSourceUpdateRequest};

    let dir = tempdir().unwrap();
    let store = ServerStore::open(dir.path().join("server.db")).unwrap();
    let clock = Arc::new(FixedClock(
        Utc.with_ymd_and_hms(2026, 12, 29, 12, 0, 0).unwrap(),
    ));
    let app_state = Arc::new(AppState::new(
        store.clone(),
        Arc::new(FixtureTransport),
        clock,
    ));
    let mut rx = app_state.events_tx.subscribe();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, build_router(app_state)).await;
    });
    let client = wreq::Client::builder().no_proxy().build().unwrap();

    let resp = client
        .put(format!("{base}/config/platforms/mostaql/source"))
        .json(&ListingSourceUpdateRequest {
            listing_source_mode: ListingSourceMode::RssFallback,
        })
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let updated: ServerConfig = resp.json().await.unwrap();
    assert_eq!(
        updated.listing_source_for(Platform::Mostaql),
        ListingSourceMode::RssFallback
    );
    assert_eq!(
        store
            .get_config()
            .unwrap()
            .listing_source_for(Platform::Mostaql),
        ListingSourceMode::RssFallback
    );
    match rx.try_recv().expect("expected Config SSE broadcast") {
        ServerEvent::Config { config } => assert_eq!(
            config.listing_source_for(Platform::Mostaql),
            ListingSourceMode::RssFallback
        ),
        other => panic!("unexpected event: {other:?}"),
    }

    // Unsupported platform rejects RSS modes with 400 and accepts html_only.
    let bad = client
        .put(format!("{base}/config/platforms/khamsat/source"))
        .json(&ListingSourceUpdateRequest {
            listing_source_mode: ListingSourceMode::RssPrimary,
        })
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status().as_u16(), 400);

    let ok_html = client
        .put(format!("{base}/config/platforms/khamsat/source"))
        .json(&ListingSourceUpdateRequest {
            listing_source_mode: ListingSourceMode::HtmlOnly,
        })
        .send()
        .await
        .unwrap();
    assert_eq!(ok_html.status().as_u16(), 200);

    let unknown = client
        .put(format!("{base}/config/platforms/unknown/source"))
        .json(&ListingSourceUpdateRequest {
            listing_source_mode: ListingSourceMode::RssPrimary,
        })
        .send()
        .await
        .unwrap();
    assert_eq!(unknown.status().as_u16(), 400);

    server_task.abort();
}

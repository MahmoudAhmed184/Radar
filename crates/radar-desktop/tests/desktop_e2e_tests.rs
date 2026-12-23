use chrono::{DateTime, Duration as ChronoDuration, TimeZone, Utc};
use radar_core::{
    BoxFuture, Clock, FilterProfile, HealthWarning, HttpRequest, HttpResponse, HttpTransport,
    JobSource, KeywordMode, NotificationState, NotificationTraySink, Platform, QuietHoursConfig,
    ScrapedJob, ServerHealthSnapshot, TransportError, TriageStatus,
};
use radar_desktop::ui::state::AppState as DesktopUiState;
use radar_desktop::{DesktopEngine, SecretStore, ServerConnectionState, validate_server_url};
use radar_server::{AppState, build_router};
use radar_storage::{DesktopStore, JobListFilter, ServerStore};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use tempfile::tempdir;
use tokio::net::TcpListener;
use tokio::sync::watch;

const NAFEZLY_LIST: &str = include_str!("../../../fixtures/nafezly/list.html");
const NAFEZLY_DETAIL: &str = include_str!("../../../fixtures/nafezly/detail.html");
const KAFIIL_LIST: &str = include_str!("../../../fixtures/kafiil/list.html");
const KAFIIL_DETAIL: &str = include_str!("../../../fixtures/kafiil/detail.html");
const KHAMSAT_LIST: &str = include_str!("../../../fixtures/khamsat/list.html");
const KHAMSAT_DETAIL: &str = include_str!("../../../fixtures/khamsat/detail.html");

struct FakeClock(Mutex<DateTime<Utc>>);
impl FakeClock {
    fn new(dt: DateTime<Utc>) -> Arc<Self> {
        Arc::new(Self(Mutex::new(dt)))
    }
    fn set(&self, dt: DateTime<Utc>) {
        *self.0.lock().unwrap() = dt;
    }
    fn advance(&self, d: ChronoDuration) {
        *self.0.lock().unwrap() += d;
    }
}
impl Clock for FakeClock {
    fn now_utc(&self) -> DateTime<Utc> {
        *self.0.lock().unwrap()
    }
}

struct FixtureTransport;
impl HttpTransport for FixtureTransport {
    fn get(&self, req: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
        let (status, body) = if req.url == Platform::Nafezly.listing_url() {
            (200, NAFEZLY_LIST)
        } else if req.url.contains("nafezly.com/project/902") {
            (200, NAFEZLY_DETAIL)
        } else if req.url == Platform::Kafiil.listing_url() {
            (200, KAFIIL_LIST)
        } else if req.url.contains("kafiil.com/project/") {
            (200, KAFIIL_DETAIL)
        } else if req.url == Platform::Khamsat.listing_url() {
            (200, KHAMSAT_LIST)
        } else if req.url.contains("khamsat.com/community/requests/")
            || req.url.contains("khamsat.com/requests/")
        {
            (200, KHAMSAT_DETAIL)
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
    job_notifications: Mutex<Vec<(String, Vec<String>)>>,
    health_warnings: Mutex<Vec<HealthWarning>>,
    badge_updates: Mutex<Vec<u32>>,
}
impl NotificationTraySink for RecordingSink {
    fn notify_job(&self, job: &ScrapedJob, matched_profile_names: &[String]) {
        self.job_notifications
            .lock()
            .unwrap()
            .push((job.composite_key(), matched_profile_names.to_vec()));
    }
    fn notify_health_warning(&self, warning: &HealthWarning) {
        self.health_warnings.lock().unwrap().push(warning.clone());
    }
    fn set_unread_badge(&self, count: u32) {
        self.badge_updates.lock().unwrap().push(count);
    }
}

#[tokio::test]
async fn end_to_end_scrape_sse_catchup_quiet_hours_and_local_fallback() {
    let dir = tempdir().unwrap();
    let server_store = ServerStore::open(dir.path().join("server.db")).unwrap();
    let desktop_store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();

    // Start at 12:00 EET (10:00 UTC) — active window, outside overnight quiet hours 23:00-07:00.
    let clock = FakeClock::new(Utc.with_ymd_and_hms(2026, 12, 22, 10, 0, 0).unwrap());
    let transport: Arc<dyn HttpTransport> = Arc::new(FixtureTransport);
    let sink = Arc::new(RecordingSink::default());

    let server_state = Arc::new(AppState::new(
        server_store,
        Arc::clone(&transport),
        clock.clone(),
    ));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}");
    let router = build_router(Arc::clone(&server_state));
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    desktop_store.set_server_base_url(&base_url).unwrap();
    desktop_store
        .update_quiet_hours(&QuietHoursConfig {
            enabled: true,
            start_eet: "23:00".into(),
            end_eet: "07:00".into(),
        })
        .unwrap();
    desktop_store
        .create_filter_profile(&FilterProfile {
            name: "TypeScript & Translation".into(),
            enabled: true,
            platforms: Platform::ALL.to_vec(),
            include_keywords: vec!["typescript".into(), "مترجم".into(), "sql".into()],
            include_mode: KeywordMode::Any,
            allow_missing_budget: true,
            ..FilterProfile::default()
        })
        .unwrap();

    let engine = DesktopEngine::new(
        desktop_store.clone(),
        Arc::clone(&transport),
        clock.clone(),
        sink.clone(),
    );

    // 1. Offline scrape happens before desktop connects -> catch-up fetches it.
    server_state.run_poll_once(Platform::Nafezly).await.unwrap();
    let caught_up = engine.catch_up_once().await.unwrap();
    assert_eq!(caught_up, 1);
    assert_eq!(sink.job_notifications.lock().unwrap().len(), 1);
    assert_eq!(sink.badge_updates.lock().unwrap().last().copied(), Some(1));

    // Re-running catch-up does not duplicate or re-notify.
    assert_eq!(engine.catch_up_once().await.unwrap(), 0);
    assert_eq!(sink.job_notifications.lock().unwrap().len(), 1);

    // 2. Start live SSE stream, move clock INTO overnight quiet hours (01:00 EET == 23:00 UTC),
    // and ensure matched jobs save silently to Unread & increment tray badge with NO popup.
    clock.set(Utc.with_ymd_and_hms(2026, 12, 22, 23, 0, 0).unwrap());
    server_state
        .store
        .update_schedule("00:00", "00:00")
        .unwrap();
    let (stop_tx, stop_rx) = watch::channel(false);
    let sse_engine = engine.clone();
    let sse_task = tokio::spawn(async move {
        sse_engine.run_sse_loop(stop_rx).await;
    });
    tokio::time::sleep(std::time::Duration::from_millis(120)).await;

    server_state.run_poll_once(Platform::Kafiil).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;

    let kafiil_jobs = desktop_store
        .list_jobs(JobListFilter::All, Some(Platform::Kafiil), 50)
        .unwrap();
    assert!(
        !kafiil_jobs.is_empty(),
        "expected Kafiil jobs over live SSE"
    );
    assert!(
        kafiil_jobs
            .iter()
            .filter(|j| j.is_matched)
            .all(|j| j.notification_state == NotificationState::SuppressedQuietHours)
    );
    // Still only 1 popup dispatched (from Nafezly before quiet hours).
    assert_eq!(sink.job_notifications.lock().unwrap().len(), 1);
    let badge_during_quiet = desktop_store.unread_matched_count().unwrap();
    assert!(badge_during_quiet > 1);

    // 3. Advance clock PAST quiet hours (08:00 EET == 06:00 UTC): no suppressed popups replay!
    clock.advance(ChronoDuration::hours(7));
    assert_eq!(engine.catch_up_once().await.unwrap(), 0);
    assert_eq!(sink.job_notifications.lock().unwrap().len(), 1);

    // Triage one matched job to Saved and confirm badge decrements.
    let first_id = kafiil_jobs[0].id;
    desktop_store
        .set_triage_status(first_id, TriageStatus::Saved)
        .unwrap();
    engine.refresh_unread_badge();
    assert!(desktop_store.unread_matched_count().unwrap() < badge_during_quiet);

    // 4. Switch Khamsat to local residential-IP fallback -> pauses Khamsat on server,
    //    runs local scraper directly, matches active "sql" filter, persists as LocalFallback,
    //    dispatches notification (now outside quiet hours), and increments unread badge.
    let badge_before_local = desktop_store.unread_matched_count().unwrap();
    let notifs_before_local = sink.job_notifications.lock().unwrap().len();
    engine
        .set_platform_local_fallback(Platform::Khamsat, true)
        .await
        .unwrap();
    let health: ServerHealthSnapshot = engine.fetch_server_health().await.unwrap();
    assert!(!health.config.is_platform_enabled(Platform::Khamsat));

    let local_inserted = engine
        .poll_local_fallback_once(Platform::Khamsat)
        .await
        .unwrap();
    assert!(
        local_inserted > 0,
        "expected local fallback jobs for Khamsat"
    );
    let khamsat_jobs = desktop_store
        .list_jobs(JobListFilter::All, Some(Platform::Khamsat), 50)
        .unwrap();
    assert!(
        khamsat_jobs
            .iter()
            .all(|j| j.source == JobSource::LocalFallback)
    );
    assert!(khamsat_jobs.iter().any(|j| j.is_matched));
    assert!(sink.job_notifications.lock().unwrap().len() > notifs_before_local);
    assert!(desktop_store.unread_matched_count().unwrap() > badge_before_local);

    let _ = stop_tx.send(true);
    let _ = sse_task.await;
    server_task.abort();
}

#[test]
fn secret_store_in_memory_round_trip_supports_v2_gemini_hook() {
    let store = SecretStore::in_memory();
    assert!(!store.has_gemini_api_key().unwrap());

    store
        .store_secret("gemini-helium", "default", "test-secret-value")
        .unwrap();
    assert!(store.has_gemini_api_key().unwrap());
    assert_eq!(
        store.read_secret("gemini-helium").unwrap().as_deref(),
        Some("test-secret-value")
    );

    assert!(store.delete_secret("gemini-helium").unwrap());
    assert!(!store.delete_secret("gemini-helium").unwrap());
    assert!(!store.has_gemini_api_key().unwrap());
}

#[test]
fn spawn_local_fallback_loops_works_without_ambient_tokio_runtime() {
    assert!(tokio::runtime::Handle::try_current().is_err());

    let dir = tempdir().unwrap();
    let desktop_store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let clock = FakeClock::new(Utc.with_ymd_and_hms(2026, 12, 23, 10, 0, 0).unwrap());
    let transport: Arc<dyn HttpTransport> = Arc::new(FixtureTransport);
    let sink = Arc::new(RecordingSink::default());
    let engine = DesktopEngine::new(desktop_store, transport, clock, sink);

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();

    let (stop_tx, stop_rx) = watch::channel(false);
    engine.spawn_local_fallback_loops(rt.handle(), stop_rx);
    assert_eq!(stop_tx.receiver_count(), Platform::ALL.len());

    let _ = stop_tx.send(true);
    rt.shutdown_timeout(std::time::Duration::from_secs(2));
}

#[test]
fn validate_server_url_rejects_bad_urls_and_normalizes_valid_ones() {
    for bad in [
        "",
        "   ",
        "ftp://100.64.0.1:8787",
        "100.64.0.1:8787",
        "http://",
        "http://100.64.0.1:8787?a=1",
        "http://100.64.0.1:8787#frag",
    ] {
        assert!(
            validate_server_url(bad).is_err(),
            "expected invalid URL: {bad:?}"
        );
    }

    assert_eq!(
        validate_server_url("http://100.64.0.1:8787/").unwrap(),
        "http://100.64.0.1:8787"
    );
    assert_eq!(
        validate_server_url("  https://radar.ts.net///  ").unwrap(),
        "https://radar.ts.net"
    );
}

#[tokio::test]
async fn failed_connect_clears_stale_health_and_ignores_stale_generation() {
    let dir = tempdir().unwrap();
    let server_store = ServerStore::open(dir.path().join("server.db")).unwrap();
    let desktop_store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let clock = FakeClock::new(Utc.with_ymd_and_hms(2026, 12, 23, 10, 0, 0).unwrap());
    let transport: Arc<dyn HttpTransport> = Arc::new(FixtureTransport);
    let sink = Arc::new(RecordingSink::default());

    let server_state = Arc::new(AppState::new(
        server_store,
        Arc::clone(&transport),
        clock.clone(),
    ));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let live_url = format!("http://{}", listener.local_addr().unwrap());
    let router = build_router(Arc::clone(&server_state));
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    // Reserve and release an ephemeral port so connects immediately fail with refused.
    let dead_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_url = format!("http://{}", dead_listener.local_addr().unwrap());
    drop(dead_listener);

    let engine = DesktopEngine::new(desktop_store.clone(), transport, clock, sink);
    let _ = engine.set_server_url(&live_url).unwrap();
    engine.fetch_server_health().await.unwrap();
    assert!(engine.cached_server_health().is_some());
    assert_eq!(
        engine.connection_state(),
        ServerConnectionState::Connected {
            url: live_url.clone(),
            sse_live: false,
        }
    );

    // Invalid URL via AppState leaves persisted URL intact.
    let mut ui = DesktopUiState::from_engine(
        engine.clone(),
        tokio::runtime::Handle::current(),
        true,
        false,
    );
    ui.server_url_input = rune::TextEdit::new("not-a-url");
    ui.save_server_url();
    assert!(ui.server_url_error.is_some());
    assert_eq!(
        desktop_store.get_sync_state().unwrap().server_base_url,
        live_url
    );

    // Switching to dead URL clears stale health immediately and records Error on fetch.
    let (stale_gen, _) = engine.set_server_url(&dead_url).unwrap();
    assert!(engine.cached_server_health().is_none());
    assert_eq!(
        engine.connection_state(),
        ServerConnectionState::Connecting {
            url: dead_url.clone()
        }
    );
    assert!(engine.fetch_server_health().await.is_err());
    assert!(engine.cached_server_health().is_none());
    assert!(matches!(
        engine.connection_state(),
        ServerConnectionState::Error { url, .. } if url == dead_url
    ));

    // Reconnecting to live server ignores a late failure from the stale generation.
    let _ = engine.set_server_url(&live_url).unwrap();
    engine.fetch_server_health().await.unwrap();
    let live_status = engine.latest_status_message().unwrap();
    assert!(
        engine
            .fetch_server_health_for_generation(stale_gen, &dead_url)
            .await
            .is_err()
    );
    assert!(engine.cached_server_health().is_some());
    assert_eq!(
        engine.connection_state(),
        ServerConnectionState::Connected {
            url: live_url,
            sse_live: false,
        }
    );
    assert_eq!(engine.latest_status_message().unwrap(), live_status);

    server_task.abort();
}

#[tokio::test]
async fn sse_loop_restarts_immediately_when_switching_from_dead_or_hanging_url() {
    let dir = tempdir().unwrap();
    let server_store = ServerStore::open(dir.path().join("server.db")).unwrap();
    let desktop_store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let clock = FakeClock::new(Utc.with_ymd_and_hms(2026, 12, 23, 10, 0, 0).unwrap());
    let transport: Arc<dyn HttpTransport> = Arc::new(FixtureTransport);
    let sink = Arc::new(RecordingSink::default());

    let server_state = Arc::new(AppState::new(
        server_store,
        Arc::clone(&transport),
        clock.clone(),
    ));
    server_state
        .store
        .update_schedule("00:00", "00:00")
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let live_url = format!("http://{}", listener.local_addr().unwrap());
    let router = build_router(Arc::clone(&server_state));
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    // Hanging TCP listener keeps sockets open without sending HTTP headers.
    let hang_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hang_url = format!("http://{}", hang_listener.local_addr().unwrap());
    let hang_task = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((stream, _)) = hang_listener.accept().await {
            held.push(stream);
        }
    });

    // Immediately refused port triggers the 2s backoff sleep path.
    let dead_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_url = format!("http://{}", dead_listener.local_addr().unwrap());
    drop(dead_listener);

    desktop_store.set_server_base_url(&dead_url).unwrap();
    let engine = DesktopEngine::new(desktop_store.clone(), transport, clock, sink);
    let (stop_tx, stop_rx) = watch::channel(false);
    let sse_engine = engine.clone();
    let sse_task = tokio::spawn(async move {
        sse_engine.run_sse_loop(stop_rx).await;
    });

    // Wait until the refused dead port puts run_sse_loop into its 2s backoff sleep.
    let wait_err = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
    while !matches!(
        engine.connection_state(),
        ServerConnectionState::Error { .. }
    ) {
        assert!(
            tokio::time::Instant::now() < wait_err,
            "expected Error state for dead server URL"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }

    // Switching from refused URL (backoff sleep) to live server connects in well under 2s.
    let switch_start = tokio::time::Instant::now();
    engine.set_server_url(&live_url).unwrap();
    loop {
        if let ServerConnectionState::Connected {
            url,
            sse_live: true,
        } = engine.connection_state()
            && url == live_url
        {
            break;
        }
        assert!(
            switch_start.elapsed() < std::time::Duration::from_millis(1200),
            "expected immediate SSE reconnect from backoff, got {:?}",
            engine.connection_state()
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }

    // Switching to a hanging server and immediately back to live server cancels the hung request.
    engine.set_server_url(&hang_url).unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert_eq!(
        engine.connection_state(),
        ServerConnectionState::Connecting {
            url: hang_url.clone()
        }
    );

    let hang_switch_start = tokio::time::Instant::now();
    engine.set_server_url(&live_url).unwrap();
    loop {
        if let ServerConnectionState::Connected {
            url,
            sse_live: true,
        } = engine.connection_state()
            && url == live_url
        {
            break;
        }
        assert!(
            hang_switch_start.elapsed() < std::time::Duration::from_secs(3),
            "expected immediate SSE reconnect from hung server, got {:?}",
            engine.connection_state()
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }

    // Confirm live SSE stream actually delivers new jobs after reconnect.
    server_state.run_poll_once(Platform::Nafezly).await.unwrap();
    let wait_job = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        let jobs = desktop_store
            .list_jobs(JobListFilter::All, Some(Platform::Nafezly), 50)
            .unwrap();
        if !jobs.is_empty() {
            break;
        }
        assert!(
            tokio::time::Instant::now() < wait_job,
            "expected Nafezly job over reconnected SSE stream"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }

    let _ = stop_tx.send(true);
    let _ = sse_task.await;
    hang_task.abort();
    server_task.abort();
}

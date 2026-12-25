use chrono::{DateTime, Duration as ChronoDuration, TimeZone, Utc};
use radar_core::{
    BoxFuture, Clock, FilterProfile, HealthWarning, HttpRequest, HttpResponse, HttpTransport,
    JobSource, KeywordMode, MonitoringMode, NotificationState, NotificationTraySink, Platform,
    QuietHoursConfig, ScrapedJob, ServerHealthSnapshot, TransportError,
};
use radar_desktop::ui::state::AppState as DesktopUiState;
use radar_desktop::{
    DesktopEngine, PlatformSyncOutcome, SecretStore, ServerConnectionState,
    desired_server_platform_enabled, validate_server_url,
};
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
    summary_notifications: Mutex<Vec<(Platform, usize)>>,
    health_warnings: Mutex<Vec<HealthWarning>>,
    badge_updates: Mutex<Vec<u32>>,
    test_calls: Mutex<usize>,
    fail_job: Mutex<Option<String>>,
    fail_summary: Mutex<Option<String>>,
    fail_health: Mutex<Option<String>>,
    fail_test: Mutex<Option<String>>,
}
impl NotificationTraySink for RecordingSink {
    fn notify_job(&self, job: &ScrapedJob, matched_profile_names: &[String]) -> Result<(), String> {
        self.job_notifications
            .lock()
            .unwrap()
            .push((job.composite_key(), matched_profile_names.to_vec()));
        if let Some(err) = self.fail_job.lock().unwrap().clone() {
            return Err(err);
        }
        Ok(())
    }
    fn notify_job_summary(&self, platform: Platform, count: usize) -> Result<(), String> {
        self.summary_notifications
            .lock()
            .unwrap()
            .push((platform, count));
        if let Some(err) = self.fail_summary.lock().unwrap().clone() {
            return Err(err);
        }
        Ok(())
    }
    fn notify_health_warning(&self, warning: &HealthWarning) -> Result<(), String> {
        self.health_warnings.lock().unwrap().push(warning.clone());
        if let Some(err) = self.fail_health.lock().unwrap().clone() {
            return Err(err);
        }
        Ok(())
    }
    fn notify_admin_message(
        &self,
        _title: &str,
        _body: &str,
        _url: Option<&str>,
    ) -> Result<(), String> {
        Ok(())
    }
    fn notify_test(&self) -> Result<(), String> {
        *self.test_calls.lock().unwrap() += 1;
        if let Some(err) = self.fail_test.lock().unwrap().clone() {
            return Err(err);
        }
        Ok(())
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

    // 1. Offline scrape happens before desktop connects -> catch-up saves silently,
    //    records SuppressedCatchUp, updates badge, and sends ZERO popups.
    server_state.run_poll_once(Platform::Nafezly).await.unwrap();
    let caught_up = engine.catch_up_once().await.unwrap();
    assert_eq!(caught_up, 1);
    assert_eq!(sink.job_notifications.lock().unwrap().len(), 0);
    assert_eq!(sink.badge_updates.lock().unwrap().last().copied(), Some(1));
    let nafezly_jobs = desktop_store
        .list_jobs(JobListFilter::All, Some(Platform::Nafezly), 50)
        .unwrap();
    assert_eq!(
        nafezly_jobs[0].notification_state,
        NotificationState::SuppressedCatchUp
    );

    // Re-running catch-up does not duplicate or re-notify.
    assert_eq!(engine.catch_up_once().await.unwrap(), 0);
    assert_eq!(sink.job_notifications.lock().unwrap().len(), 0);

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
    // Still ZERO popups dispatched (catch-up was silent, Kafiil arrived during quiet hours).
    assert_eq!(sink.job_notifications.lock().unwrap().len(), 0);
    let badge_during_quiet = desktop_store.unread_inbox_count().unwrap();
    assert!(badge_during_quiet > 1);

    // 3. Advance clock PAST quiet hours (08:00 EET == 06:00 UTC): no suppressed popups replay!
    clock.advance(ChronoDuration::hours(7));
    assert_eq!(engine.catch_up_once().await.unwrap(), 0);
    assert_eq!(sink.job_notifications.lock().unwrap().len(), 0);

    // Mark one matched job as Read and confirm badge decrements.
    let first_id = kafiil_jobs[0].id;
    desktop_store.set_job_read(first_id, true).unwrap();
    engine.refresh_unread_badge();
    assert!(desktop_store.unread_inbox_count().unwrap() < badge_during_quiet);

    // 4. Switch Khamsat to local residential-IP fallback -> pauses Khamsat on server,
    //    runs local scraper directly, matches active "sql" filter, persists as LocalFallback,
    //    dispatches notification (now outside quiet hours), and increments unread badge.
    let badge_before_local = desktop_store.unread_inbox_count().unwrap();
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
    assert!(desktop_store.unread_inbox_count().unwrap() > badge_before_local);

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
    let mut ui =
        DesktopUiState::from_engine(engine.clone(), tokio::runtime::Handle::current(), true);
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

fn make_sample_scraped_job(platform: Platform, id: &str, title: &str) -> ScrapedJob {
    ScrapedJob {
        platform,
        external_id: id.to_string(),
        title: title.to_string(),
        description: "Sample description".to_string(),
        url: format!("https://{}.com/project/{id}", platform.as_str()),
        budget_min: Some(100.0),
        budget_max: Some(300.0),
        currency: Some("USD".to_string()),
        budget_raw: Some("$100 - $300".to_string()),
        category: Some("Programming".to_string()),
        skills: vec!["Rust".to_string()],
        offers_count: Some(2),
        project_type: None,
        renew_every: None,
        renew_raw: None,
        duration_raw: None,
        duration_days: None,
        project_status: None,
        client_metrics_json: None,
        posted_at: Some(Utc.with_ymd_and_hms(2026, 12, 23, 9, 55, 0).unwrap()),
        posted_raw: Some("5 min ago".to_string()),
        scraped_at: Utc.with_ymd_and_hms(2026, 12, 23, 10, 0, 0).unwrap(),
    }
}

fn nafezly_listing_html(count: usize, start_id: usize) -> String {
    let mut html = String::from(r#"<!doctype html><html lang="ar" dir="rtl"><body>"#);
    for i in 0..count {
        let id = start_id + i;
        html.push_str(&format!(
            r#"<section class="project-box">
                <a class="text-truncate" href="/project/{id}-sample">مشروع تجريبي رقم {id}</a>
                <span class="kufi">100 - 200 $</span>
                <span class="kufi">1 عرض</span>
                <span class="kufi">منذ 5 دقائق</span>
            </section>"#
        ));
    }
    html.push_str("</body></html>");
    html
}

struct NafezlyBatchTransport {
    listing_html: Mutex<String>,
    status: Mutex<u16>,
}

impl NafezlyBatchTransport {
    fn new(count: usize, start_id: usize) -> Arc<Self> {
        Arc::new(Self {
            listing_html: Mutex::new(nafezly_listing_html(count, start_id)),
            status: Mutex::new(200),
        })
    }

    fn set_listing(&self, count: usize, start_id: usize) {
        *self.listing_html.lock().unwrap() = nafezly_listing_html(count, start_id);
        *self.status.lock().unwrap() = 200;
    }

    fn set_status(&self, status: u16) {
        *self.status.lock().unwrap() = status;
    }
}

impl HttpTransport for NafezlyBatchTransport {
    fn get(&self, req: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
        let status = *self.status.lock().unwrap();
        let body = if req.url == Platform::Nafezly.listing_url() {
            self.listing_html.lock().unwrap().clone()
        } else {
            "<html><body><div class='project-details'>Details</div></body></html>".to_string()
        };
        let mut headers = BTreeMap::new();
        headers.insert("content-type".into(), "text/html; charset=UTF-8".into());
        Box::pin(async move {
            Ok(HttpResponse {
                status,
                url: req.url,
                headers,
                body,
            })
        })
    }
}

#[test]
fn zero_active_profiles_notifies_live_sse_with_empty_names_and_truthful_is_matched() {
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let clock = FakeClock::new(Utc.with_ymd_and_hms(2026, 12, 23, 10, 0, 0).unwrap());
    let sink = Arc::new(RecordingSink::default());
    let engine = DesktopEngine::new(
        store.clone(),
        Arc::new(FixtureTransport),
        clock,
        sink.clone(),
    );

    // Live SSE job with zero filter profiles -> notifies with empty matched_profile_names
    // while keeping is_matched = false and matched_profile_ids = [].
    let job1 = make_sample_scraped_job(Platform::Mostaql, "1001", "New Rust job");
    let event1 = serde_json::to_string(&radar_core::ServerEvent::Job {
        job: Box::new(radar_core::ServerJob {
            seq_id: 1,
            job: job1.clone(),
            detail_status: radar_core::DetailFetchStatus::Ready,
            detail_fetched_at: None,
            detail_last_attempt_at: None,
            detail_error: None,
        }),
    })
    .unwrap();
    engine.handle_sse_data(&event1);

    let saved1 = store
        .get_job_by_composite_key(Platform::Mostaql, "1001")
        .unwrap()
        .unwrap();
    assert!(!saved1.is_matched);
    assert!(saved1.matched_profile_ids.is_empty());
    assert_eq!(saved1.notification_state, NotificationState::Dispatched);
    let notifs = sink.job_notifications.lock().unwrap().clone();
    assert_eq!(notifs, vec![("mostaql:1001".to_string(), vec![])]);

    // Adding an active profile restricts subsequent live SSE jobs to matches only.
    store
        .create_filter_profile(&FilterProfile {
            name: "Python only".into(),
            enabled: true,
            platforms: Platform::ALL.to_vec(),
            include_keywords: vec!["python".into()],
            include_mode: KeywordMode::Any,
            allow_missing_budget: true,
            ..FilterProfile::default()
        })
        .unwrap();

    let job2 = make_sample_scraped_job(Platform::Mostaql, "1002", "Another Rust job");
    let event2 = serde_json::to_string(&radar_core::ServerEvent::Job {
        job: Box::new(radar_core::ServerJob {
            seq_id: 2,
            job: job2,
            detail_status: radar_core::DetailFetchStatus::Ready,
            detail_fetched_at: None,
            detail_last_attempt_at: None,
            detail_error: None,
        }),
    })
    .unwrap();
    engine.handle_sse_data(&event2);
    let saved2 = store
        .get_job_by_composite_key(Platform::Mostaql, "1002")
        .unwrap()
        .unwrap();
    assert!(!saved2.is_matched);
    assert_eq!(saved2.notification_state, NotificationState::NotMatched);
    assert_eq!(sink.job_notifications.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn catch_up_marks_suppressed_catch_up_for_eligible_and_not_matched_for_filtered() {
    let dir = tempdir().unwrap();
    let server_store = ServerStore::open(dir.path().join("server.db")).unwrap();
    let desktop_store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let clock = FakeClock::new(Utc.with_ymd_and_hms(2026, 12, 23, 10, 0, 0).unwrap());
    let sink = Arc::new(RecordingSink::default());

    server_store
        .insert_job_if_unseen(&make_sample_scraped_job(
            Platform::Mostaql,
            "1",
            "Rust backend service",
        ))
        .unwrap();
    let mut wp_job = make_sample_scraped_job(Platform::Mostaql, "2", "WordPress brochure site");
    wp_job.skills = vec!["WordPress".to_string()];
    server_store.insert_job_if_unseen(&wp_job).unwrap();

    let server_state = Arc::new(AppState::new(
        server_store,
        Arc::new(FixtureTransport),
        clock.clone(),
    ));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, build_router(server_state)).await;
    });

    desktop_store.set_server_base_url(&base_url).unwrap();
    desktop_store
        .create_filter_profile(&FilterProfile {
            name: "Rust".into(),
            enabled: true,
            platforms: Platform::ALL.to_vec(),
            include_keywords: vec!["rust".into()],
            include_mode: KeywordMode::Any,
            allow_missing_budget: true,
            ..FilterProfile::default()
        })
        .unwrap();

    let engine = DesktopEngine::new(
        desktop_store.clone(),
        Arc::new(FixtureTransport),
        clock,
        sink.clone(),
    );
    let inserted = engine.catch_up_once().await.unwrap();
    assert_eq!(inserted, 2);
    assert!(sink.job_notifications.lock().unwrap().is_empty());
    assert!(sink.summary_notifications.lock().unwrap().is_empty());
    assert_eq!(desktop_store.unread_inbox_count().unwrap(), 1);
    assert_eq!(sink.badge_updates.lock().unwrap().last().copied(), Some(1));

    let j1 = desktop_store
        .get_job_by_composite_key(Platform::Mostaql, "1")
        .unwrap()
        .unwrap();
    let j2 = desktop_store
        .get_job_by_composite_key(Platform::Mostaql, "2")
        .unwrap()
        .unwrap();
    assert_eq!(j1.notification_state, NotificationState::SuppressedCatchUp);
    assert_eq!(j2.notification_state, NotificationState::NotMatched);

    server_task.abort();
}

#[tokio::test]
async fn local_fallback_persists_batch_before_dispatch_and_summarizes_four_or_more() {
    struct AssertPersistedSink {
        store: DesktopStore,
        expected_count: usize,
        individuals: Mutex<usize>,
        summaries: Mutex<Vec<(Platform, usize)>>,
    }
    impl NotificationTraySink for AssertPersistedSink {
        fn notify_job(&self, _: &ScrapedJob, _: &[String]) -> Result<(), String> {
            assert_eq!(
                self.store
                    .list_jobs(JobListFilter::All, Some(Platform::Nafezly), 100)
                    .unwrap()
                    .len(),
                self.expected_count,
                "entire batch must be persisted before any popup dispatches"
            );
            *self.individuals.lock().unwrap() += 1;
            Ok(())
        }
        fn notify_job_summary(&self, platform: Platform, count: usize) -> Result<(), String> {
            assert_eq!(
                self.store
                    .list_jobs(JobListFilter::All, Some(Platform::Nafezly), 100)
                    .unwrap()
                    .len(),
                self.expected_count,
                "entire batch must be persisted before summary dispatches"
            );
            self.summaries.lock().unwrap().push((platform, count));
            Ok(())
        }
        fn notify_health_warning(&self, _: &HealthWarning) -> Result<(), String> {
            Ok(())
        }
        fn notify_admin_message(&self, _: &str, _: &str, _: Option<&str>) -> Result<(), String> {
            Ok(())
        }
        fn notify_test(&self) -> Result<(), String> {
            Ok(())
        }
        fn set_unread_badge(&self, _: u32) {}
    }

    // Batch of 3 -> 3 individual notifications, 0 summaries.
    let dir1 = tempdir().unwrap();
    let store1 = DesktopStore::open(dir1.path().join("desktop.db")).unwrap();
    store1
        .set_local_scraper_enabled(MonitoringMode::Radar, Platform::Nafezly, true)
        .unwrap();
    let sink1 = Arc::new(AssertPersistedSink {
        store: store1.clone(),
        expected_count: 3,
        individuals: Mutex::new(0),
        summaries: Mutex::new(Vec::new()),
    });
    let transport1 = NafezlyBatchTransport::new(3, 100);
    let clock = FakeClock::new(Utc.with_ymd_and_hms(2026, 12, 23, 10, 0, 0).unwrap());
    let engine1 = DesktopEngine::new(store1.clone(), transport1, clock.clone(), sink1.clone());
    assert_eq!(
        engine1
            .poll_local_fallback_once(Platform::Nafezly)
            .await
            .unwrap(),
        3
    );
    assert_eq!(*sink1.individuals.lock().unwrap(), 3);
    assert!(sink1.summaries.lock().unwrap().is_empty());

    // Batch of 4 -> 0 individual notifications, 1 summary notification.
    let dir2 = tempdir().unwrap();
    let store2 = DesktopStore::open(dir2.path().join("desktop.db")).unwrap();
    store2
        .set_local_scraper_enabled(MonitoringMode::Radar, Platform::Nafezly, true)
        .unwrap();
    let sink2 = Arc::new(AssertPersistedSink {
        store: store2.clone(),
        expected_count: 4,
        individuals: Mutex::new(0),
        summaries: Mutex::new(Vec::new()),
    });
    let transport2 = NafezlyBatchTransport::new(4, 200);
    let engine2 = DesktopEngine::new(store2.clone(), transport2, clock, sink2.clone());
    assert_eq!(
        engine2
            .poll_local_fallback_once(Platform::Nafezly)
            .await
            .unwrap(),
        4
    );
    assert_eq!(*sink2.individuals.lock().unwrap(), 0);
    assert_eq!(
        *sink2.summaries.lock().unwrap(),
        vec![(Platform::Nafezly, 4)]
    );
}

#[tokio::test]
async fn sink_errors_record_failed_without_mutating_is_read_or_badge() {
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    store
        .set_local_scraper_enabled(MonitoringMode::Radar, Platform::Nafezly, true)
        .unwrap();
    let clock = FakeClock::new(Utc.with_ymd_and_hms(2026, 12, 23, 10, 0, 0).unwrap());
    let transport = NafezlyBatchTransport::new(4, 500);
    let sink = Arc::new(RecordingSink::default());
    *sink.fail_job.lock().unwrap() = Some("daemon rejected job".to_string());
    *sink.fail_summary.lock().unwrap() = Some("dbus timeout".to_string());

    let engine = DesktopEngine::new(store.clone(), transport.clone(), clock, sink.clone());

    // Live SSE job error -> Failed, is_read = false, unread badge = 1.
    let ev = serde_json::to_string(&radar_core::ServerEvent::Job {
        job: Box::new(radar_core::ServerJob {
            seq_id: 1,
            job: make_sample_scraped_job(Platform::Mostaql, "99", "SSE job"),
            detail_status: radar_core::DetailFetchStatus::Ready,
            detail_fetched_at: None,
            detail_last_attempt_at: None,
            detail_error: None,
        }),
    })
    .unwrap();
    engine.handle_sse_data(&ev);
    let sse_job = store
        .get_job_by_composite_key(Platform::Mostaql, "99")
        .unwrap()
        .unwrap();
    assert_eq!(sse_job.notification_state, NotificationState::Failed);
    assert!(!sse_job.is_read);
    assert_eq!(store.unread_inbox_count().unwrap(), 1);

    // Summary error on 4 local fallback jobs -> all 4 Failed, is_read = false, unread badge = 5.
    assert_eq!(
        engine
            .poll_local_fallback_once(Platform::Nafezly)
            .await
            .unwrap(),
        4
    );
    let batch_jobs = store
        .list_jobs(JobListFilter::All, Some(Platform::Nafezly), 20)
        .unwrap();
    assert_eq!(batch_jobs.len(), 4);
    assert!(
        batch_jobs
            .iter()
            .all(|j| j.notification_state == NotificationState::Failed && !j.is_read)
    );
    assert_eq!(store.unread_inbox_count().unwrap(), 5);
    assert_eq!(sink.badge_updates.lock().unwrap().last().copied(), Some(5));

    // Also verify single local fallback job failure updates only that row.
    transport.set_listing(1, 600);
    assert_eq!(
        engine
            .poll_local_fallback_once(Platform::Nafezly)
            .await
            .unwrap(),
        1
    );
    let single = store
        .get_job_by_composite_key(Platform::Nafezly, "600")
        .unwrap()
        .unwrap();
    assert_eq!(single.notification_state, NotificationState::Failed);
    assert!(!single.is_read);
    assert_eq!(store.unread_inbox_count().unwrap(), 6);
}

#[tokio::test]
async fn health_warnings_bypass_alerts_paused_outside_quiet_hours_and_suppress_during_quiet_hours()
{
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    store
        .update_quiet_hours(&QuietHoursConfig {
            enabled: true,
            start_eet: "23:00".into(),
            end_eet: "07:00".into(),
        })
        .unwrap();
    store
        .set_local_scraper_enabled(MonitoringMode::Radar, Platform::Nafezly, true)
        .unwrap();

    // Outside quiet hours (12:00 EET), alerts_paused = true -> warning still notifies.
    let clock = FakeClock::new(Utc.with_ymd_and_hms(2026, 12, 23, 10, 0, 0).unwrap());
    let transport = NafezlyBatchTransport::new(0, 1);
    transport.set_status(403);
    let sink = Arc::new(RecordingSink::default());
    let engine = DesktopEngine::new(store.clone(), transport, clock.clone(), sink.clone());
    store.set_alerts_paused(true).unwrap();

    let warning = HealthWarning {
        platform: Platform::Mostaql,
        kind: radar_core::WarningKind::ConsecutiveHttpBlocks,
        consecutive_count: 3,
        last_http_status: Some(403),
        message: "3 consecutive 403 blocks".into(),
        occurred_at: clock.now_utc(),
        from_local_fallback: false,
    };
    let health_event = serde_json::to_string(&radar_core::ServerEvent::Health {
        health: Box::new(radar_core::PlatformHealth {
            status: radar_core::HealthStatus::Warning,
            ..radar_core::PlatformHealth::new(Platform::Mostaql)
        }),
        warning: Some(warning.clone()),
    })
    .unwrap();
    engine.handle_sse_data(&health_event);
    assert_eq!(sink.health_warnings.lock().unwrap().len(), 1);

    // Move INTO quiet hours (01:00 EET == 23:00 UTC), alerts_paused = false -> SSE warning suppressed.
    store.set_alerts_paused(false).unwrap();
    clock.set(Utc.with_ymd_and_hms(2026, 12, 23, 23, 0, 0).unwrap());
    engine.handle_sse_data(&health_event);
    assert_eq!(sink.health_warnings.lock().unwrap().len(), 1);

    // Local fallback hitting 3 consecutive 403s during quiet hours updates health to Warning
    // while suppressing the OS popup.
    for _ in 0..3 {
        let _ = engine
            .poll_local_fallback_once(Platform::Nafezly)
            .await
            .unwrap();
        clock.advance(ChronoDuration::minutes(35));
        // Keep inside quiet hours (01:00 -> 01:35 -> 02:10 -> 02:45 EET).
    }
    let nf = store
        .list_local_scraper_state(MonitoringMode::Radar)
        .unwrap()
        .into_iter()
        .find(|e| e.platform == Platform::Nafezly)
        .unwrap();
    assert_eq!(nf.health.status, radar_core::HealthStatus::Warning);
    assert_eq!(sink.health_warnings.lock().unwrap().len(), 1);

    // Outside quiet hours with alerts_paused = true, a fresh local fallback warning notifies.
    store.set_alerts_paused(true).unwrap();
    clock.set(Utc.with_ymd_and_hms(2026, 12, 24, 10, 0, 0).unwrap());
    let _ = engine
        .poll_local_fallback_once(Platform::Nafezly)
        .await
        .unwrap();
    assert_eq!(sink.health_warnings.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn disabled_platform_drops_sse_and_catchup_jobs_advances_cursor_and_suppresses_warnings() {
    let dir = tempdir().unwrap();
    let server_store = ServerStore::open(dir.path().join("server.db")).unwrap();
    let desktop_store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let clock = FakeClock::new(Utc.with_ymd_and_hms(2026, 12, 23, 10, 0, 0).unwrap());
    let sink = Arc::new(RecordingSink::default());

    desktop_store
        .set_platform_enabled(Platform::Mostaql, false)
        .unwrap();

    // Catch-up: seq 1 (Mostaql, disabled), seq 2 (Kafiil, enabled), seq 3 (Mostaql, disabled).
    server_store
        .insert_job_if_unseen(&make_sample_scraped_job(
            Platform::Mostaql,
            "1",
            "Dropped 1",
        ))
        .unwrap();
    server_store
        .insert_job_if_unseen(&make_sample_scraped_job(Platform::Kafiil, "2", "Kept 2"))
        .unwrap();
    server_store
        .insert_job_if_unseen(&make_sample_scraped_job(
            Platform::Mostaql,
            "3",
            "Dropped 3",
        ))
        .unwrap();

    let server_state = Arc::new(AppState::new(
        server_store,
        Arc::new(FixtureTransport),
        clock.clone(),
    ));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, build_router(server_state)).await;
    });

    desktop_store.set_server_base_url(&base_url).unwrap();
    let engine = DesktopEngine::new(
        desktop_store.clone(),
        Arc::new(FixtureTransport),
        clock.clone(),
        sink.clone(),
    );

    let inserted = engine.catch_up_once().await.unwrap();
    assert_eq!(inserted, 1);
    assert_eq!(
        desktop_store.get_sync_state().unwrap().last_synced_seq_id,
        3
    );
    assert!(
        desktop_store
            .list_jobs(JobListFilter::All, Some(Platform::Mostaql), 50)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        desktop_store
            .list_jobs(JobListFilter::All, Some(Platform::Kafiil), 50)
            .unwrap()
            .len(),
        1
    );

    // Live SSE job for disabled platform is dropped while cursor advances past seq 4.
    let sse_job = serde_json::to_string(&radar_core::ServerEvent::Job {
        job: Box::new(radar_core::ServerJob {
            seq_id: 4,
            job: make_sample_scraped_job(Platform::Mostaql, "4", "SSE dropped"),
            detail_status: radar_core::DetailFetchStatus::Ready,
            detail_fetched_at: None,
            detail_last_attempt_at: None,
            detail_error: None,
        }),
    })
    .unwrap();
    engine.handle_sse_data(&sse_job);
    assert_eq!(
        desktop_store.get_sync_state().unwrap().last_synced_seq_id,
        4
    );
    assert!(
        desktop_store
            .list_jobs(JobListFilter::All, Some(Platform::Mostaql), 50)
            .unwrap()
            .is_empty()
    );
    assert!(sink.job_notifications.lock().unwrap().is_empty());

    // In-flight HealthWarning for disabled platform is suppressed (SSE + direct).
    let warning = HealthWarning {
        platform: Platform::Mostaql,
        kind: radar_core::WarningKind::ConsecutiveHttpBlocks,
        consecutive_count: 3,
        last_http_status: Some(403),
        message: "blocked".into(),
        occurred_at: clock.now_utc(),
        from_local_fallback: false,
    };
    let health_event = serde_json::to_string(&radar_core::ServerEvent::Health {
        health: Box::new(radar_core::PlatformHealth {
            status: radar_core::HealthStatus::Warning,
            ..radar_core::PlatformHealth::new(Platform::Mostaql)
        }),
        warning: Some(warning.clone()),
    })
    .unwrap();
    engine.handle_sse_data(&health_event);
    engine.emit_warning_direct(&warning);
    assert!(sink.health_warnings.lock().unwrap().is_empty());

    // ServerEvent::Config must NOT overwrite desktop enabled or Local IP flags.
    desktop_store
        .set_local_scraper_enabled(MonitoringMode::Radar, Platform::Nafezly, true)
        .unwrap();
    let cfg_event = serde_json::to_string(&radar_core::ServerEvent::Config {
        config: radar_core::ServerConfig {
            window_start_eet: "09:00".into(),
            window_end_eet: "21:00".into(),
            global_paused: false,
            enabled_platforms: vec![Platform::Mostaql, Platform::Nafezly],
        },
    })
    .unwrap();
    engine.handle_sse_data(&cfg_event);
    assert!(
        !desktop_store
            .is_platform_enabled(Platform::Mostaql)
            .unwrap()
    );
    assert!(
        desktop_store
            .list_local_scraper_state(MonitoringMode::Radar)
            .unwrap()
            .into_iter()
            .find(|e| e.platform == Platform::Nafezly)
            .unwrap()
            .enabled
    );

    server_task.abort();
}

#[tokio::test]
async fn toggles_derive_server_state_skip_disabled_local_polling_and_handle_offline() {
    let dir = tempdir().unwrap();
    let server_store = ServerStore::open(dir.path().join("server.db")).unwrap();
    let desktop_store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let clock = FakeClock::new(Utc.with_ymd_and_hms(2026, 12, 23, 10, 0, 0).unwrap());
    let sink = Arc::new(RecordingSink::default());

    let req_count = Arc::new(Mutex::new(0usize));
    struct CountingTransport {
        hits: Arc<Mutex<usize>>,
    }
    impl HttpTransport for CountingTransport {
        fn get(&self, req: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
            *self.hits.lock().unwrap() += 1;
            Box::pin(async move {
                Ok(HttpResponse {
                    status: 200,
                    url: req.url,
                    headers: BTreeMap::new(),
                    body: NAFEZLY_LIST.to_string(),
                })
            })
        }
    }
    let transport = Arc::new(CountingTransport {
        hits: Arc::clone(&req_count),
    });

    let server_state = Arc::new(AppState::new(
        server_store.clone(),
        transport.clone(),
        clock.clone(),
    ));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, build_router(server_state)).await;
    });

    desktop_store.set_server_base_url(&base_url).unwrap();
    let engine = DesktopEngine::new(desktop_store.clone(), transport, clock, sink);

    // Check all 4 truth-table combinations via set_platform_enabled + set_platform_local_fallback.
    assert!(desired_server_platform_enabled(true, false));
    assert!(!desired_server_platform_enabled(true, true));
    assert!(!desired_server_platform_enabled(false, false));
    assert!(!desired_server_platform_enabled(false, true));

    // enabled=true, local=true -> server=false
    assert!(matches!(
        engine
            .set_platform_local_fallback(Platform::Nafezly, true)
            .await
            .unwrap(),
        PlatformSyncOutcome::Synced(_)
    ));
    assert!(
        !server_store
            .get_config()
            .unwrap()
            .is_platform_enabled(Platform::Nafezly)
    );

    // enabled=false, local=true -> server=false, local poll MUST be skipped (0 HTTP hits).
    engine
        .set_platform_enabled(Platform::Nafezly, false)
        .await
        .unwrap();
    assert!(
        !server_store
            .get_config()
            .unwrap()
            .is_platform_enabled(Platform::Nafezly)
    );
    let hits_before = *req_count.lock().unwrap();
    assert_eq!(
        engine
            .poll_local_fallback_once(Platform::Nafezly)
            .await
            .unwrap(),
        0
    );
    assert_eq!(*req_count.lock().unwrap(), hits_before);

    // enabled=false, local=false -> server=false
    engine
        .set_platform_local_fallback(Platform::Nafezly, false)
        .await
        .unwrap();
    assert!(
        !server_store
            .get_config()
            .unwrap()
            .is_platform_enabled(Platform::Nafezly)
    );

    // enabled=true, local=false -> server=true
    engine
        .set_platform_enabled(Platform::Nafezly, true)
        .await
        .unwrap();
    assert!(
        server_store
            .get_config()
            .unwrap()
            .is_platform_enabled(Platform::Nafezly)
    );

    // Offline server: local state stays saved and neutral toast is queued.
    let dead_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_url = format!("http://{}", dead_listener.local_addr().unwrap());
    drop(dead_listener);
    engine.set_server_url(&dead_url).unwrap();
    let outcome = engine
        .set_platform_enabled(Platform::Mostaql, false)
        .await
        .unwrap();
    assert!(matches!(
        outcome,
        PlatformSyncOutcome::SavedLocallyOffline(_)
    ));
    assert!(
        !desktop_store
            .is_platform_enabled(Platform::Mostaql)
            .unwrap()
    );
    let toasts = engine.drain_pending_toasts();
    assert!(
        toasts
            .iter()
            .any(|t| t.contains("saved locally") && t.contains("reconnect")),
        "expected offline toast, got {toasts:?}"
    );

    server_task.abort();
}

#[tokio::test]
async fn reenable_with_local_ip_quiet_seeds_across_failures_suppresses_summary_and_keeps_server_paused()
 {
    let dir = tempdir().unwrap();
    let server_store = ServerStore::open(dir.path().join("server.db")).unwrap();
    let desktop_store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let clock = FakeClock::new(Utc.with_ymd_and_hms(2026, 12, 23, 10, 0, 0).unwrap());
    let transport = NafezlyBatchTransport::new(4, 900);
    let sink = Arc::new(RecordingSink::default());

    let server_state = Arc::new(AppState::new(
        server_store.clone(),
        transport.clone(),
        clock.clone(),
    ));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, build_router(server_state)).await;
    });

    desktop_store.set_server_base_url(&base_url).unwrap();
    desktop_store
        .set_local_scraper_enabled(MonitoringMode::Radar, Platform::Nafezly, true)
        .unwrap();
    desktop_store
        .set_platform_enabled(Platform::Nafezly, false)
        .unwrap();
    // Server starts with Nafezly enabled so we verify re-enable sends enabled=false.
    server_store
        .set_platform_enabled(Platform::Nafezly, true)
        .unwrap();

    let engine = DesktopEngine::new(
        desktop_store.clone(),
        transport.clone(),
        clock.clone(),
        sink.clone(),
    );

    // 1. Re-enable while transport fails (HTTP 500):
    //    - server is paused (enabled=false)
    //    - immediate poll runs and fails
    //    - quiet-seed stays armed!
    transport.set_status(500);
    engine
        .set_platform_enabled(Platform::Nafezly, true)
        .await
        .unwrap();
    assert!(
        !server_store
            .get_config()
            .unwrap()
            .is_platform_enabled(Platform::Nafezly)
    );
    assert!(engine.is_quiet_seed_armed(Platform::Nafezly));

    // 2. First successful poll returns 4 unseen alert-eligible jobs (zero active profiles):
    //    - all 4 are saved with NotificationState::SuppressedCatchUp and is_matched=false
    //    - BOTH notify_job and notify_job_summary are skipped!
    //    - quiet-seed clears after success!
    transport.set_listing(4, 900);
    let seeded = engine
        .poll_local_fallback_once(Platform::Nafezly)
        .await
        .unwrap();
    assert_eq!(seeded, 4);
    assert!(!engine.is_quiet_seed_armed(Platform::Nafezly));
    assert!(sink.job_notifications.lock().unwrap().is_empty());
    assert!(sink.summary_notifications.lock().unwrap().is_empty());
    let first_batch = desktop_store
        .list_jobs(JobListFilter::All, Some(Platform::Nafezly), 20)
        .unwrap();
    assert_eq!(first_batch.len(), 4);
    assert!(
        first_batch
            .iter()
            .all(|j| j.notification_state == NotificationState::SuppressedCatchUp && !j.is_matched)
    );

    // 3. Subsequent poll returns 2 brand-new jobs -> notifies normally!
    transport.set_listing(2, 950);
    let live_count = engine
        .poll_local_fallback_once(Platform::Nafezly)
        .await
        .unwrap();
    assert_eq!(live_count, 2);
    assert_eq!(sink.job_notifications.lock().unwrap().len(), 2);

    server_task.abort();
}

#[tokio::test]
async fn reconcile_fetches_fresh_snapshot_puts_only_mismatches_and_isolates_failures() {
    use axum::extract::Path as AxumPath;
    use axum::http::StatusCode;
    use axum::routing::{get, put};
    use axum::{Json, Router};

    let put_calls: Arc<Mutex<Vec<(String, bool)>>> = Arc::new(Mutex::new(Vec::new()));
    let health_hits = Arc::new(Mutex::new(0usize));

    let puts_clone = Arc::clone(&put_calls);
    let hits_clone = Arc::clone(&health_hits);

    let app = Router::new()
        .route(
            "/health",
            get(move || {
                let hits = Arc::clone(&hits_clone);
                async move {
                    *hits.lock().unwrap() += 1;
                    Json(ServerHealthSnapshot {
                        config: radar_core::ServerConfig {
                            window_start_eet: "09:00".into(),
                            window_end_eet: "21:00".into(),
                            global_paused: false,
                            // Server thinks Mostaql=true (mismatch vs disabled),
                            // Khamsat=false (mismatch vs enabled),
                            // Nafezly=false (matches Local IP saved on!),
                            // Kafiil=true (matches enabled!).
                            enabled_platforms: vec![Platform::Mostaql, Platform::Kafiil],
                        },
                        platforms: Platform::ALL
                            .into_iter()
                            .map(radar_core::PlatformHealth::new)
                            .collect(),
                        latest_seq_id: 0,
                        total_jobs: 0,
                        server_time: Utc.with_ymd_and_hms(2026, 12, 23, 10, 0, 0).unwrap(),
                    })
                }
            }),
        )
        .route(
            "/control/platforms/{platform}",
            put(
                move |AxumPath(plat): AxumPath<String>,
                      Json(body): Json<radar_core::PlatformToggleRequest>| {
                    let puts = Arc::clone(&puts_clone);
                    async move {
                        puts.lock().unwrap().push((plat.clone(), body.enabled));
                        // Fail the FIRST mismatched PUT (mostaql) to ensure khamsat still reconciles.
                        if plat == "mostaql" {
                            return (
                                StatusCode::INTERNAL_SERVER_ERROR,
                                "transient failure".to_string(),
                            );
                        }
                        (
                            StatusCode::OK,
                            serde_json::to_string(&radar_core::ServerConfig {
                                window_start_eet: "09:00".into(),
                                window_end_eet: "21:00".into(),
                                global_paused: false,
                                enabled_platforms: vec![Platform::Khamsat, Platform::Kafiil],
                            })
                            .unwrap(),
                        )
                    }
                },
            ),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    store.set_server_base_url(&base_url).unwrap();
    store
        .set_platform_enabled(Platform::Mostaql, false)
        .unwrap();
    store.set_platform_enabled(Platform::Khamsat, true).unwrap();
    store
        .set_local_scraper_enabled(MonitoringMode::Radar, Platform::Nafezly, true)
        .unwrap();

    let clock = FakeClock::new(Utc.with_ymd_and_hms(2026, 12, 23, 10, 0, 0).unwrap());
    let engine = DesktopEngine::new(
        store,
        Arc::new(FixtureTransport),
        clock,
        Arc::new(RecordingSink::default()),
    );

    let reconciled = engine.reconcile_platforms_with_server().await.unwrap();
    assert_eq!(*health_hits.lock().unwrap(), 1);
    assert_eq!(reconciled, 1);
    assert_eq!(
        *put_calls.lock().unwrap(),
        vec![
            ("mostaql".to_string(), false),
            ("khamsat".to_string(), true)
        ]
    );

    server_task.abort();
}

#[tokio::test]
async fn per_platform_alert_mute_suppresses_live_and_local_popups_without_dropping_jobs_or_replaying()
 {
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    // Active daytime window in Cairo (10:00 UTC = 12:00 EET), quiet hours 23:00-07:00.
    let day_clock = FakeClock::new(Utc.with_ymd_and_hms(2026, 12, 23, 10, 0, 0).unwrap());
    let transport = NafezlyBatchTransport::new(4, 1200);
    let sink = Arc::new(RecordingSink::default());

    let engine = DesktopEngine::new(
        store.clone(),
        transport.clone(),
        day_clock.clone(),
        sink.clone(),
    );

    // Mute Khamsat and Nafezly alerts while keeping both platforms enabled.
    engine
        .set_platform_alerts_muted(Platform::Khamsat, true)
        .unwrap();
    engine
        .set_platform_alerts_muted(Platform::Nafezly, true)
        .unwrap();
    store
        .set_local_scraper_enabled(MonitoringMode::Local, Platform::Nafezly, true)
        .unwrap();
    store
        .set_local_scraper_enabled(MonitoringMode::Radar, Platform::Nafezly, true)
        .unwrap();

    // 1. Live SSE event on muted Khamsat (zero active profiles -> alert-eligible):
    //    persisted in Inbox/Unread, badge incremented, SuppressedPlatformMuted, zero notify_job calls.
    let khamsat_job = radar_core::ServerJob {
        seq_id: 1,
        job: ScrapedJob {
            platform: Platform::Khamsat,
            external_id: "muted-kh-1".into(),
            title: "Khamsat database task".into(),
            description: "Build schema".into(),
            url: "https://khamsat.com/requests/muted-kh-1".into(),
            budget_min: Some(100.0),
            budget_max: Some(200.0),
            currency: Some("USD".into()),
            budget_raw: Some("$100 - $200".into()),
            category: Some("community_requests".into()),
            skills: vec!["SQL".into()],
            offers_count: Some(1),
            project_type: None,
            renew_every: None,
            renew_raw: None,
            duration_raw: None,
            duration_days: None,
            project_status: None,
            client_metrics_json: None,
            posted_at: Some(day_clock.now_utc()),
            posted_raw: Some("now".into()),
            scraped_at: day_clock.now_utc(),
        },
        detail_status: radar_core::DetailFetchStatus::Ready,
        detail_fetched_at: None,
        detail_last_attempt_at: None,
        detail_error: None,
    };
    let sse_kh = serde_json::to_string(&radar_core::ServerEvent::Job {
        job: Box::new(khamsat_job),
    })
    .unwrap();
    engine.handle_sse_data(&sse_kh);

    let saved_kh = store
        .get_job_by_composite_key(Platform::Khamsat, "muted-kh-1")
        .unwrap()
        .expect("muted job must still be persisted");
    assert!(!saved_kh.is_read);
    assert!(!saved_kh.is_matched); // 0 active profiles
    assert_eq!(
        saved_kh.notification_state,
        NotificationState::SuppressedPlatformMuted
    );
    assert_eq!(store.unread_inbox_count().unwrap(), 1);
    assert_eq!(sink.badge_updates.lock().unwrap().last().copied(), Some(1));
    assert!(sink.job_notifications.lock().unwrap().is_empty());

    // 2. Unmuted platform (Mostaql) in the same session dispatches normally.
    let mostaql_job = radar_core::ServerJob {
        seq_id: 2,
        job: ScrapedJob {
            platform: Platform::Mostaql,
            external_id: "unmuted-mo-1".into(),
            title: "Rust API project".into(),
            description: "Need Rust engineer".into(),
            url: "https://mostaql.com/project/unmuted-mo-1".into(),
            budget_min: Some(500.0),
            budget_max: Some(1000.0),
            currency: Some("USD".into()),
            budget_raw: Some("$500 - $1000".into()),
            category: None,
            skills: vec!["Rust".into()],
            offers_count: Some(2),
            project_type: None,
            renew_every: None,
            renew_raw: None,
            duration_raw: None,
            duration_days: None,
            project_status: None,
            client_metrics_json: None,
            posted_at: Some(day_clock.now_utc()),
            posted_raw: Some("now".into()),
            scraped_at: day_clock.now_utc(),
        },
        detail_status: radar_core::DetailFetchStatus::Ready,
        detail_fetched_at: None,
        detail_last_attempt_at: None,
        detail_error: None,
    };
    let sse_mo = serde_json::to_string(&radar_core::ServerEvent::Job {
        job: Box::new(mostaql_job),
    })
    .unwrap();
    engine.handle_sse_data(&sse_mo);
    assert_eq!(sink.job_notifications.lock().unwrap().len(), 1);
    assert_eq!(
        sink.job_notifications.lock().unwrap()[0].0,
        "mostaql:unmuted-mo-1"
    );
    let saved_mo = store
        .get_job_by_composite_key(Platform::Mostaql, "unmuted-mo-1")
        .unwrap()
        .unwrap();
    assert_eq!(saved_mo.notification_state, NotificationState::Dispatched);

    // 3. Local poll batch (>= 4 jobs) on muted Nafezly suppresses both notify_job and notify_job_summary.
    let local_inserted = engine
        .poll_local_scraper_once(MonitoringMode::Local, Platform::Nafezly)
        .await
        .unwrap();
    assert_eq!(local_inserted, 4);
    let nafezly_jobs = store
        .list_jobs(JobListFilter::Unread, Some(Platform::Nafezly), 20)
        .unwrap();
    assert_eq!(nafezly_jobs.len(), 4);
    assert!(
        nafezly_jobs
            .iter()
            .all(|j| j.notification_state == NotificationState::SuppressedPlatformMuted)
    );
    assert_eq!(sink.job_notifications.lock().unwrap().len(), 1);
    assert!(sink.summary_notifications.lock().unwrap().is_empty());
    assert_eq!(store.unread_inbox_count().unwrap(), 6);

    // 4. Matching active filter profile still marks muted jobs is_matched = true.
    store
        .create_filter_profile(&FilterProfile {
            name: "Khamsat SQL".into(),
            enabled: true,
            platforms: vec![Platform::Khamsat],
            include_keywords: vec!["sql".into()],
            ..FilterProfile::default()
        })
        .unwrap();
    let khamsat_matched = radar_core::ServerJob {
        seq_id: 3,
        job: ScrapedJob {
            platform: Platform::Khamsat,
            external_id: "muted-kh-2".into(),
            title: "SQL indexing task".into(),
            description: "Optimize postgres queries".into(),
            url: "https://khamsat.com/requests/muted-kh-2".into(),
            budget_min: None,
            budget_max: None,
            currency: None,
            budget_raw: None,
            category: Some("community_requests".into()),
            skills: vec!["SQL".into()],
            offers_count: Some(0),
            project_type: None,
            renew_every: None,
            renew_raw: None,
            duration_raw: None,
            duration_days: None,
            project_status: None,
            client_metrics_json: None,
            posted_at: Some(day_clock.now_utc()),
            posted_raw: Some("now".into()),
            scraped_at: day_clock.now_utc(),
        },
        detail_status: radar_core::DetailFetchStatus::Ready,
        detail_fetched_at: None,
        detail_last_attempt_at: None,
        detail_error: None,
    };
    engine.handle_sse_data(
        &serde_json::to_string(&radar_core::ServerEvent::Job {
            job: Box::new(khamsat_matched),
        })
        .unwrap(),
    );
    let saved_matched = store
        .get_job_by_composite_key(Platform::Khamsat, "muted-kh-2")
        .unwrap()
        .unwrap();
    assert!(saved_matched.is_matched);
    assert!(!saved_matched.is_read);
    assert_eq!(
        saved_matched.notification_state,
        NotificationState::SuppressedPlatformMuted
    );
    assert_eq!(sink.job_notifications.lock().unwrap().len(), 1);

    // 5. Global pause and quiet hours beat per-platform mute in precedence.
    store.set_alerts_paused(true).unwrap();
    let paused_job = radar_core::ServerJob {
        seq_id: 4,
        job: ScrapedJob {
            platform: Platform::Khamsat,
            external_id: "muted-kh-paused".into(),
            title: "SQL paused check".into(),
            description: "sql".into(),
            url: "https://khamsat.com/requests/muted-kh-paused".into(),
            budget_min: None,
            budget_max: None,
            currency: None,
            budget_raw: None,
            category: None,
            skills: vec![],
            offers_count: None,
            project_type: None,
            renew_every: None,
            renew_raw: None,
            duration_raw: None,
            duration_days: None,
            project_status: None,
            client_metrics_json: None,
            posted_at: Some(day_clock.now_utc()),
            posted_raw: None,
            scraped_at: day_clock.now_utc(),
        },
        detail_status: radar_core::DetailFetchStatus::Ready,
        detail_fetched_at: None,
        detail_last_attempt_at: None,
        detail_error: None,
    };
    engine.handle_sse_data(
        &serde_json::to_string(&radar_core::ServerEvent::Job {
            job: Box::new(paused_job),
        })
        .unwrap(),
    );
    assert_eq!(
        store
            .get_job_by_composite_key(Platform::Khamsat, "muted-kh-paused")
            .unwrap()
            .unwrap()
            .notification_state,
        NotificationState::SuppressedPaused
    );
    store.set_alerts_paused(false).unwrap();

    // 6. Scraper health warnings on a muted platform still notify outside quiet hours
    //    and remain suppressed during quiet hours per #10.
    let warning = HealthWarning {
        platform: Platform::Khamsat,
        kind: radar_core::WarningKind::ConsecutiveHttpBlocks,
        consecutive_count: 3,
        last_http_status: Some(403),
        message: "Blocked".into(),
        occurred_at: day_clock.now_utc(),
        from_local_fallback: false,
    };
    let health_event = serde_json::to_string(&radar_core::ServerEvent::Health {
        health: Box::new(radar_core::PlatformHealth::new(Platform::Khamsat)),
        warning: Some(warning),
    })
    .unwrap();
    engine.handle_sse_data(&health_event);
    assert_eq!(sink.health_warnings.lock().unwrap().len(), 1);

    // Switch clock to quiet hours (23:00 UTC = 01:00 EET).
    day_clock.set(Utc.with_ymd_and_hms(2026, 12, 23, 23, 0, 0).unwrap());
    engine.handle_sse_data(&health_event);
    assert_eq!(
        sink.health_warnings.lock().unwrap().len(),
        1,
        "quiet hours must still silence health warnings"
    );
    let quiet_job = radar_core::ServerJob {
        seq_id: 5,
        job: ScrapedJob {
            platform: Platform::Khamsat,
            external_id: "muted-kh-quiet".into(),
            title: "SQL quiet check".into(),
            description: "sql".into(),
            url: "https://khamsat.com/requests/muted-kh-quiet".into(),
            budget_min: None,
            budget_max: None,
            currency: None,
            budget_raw: None,
            category: None,
            skills: vec![],
            offers_count: None,
            project_type: None,
            renew_every: None,
            renew_raw: None,
            duration_raw: None,
            duration_days: None,
            project_status: None,
            client_metrics_json: None,
            posted_at: Some(day_clock.now_utc()),
            posted_raw: None,
            scraped_at: day_clock.now_utc(),
        },
        detail_status: radar_core::DetailFetchStatus::Ready,
        detail_fetched_at: None,
        detail_last_attempt_at: None,
        detail_error: None,
    };
    engine.handle_sse_data(
        &serde_json::to_string(&radar_core::ServerEvent::Job {
            job: Box::new(quiet_job),
        })
        .unwrap(),
    );
    assert_eq!(
        store
            .get_job_by_composite_key(Platform::Khamsat, "muted-kh-quiet")
            .unwrap()
            .unwrap()
            .notification_state,
        NotificationState::SuppressedQuietHours
    );

    // 7. Unmuting never replays previously muted jobs.
    day_clock.set(Utc.with_ymd_and_hms(2026, 12, 24, 10, 0, 0).unwrap());
    engine
        .set_platform_alerts_muted(Platform::Khamsat, false)
        .unwrap();
    engine
        .set_platform_alerts_muted(Platform::Nafezly, false)
        .unwrap();
    assert_eq!(sink.job_notifications.lock().unwrap().len(), 1);
    assert!(sink.summary_notifications.lock().unwrap().is_empty());
    assert_eq!(
        store
            .get_job_by_composite_key(Platform::Khamsat, "muted-kh-1")
            .unwrap()
            .unwrap()
            .notification_state,
        NotificationState::SuppressedPlatformMuted
    );
}

#[tokio::test]
async fn detail_refresh_source_mode_matrix_and_sse_upsert_preserve_state() {
    use chrono::TimeZone;
    use radar_core::{DetailFetchMeta, DetailFetchStatus, RefreshCooldownReason, ServerJob};
    use radar_desktop::{DesktopRefreshOutcome, DetailRefreshRoute, resolve_detail_refresh_route};
    use radar_server::{AppState as ServerAppState, build_router};
    use radar_storage::ServerStore;
    use std::sync::atomic::{AtomicUsize, Ordering};

    // Pure route matrix checks (#29).
    assert_eq!(
        resolve_detail_refresh_route(MonitoringMode::Radar, false),
        DetailRefreshRoute::Server
    );
    assert_eq!(
        resolve_detail_refresh_route(MonitoringMode::Radar, true),
        DetailRefreshRoute::Local
    );
    assert_eq!(
        resolve_detail_refresh_route(MonitoringMode::Local, false),
        DetailRefreshRoute::Local
    );
    assert_eq!(
        resolve_detail_refresh_route(MonitoringMode::Local, true),
        DetailRefreshRoute::Local
    );
    assert_eq!(
        resolve_detail_refresh_route(MonitoringMode::SignalR, true),
        DetailRefreshRoute::Local
    );
    assert!(matches!(
        resolve_detail_refresh_route(MonitoringMode::SignalR, false),
        DetailRefreshRoute::Unsupported(_)
    ));

    struct CountingDetailTransport(AtomicUsize);
    impl HttpTransport for CountingDetailTransport {
        fn get(&self, req: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
            self.0.fetch_add(1, Ordering::SeqCst);
            let mut headers = BTreeMap::new();
            headers.insert("content-type".into(), "text/html; charset=UTF-8".into());
            Box::pin(async move {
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
    let day = Utc.with_ymd_and_hms(2026, 12, 23, 10, 0, 0).unwrap(); // 12:00 Cairo time
    let clock = FakeClock::new(day);
    let server_transport = Arc::new(CountingDetailTransport(AtomicUsize::new(0)));
    let local_transport = Arc::new(CountingDetailTransport(AtomicUsize::new(0)));

    let server_store = ServerStore::open(dir.path().join("server.db")).unwrap();
    let mut seed = make_sample_scraped_job(Platform::Nafezly, "902", "Nafezly Refresh");
    seed.description = "Initial excerpt".into();
    seed.url = "https://nafezly.com/project/902-demo".into();
    server_store
        .insert_job_if_unseen_with_detail(
            &seed,
            &DetailFetchMeta::failed_at(day - chrono::Duration::minutes(5), "init fail"),
        )
        .unwrap();
    let server_state = Arc::new(ServerAppState::new(
        server_store,
        server_transport.clone(),
        clock.clone(),
    ));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, build_router(server_state)).await;
    });

    let desk_store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    desk_store.set_server_base_url(&base_url).unwrap();
    let sink = Arc::new(RecordingSink::default());
    let engine = DesktopEngine::new(
        desk_store.clone(),
        local_transport.clone(),
        clock.clone(),
        sink.clone(),
    );

    let inserted = desk_store
        .insert_incoming_job_with_detail(
            &seed,
            JobSource::Server,
            Some(1),
            &[],
            NotificationState::Dispatched,
            &DetailFetchMeta::failed_at(day - chrono::Duration::minutes(5), "init fail"),
        )
        .unwrap()
        .unwrap();
    desk_store.set_job_read(inserted.id, true).unwrap();
    desk_store.set_job_bookmarked(inserted.id, true).unwrap();

    // 1. Radar mode (Local IP off) routes to radar-server and upserts locally.
    match engine.refresh_job_detail(Platform::Nafezly, "902").await {
        DesktopRefreshOutcome::Refreshed(job) => {
            assert_eq!(job.detail_status, DetailFetchStatus::Ready);
            assert!(job.is_read && job.is_bookmarked);
            assert_eq!(job.job.budget_raw.as_deref(), Some("$100"));
        }
        other => panic!("expected Refreshed from server, got {other:?}"),
    }
    assert_eq!(server_transport.0.load(Ordering::SeqCst), 1);
    assert_eq!(local_transport.0.load(Ordering::SeqCst), 0);

    // Repeating immediately returns Throttled(JobCooldown) with zero extra HTTP calls.
    match engine.refresh_job_detail(Platform::Nafezly, "902").await {
        DesktopRefreshOutcome::Throttled(cd) => {
            assert_eq!(cd.reason, RefreshCooldownReason::JobCooldown);
            assert_eq!(cd.retry_after_secs, 60);
        }
        other => panic!("expected Throttled, got {other:?}"),
    }
    assert_eq!(server_transport.0.load(Ordering::SeqCst), 1);

    // 2. SignalR mode without Local IP returns Unsupported with zero outbound requests.
    engine.set_monitoring_mode(MonitoringMode::SignalR).unwrap();
    match engine.refresh_job_detail(Platform::Nafezly, "902").await {
        DesktopRefreshOutcome::Unsupported(_) => {}
        other => panic!("expected Unsupported in SignalR without Local IP, got {other:?}"),
    }
    assert_eq!(server_transport.0.load(Ordering::SeqCst), 1);
    assert_eq!(local_transport.0.load(Ordering::SeqCst), 0);

    // 3. SignalR mode WITH Local IP enabled runs locally after cooldown expires.
    clock.set(day + chrono::Duration::seconds(90));
    desk_store
        .set_local_scraper_enabled(MonitoringMode::SignalR, Platform::Nafezly, true)
        .unwrap();
    match engine.refresh_job_detail(Platform::Nafezly, "902").await {
        DesktopRefreshOutcome::Refreshed(job) => {
            assert_eq!(job.detail_status, DetailFetchStatus::Ready);
        }
        other => panic!("expected local Refreshed in SignalR with Local IP, got {other:?}"),
    }
    assert_eq!(local_transport.0.load(Ordering::SeqCst), 1);

    // 4. Local-only mode runs locally and respects quiet hours -> Deferred.
    engine.set_monitoring_mode(MonitoringMode::Local).unwrap();
    clock.set(Utc.with_ymd_and_hms(2026, 12, 23, 22, 30, 0).unwrap()); // 00:30 Cairo quiet hours
    match engine.refresh_job_detail(Platform::Nafezly, "902").await {
        DesktopRefreshOutcome::Deferred(job) => {
            assert_eq!(job.detail_status, DetailFetchStatus::Deferred);
        }
        other => panic!("expected Deferred during quiet hours, got {other:?}"),
    }
    assert_eq!(local_transport.0.load(Ordering::SeqCst), 1);

    // 5. ServerEvent::Job upsert with seq_id <= last_seq updates description & FTS5 without
    //    clobbering triage flags or sending duplicate notifications.
    let mut refreshed_payload = seed.clone();
    refreshed_payload.description = "Updated via SSE with zephyrdbtoken".into();
    let sse_upsert = serde_json::to_string(&radar_core::ServerEvent::Job {
        job: Box::new(ServerJob {
            seq_id: 1,
            job: refreshed_payload,
            detail_status: DetailFetchStatus::Ready,
            detail_fetched_at: Some(day + chrono::Duration::minutes(5)),
            detail_last_attempt_at: Some(day + chrono::Duration::minutes(5)),
            detail_error: None,
        }),
    })
    .unwrap();
    engine.handle_sse_data(&sse_upsert);
    assert!(sink.job_notifications.lock().unwrap().is_empty());
    let hits = desk_store
        .search_jobs(JobListFilter::AllVisible, None, "zephyrdbtoken", 20)
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert!(hits[0].is_read && hits[0].is_bookmarked);
    assert_eq!(hits[0].detail_status, DetailFetchStatus::Ready);

    server_task.abort();
}

#[tokio::test]
async fn local_mode_restart_suppresses_outage_gap_while_in_session_stall_warns_and_signalr_disables_it()
 {
    struct Repeat304Transport;
    impl HttpTransport for Repeat304Transport {
        fn get(
            &self,
            req: radar_core::HttpRequest,
        ) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
            Box::pin(async move {
                Ok(HttpResponse {
                    status: 304,
                    url: req.url,
                    headers: std::collections::BTreeMap::new(),
                    body: String::new(),
                })
            })
        }
    }

    let dir = tempdir().unwrap();
    let db_path = dir.path().join("local_cov.db");
    let t0 = Utc.with_ymd_and_hms(2026, 12, 23, 10, 0, 0).unwrap();
    let store = DesktopStore::open(&db_path).unwrap();
    store.set_monitoring_mode(MonitoringMode::Local).unwrap();
    let mut prior = radar_core::PlatformHealth::new(Platform::Mostaql);
    prior.status = radar_core::HealthStatus::Healthy;
    prior.last_success_at = Some(t0 - chrono::Duration::hours(2));
    store
        .save_local_scraper_health(MonitoringMode::Local, &prior)
        .unwrap();

    // 1. Fresh DesktopEngine (simulating reopen in Local mode after 2h downtime): NO outage warning.
    let clock = Arc::new(FakeClock(Mutex::new(t0)));
    let engine = DesktopEngine::new(
        store.clone(),
        Arc::new(Repeat304Transport),
        clock.clone(),
        Arc::new(RecordingSink::default()),
    );
    engine
        .poll_local_scraper_once(MonitoringMode::Local, Platform::Mostaql)
        .await
        .unwrap();
    let after_restart = store
        .list_local_scraper_state(MonitoringMode::Local)
        .unwrap()
        .into_iter()
        .find(|e| e.platform == Platform::Mostaql)
        .unwrap();
    assert!(
        after_restart
            .health
            .unacknowledged_coverage_warning()
            .is_none()
    );

    // 2. In-session stall > 5m DOES fire OutageGap warning.
    clock.set(t0 + chrono::Duration::minutes(8));
    engine
        .poll_local_scraper_once(MonitoringMode::Local, Platform::Mostaql)
        .await
        .unwrap();
    let after_stall = store
        .list_local_scraper_state(MonitoringMode::Local)
        .unwrap()
        .into_iter()
        .find(|e| e.platform == Platform::Mostaql)
        .unwrap();
    assert_eq!(
        after_stall
            .health
            .unacknowledged_coverage_warning()
            .unwrap()
            .kind,
        radar_core::CoverageGapKind::OutageGap
    );

    // 3. SignalR mode disables outage gap check even after a multi-hour stall.
    engine.set_monitoring_mode(MonitoringMode::SignalR).unwrap();
    store
        .set_local_scraper_enabled(MonitoringMode::SignalR, Platform::Khamsat, true)
        .unwrap();
    let mut sig_prior = radar_core::PlatformHealth::new(Platform::Khamsat);
    sig_prior.status = radar_core::HealthStatus::Healthy;
    sig_prior.last_success_at = Some(t0 - chrono::Duration::hours(4));
    store
        .save_local_scraper_health(MonitoringMode::SignalR, &sig_prior)
        .unwrap();
    engine
        .poll_local_scraper_once(MonitoringMode::SignalR, Platform::Khamsat)
        .await
        .unwrap();
    clock.set(t0 + chrono::Duration::hours(1));
    engine
        .poll_local_scraper_once(MonitoringMode::SignalR, Platform::Khamsat)
        .await
        .unwrap();
    let after_sig = store
        .list_local_scraper_state(MonitoringMode::SignalR)
        .unwrap()
        .into_iter()
        .find(|e| e.platform == Platform::Khamsat)
        .unwrap();
    assert!(after_sig.health.unacknowledged_coverage_warning().is_none());
}

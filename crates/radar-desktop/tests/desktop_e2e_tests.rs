use chrono::{DateTime, Duration as ChronoDuration, TimeZone, Utc};
use radar_core::{
    BoxFuture, Clock, FilterProfile, HealthWarning, HttpRequest, HttpResponse, HttpTransport,
    JobSource, KeywordMode, MonitoringMode, NotificationState, NotificationTraySink, Platform,
    QuietHoursConfig, ScrapedJob, ServerHealthSnapshot, TransportError,
};
use radar_desktop::ui::state::AppState as DesktopUiState;
use radar_desktop::{
    DesktopEngine, PlatformSyncOutcome, ServerConnectionState, desired_server_platform_enabled,
    validate_server_url,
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
    wake_summary_notifications: Mutex<Vec<Vec<(Platform, usize)>>>,
    tray_menu_syncs: Mutex<Vec<(MonitoringMode, bool, bool)>>,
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
    fn notify_wake_job_summary(&self, counts: &[(Platform, usize)]) -> Result<(), String> {
        self.wake_summary_notifications
            .lock()
            .unwrap()
            .push(counts.to_vec());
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
    fn sync_tray_menu(&self, mode: MonitoringMode, scraper_paused: bool, alerts_paused: bool) {
        self.tray_menu_syncs
            .lock()
            .unwrap()
            .push((mode, scraper_paused, alerts_paused));
    }
}

#[tokio::test]
async fn end_to_end_scrape_sse_catchup_quiet_hours_and_local_fallback() {
    let dir = tempdir().unwrap();
    let server_store = ServerStore::open(dir.path().join("server.db")).unwrap();
    let desktop_store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();

    // Wrap `FixtureTransport` so Khamsat request 801895 (`sql`) has a fresh publish date
    // relative to this test's clock (2026-12-23T06:00Z) rather than the static fixture date (#80).
    struct FreshKhamsatTransport;
    impl HttpTransport for FreshKhamsatTransport {
        fn get(&self, req: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
            let fut = FixtureTransport.get(req.clone());
            Box::pin(async move {
                let mut resp = fut.await?;
                if req.url == Platform::Khamsat.listing_url() {
                    resp.body = resp
                        .body
                        .replace("2026-12-06T17:56:40Z", "2026-12-23T05:00:00Z");
                } else if req.url.contains("khamsat.com/community/requests/801895") {
                    resp.body = resp
                        .body
                        .replace("2026-05-21T21:00:00+03:00", "2026-12-23T05:00:00Z");
                }
                Ok(resp)
            })
        }
    }

    // Start at 12:00 EET (10:00 UTC) — active window, outside overnight quiet hours 23:00-07:00.
    let clock = FakeClock::new(Utc.with_ymd_and_hms(2026, 12, 22, 10, 0, 0).unwrap());
    let transport: Arc<dyn HttpTransport> = Arc::new(FreshKhamsatTransport);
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
    //    records SuppressedCatchUp for matched and NotMatched for filtered, updates badge, zero popups.
    server_state.run_poll_once(Platform::Nafezly).await.unwrap();
    let mut wp_job = make_sample_scraped_job(
        Platform::Mostaql,
        "unmatched-catchup",
        "WordPress brochure site",
    );
    wp_job.skills = vec!["WordPress".to_string()];
    server_state.store.insert_job_if_unseen(&wp_job).unwrap();
    let caught_up = engine.catch_up_once().await.unwrap();
    assert_eq!(caught_up, 2);
    assert!(sink.job_notifications.lock().unwrap().is_empty());
    assert!(sink.summary_notifications.lock().unwrap().is_empty());
    assert_eq!(desktop_store.unread_inbox_count().unwrap(), 1);
    assert_eq!(sink.badge_updates.lock().unwrap().last().copied(), Some(1));
    let nafezly_jobs = desktop_store
        .list_jobs(JobListFilter::All, Some(Platform::Nafezly), 50)
        .unwrap();
    assert_eq!(
        nafezly_jobs[0].notification_state,
        NotificationState::SuppressedCatchUp
    );
    let unmatched = desktop_store
        .get_job_by_composite_key(Platform::Mostaql, "unmatched-catchup")
        .unwrap()
        .unwrap();
    assert_eq!(unmatched.notification_state, NotificationState::NotMatched);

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
        .poll_local_scraper_once(MonitoringMode::Radar, Platform::Khamsat)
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
    // Windows TCP loopback retries SYN for ~2s before returning WSAECONNREFUSED.
    let wait_err = tokio::time::Instant::now() + std::time::Duration::from_secs(6);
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
async fn local_fallback_persists_batch_before_dispatch_and_summarizes_four_or_more() {
    struct AssertPersistedSink {
        store: DesktopStore,
        expected_count: std::sync::atomic::AtomicUsize,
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
                self.expected_count
                    .load(std::sync::atomic::Ordering::SeqCst),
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
                self.expected_count
                    .load(std::sync::atomic::Ordering::SeqCst),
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

    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    store
        .set_local_scraper_enabled(MonitoringMode::Radar, Platform::Nafezly, true)
        .unwrap();
    let sink = Arc::new(AssertPersistedSink {
        store: store.clone(),
        expected_count: std::sync::atomic::AtomicUsize::new(3),
        individuals: Mutex::new(0),
        summaries: Mutex::new(Vec::new()),
    });
    let clock = FakeClock::new(Utc.with_ymd_and_hms(2026, 12, 23, 10, 0, 0).unwrap());

    // Batch of 3 -> 3 individual notifications, 0 summaries.
    let engine1 = DesktopEngine::new(
        store.clone(),
        NafezlyBatchTransport::new(3, 100),
        clock.clone(),
        sink.clone(),
    );
    assert_eq!(
        engine1
            .poll_local_scraper_once(MonitoringMode::Radar, Platform::Nafezly)
            .await
            .unwrap(),
        3
    );
    assert_eq!(*sink.individuals.lock().unwrap(), 3);
    assert!(sink.summaries.lock().unwrap().is_empty());

    // Batch of 4 on same DB (now 7 total rows) -> 0 new individual notifications, 1 summary.
    sink.expected_count
        .store(7, std::sync::atomic::Ordering::SeqCst);
    let engine2 = DesktopEngine::new(
        store.clone(),
        NafezlyBatchTransport::new(4, 200),
        clock,
        sink.clone(),
    );
    assert_eq!(
        engine2
            .poll_local_scraper_once(MonitoringMode::Radar, Platform::Nafezly)
            .await
            .unwrap(),
        4
    );
    assert_eq!(*sink.individuals.lock().unwrap(), 3);
    assert_eq!(
        *sink.summaries.lock().unwrap(),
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
    *sink.fail_summary.lock().unwrap() = Some("notification service timeout".to_string());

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
            .poll_local_scraper_once(MonitoringMode::Radar, Platform::Nafezly)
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
            .poll_local_scraper_once(MonitoringMode::Radar, Platform::Nafezly)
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

    // Outside quiet hours (12:00 EET), alerts_paused = true -> SSE, direct, and local fallback
    // warnings are ALL suppressed under the unified `resolve_notification_state` gate (#93).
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
    engine.emit_warning_direct(&warning);
    assert_eq!(sink.health_warnings.lock().unwrap().len(), 0);

    // Unpause alerts while muting Mostaql -> SSE and direct warnings for Mostaql stay suppressed.
    store.set_alerts_paused(false).unwrap();
    store
        .set_platform_alerts_muted(Platform::Mostaql, true)
        .unwrap();
    engine.handle_sse_data(&health_event);
    engine.emit_warning_direct(&warning);
    assert_eq!(sink.health_warnings.lock().unwrap().len(), 0);

    // Unmute Mostaql outside quiet hours -> SSE and direct warnings dispatch normally.
    store
        .set_platform_alerts_muted(Platform::Mostaql, false)
        .unwrap();
    engine.handle_sse_data(&health_event);
    engine.emit_warning_direct(&warning);
    assert_eq!(sink.health_warnings.lock().unwrap().len(), 2);

    // Move INTO quiet hours (01:00 EET == 23:00 UTC), alerts_paused = false -> SSE and direct
    // warnings are both suppressed.
    clock.set(Utc.with_ymd_and_hms(2026, 12, 23, 23, 0, 0).unwrap());
    engine.handle_sse_data(&health_event);
    engine.emit_warning_direct(&warning);
    assert_eq!(sink.health_warnings.lock().unwrap().len(), 2);

    // Local fallback hitting 3 consecutive 403s during quiet hours updates health to Warning
    // while suppressing the OS popup.
    for _ in 0..3 {
        let _ = engine
            .poll_local_scraper_once(MonitoringMode::Radar, Platform::Nafezly)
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
    assert_eq!(sink.health_warnings.lock().unwrap().len(), 2);

    // Outside quiet hours with alerts_paused = true, a fresh local fallback warning stays suppressed.
    store.set_alerts_paused(true).unwrap();
    clock.set(Utc.with_ymd_and_hms(2026, 12, 24, 10, 0, 0).unwrap());
    let _ = engine
        .poll_local_scraper_once(MonitoringMode::Radar, Platform::Nafezly)
        .await
        .unwrap();
    assert_eq!(sink.health_warnings.lock().unwrap().len(), 2);

    // Unpausing outside quiet hours allows the next local fallback warning to notify.
    store.set_alerts_paused(false).unwrap();
    clock.advance(ChronoDuration::hours(2));
    let _ = engine
        .poll_local_scraper_once(MonitoringMode::Radar, Platform::Nafezly)
        .await
        .unwrap();
    assert_eq!(sink.health_warnings.lock().unwrap().len(), 3);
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
            tracked_event_retention_days: 90,
            tuning: radar_core::ServerTuning::default(),
            listing_sources: Default::default(),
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
            .poll_local_scraper_once(MonitoringMode::Radar, Platform::Nafezly)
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
        .poll_local_scraper_once(MonitoringMode::Radar, Platform::Nafezly)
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
        .poll_local_scraper_once(MonitoringMode::Radar, Platform::Nafezly)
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
                            tracked_event_retention_days: 90,
                            tuning: radar_core::ServerTuning::default(),
                            listing_sources: Default::default(),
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
                                tracked_event_retention_days: 90,
                                tuning: radar_core::ServerTuning::default(),
                                listing_sources: Default::default(),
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

    // 6. Scraper health warnings obey the same unified `resolve_notification_state` gate:
    //    suppressed while the platform is muted, dispatched when unmuted outside quiet hours,
    //    and suppressed during quiet hours (#93).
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
    assert_eq!(
        sink.health_warnings.lock().unwrap().len(),
        0,
        "per-platform mute must silence health warnings"
    );

    store
        .set_platform_alerts_muted(Platform::Khamsat, false)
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
    store
        .set_platform_alerts_muted(Platform::Khamsat, true)
        .unwrap();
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

    // 2. Radar mode WITH Local IP enabled runs locally after cooldown expires.
    clock.set(day + chrono::Duration::seconds(90));
    desk_store
        .set_local_scraper_enabled(MonitoringMode::Radar, Platform::Nafezly, true)
        .unwrap();
    match engine.refresh_job_detail(Platform::Nafezly, "902").await {
        DesktopRefreshOutcome::Refreshed(job) => {
            assert_eq!(job.detail_status, DetailFetchStatus::Ready);
        }
        other => panic!("expected local Refreshed in Radar with Local IP, got {other:?}"),
    }
    assert_eq!(local_transport.0.load(Ordering::SeqCst), 1);

    // 3. Local-only mode runs locally and respects the local Cairo scrape window -> Deferred.
    engine.set_monitoring_mode(MonitoringMode::Local).unwrap();
    engine.set_local_window("09:00", "21:00").unwrap();
    clock.set(Utc.with_ymd_and_hms(2026, 12, 23, 22, 30, 0).unwrap()); // 00:30 Cairo outside 09:00..21:00
    match engine.refresh_job_detail(Platform::Nafezly, "902").await {
        DesktopRefreshOutcome::Deferred(job) => {
            assert_eq!(job.detail_status, DetailFetchStatus::Deferred);
        }
        other => panic!("expected Deferred outside local Cairo scrape window, got {other:?}"),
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
async fn local_mode_restart_suppresses_outage_gap_while_in_session_stall_warns() {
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
}

#[tokio::test]
async fn local_refresh_shares_priority_gate_and_does_not_self_deadlock_on_moli_launch() {
    use axum::{Router, http::StatusCode, response::IntoResponse, routing::get};
    use radar_core::{
        BrowserFallback, DetailFetchMeta, DetailFetchStatus, MoliPriority, PriorityGate,
        WreqTransport,
    };
    use radar_desktop::DesktopRefreshOutcome;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    let dir = tempdir().unwrap();
    let day = Utc.with_ymd_and_hms(2026, 12, 23, 10, 0, 0).unwrap(); // 12:00 Cairo
    let clock = FakeClock::new(day);

    // Local HTTP server that always returns AWS WAF HTTP 202 challenge so WreqTransport invokes moli.
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_srv = Arc::clone(&hits);
    let app = Router::new().route(
        "/project/751-demo",
        get(move || {
            let hits = Arc::clone(&hits_srv);
            async move {
                hits.fetch_add(1, Ordering::SeqCst);
                (
                    StatusCode::ACCEPTED,
                    [("x-amzn-waf-action", "challenge")],
                    "",
                )
                    .into_response()
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let detail_url = format!("{base_url}/project/751-demo");
    let json_path = dir.path().join("moli-response.json");
    let moli_payload = serde_json::json!({
        "final_url": detail_url,
        "status": 200,
        "headers": [{"name": "content-type", "value": "text/html; charset=UTF-8"}],
        "html": NAFEZLY_DETAIL,
    });
    std::fs::write(&json_path, serde_json::to_vec(&moli_payload).unwrap()).unwrap();
    #[cfg(unix)]
    let moli_script = {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.path().join("fake-moli.sh");
        let quoted_json = format!("'{}'", json_path.to_string_lossy().replace('\'', "'\\''"));
        std::fs::write(&path, format!("#!/bin/sh\ncat {quoted_json}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    };
    #[cfg(windows)]
    let moli_script = {
        let src_path = dir.path().join("fake_moli_e2e.rs");
        let exe_path = dir.path().join("fake-moli.exe");
        let cfg_path = dir.path().join("fake-moli.cfg");
        std::fs::write(&cfg_path, json_path.to_string_lossy().as_bytes()).unwrap();
        std::fs::write(
            &src_path,
            r#"
use std::io::Write;
fn main() {
    let cfg = std::env::current_exe().unwrap().with_extension("cfg");
    let json_path = std::fs::read_to_string(cfg).unwrap();
    let bytes = std::fs::read(json_path.trim()).unwrap();
    std::io::stdout().write_all(&bytes).unwrap();
}
"#,
        )
        .unwrap();
        let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
        let status = std::process::Command::new(rustc)
            .arg(&src_path)
            .arg("-o")
            .arg(&exe_path)
            .status()
            .expect("compile windows fake-moli helper");
        assert!(status.success(), "rustc failed compiling fake-moli helper");
        exe_path
    };

    let moli_gate = PriorityGate::new();
    let browser_fallback = BrowserFallback::new(&moli_script).with_priority_gate(moli_gate.clone());
    let transport = Arc::new(
        WreqTransport::plain_local()
            .unwrap()
            .with_browser_fallback(Some(browser_fallback.clone())),
    );

    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    store.set_monitoring_mode(MonitoringMode::Local).unwrap();
    let mut seed = make_sample_scraped_job(Platform::Nafezly, "751", "Moli Refresh");
    seed.url = detail_url;
    seed.description = "Initial excerpt".into();
    store
        .insert_incoming_job_with_detail(
            &seed,
            JobSource::Local,
            None,
            &[],
            NotificationState::Dispatched,
            &DetailFetchMeta::failed_at(day - ChronoDuration::minutes(5), "init fail"),
        )
        .unwrap();

    let engine = DesktopEngine::new(
        store,
        transport,
        clock.clone(),
        Arc::new(RecordingSink::default()),
    )
    .with_moli_gate(moli_gate.clone())
    .with_browser_fallback(Some(browser_fallback));

    // 1. Holding the shared PriorityGate (as discovery running moli) defers manual refresh immediately.
    let discovery_permit = moli_gate.acquire(MoliPriority::Discovery).await;
    match engine.refresh_job_detail(Platform::Nafezly, "751").await {
        DesktopRefreshOutcome::Deferred(job) => {
            assert_eq!(job.detail_status, DetailFetchStatus::Deferred);
            assert!(
                job.detail_error
                    .as_deref()
                    .unwrap_or_default()
                    .contains("running")
            );
        }
        other => panic!("expected Deferred while shared PriorityGate is busy, got {other:?}"),
    }
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    drop(discovery_permit);

    // 2. Once released, manual refresh hits HTTP 202 and launches moli via the SAME PriorityGate
    //    without self-deadlocking.
    clock.advance(ChronoDuration::seconds(90));
    let outcome = tokio::time::timeout(
        Duration::from_secs(10),
        engine.refresh_job_detail(Platform::Nafezly, "751"),
    )
    .await
    .expect("manual refresh must not self-deadlock when moli acquires the shared PriorityGate");
    match outcome {
        DesktopRefreshOutcome::Refreshed(job) => {
            assert_eq!(job.detail_status, DetailFetchStatus::Ready);
            assert_eq!(job.job.budget_raw.as_deref(), Some("$100"));
        }
        other => panic!("expected Refreshed via moli fallback, got {other:?}"),
    }
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    assert!(!moli_gate.is_busy());

    server_task.abort();
}

#[tokio::test]
async fn plain_http_tracked_poll_does_not_hold_moli_gate_or_block_manual_refresh() {
    use radar_core::{DetailFetchMeta, DetailFetchStatus, PriorityGate, TrackedSnapshot};
    use radar_desktop::DesktopRefreshOutcome;
    use tokio::sync::{Notify, oneshot};

    struct BlockingTrackedTransport {
        entered: Mutex<Option<oneshot::Sender<()>>>,
        release: Arc<Notify>,
    }

    impl HttpTransport for BlockingTrackedTransport {
        fn get(&self, req: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
            let url = req.url;
            if url.contains("mostaql.com/project/752") {
                if let Some(tx) = self.entered.lock().unwrap().take() {
                    let _ = tx.send(());
                }
                let release = Arc::clone(&self.release);
                return Box::pin(async move {
                    release.notified().await;
                    let mut headers = BTreeMap::new();
                    headers.insert("content-type".into(), "text/html; charset=UTF-8".into());
                    Ok(HttpResponse {
                        status: 200,
                        url,
                        headers,
                        body: r#"<html><body><div id="projectDetailsTab"><div class="carda__content"><p>Tracked detail</p></div><div class="meta-row"><span>حالة المشروع</span><span class="meta-value">مفتوح</span></div></div></body></html>"#.to_string(),
                    })
                });
            }
            Box::pin(async move {
                let mut headers = BTreeMap::new();
                headers.insert("content-type".into(), "text/html; charset=UTF-8".into());
                Ok(HttpResponse {
                    status: 200,
                    url,
                    headers,
                    body: NAFEZLY_DETAIL.to_string(),
                })
            })
        }
    }

    let dir = tempdir().unwrap();
    let day = Utc.with_ymd_and_hms(2026, 12, 23, 10, 0, 0).unwrap(); // 12:00 Cairo
    let clock = FakeClock::new(day);
    let (entered_tx, entered_rx) = oneshot::channel();
    let release = Arc::new(Notify::new());
    let transport = Arc::new(BlockingTrackedTransport {
        entered: Mutex::new(Some(entered_tx)),
        release: Arc::clone(&release),
    });

    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    store.set_monitoring_mode(MonitoringMode::Local).unwrap();

    let mut tracked_job = make_sample_scraped_job(Platform::Mostaql, "752", "Tracked Mostaql");
    tracked_job.url = "https://mostaql.com/project/752".into();
    store
        .insert_incoming_job(
            &tracked_job,
            JobSource::Local,
            None,
            &[],
            NotificationState::Dispatched,
        )
        .unwrap();
    store
        .set_tracked_local(
            Platform::Mostaql,
            "752",
            true,
            false,
            Some(TrackedSnapshot::from_job(&tracked_job)),
            day,
            day,
            false,
        )
        .unwrap();

    let mut detail_job = make_sample_scraped_job(Platform::Nafezly, "753", "Refresh Nafezly");
    detail_job.url = "https://nafezly.com/project/753".into();
    store
        .insert_incoming_job_with_detail(
            &detail_job,
            JobSource::Local,
            None,
            &[],
            NotificationState::Dispatched,
            &DetailFetchMeta::failed_at(day - ChronoDuration::minutes(5), "init fail"),
        )
        .unwrap();

    let moli_gate = PriorityGate::new();
    let engine = DesktopEngine::new(store, transport, clock, Arc::new(RecordingSink::default()))
        .with_moli_gate(moli_gate.clone());

    let poll_engine = engine.clone();
    let tracked_task = tokio::spawn(async move {
        poll_engine
            .check_tracked_now(Platform::Mostaql, "752")
            .await
    });

    // Wait until plain HTTP tracked poll is actively in flight.
    entered_rx.await.unwrap();
    assert!(
        !moli_gate.is_busy(),
        "plain HTTP tracked poll must not acquire PriorityGate"
    );

    // Manual Refresh details must succeed immediately instead of deferring on the tracked poll.
    match engine.refresh_job_detail(Platform::Nafezly, "753").await {
        DesktopRefreshOutcome::Refreshed(job) => {
            assert_eq!(job.detail_status, DetailFetchStatus::Ready);
            assert_eq!(job.job.budget_raw.as_deref(), Some("$100"));
        }
        other => panic!("expected Refreshed while plain HTTP tracked poll runs, got {other:?}"),
    }

    release.notify_one();
    tracked_task
        .await
        .unwrap()
        .expect("tracked poll should complete cleanly");
}

#[tokio::test]
async fn local_manual_refresh_and_check_now_enforce_platform_enabled_cairo_window_and_pause_parity()
{
    use radar_core::{DetailFetchMeta, DetailFetchStatus, TrackedSnapshot};
    use radar_desktop::DesktopRefreshOutcome;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CountingTransport(AtomicUsize);
    impl HttpTransport for CountingTransport {
        fn get(&self, req: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
            self.0.fetch_add(1, Ordering::SeqCst);
            let body = if req.url.contains("nafezly.com/projects") {
                NAFEZLY_LIST
            } else {
                NAFEZLY_DETAIL
            };
            Box::pin(async move {
                let mut headers = BTreeMap::new();
                headers.insert("content-type".into(), "text/html; charset=UTF-8".into());
                Ok(HttpResponse {
                    status: 200,
                    url: req.url,
                    headers,
                    body: body.to_string(),
                })
            })
        }
    }

    let dir = tempdir().unwrap();
    // 22:30 UTC == 00:30 Cairo (outside 09:00..21:00 local window, inside default 23:00..07:00 quiet hours)
    let night = Utc.with_ymd_and_hms(2026, 12, 23, 22, 30, 0).unwrap();
    let clock = FakeClock::new(night);
    let transport = Arc::new(CountingTransport(AtomicUsize::new(0)));
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    store.set_monitoring_mode(MonitoringMode::Local).unwrap();

    let mut seed = make_sample_scraped_job(Platform::Nafezly, "754", "Guard Test Job");
    seed.url = "https://nafezly.com/project/754-demo".into();
    seed.description = "Short excerpt".into();
    store
        .insert_incoming_job_with_detail(
            &seed,
            JobSource::Local,
            None,
            &[],
            NotificationState::Dispatched,
            &DetailFetchMeta::failed_at(night - ChronoDuration::minutes(5), "init fail"),
        )
        .unwrap();
    store
        .set_tracked_local(
            Platform::Nafezly,
            "754",
            true,
            false,
            Some(TrackedSnapshot::from_job(&seed)),
            night,
            night,
            false,
        )
        .unwrap();

    let engine = DesktopEngine::new(
        store.clone(),
        transport.clone(),
        clock.clone(),
        Arc::new(RecordingSink::default()),
    );

    // 1. Disabled platform rejects BOTH local Refresh details and local Check now with 0 HTTP calls.
    engine
        .set_platform_enabled(Platform::Nafezly, false)
        .await
        .unwrap();
    match engine.refresh_job_detail(Platform::Nafezly, "754").await {
        DesktopRefreshOutcome::Failed {
            status: Some(409),
            error,
            ..
        } => {
            assert!(error.contains("disabled"), "unexpected error: {error}");
        }
        other => panic!("expected 409 Failed for disabled platform, got {other:?}"),
    }
    let check_err = engine
        .check_tracked_now(Platform::Nafezly, "754")
        .await
        .expect_err("disabled platform must reject local Check now");
    assert!(
        check_err.contains("disabled"),
        "unexpected Check now error: {check_err}"
    );
    assert_eq!(transport.0.load(Ordering::SeqCst), 0);
    assert!(
        store
            .get_tracked(Platform::Nafezly, "754")
            .unwrap()
            .unwrap()
            .last_manual_check_at
            .is_none(),
        "rejected Check now must not consume cooldown timestamp"
    );

    // Re-enable platform.
    engine
        .set_platform_enabled(Platform::Nafezly, true)
        .await
        .unwrap();
    let calls_after_reenable = transport.0.load(Ordering::SeqCst);

    // 2. Local mode defers outside local Cairo scrape window EVEN when notification quiet hours are OFF.
    store
        .update_quiet_hours(&QuietHoursConfig {
            enabled: false,
            start_eet: "23:00".into(),
            end_eet: "07:00".into(),
        })
        .unwrap();
    engine.set_local_window("09:00", "21:00").unwrap();
    match engine.refresh_job_detail(Platform::Nafezly, "754").await {
        DesktopRefreshOutcome::Deferred(job) => {
            assert_eq!(job.detail_status, DetailFetchStatus::Deferred);
        }
        other => panic!("expected Deferred outside local Cairo window, got {other:?}"),
    }
    assert_eq!(transport.0.load(Ordering::SeqCst), calls_after_reenable);

    // 3. Local mode succeeds inside local Cairo scrape window EVEN when notification quiet hours are ON.
    store
        .update_quiet_hours(&QuietHoursConfig {
            enabled: true,
            start_eet: "00:00".into(),
            end_eet: "00:00".into(),
        })
        .unwrap();
    engine.set_local_window("00:00", "00:00").unwrap();
    clock.advance(ChronoDuration::seconds(90));
    match engine.refresh_job_detail(Platform::Nafezly, "754").await {
        DesktopRefreshOutcome::Refreshed(job) => {
            assert_eq!(job.detail_status, DetailFetchStatus::Ready);
        }
        other => panic!(
            "expected Refreshed inside 24h local Cairo window despite quiet hours, got {other:?}"
        ),
    }
    assert_eq!(transport.0.load(Ordering::SeqCst), calls_after_reenable + 1);

    // 4. Radar mode Local residential IP fallback keeps 24h allowance even when local_window is
    //    restricted and notification quiet hours are active.
    engine.set_local_window("09:00", "21:00").unwrap();
    engine.set_monitoring_mode(MonitoringMode::Radar).unwrap();
    store
        .set_local_scraper_enabled(MonitoringMode::Radar, Platform::Nafezly, true)
        .unwrap();
    clock.advance(ChronoDuration::seconds(90));
    match engine.refresh_job_detail(Platform::Nafezly, "754").await {
        DesktopRefreshOutcome::Refreshed(job) => {
            assert_eq!(job.detail_status, DetailFetchStatus::Ready);
        }
        other => panic!("expected 24h allowance for Radar Local IP fallback, got {other:?}"),
    }
    assert_eq!(transport.0.load(Ordering::SeqCst), calls_after_reenable + 2);

    // 5. Pause parity in Local mode: when background polling is paused, explicit Refresh details
    //    and Check now still succeed while background discovery/tracking remain paused.
    engine.set_monitoring_mode(MonitoringMode::Local).unwrap();
    engine.set_local_window("00:00", "00:00").unwrap();
    engine.set_local_paused(true).unwrap();

    // Background polls stay skipped while paused.
    let bg_calls_before = transport.0.load(Ordering::SeqCst);
    assert_eq!(
        engine
            .poll_local_scraper_once(MonitoringMode::Local, Platform::Nafezly)
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        engine
            .poll_local_tracked_once(MonitoringMode::Local, Platform::Nafezly)
            .await
            .unwrap(),
        0
    );
    assert_eq!(transport.0.load(Ordering::SeqCst), bg_calls_before);

    // Explicit Refresh details succeeds while paused.
    clock.advance(ChronoDuration::seconds(90));
    match engine.refresh_job_detail(Platform::Nafezly, "754").await {
        DesktopRefreshOutcome::Refreshed(job) => {
            assert_eq!(job.detail_status, DetailFetchStatus::Ready);
        }
        other => {
            panic!("expected Refreshed while local background polling is paused, got {other:?}")
        }
    }
    assert_eq!(transport.0.load(Ordering::SeqCst), bg_calls_before + 1);

    // Explicit Check now succeeds while paused.
    engine
        .check_tracked_now(Platform::Nafezly, "754")
        .await
        .expect("explicit Check now must succeed while local background polling is paused");
    assert_eq!(transport.0.load(Ordering::SeqCst), bg_calls_before + 2);
}

#[tokio::test]
async fn local_poll_failed_or_duplicate_inserts_leave_health_counters_unchanged() {
    fn exec_sql(db_path: &std::path::Path, sql: &str) {
        let conn = rusqlite::Connection::open(db_path).expect("open sqlite db for test helper");
        conn.execute_batch(sql)
            .unwrap_or_else(|e| panic!("sqlite helper failed for `{sql}`: {e}"));
    }

    /// Transport that injects a concurrent duplicate insert into `DesktopStore` during Stage 2
    /// detail fetch (right between `has_job` and `insert_job_with_detail`) when `race_insert` is set.
    struct HookedNafezlyTransport {
        store: DesktopStore,
        race_insert: std::sync::atomic::AtomicBool,
        disable_mid_flight: std::sync::atomic::AtomicBool,
        now: DateTime<Utc>,
    }

    impl HttpTransport for HookedNafezlyTransport {
        fn get(&self, req: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
            let is_listing = req.url == Platform::Nafezly.listing_url();
            if !is_listing {
                if self.race_insert.load(std::sync::atomic::Ordering::SeqCst) {
                    // Simulate another task inserting all jobs from NAFEZLY_LIST concurrently.
                    let parser = radar_core::parser_for(Platform::Nafezly);
                    for stub in parser.parse_listing(NAFEZLY_LIST) {
                        let job = ScrapedJob::merge(stub, None, self.now);
                        let _ = self.store.insert_incoming_job(
                            &job,
                            JobSource::Local,
                            None,
                            &[],
                            NotificationState::NotMatched,
                        );
                    }
                }
                if self
                    .disable_mid_flight
                    .load(std::sync::atomic::Ordering::SeqCst)
                {
                    let _ = self.store.set_platform_enabled(Platform::Nafezly, false);
                }
            }
            let body = if is_listing {
                NAFEZLY_LIST
            } else {
                NAFEZLY_DETAIL
            };
            Box::pin(async move {
                let mut headers = BTreeMap::new();
                headers.insert("content-type".into(), "text/html; charset=UTF-8".into());
                Ok(HttpResponse {
                    status: 200,
                    url: req.url,
                    headers,
                    body: body.to_string(),
                })
            })
        }
    }

    let dir = tempdir().unwrap();
    let db_path = dir.path().join("local_health_counters.db");
    let t0 = Utc.with_ymd_and_hms(2026, 12, 23, 10, 0, 0).unwrap();
    let clock = FakeClock::new(t0);
    let store = DesktopStore::open(&db_path).unwrap();
    store.set_monitoring_mode(MonitoringMode::Local).unwrap();

    let transport = Arc::new(HookedNafezlyTransport {
        store: store.clone(),
        race_insert: std::sync::atomic::AtomicBool::new(false),
        disable_mid_flight: std::sync::atomic::AtomicBool::new(false),
        now: t0,
    });
    let engine = DesktopEngine::new(
        store.clone(),
        transport.clone(),
        clock.clone(),
        Arc::new(RecordingSink::default()),
    );

    let read_health = || {
        store
            .list_local_scraper_state(MonitoringMode::Local)
            .unwrap()
            .into_iter()
            .find(|e| e.platform == Platform::Nafezly)
            .unwrap()
            .health
    };

    // 1. Failed SQLite insert (BEFORE INSERT trigger) must leave total_inserted == 0 and last_new_job_at == None.
    exec_sql(
        &db_path,
        "CREATE TRIGGER fail_jobs_insert BEFORE INSERT ON jobs
         BEGIN SELECT RAISE(ABORT, 'simulated insert failure'); END;",
    );
    let inserted_on_fail = engine
        .poll_local_scraper_once(MonitoringMode::Local, Platform::Nafezly)
        .await
        .unwrap();
    assert_eq!(inserted_on_fail, 0);
    let h_after_fail = read_health();
    assert_eq!(
        h_after_fail.total_inserted, 0,
        "failed local insert must not increment total_inserted"
    );
    assert!(
        h_after_fail.last_new_job_at.is_none(),
        "failed local insert must not set last_new_job_at"
    );
    exec_sql(&db_path, "DROP TRIGGER fail_jobs_insert;");

    // 2. Mid-flight platform disable must leave total_inserted == 0 and last_new_job_at == None.
    clock.advance(ChronoDuration::seconds(45));
    transport
        .disable_mid_flight
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let inserted_on_disable = engine
        .poll_local_scraper_once(MonitoringMode::Local, Platform::Nafezly)
        .await
        .unwrap();
    assert_eq!(inserted_on_disable, 0);
    let h_after_disable = read_health();
    assert_eq!(h_after_disable.total_inserted, 0);
    assert!(h_after_disable.last_new_job_at.is_none());
    transport
        .disable_mid_flight
        .store(false, std::sync::atomic::Ordering::SeqCst);
    store.set_platform_enabled(Platform::Nafezly, true).unwrap();

    // 3. Concurrent duplicate insert race (between has_job and insert_job_with_detail) must leave
    //    total_inserted == 0 and last_new_job_at == None.
    clock.advance(ChronoDuration::seconds(45));
    transport
        .race_insert
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let inserted_on_dup = engine
        .poll_local_scraper_once(MonitoringMode::Local, Platform::Nafezly)
        .await
        .unwrap();
    assert_eq!(inserted_on_dup, 0);
    let h_after_dup = read_health();
    assert_eq!(
        h_after_dup.total_inserted, 0,
        "duplicate local insert must not increment total_inserted"
    );
    assert!(
        h_after_dup.last_new_job_at.is_none(),
        "duplicate local insert must not set last_new_job_at"
    );

    // 4. Clean real insert on a fresh store advances total_inserted and sets last_new_job_at.
    let db_path_ok = dir.path().join("local_health_counters_ok.db");
    let store_ok = DesktopStore::open(&db_path_ok).unwrap();
    store_ok.set_monitoring_mode(MonitoringMode::Local).unwrap();
    let t1 = t0 + ChronoDuration::minutes(2);
    let engine_ok = DesktopEngine::new(
        store_ok.clone(),
        Arc::new(FixtureTransport),
        FakeClock::new(t1),
        Arc::new(RecordingSink::default()),
    );
    let inserted_ok = engine_ok
        .poll_local_scraper_once(MonitoringMode::Local, Platform::Nafezly)
        .await
        .unwrap();
    assert!(inserted_ok > 0);
    let h_ok = store_ok
        .list_local_scraper_state(MonitoringMode::Local)
        .unwrap()
        .into_iter()
        .find(|e| e.platform == Platform::Nafezly)
        .unwrap()
        .health;
    assert_eq!(h_ok.total_inserted, inserted_ok as u64);
    assert_eq!(h_ok.last_new_job_at, Some(t1));
}

#[tokio::test]
async fn editing_local_window_wakes_sleeping_discovery_and_tracking_loops_immediately() {
    use radar_core::{HealthStatus, TrackedSnapshot};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};
    use tokio::sync::oneshot;

    struct WakeProbeTransport {
        discovery_hits: AtomicUsize,
        tracking_hits: AtomicUsize,
        discovery_tx: Mutex<Option<oneshot::Sender<()>>>,
        tracking_tx: Mutex<Option<oneshot::Sender<()>>>,
    }

    impl HttpTransport for WakeProbeTransport {
        fn get(&self, req: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
            let url = req.url;
            if url == Platform::Mostaql.listing_url() {
                self.discovery_hits.fetch_add(1, Ordering::SeqCst);
                if let Some(tx) = self.discovery_tx.lock().unwrap().take() {
                    let _ = tx.send(());
                }
                return Box::pin(async move {
                    Ok(HttpResponse {
                        status: 304,
                        url,
                        headers: BTreeMap::new(),
                        body: String::new(),
                    })
                });
            }
            if url.contains("mostaql.com/project/755") {
                self.tracking_hits.fetch_add(1, Ordering::SeqCst);
                if let Some(tx) = self.tracking_tx.lock().unwrap().take() {
                    let _ = tx.send(());
                }
                return Box::pin(async move {
                    let mut headers = BTreeMap::new();
                    headers.insert("content-type".into(), "text/html; charset=UTF-8".into());
                    Ok(HttpResponse {
                        status: 200,
                        url,
                        headers,
                        body: r#"<html><body><div id="projectDetailsTab"><div class="carda__content"><p>Woken tracked poll</p></div><div class="meta-row"><span>حالة المشروع</span><span class="meta-value">مفتوح</span></div></div></body></html>"#.to_string(),
                    })
                });
            }
            Box::pin(async move {
                Ok(HttpResponse {
                    status: 304,
                    url,
                    headers: BTreeMap::new(),
                    body: String::new(),
                })
            })
        }
    }

    let dir = tempdir().unwrap();
    // 22:30 UTC == 00:30 Cairo (outside 09:00..21:00 local window)
    let night = Utc.with_ymd_and_hms(2026, 12, 23, 22, 30, 0).unwrap();
    let clock = FakeClock::new(night);
    let store = DesktopStore::open(dir.path().join("local_window_wake.db")).unwrap();
    store.set_monitoring_mode(MonitoringMode::Local).unwrap();
    store.set_local_window("09:00", "21:00").unwrap();
    // Keep only Mostaql (idx 0, 0s startup stagger) enabled for deterministic immediate initial check.
    for other in [Platform::Khamsat, Platform::Nafezly, Platform::Kafiil] {
        store.set_platform_enabled(other, false).unwrap();
    }

    let mut tracked_job = make_sample_scraped_job(Platform::Mostaql, "755", "Wake Tracking Job");
    tracked_job.url = "https://mostaql.com/project/755".into();
    store
        .insert_incoming_job(
            &tracked_job,
            JobSource::Local,
            None,
            &[],
            NotificationState::Dispatched,
        )
        .unwrap();
    store
        .set_tracked_local(
            Platform::Mostaql,
            "755",
            true,
            false,
            Some(TrackedSnapshot::from_job(&tracked_job)),
            night - ChronoDuration::minutes(5),
            night - ChronoDuration::minutes(5),
            false,
        )
        .unwrap();

    let (discovery_tx, discovery_rx) = oneshot::channel();
    let (tracking_tx, tracking_rx) = oneshot::channel();
    let transport = Arc::new(WakeProbeTransport {
        discovery_hits: AtomicUsize::new(0),
        tracking_hits: AtomicUsize::new(0),
        discovery_tx: Mutex::new(Some(discovery_tx)),
        tracking_tx: Mutex::new(Some(tracking_tx)),
    });
    let engine = DesktopEngine::new(
        store.clone(),
        transport.clone(),
        clock,
        Arc::new(RecordingSink::default()),
    );

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let coord_engine = engine.clone();
    let coord_task = tokio::spawn(async move {
        coord_engine.run_mode_coordinator(shutdown_rx).await;
    });

    // Wait until the discovery loop has run its initial outside-window cycle (status = Idle)
    // and both discovery (30-45s) and tracking (30s) loops are sleeping.
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let status = store
            .list_local_scraper_state(MonitoringMode::Local)
            .unwrap()
            .into_iter()
            .find(|e| e.platform == Platform::Mostaql)
            .unwrap()
            .health
            .status;
        if status == HealthStatus::Idle {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for initial outside_window Idle status"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // Give the tracking loop a brief beat to settle into its 30s sleep as well.
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(transport.discovery_hits.load(Ordering::SeqCst), 0);
    assert_eq!(transport.tracking_hits.load(Ordering::SeqCst), 0);

    // Editing the local Cairo scrape window to 24h must wake BOTH sleeping loops immediately
    // (well below the 30-45s sleep duration).
    let wake_started = Instant::now();
    engine.set_local_window("00:00", "00:00").unwrap();

    tokio::time::timeout(Duration::from_secs(3), async {
        discovery_rx.await.unwrap();
        tracking_rx.await.unwrap();
    })
    .await
    .expect("editing local window must wake both discovery and tracking loops immediately");

    assert!(
        wake_started.elapsed() < Duration::from_secs(3),
        "loops took too long to wake: {:?}",
        wake_started.elapsed()
    );
    assert!(transport.discovery_hits.load(Ordering::SeqCst) >= 1);
    assert!(transport.tracking_hits.load(Ordering::SeqCst) >= 1);

    let _ = shutdown_tx.send(true);
    tokio::time::timeout(Duration::from_secs(3), coord_task)
        .await
        .expect("mode coordinator should shut down cleanly")
        .unwrap();
}

#[test]
fn desktop_engine_applies_moli_settings_live_and_respects_env_overrides() {
    use std::time::Duration;

    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("moli_live.db")).unwrap();
    let fallback = radar_core::BrowserFallback::disabled();
    let overrides = radar_core::BrowserFallbackEnvOverrides {
        enabled: None,
        moli_path: Some(std::path::PathBuf::from("/env/override/moli")),
    };
    let transport = Arc::new(
        radar_core::WreqTransport::chrome_default()
            .unwrap()
            .with_browser_fallback(Some(fallback.clone())),
    );
    let clock = FakeClock::new(Utc.with_ymd_and_hms(2026, 12, 28, 12, 0, 0).unwrap());
    let sink = Arc::new(RecordingSink::default());
    let engine = DesktopEngine::new(store.clone(), transport, clock, sink)
        .with_browser_fallback(Some(fallback.clone()))
        .with_moli_env_overrides(overrides);

    assert!(!fallback.is_enabled());
    let effective = engine
        .apply_moli_settings(true, "/persisted/moli", 12, 24)
        .unwrap();
    // Env override wins for moli_path while DB keeps persisted value and live fallback enables.
    assert!(effective.enabled);
    assert_eq!(
        effective.moli_path,
        std::path::PathBuf::from("/env/override/moli")
    );
    assert_eq!(effective.readiness_timeout, Duration::from_secs(12));
    assert_eq!(effective.process_timeout, Duration::from_secs(24));
    assert_eq!(fallback.config(), effective);

    let sync = store.get_sync_state().unwrap();
    assert!(sync.moli_enabled);
    assert_eq!(sync.moli_path, "/persisted/moli");
    assert_eq!(sync.moli_readiness_timeout_secs, 12);
    assert_eq!(sync.moli_process_timeout_secs, 24);

    // Reloading after direct store update pushes changes into the shared live fallback handle.
    store
        .set_moli_settings(false, "/another/path", 8, 16)
        .unwrap();
    let reloaded = engine.reload_moli_config().unwrap();
    assert!(!reloaded.enabled);
    assert_eq!(
        reloaded.moli_path,
        std::path::PathBuf::from("/env/override/moli")
    );
    assert_eq!(reloaded.readiness_timeout, Duration::from_secs(8));
    assert_eq!(reloaded.process_timeout, Duration::from_secs(16));
    assert_eq!(fallback.config(), reloaded);
}

#[tokio::test]
async fn sleep_cancels_inflight_local_fetch_and_wake_staggers_coalesces_and_suppresses_outage_gap()
{
    use radar_desktop::{
        PowerEvent, build_wake_job_summary_notification, classify_prepare_for_sleep,
    };
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    assert_eq!(classify_prepare_for_sleep(true), PowerEvent::Suspend);
    assert_eq!(classify_prepare_for_sleep(false), PowerEvent::Resume);

    // Verify cross-platform wake summary notification builder skips empty counts and formats multi-platform summary.
    assert!(build_wake_job_summary_notification(&[]).is_none());
    assert!(build_wake_job_summary_notification(&[(Platform::Mostaql, 0)]).is_none());
    assert!(
        build_wake_job_summary_notification(&[(Platform::Mostaql, 2), (Platform::Khamsat, 3)])
            .is_some()
    );

    // --- Part A: Suspend immediately cancels an in-flight local fetch without poisoning health ---
    struct BlockingTransport {
        entered: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
        dropped: Arc<AtomicBool>,
    }
    impl HttpTransport for BlockingTransport {
        fn get(&self, _req: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
            if let Some(tx) = self.entered.lock().unwrap().take() {
                let _ = tx.send(());
            }
            let dropped = Arc::clone(&self.dropped);
            struct DropFlag(Arc<AtomicBool>);
            impl Drop for DropFlag {
                fn drop(&mut self) {
                    self.0.store(true, Ordering::SeqCst);
                }
            }
            Box::pin(async move {
                let _guard = DropFlag(dropped);
                std::future::pending::<Result<HttpResponse, TransportError>>().await
            })
        }
    }

    let dir_a = tempdir().unwrap();
    let store_a = DesktopStore::open(dir_a.path().join("sleep_cancel.db")).unwrap();
    store_a.set_monitoring_mode(MonitoringMode::Local).unwrap();
    store_a.set_local_window("00:00", "00:00").unwrap();
    let t0 = Utc.with_ymd_and_hms(2026, 12, 28, 8, 0, 0).unwrap();
    let clock_a = FakeClock::new(t0);
    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
    let dropped_flag = Arc::new(AtomicBool::new(false));
    let blocking_transport = Arc::new(BlockingTransport {
        entered: Mutex::new(Some(entered_tx)),
        dropped: Arc::clone(&dropped_flag),
    });
    let sink_a = Arc::new(RecordingSink::default());
    let engine_a = DesktopEngine::new(store_a.clone(), blocking_transport, clock_a.clone(), sink_a);

    let eng_poll = engine_a.clone();
    let poll_task = tokio::spawn(async move {
        eng_poll
            .poll_local_scraper_once(MonitoringMode::Local, Platform::Mostaql)
            .await
    });
    tokio::time::timeout(Duration::from_secs(2), entered_rx)
        .await
        .expect("in-flight fetch should reach transport")
        .unwrap();
    engine_a.handle_power_event(PowerEvent::Suspend);
    let poll_res = tokio::time::timeout(Duration::from_secs(2), poll_task)
        .await
        .expect("suspend must cancel in-flight fetch promptly")
        .unwrap()
        .unwrap();
    assert_eq!(poll_res, 0);
    assert!(
        dropped_flag.load(Ordering::SeqCst),
        "in-flight HTTP request future must be dropped on suspend"
    );
    let health_a = store_a
        .get_local_scraper_health(MonitoringMode::Local, Platform::Mostaql)
        .unwrap();
    assert_ne!(
        health_a.status,
        radar_core::HealthStatus::Warning,
        "cancelled suspend fetch must not poison platform health"
    );
    assert!(health_a.last_error.is_none());

    // --- Part B & C: Wake staggers recovery polls across platforms and coalesces wake alerts ---
    struct StaggerRecordingTransport {
        listing_hits: Mutex<Vec<(Platform, Instant)>>,
    }
    impl HttpTransport for StaggerRecordingTransport {
        fn get(&self, req: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
            let now_inst = Instant::now();
            let (status, body) = if req.url == Platform::Mostaql.listing_url() {
                self.listing_hits
                    .lock()
                    .unwrap()
                    .push((Platform::Mostaql, now_inst));
                (304, "")
            } else if req.url == Platform::Khamsat.listing_url() {
                self.listing_hits
                    .lock()
                    .unwrap()
                    .push((Platform::Khamsat, now_inst));
                (200, KHAMSAT_LIST)
            } else if req.url.contains("khamsat.com/community/requests/")
                || req.url.contains("khamsat.com/requests/")
            {
                (200, KHAMSAT_DETAIL)
            } else if req.url == Platform::Nafezly.listing_url() {
                self.listing_hits
                    .lock()
                    .unwrap()
                    .push((Platform::Nafezly, now_inst));
                (200, NAFEZLY_LIST)
            } else if req.url.contains("nafezly.com/project/") {
                (200, NAFEZLY_DETAIL)
            } else if req.url == Platform::Kafiil.listing_url() {
                self.listing_hits
                    .lock()
                    .unwrap()
                    .push((Platform::Kafiil, now_inst));
                (200, KAFIIL_LIST)
            } else if req.url.contains("kafiil.com/project/") {
                (200, KAFIIL_DETAIL)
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

    let dir_b = tempdir().unwrap();
    let store_b = DesktopStore::open(dir_b.path().join("wake_stagger.db")).unwrap();
    store_b.set_monitoring_mode(MonitoringMode::Local).unwrap();
    store_b.set_local_window("00:00", "00:00").unwrap();
    let clock_b = FakeClock::new(t0);
    let stagger_transport = Arc::new(StaggerRecordingTransport {
        listing_hits: Mutex::new(Vec::new()),
    });
    let sink_b = Arc::new(RecordingSink::default());
    let engine_b = DesktopEngine::new(
        store_b.clone(),
        stagger_transport.clone(),
        clock_b.clone(),
        sink_b.clone(),
    )
    .with_wake_timing(
        Duration::from_millis(40),
        Duration::from_millis(60),
        Duration::from_secs(5),
    );

    // Start in suspended state so coordinator waits for wake, then simulate an 8h sleep + resume.
    engine_b.handle_power_event(PowerEvent::Suspend);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let coord_eng = engine_b.clone();
    let coord_task = tokio::spawn(async move {
        coord_eng.run_mode_coordinator(shutdown_rx).await;
    });
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(
        stagger_transport.listing_hits.lock().unwrap().is_empty(),
        "no local polls may fire while suspended"
    );

    clock_b.advance(ChronoDuration::hours(8));
    let wake_instant = Instant::now();
    engine_b.handle_power_event(PowerEvent::Resume);

    // Wait until all 4 platforms complete their staggered wake recovery poll and summary fires.
    let deadline = Instant::now() + Duration::from_secs(5);
    while sink_b.wake_summary_notifications.lock().unwrap().is_empty() && Instant::now() < deadline
    {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let _ = shutdown_tx.send(true);
    tokio::time::timeout(Duration::from_secs(3), coord_task)
        .await
        .expect("coordinator shutdown")
        .unwrap();

    // Verify recovery polls were staggered across platforms (not fired simultaneously).
    let hits = stagger_transport.listing_hits.lock().unwrap().clone();
    assert!(
        hits.len() >= 4,
        "expected all 4 platforms to recover: {hits:?}"
    );
    let first_four = &hits[..4];
    let spread = first_four
        .last()
        .unwrap()
        .1
        .saturating_duration_since(first_four.first().unwrap().1);
    assert!(
        spread >= Duration::from_millis(120),
        "expected staggered recovery spread >= 120ms across 4 platforms, got {spread:?} ({first_four:?})"
    );
    assert!(
        first_four[0].1.saturating_duration_since(wake_instant) >= Duration::from_millis(30),
        "first wake recovery poll should honor base recovery delay"
    );

    // Verify ALL wake-up job notifications were coalesced into ONE single cross-platform summary!
    assert!(
        sink_b.job_notifications.lock().unwrap().is_empty(),
        "wake recovery must not emit per-job alert storms"
    );
    assert!(
        sink_b.summary_notifications.lock().unwrap().is_empty(),
        "wake recovery must not emit separate per-platform summaries"
    );
    let wake_summaries = sink_b.wake_summary_notifications.lock().unwrap().clone();
    assert_eq!(
        wake_summaries.len(),
        1,
        "expected exactly one coalesced wake summary notification, got: {wake_summaries:?}"
    );
    assert!(
        wake_summaries[0].len() >= 2,
        "expected cross-platform counts across multiple platforms: {:?}",
        wake_summaries[0]
    );

    // --- Part D: Recorded sleep span suppresses false OutageGap while real awake gap still warns ---
    struct Status304Transport;
    impl HttpTransport for Status304Transport {
        fn get(&self, req: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
            Box::pin(async move {
                Ok(HttpResponse {
                    status: 304,
                    url: req.url,
                    headers: BTreeMap::new(),
                    body: String::new(),
                })
            })
        }
    }

    let dir_d = tempdir().unwrap();
    let store_d = DesktopStore::open(dir_d.path().join("sleep_outage.db")).unwrap();
    store_d.set_monitoring_mode(MonitoringMode::Local).unwrap();
    store_d.set_local_window("00:00", "00:00").unwrap();
    let clock_d = FakeClock::new(t0);
    let sink_d = Arc::new(RecordingSink::default());
    let engine_d = DesktopEngine::new(
        store_d.clone(),
        Arc::new(Status304Transport),
        clock_d.clone(),
        sink_d,
    );

    // 1. Initial in-session poll establishes healthy baseline and arms OutageGap detection.
    engine_d
        .poll_local_scraper_once(MonitoringMode::Local, Platform::Mostaql)
        .await
        .unwrap();
    assert!(
        store_d
            .get_local_scraper_health(MonitoringMode::Local, Platform::Mostaql)
            .unwrap()
            .coverage_warning
            .is_none()
    );

    // 2. Normal 8h overnight sleep -> NO false OutageGap warning on wake!
    clock_d.advance(ChronoDuration::seconds(30));
    engine_d.handle_power_event(PowerEvent::Suspend);
    clock_d.advance(ChronoDuration::hours(8));
    engine_d.handle_power_event(PowerEvent::Resume);
    clock_d.advance(ChronoDuration::seconds(10));
    engine_d
        .poll_local_scraper_once(MonitoringMode::Local, Platform::Mostaql)
        .await
        .unwrap();
    let after_sleep = store_d
        .get_local_scraper_health(MonitoringMode::Local, Platform::Mostaql)
        .unwrap();
    assert!(
        after_sleep.coverage_warning.is_none(),
        "recorded overnight sleep must suppress false OutageGap warning: {:?}",
        after_sleep.coverage_warning
    );

    // 3. Real 10m awake stall with NO suspend -> OutageGap warning DOES fire!
    clock_d.advance(ChronoDuration::minutes(10));
    engine_d
        .poll_local_scraper_once(MonitoringMode::Local, Platform::Mostaql)
        .await
        .unwrap();
    let after_stall = store_d
        .get_local_scraper_health(MonitoringMode::Local, Platform::Mostaql)
        .unwrap();
    let cw = after_stall
        .coverage_warning
        .expect("real 10m awake outage must still fire OutageGap");
    assert_eq!(cw.kind, radar_core::CoverageGapKind::OutageGap);
    assert_eq!(cw.gap_secs, Some(600));
}

#[test]
fn tray_menu_syncs_on_mode_pause_and_sse_config_updates() {
    use radar_core::{ServerConfig, ServerEvent};

    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("tray_sync.db")).unwrap();
    let clock = FakeClock::new(Utc.with_ymd_and_hms(2026, 12, 28, 12, 0, 0).unwrap());
    let sink = Arc::new(RecordingSink::default());
    let engine = DesktopEngine::new(store, Arc::new(FixtureTransport), clock, sink.clone());

    // 1. Switching to Local mode updates tray immediately.
    engine.set_monitoring_mode(MonitoringMode::Local).unwrap();
    assert_eq!(
        sink.tray_menu_syncs.lock().unwrap().last().copied(),
        Some((MonitoringMode::Local, false, false))
    );

    // 2. Toggling local pause updates tray immediately.
    engine.set_local_paused(true).unwrap();
    assert_eq!(
        sink.tray_menu_syncs.lock().unwrap().last().copied(),
        Some((MonitoringMode::Local, true, false))
    );

    // 3. Toggling alerts mute updates tray immediately.
    engine.set_alerts_paused(true).unwrap();
    assert_eq!(
        sink.tray_menu_syncs.lock().unwrap().last().copied(),
        Some((MonitoringMode::Local, true, true))
    );

    // 4. Switching back to Remote mode updates tray immediately.
    engine.set_monitoring_mode(MonitoringMode::Radar).unwrap();
    assert_eq!(
        sink.tray_menu_syncs.lock().unwrap().last().copied(),
        Some((MonitoringMode::Radar, false, true))
    );

    // 5. SSE ServerEvent::Config updates tray immediately with global_paused.
    let cfg = ServerConfig {
        global_paused: true,
        ..ServerConfig::default()
    };
    let payload = serde_json::to_string(&ServerEvent::Config { config: cfg }).unwrap();
    engine.handle_sse_frame("", &payload);
    assert_eq!(
        sink.tray_menu_syncs.lock().unwrap().last().copied(),
        Some((MonitoringMode::Radar, true, true))
    );

    // 6. Verify radar_desktop::tray_menu builds expected items without needing a live Tray.
    let local_items = radar_desktop::tray_menu(MonitoringMode::Local, true, true);
    let radar_items = radar_desktop::tray_menu(MonitoringMode::Radar, false, false);
    assert_eq!(local_items.len(), 5);
    assert_eq!(radar_items.len(), 5);
}

#[test]
fn desktop_engine_applies_proxy_settings_live_to_transport_and_moli() {
    use radar_core::{BrowserFallback, ProxyCredentials, ProxyMode, WreqTransport};
    use radar_desktop::SecretStore;

    let dir = tempdir().unwrap();
    let db_path = dir.path().join("proxy_live.db");
    let store = DesktopStore::open(&db_path).unwrap();
    let secrets = SecretStore::in_memory();
    let fallback = BrowserFallback::disabled();
    let transport = Arc::new(
        WreqTransport::chrome_default()
            .unwrap()
            .with_browser_fallback(Some(fallback.clone())),
    );
    let clock = FakeClock::new(Utc.with_ymd_and_hms(2026, 12, 28, 12, 0, 0).unwrap());
    let sink = Arc::new(RecordingSink::default());
    let engine = DesktopEngine::new(store.clone(), transport.clone(), clock, sink)
        .with_browser_fallback(Some(fallback.clone()))
        .with_wreq_transport(Arc::clone(&transport));

    assert_eq!(transport.proxy_config().mode, ProxyMode::Direct);
    assert_eq!(fallback.proxy_config().mode, ProxyMode::Direct);

    // Reject embedded credentials in URL without mutating persisted or live state.
    assert!(
        engine
            .apply_proxy_settings(
                ProxyMode::Custom,
                "http://alice:hunter2@proxy.example.com:8080",
                None
            )
            .is_err()
    );
    assert_eq!(transport.proxy_config().mode, ProxyMode::Direct);

    // Store credentials exclusively in SecretStore and apply Custom SOCKS5h proxy live.
    let creds = ProxyCredentials::new("alice", "s3cr3t-pass");
    secrets.store_proxy_credentials(&creds).unwrap();
    let resolved = engine
        .apply_proxy_settings(
            ProxyMode::Custom,
            "socks5h://127.0.0.1:1080",
            secrets.read_proxy_credentials().unwrap(),
        )
        .unwrap();
    assert_eq!(resolved.mode, ProxyMode::Custom);
    assert_eq!(
        resolved.all_proxy.as_deref(),
        Some("socks5h://127.0.0.1:1080")
    );
    assert!(resolved.no_proxy.contains("127.0.0.1"));
    assert!(resolved.no_proxy.contains("100.64.0.0/10"));
    assert!(resolved.no_proxy.contains("fd7a:115c:a1e0::/48"));

    // Both WreqTransport and BrowserFallback reflect the live update immediately.
    assert_eq!(transport.proxy_config().mode, ProxyMode::Custom);
    assert_eq!(
        transport.proxy_config().custom_url.as_deref(),
        Some("socks5h://127.0.0.1:1080")
    );
    assert_eq!(
        transport.proxy_config().custom_credentials,
        Some(creds.clone())
    );
    assert_eq!(fallback.proxy_config().mode, ProxyMode::Custom);
    assert_eq!(fallback.proxy_config().custom_credentials, Some(creds));

    // Verify SQLite persists only mode + credential-free URL (zero secrets in DB file).
    let sync = store.get_sync_state().unwrap();
    assert_eq!(sync.proxy_mode, ProxyMode::Custom);
    assert_eq!(sync.proxy_custom_url, "socks5h://127.0.0.1:1080");
    let exported = store.export_settings_json().unwrap();
    assert!(!exported.contains("alice"));
    assert!(!exported.contains("s3cr3t-pass"));

    // Switch live back to Direct and verify both transport and moli update immediately.
    let direct_res = engine
        .apply_proxy_settings(ProxyMode::Direct, "socks5h://127.0.0.1:1080", None)
        .unwrap();
    assert!(direct_res.is_direct());
    assert_eq!(transport.proxy_config().mode, ProxyMode::Direct);
    assert_eq!(fallback.proxy_config().mode, ProxyMode::Direct);
}

#[tokio::test]
async fn issue_99_sse_lag_resync_triggers_jobs_and_tracked_events_catchup() {
    use radar_core::{
        TrackedEventKind, TrackedFieldChange, TrackedJob, TrackedSnapshot, TrackingState,
        UpsertTrackedRequest,
    };

    let dir = tempdir().unwrap();
    let server_store = ServerStore::open(dir.path().join("server.db")).unwrap();
    let desktop_store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let t0 = Utc.with_ymd_and_hms(2026, 12, 29, 10, 0, 0).unwrap();
    let clock = FakeClock::new(t0);
    let transport: Arc<dyn HttpTransport> = Arc::new(FixtureTransport);
    let sink = Arc::new(RecordingSink::default());

    let server_state = Arc::new(AppState::new(
        server_store.clone(),
        Arc::clone(&transport),
        clock.clone(),
    ));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let router = build_router(Arc::clone(&server_state));
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    desktop_store.set_server_base_url(&base_url).unwrap();
    let engine = DesktopEngine::new(
        desktop_store.clone(),
        Arc::clone(&transport),
        clock.clone(),
        sink.clone(),
    );

    // Seed an existing job & tracked watch on server before SSE connects.
    let tracked_seed_job =
        make_sample_scraped_job(Platform::Mostaql, "trk-99", "Tracked Project 99");
    server_store
        .insert_job_if_unseen(&tracked_seed_job)
        .unwrap()
        .expect("inserted seed job for tracked watch");
    let initial_snap = TrackedSnapshot {
        project_status: Some(radar_core::ProjectStatus::Open),
        offers_count: Some(2),
        ..TrackedSnapshot::default()
    };
    let (tracked, _, _) = server_store
        .upsert_tracked(
            Platform::Mostaql,
            "trk-99",
            &UpsertTrackedRequest {
                is_applied: true,
                manual_retrack_on_closed: None,
                baseline_snapshot: Some(initial_snap.clone()),
                ownership_epoch: Some(1),
                client_updated_at: t0,
                first_seen_at: Some(t0),
                is_tracked: Some(true),
                tracking_state: Some(TrackingState::Active),
                stop_reason: None,
                last_change_at: Some(t0),
            },
            t0,
        )
        .unwrap();

    let (stop_tx, stop_rx) = watch::channel(false);
    let sse_engine = engine.clone();
    let sse_task = tokio::spawn(async move {
        sse_engine.run_sse_loop(stop_rx).await;
    });

    let wait_live = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while !matches!(
        engine.connection_state(),
        ServerConnectionState::Connected { sse_live: true, .. }
    ) {
        assert!(
            tokio::time::Instant::now() < wait_live,
            "timed out waiting for SSE live connection"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }

    // Persist a missed job AND a missed tracked event directly into ServerStore, then overflow
    // the 512-slot broadcast channel synchronously so the SSE subscriber lags and receives
    // `event: resync` instead of those dropped events.
    let missed_job = make_sample_scraped_job(
        Platform::Nafezly,
        "lag-missed-job",
        "Missed During Broadcast Lag",
    );
    let missed_sj = server_store
        .insert_job_if_unseen(&missed_job)
        .unwrap()
        .expect("inserted missed job");

    let mut updated_tracked: TrackedJob = tracked;
    let mut changed_snap = initial_snap;
    changed_snap.project_status = Some(radar_core::ProjectStatus::Closed);
    changed_snap.offers_count = Some(6);
    updated_tracked.latest_snapshot = Some(changed_snap.clone());
    updated_tracked.last_poll_at = Some(t0 + ChronoDuration::minutes(2));
    updated_tracked.last_change_at = Some(t0 + ChronoDuration::minutes(2));
    let missed_ev = radar_core::TrackedEvent {
        event_seq_id: 0,
        platform: Platform::Mostaql,
        external_id: "trk-99".into(),
        event_kind: TrackedEventKind::StatusChanged,
        changed_fields: vec![TrackedFieldChange {
            field: "project_status".into(),
            label: "Status".into(),
            old_value: Some("Open".into()),
            new_value: Some("Closed".into()),
            is_high_signal: true,
        }],
        is_high_signal: true,
        snapshot: changed_snap,
        recorded_at: t0 + ChronoDuration::minutes(2),
        job_title: Some("Tracked Project 99".into()),
    };
    let persisted_ev = server_store
        .record_tracked_poll_result(&updated_tracked, Some(&missed_ev), None)
        .unwrap()
        .expect("persisted tracked event");

    // Push missed events FIRST, then 600 config events to evict them from the 512-slot channel.
    let _ = server_state.events_tx.send(radar_core::ServerEvent::Job {
        job: Box::new(missed_sj.clone()),
    });
    let _ = server_state
        .events_tx
        .send(radar_core::ServerEvent::Tracked {
            tracked: Box::new(updated_tracked),
            event: Some(Box::new(persisted_ev.clone())),
        });
    let cfg = server_store.get_config().unwrap();
    for _ in 0..600 {
        let _ = server_state
            .events_tx
            .send(radar_core::ServerEvent::Config {
                config: cfg.clone(),
            });
    }

    // Desktop must catch up BOTH the dropped job AND the dropped tracked event via resync!
    let wait_caught_up = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let has_job = desktop_store
            .get_job_by_composite_key(Platform::Nafezly, "lag-missed-job")
            .unwrap()
            .is_some();
        let events = desktop_store
            .list_tracked_events(Platform::Mostaql, "trk-99", 50)
            .unwrap();
        let has_tracked_ev = events
            .iter()
            .any(|e| e.event_seq_id == persisted_ev.event_seq_id);
        if has_job && has_tracked_ev {
            break;
        }
        assert!(
            tokio::time::Instant::now() < wait_caught_up,
            "timed out waiting for resync catch-up (has_job={has_job}, has_tracked_ev={has_tracked_ev})"
        );
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }

    let sync = desktop_store.get_sync_state().unwrap();
    assert!(sync.last_synced_seq_id >= missed_sj.seq_id);
    assert!(sync.last_event_seq_id >= persisted_ev.event_seq_id);
    let recovered_job = desktop_store
        .get_job_by_composite_key(Platform::Nafezly, "lag-missed-job")
        .unwrap()
        .expect("recovered missed job");
    assert_eq!(
        recovered_job.notification_state,
        NotificationState::SuppressedCatchUp,
        "lagged job must be recovered silently through resync catch-up, not dropped"
    );
    assert!(
        sink.job_notifications.lock().unwrap().is_empty(),
        "resync catch-up must suppress individual job popups"
    );

    // Stream remains live and delivers subsequent live jobs normally.
    let live_after =
        make_sample_scraped_job(Platform::Kafiil, "post-resync-live", "Live After Resync");
    let live_sj = server_store
        .insert_job_if_unseen(&live_after)
        .unwrap()
        .expect("inserted post-resync live job");
    let _ = server_state.events_tx.send(radar_core::ServerEvent::Job {
        job: Box::new(live_sj),
    });

    let wait_live_after = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while desktop_store
        .get_job_by_composite_key(Platform::Kafiil, "post-resync-live")
        .unwrap()
        .is_none()
    {
        assert!(
            tokio::time::Instant::now() < wait_live_after,
            "timed out waiting for live job after resync"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let delivered_live = desktop_store
        .get_job_by_composite_key(Platform::Kafiil, "post-resync-live")
        .unwrap()
        .unwrap();
    assert_eq!(
        delivered_live.notification_state,
        NotificationState::Dispatched,
        "post-resync job must be delivered live over the open SSE stream"
    );

    let _ = stop_tx.send(true);
    let _ = sse_task.await;
    server_task.abort();
}

#[tokio::test]
async fn issue_99_sse_chunk_read_timeout_reconnects_stalled_stream_while_keepalive_survives() {
    use axum::Router;
    use axum::body::Body;
    use axum::http::{HeaderValue, StatusCode, header};
    use axum::response::{IntoResponse, Response};
    use axum::routing::get;
    use radar_core::{DetailFetchStatus, ServerJob};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::mpsc;

    let t0 = Utc.with_ymd_and_hms(2026, 12, 29, 10, 0, 0).unwrap();
    let health_json = serde_json::to_string(&ServerHealthSnapshot {
        config: radar_core::ServerConfig::default(),
        platforms: Platform::ALL
            .iter()
            .copied()
            .map(radar_core::PlatformHealth::new)
            .collect(),
        latest_seq_id: 0,
        total_jobs: 0,
        server_time: t0,
    })
    .unwrap();
    let empty_jobs_json = serde_json::to_string(&radar_core::JobsPage {
        jobs: Vec::new(),
        latest_seq_id: 0,
        has_more: false,
    })
    .unwrap();
    let empty_tracked_json = serde_json::to_string(&radar_core::TrackedEventsResponse {
        events: Vec::new(),
        latest_seq_id: 0,
        pruned_through_seq: 0,
    })
    .unwrap();

    // --- Part 1: Stalled half-open SSE stream times out at HTTP chunk layer and reconnects ---
    let stall_connects = Arc::new(AtomicUsize::new(0));
    let stall_connects_srv = Arc::clone(&stall_connects);
    let h1 = health_json.clone();
    let j1 = empty_jobs_json.clone();
    let tr1 = empty_tracked_json.clone();

    let stall_router = Router::new()
        .route(
            "/health",
            get(move || {
                let body = h1.clone();
                async move {
                    (
                        StatusCode::OK,
                        [(header::CONTENT_TYPE, "application/json")],
                        body,
                    )
                }
            }),
        )
        .route(
            "/jobs",
            get(move || {
                let body = j1.clone();
                async move {
                    (
                        StatusCode::OK,
                        [(header::CONTENT_TYPE, "application/json")],
                        body,
                    )
                }
            }),
        )
        .route(
            "/tracked/events",
            get(move || {
                let body = tr1.clone();
                async move {
                    (
                        StatusCode::OK,
                        [(header::CONTENT_TYPE, "application/json")],
                        body,
                    )
                }
            }),
        )
        .route(
            "/events",
            get(move || {
                let attempt = stall_connects_srv.fetch_add(1, Ordering::SeqCst) + 1;
                async move {
                    let (tx, rx) = mpsc::channel::<Result<String, std::io::Error>>(8);
                    tokio::spawn(async move {
                        if attempt == 1 {
                            let first_ev = serde_json::to_string(&radar_core::ServerEvent::Job {
                                job: Box::new(ServerJob {
                                    seq_id: 1,
                                    job: make_sample_scraped_job(
                                        Platform::Mostaql,
                                        "stall-1",
                                        "Before Stall",
                                    ),
                                    detail_status: DetailFetchStatus::Ready,
                                    detail_fetched_at: Some(t0),
                                    detail_last_attempt_at: Some(t0),
                                    detail_error: None,
                                }),
                            })
                            .unwrap();
                            let _ = tx
                                .send(Ok(format!("event: job\nid: 1\ndata: {first_ev}\n\n")))
                                .await;
                            // Simulate a silent half-open TCP drop: keep socket open forever with
                            // zero bytes and zero keep-alive comments.
                            futures_util::future::pending::<()>().await;
                        } else {
                            let second_ev = serde_json::to_string(&radar_core::ServerEvent::Job {
                                job: Box::new(ServerJob {
                                    seq_id: 2,
                                    job: make_sample_scraped_job(
                                        Platform::Mostaql,
                                        "stall-2",
                                        "After Reconnect",
                                    ),
                                    detail_status: DetailFetchStatus::Ready,
                                    detail_fetched_at: Some(t0),
                                    detail_last_attempt_at: Some(t0),
                                    detail_error: None,
                                }),
                            })
                            .unwrap();
                            let _ = tx
                                .send(Ok(format!("event: job\nid: 2\ndata: {second_ev}\n\n")))
                                .await;
                            loop {
                                tokio::time::sleep(std::time::Duration::from_millis(80)).await;
                                if tx.send(Ok(": keep-alive\n\n".to_string())).await.is_err() {
                                    break;
                                }
                            }
                        }
                    });
                    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
                        rx.recv().await.map(|chunk| (chunk, rx))
                    });
                    Response::builder()
                        .status(StatusCode::OK)
                        .header(
                            header::CONTENT_TYPE,
                            HeaderValue::from_static("text/event-stream"),
                        )
                        .body(Body::from_stream(stream))
                        .unwrap()
                        .into_response()
                }
            }),
        );

    let stall_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let stall_url = format!("http://{}", stall_listener.local_addr().unwrap());
    let stall_task = tokio::spawn(async move {
        let _ = axum::serve(stall_listener, stall_router).await;
    });

    let dir = tempdir().unwrap();
    let stall_store = DesktopStore::open(dir.path().join("stall.db")).unwrap();
    stall_store.set_server_base_url(&stall_url).unwrap();
    let stall_engine = DesktopEngine::new(
        stall_store.clone(),
        Arc::new(FixtureTransport),
        FakeClock::new(t0),
        Arc::new(RecordingSink::default()),
    )
    .with_sse_read_timeout(std::time::Duration::from_millis(350));

    let (stop_tx1, stop_rx1) = watch::channel(false);
    let e1 = stall_engine.clone();
    let loop1 = tokio::spawn(async move {
        e1.run_sse_loop(stop_rx1).await;
    });

    let deadline1 = tokio::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        let has_first = stall_store
            .get_job_by_composite_key(Platform::Mostaql, "stall-1")
            .unwrap()
            .is_some();
        let has_second = stall_store
            .get_job_by_composite_key(Platform::Mostaql, "stall-2")
            .unwrap()
            .is_some();
        if has_first && has_second {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline1,
            "stalled SSE stream did not time out and reconnect (connects={}, has_first={has_first}, has_second={has_second})",
            stall_connects.load(Ordering::SeqCst)
        );
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    }
    assert!(
        stall_connects.load(Ordering::SeqCst) >= 2,
        "expected automatic reconnect after chunk read timeout"
    );

    let _ = stop_tx1.send(true);
    let _ = loop1.await;
    stall_task.abort();

    // --- Part 2: Quiet stream receiving `: keep-alive` comments stays connected past timeout ---
    let ka_connects = Arc::new(AtomicUsize::new(0));
    let ka_connects_srv = Arc::clone(&ka_connects);
    let h2 = health_json;
    let j2 = empty_jobs_json;
    let tr2 = empty_tracked_json;

    let ka_router = Router::new()
        .route(
            "/health",
            get(move || {
                let body = h2.clone();
                async move {
                    (
                        StatusCode::OK,
                        [(header::CONTENT_TYPE, "application/json")],
                        body,
                    )
                }
            }),
        )
        .route(
            "/jobs",
            get(move || {
                let body = j2.clone();
                async move {
                    (
                        StatusCode::OK,
                        [(header::CONTENT_TYPE, "application/json")],
                        body,
                    )
                }
            }),
        )
        .route(
            "/tracked/events",
            get(move || {
                let body = tr2.clone();
                async move {
                    (
                        StatusCode::OK,
                        [(header::CONTENT_TYPE, "application/json")],
                        body,
                    )
                }
            }),
        )
        .route(
            "/events",
            get(move || {
                ka_connects_srv.fetch_add(1, Ordering::SeqCst);
                async move {
                    let (tx, rx) = mpsc::channel::<Result<String, std::io::Error>>(16);
                    tokio::spawn(async move {
                        // Emit ONLY `: keep-alive` comment chunks every 80ms for ~1,040ms
                        // (~3x the 350ms read timeout) with zero SSE data events.
                        for _ in 0..13 {
                            tokio::time::sleep(std::time::Duration::from_millis(80)).await;
                            if tx.send(Ok(": keep-alive\n\n".to_string())).await.is_err() {
                                return;
                            }
                        }
                        let after_quiet = serde_json::to_string(&radar_core::ServerEvent::Job {
                            job: Box::new(ServerJob {
                                seq_id: 10,
                                job: make_sample_scraped_job(
                                    Platform::Nafezly,
                                    "keepalive-10",
                                    "Arrived After Quiet Period",
                                ),
                                detail_status: DetailFetchStatus::Ready,
                                detail_fetched_at: Some(t0),
                                detail_last_attempt_at: Some(t0),
                                detail_error: None,
                            }),
                        })
                        .unwrap();
                        let _ = tx
                            .send(Ok(format!("event: job\nid: 10\ndata: {after_quiet}\n\n")))
                            .await;
                        loop {
                            tokio::time::sleep(std::time::Duration::from_millis(80)).await;
                            if tx.send(Ok(": keep-alive\n\n".to_string())).await.is_err() {
                                break;
                            }
                        }
                    });
                    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
                        rx.recv().await.map(|chunk| (chunk, rx))
                    });
                    Response::builder()
                        .status(StatusCode::OK)
                        .header(
                            header::CONTENT_TYPE,
                            HeaderValue::from_static("text/event-stream"),
                        )
                        .body(Body::from_stream(stream))
                        .unwrap()
                        .into_response()
                }
            }),
        );

    let ka_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ka_url = format!("http://{}", ka_listener.local_addr().unwrap());
    let ka_task = tokio::spawn(async move {
        let _ = axum::serve(ka_listener, ka_router).await;
    });

    let ka_store = DesktopStore::open(dir.path().join("keepalive.db")).unwrap();
    ka_store.set_server_base_url(&ka_url).unwrap();
    let ka_engine = DesktopEngine::new(
        ka_store.clone(),
        Arc::new(FixtureTransport),
        FakeClock::new(t0),
        Arc::new(RecordingSink::default()),
    )
    .with_sse_read_timeout(std::time::Duration::from_millis(350));

    let (stop_tx2, stop_rx2) = watch::channel(false);
    let e2 = ka_engine.clone();
    let loop2 = tokio::spawn(async move {
        e2.run_sse_loop(stop_rx2).await;
    });

    let deadline2 = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while ka_store
        .get_job_by_composite_key(Platform::Nafezly, "keepalive-10")
        .unwrap()
        .is_none()
    {
        assert!(
            tokio::time::Instant::now() < deadline2,
            "timed out waiting for job after quiet keep-alive period (connects={})",
            ka_connects.load(Ordering::SeqCst)
        );
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert_eq!(
        ka_connects.load(Ordering::SeqCst),
        1,
        "idle SSE stream receiving `: keep-alive` comments must stay on the single connection without reconnecting"
    );

    let _ = stop_tx2.send(true);
    let _ = loop2.await;
    ka_task.abort();
}

#[tokio::test]
async fn issue_99_catch_up_and_sse_merge_details_advance_cursor_without_downgrade_or_renotify() {
    use radar_core::{DetailFetchMeta, DetailFetchStatus, ServerJob};

    let dir = tempdir().unwrap();
    let server_store = ServerStore::open(dir.path().join("server.db")).unwrap();
    let desktop_store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let t0 = Utc.with_ymd_and_hms(2026, 12, 29, 10, 0, 0).unwrap();
    let t1 = t0 + ChronoDuration::minutes(5);
    let clock = FakeClock::new(t1);
    let sink = Arc::new(RecordingSink::default());

    // Local job A: previously scraped via Local IP fallback with Failed Stage 2 details & user triage.
    let mut local_a = make_sample_scraped_job(Platform::Mostaql, "merge-a", "Job A");
    local_a.description = "Short local excerpt".into();
    local_a.skills = vec!["Rust".into()];
    local_a.budget_min = None;
    local_a.budget_max = None;
    let row_a = desktop_store
        .insert_incoming_job_with_detail(
            &local_a,
            JobSource::LocalFallback,
            None,
            &[],
            NotificationState::Dispatched,
            &DetailFetchMeta::failed_at(t0, "local timeout"),
        )
        .unwrap()
        .expect("inserted local A");
    desktop_store.set_job_read(row_a.id, true).unwrap();
    desktop_store.set_job_bookmarked(row_a.id, true).unwrap();
    desktop_store
        .set_job_note(row_a.id, "Saved note A")
        .unwrap();

    // Local job B: already has Ready local Stage 2 details.
    let mut local_b = make_sample_scraped_job(Platform::Nafezly, "merge-b", "Job B");
    local_b.description = "Full verified local Stage 2 description for B".into();
    local_b.skills = vec!["Rust".into()];
    desktop_store
        .insert_incoming_job_with_detail(
            &local_b,
            JobSource::Local,
            None,
            &[],
            NotificationState::Dispatched,
            &DetailFetchMeta::ready_at(t0),
        )
        .unwrap()
        .expect("inserted local B");

    // Server has:
    // - seq 1: Job A with Ready Stage 2 details (richer description, skills, budget)
    // - seq 2: Job B with Failed details and shorter Stage 1 excerpt
    // - seq 3: Brand-new Job C with Ready details
    let mut srv_a = local_a.clone();
    srv_a.description = "Server Stage 2 full details with omega99search".into();
    srv_a.skills = vec!["PostgreSQL".into()];
    srv_a.budget_min = Some(400.0);
    srv_a.budget_max = Some(800.0);
    server_store
        .insert_job_if_unseen_with_detail(&srv_a, &DetailFetchMeta::ready_at(t1))
        .unwrap();

    let mut srv_b = local_b.clone();
    srv_b.description = "Truncated Stage 1 excerpt".into();
    srv_b.skills = vec!["Docker".into()];
    server_store
        .insert_job_if_unseen_with_detail(&srv_b, &DetailFetchMeta::failed_at(t1, "HTTP 502"))
        .unwrap();

    let srv_c = make_sample_scraped_job(Platform::Kafiil, "merge-c", "Brand New Job C");
    server_store
        .insert_job_if_unseen_with_detail(&srv_c, &DetailFetchMeta::ready_at(t1))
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
        clock,
        sink.clone(),
    );

    let inserted_count = engine.catch_up_once().await.unwrap();
    assert_eq!(
        inserted_count, 1,
        "only brand-new Job C counts as newly inserted"
    );
    assert!(
        sink.job_notifications.lock().unwrap().is_empty(),
        "catch-up must not re-trigger duplicate notifications for existing or caught-up jobs"
    );
    assert_eq!(
        desktop_store.get_sync_state().unwrap().last_synced_seq_id,
        3
    );

    // Job A upgraded to Ready with merged Stage 2 details & preserved triage/notes.
    let after_a = desktop_store
        .get_job_by_composite_key(Platform::Mostaql, "merge-a")
        .unwrap()
        .unwrap();
    assert_eq!(after_a.detail_status, DetailFetchStatus::Ready);
    assert_eq!(after_a.detail_error, None);
    assert_eq!(after_a.server_seq_id, Some(1));
    assert!(after_a.job.description.contains("omega99search"));
    assert_eq!(after_a.job.skills, vec!["Rust", "PostgreSQL"]);
    assert_eq!(after_a.job.budget_min, Some(400.0));
    assert!(after_a.is_read && after_a.is_bookmarked);
    assert_eq!(after_a.notes.as_deref(), Some("Saved note A"));
    assert_eq!(after_a.notification_state, NotificationState::Dispatched);
    let fts_hits = desktop_store
        .search_jobs(JobListFilter::AllVisible, None, "omega99search", 20)
        .unwrap();
    assert_eq!(fts_hits.len(), 1);
    assert_eq!(fts_hits[0].id, row_a.id);

    // Job B stays Ready with its full local Stage 2 description intact and unseen skill merged.
    let after_b = desktop_store
        .get_job_by_composite_key(Platform::Nafezly, "merge-b")
        .unwrap()
        .unwrap();
    assert_eq!(after_b.detail_status, DetailFetchStatus::Ready);
    assert_eq!(after_b.detail_error, None);
    assert_eq!(after_b.server_seq_id, Some(2));
    assert_eq!(
        after_b.job.description,
        "Full verified local Stage 2 description for B"
    );
    assert_eq!(after_b.job.skills, vec!["Rust", "Docker"]);

    // Live ServerEvent::Job for an existing local job advances last_synced_seq_id in Radar mode
    // without re-notifying, and freezes cursor in Local mode.
    let sse_existing = serde_json::to_string(&radar_core::ServerEvent::Job {
        job: Box::new(ServerJob {
            seq_id: 7,
            job: srv_b.clone(),
            detail_status: DetailFetchStatus::Failed,
            detail_fetched_at: None,
            detail_last_attempt_at: Some(t1),
            detail_error: Some("HTTP 502".into()),
        }),
    })
    .unwrap();
    engine.handle_sse_data(&sse_existing);
    assert_eq!(
        desktop_store.get_sync_state().unwrap().last_synced_seq_id,
        7
    );
    assert!(sink.job_notifications.lock().unwrap().is_empty());

    engine.set_monitoring_mode(MonitoringMode::Local).unwrap();
    let sse_existing_local = serde_json::to_string(&radar_core::ServerEvent::Job {
        job: Box::new(ServerJob {
            seq_id: 12,
            job: srv_b,
            detail_status: DetailFetchStatus::Failed,
            detail_fetched_at: None,
            detail_last_attempt_at: Some(t1),
            detail_error: Some("HTTP 502".into()),
        }),
    })
    .unwrap();
    engine.handle_sse_data(&sse_existing_local);
    assert_eq!(
        desktop_store.get_sync_state().unwrap().last_synced_seq_id,
        7,
        "last_synced_seq_id must remain frozen in Local mode"
    );

    server_task.abort();
}

#[tokio::test]
async fn listing_source_syncs_and_reconciles_in_remote_mode_and_polls_rss_locally() {
    use axum::extract::Path as AxumPath;
    use axum::routing::{get, put};
    use axum::{Json, Router};
    use radar_core::{ListingSourceMode, ListingSourceUpdateRequest};

    let source_puts: Arc<Mutex<Vec<(String, ListingSourceMode)>>> =
        Arc::new(Mutex::new(Vec::new()));
    let puts_clone = Arc::clone(&source_puts);

    let app = Router::new()
        .route(
            "/health",
            get(|| async {
                let mut server_cfg = radar_core::ServerConfig::default();
                // Deliberately mismatch Mostaql (server says rss_primary, desktop wants rss_fallback)
                // and Nafezly (server says html_only, desktop wants rss_primary).
                server_cfg.set_listing_source(Platform::Mostaql, ListingSourceMode::RssPrimary);
                Json(ServerHealthSnapshot {
                    config: server_cfg,
                    platforms: Platform::ALL
                        .into_iter()
                        .map(radar_core::PlatformHealth::new)
                        .collect(),
                    latest_seq_id: 0,
                    total_jobs: 0,
                    server_time: Utc.with_ymd_and_hms(2026, 12, 29, 12, 0, 0).unwrap(),
                })
            }),
        )
        .route(
            "/config/platforms/{platform}/source",
            put(
                move |AxumPath(plat): AxumPath<String>,
                      Json(body): Json<ListingSourceUpdateRequest>| {
                    let puts = Arc::clone(&puts_clone);
                    async move {
                        puts.lock()
                            .unwrap()
                            .push((plat.clone(), body.listing_source_mode));
                        let mut cfg = radar_core::ServerConfig::default();
                        if let Ok(p) = plat.parse::<Platform>() {
                            cfg.set_listing_source(p, body.listing_source_mode);
                        }
                        Json(cfg)
                    }
                },
            ),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    struct RssStubTransport(Mutex<BTreeMap<String, HttpResponse>>);
    impl HttpTransport for RssStubTransport {
        fn get(&self, req: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
            let resp = self.0.lock().unwrap().get(&req.url).cloned();
            Box::pin(async move {
                resp.ok_or_else(|| TransportError::Network(format!("no stub for {}", req.url)))
            })
        }
    }

    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    store.set_server_base_url(&base_url).unwrap();
    store.set_monitoring_mode(MonitoringMode::Radar).unwrap();

    let nafezly_xml = include_str!("../../../fixtures/nafezly/feed.xml");
    let transport = Arc::new(RssStubTransport(Mutex::new(BTreeMap::from([(
        "https://nafezly.com/feed".to_string(),
        HttpResponse {
            status: 200,
            url: "https://nafezly.com/feed".into(),
            headers: BTreeMap::from([
                ("content-type".into(), "text/xml; charset=UTF-8".into()),
                ("etag".into(), "\"local-nf-rss\"".into()),
            ]),
            body: nafezly_xml.to_string(),
        },
    )]))));
    let clock = FakeClock::new(Utc.with_ymd_and_hms(2026, 12, 29, 12, 0, 0).unwrap());
    let sink = RecordingSink::default();
    let engine = DesktopEngine::new(store.clone(), transport, clock, Arc::new(sink));

    // 1. Direct toggle syncs locally and to server in Remote mode.
    let outcome = engine
        .set_platform_listing_source(Platform::Mostaql, ListingSourceMode::RssFallback)
        .await
        .unwrap();
    assert!(matches!(
        outcome,
        radar_desktop::engine::PlatformSyncOutcome::Synced(_)
    ));
    assert_eq!(
        store
            .get_platform_listing_source(Platform::Mostaql)
            .unwrap(),
        ListingSourceMode::RssFallback
    );
    assert_eq!(
        source_puts.lock().unwrap().as_slice(),
        &[("mostaql".to_string(), ListingSourceMode::RssFallback)]
    );

    // 2. Reconciliation pushes mismatched Nafezly mode (and Mostaql vs stale server snapshot).
    source_puts.lock().unwrap().clear();
    store
        .set_platform_listing_source(Platform::Nafezly, ListingSourceMode::RssPrimary)
        .unwrap();
    let reconciled = engine.reconcile_platforms_with_server().await.unwrap();
    assert_eq!(reconciled, 2);
    let recorded = source_puts.lock().unwrap().clone();
    assert!(recorded.contains(&("mostaql".to_string(), ListingSourceMode::RssFallback)));
    assert!(recorded.contains(&("nafezly".to_string(), ListingSourceMode::RssPrimary)));

    // 3. In Local mode, poll_local_scraper_once honors persisted RssPrimary and saves RSS ETag.
    source_puts.lock().unwrap().clear();
    engine.set_monitoring_mode(MonitoringMode::Local).unwrap();
    store
        .set_platform_listing_source(Platform::Nafezly, ListingSourceMode::RssPrimary)
        .unwrap();
    store
        .set_local_scraper_enabled(MonitoringMode::Local, Platform::Nafezly, true)
        .unwrap();
    let inserted = engine
        .poll_local_scraper_once(MonitoringMode::Local, Platform::Nafezly)
        .await
        .unwrap();
    assert_eq!(inserted, 5);
    assert!(source_puts.lock().unwrap().is_empty());
    let h = store
        .get_local_scraper_health(MonitoringMode::Local, Platform::Nafezly)
        .unwrap();
    assert_eq!(h.last_rss_etag.as_deref(), Some("\"local-nf-rss\""));
    assert_eq!(h.last_etag, None);

    server_task.abort();
}

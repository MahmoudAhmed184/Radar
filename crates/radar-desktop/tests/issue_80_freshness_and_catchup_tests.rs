use chrono::{DateTime, Duration as ChronoDuration, TimeZone, Utc};
use radar_core::{
    BoxFuture, Clock, DetailFetchStatus, HealthWarning, HttpRequest, HttpResponse, HttpTransport,
    JobSource, MonitoringMode, NotificationDispatchMode, NotificationPreferences,
    NotificationState, NotificationTraySink, PaginatedCatchUpConfig, Platform, PlatformHealth,
    QuietHoursConfig, ScoreTier, ScrapedJob, TransportError, parser_for,
};
use radar_desktop::engine::DesktopEngine;
use radar_storage::DesktopStore;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::tempdir;

const KHAMSAT_LIST: &str = include_str!("../../../fixtures/khamsat/list.html");
const KHAMSAT_DETAIL: &str = include_str!("../../../fixtures/khamsat/detail.html");
const KAFIIL_DETAIL: &str = include_str!("../../../fixtures/kafiil/detail.html");

struct StaticClock(DateTime<Utc>);
impl Clock for StaticClock {
    fn now_utc(&self) -> DateTime<Utc> {
        self.0
    }
}

struct StubTransport {
    queues: Mutex<HashMap<String, VecDeque<HttpResponse>>>,
    fallback: Mutex<HashMap<String, HttpResponse>>,
    requests: Mutex<Vec<HttpRequest>>,
}

impl StubTransport {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            queues: Mutex::new(HashMap::new()),
            fallback: Mutex::new(HashMap::new()),
            requests: Mutex::new(Vec::new()),
        })
    }

    fn push(&self, url: &str, status: u16, body: &str) {
        self.queues
            .lock()
            .unwrap()
            .entry(url.to_string())
            .or_default()
            .push_back(html_resp(url, status, body));
    }

    fn set_default(&self, url: &str, status: u16, body: &str) {
        self.fallback
            .lock()
            .unwrap()
            .insert(url.to_string(), html_resp(url, status, body));
    }

    fn recorded_requests(&self) -> Vec<HttpRequest> {
        self.requests.lock().unwrap().clone()
    }
}

impl HttpTransport for StubTransport {
    fn get(&self, req: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
        self.requests.lock().unwrap().push(req.clone());
        let queued = self
            .queues
            .lock()
            .unwrap()
            .get_mut(&req.url)
            .and_then(|q| q.pop_front());
        let resp = queued.or_else(|| self.fallback.lock().unwrap().get(&req.url).cloned());
        Box::pin(async move {
            resp.ok_or_else(|| TransportError::Network(format!("no stub for {}", req.url)))
        })
    }
}

fn html_resp(url: &str, status: u16, body: &str) -> HttpResponse {
    let mut headers = BTreeMap::new();
    headers.insert("content-type".into(), "text/html; charset=UTF-8".into());
    HttpResponse {
        status,
        url: url.to_string(),
        headers,
        body: body.to_string(),
    }
}

#[derive(Default)]
struct RecordingSink {
    jobs: Mutex<Vec<String>>,
    summaries: Mutex<Vec<(Platform, usize)>>,
    badges: Mutex<Vec<u32>>,
}

impl NotificationTraySink for RecordingSink {
    fn notify_job(&self, job: &ScrapedJob, _: &[String]) -> Result<(), String> {
        self.jobs.lock().unwrap().push(job.composite_key());
        Ok(())
    }

    fn notify_job_with_quality(
        &self,
        job: &ScrapedJob,
        _: &[String],
        _: ScoreTier,
    ) -> Result<(), String> {
        self.jobs.lock().unwrap().push(job.composite_key());
        Ok(())
    }

    fn notify_job_summary(&self, platform: Platform, count: usize) -> Result<(), String> {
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

    fn set_unread_badge(&self, count: u32) {
        self.badges.lock().unwrap().push(count);
    }
}

fn make_job(
    platform: Platform,
    external_id: &str,
    posted_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> ScrapedJob {
    ScrapedJob {
        platform,
        external_id: external_id.into(),
        title: format!("Job {external_id}"),
        description: "Looking for experienced developer".into(),
        url: format!("https://{}/project/{external_id}", platform.host()),
        budget_min: Some(100.0),
        budget_max: Some(250.0),
        currency: Some("USD".into()),
        budget_raw: Some("$100 - $250".into()),
        category: None,
        skills: vec!["Rust".into()],
        offers_count: Some(1),
        offers_count_is_lower_bound: false,
        project_type: None,
        renew_every: None,
        renew_raw: None,
        duration_raw: None,
        duration_days: Some(5),
        project_status: None,
        client_metrics_json: None,
        attachments_json: None,
        last_activity_at: Some(now),
        agreed_price: None,
        agreed_duration_days: None,
        views_count: None,
        work_started_at: None,
        completed_at: None,
        category_id: None,
        posted_at,
        posted_raw: None,
        scraped_at: now,
    }
}

fn fixture_time() -> DateTime<Utc> {
    // Matches the crawl moment of fixtures/khamsat/list.html (2026-12-12T11:30:00Z):
    // 801895 (5d old), 802065 (2d old), 801978 (4d old) are stale (>24h) despite recent bumps;
    // 802150 (17h old), 802185 (1h old), 802184 (2h old) are fresh (<24h).
    Utc.with_ymd_and_hms(2026, 12, 12, 11, 30, 0).unwrap()
}

fn setup_engine(
    now: DateTime<Utc>,
    transport: Arc<StubTransport>,
) -> (
    tempfile::TempDir,
    DesktopStore,
    Arc<RecordingSink>,
    DesktopEngine,
) {
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    store.set_monitoring_mode(MonitoringMode::Local).unwrap();
    store.set_local_window("00:00", "00:00").unwrap();
    let sink = Arc::new(RecordingSink::default());
    let engine = DesktopEngine::new(
        store.clone(),
        transport,
        Arc::new(StaticClock(now)),
        sink.clone(),
    )
    .with_catchup_config(PaginatedCatchUpConfig {
        max_pages: 3,
        inter_page_delay: Duration::ZERO,
        max_detail_fetches: 15,
    });
    (dir, store, sink, engine)
}

#[test]
fn live_sse_khamsat_freshness_gate_suppresses_bumped_old_requests_and_keeps_missing() {
    let now = fixture_time();
    let (_dir, store, sink, engine) = setup_engine(now, StubTransport::new());

    let stubs = parser_for(Platform::Khamsat).parse_listing(KHAMSAT_LIST);
    assert_eq!(stubs.len(), 6);
    for stub in stubs {
        let job = ScrapedJob::merge(stub, None, now);
        let saved = engine
            .ingest_job_with_mode(
                &job,
                JobSource::Server,
                Some(1),
                NotificationDispatchMode::Live,
            )
            .unwrap()
            .expect("all Khamsat jobs persist in Inbox");
        let expected = if matches!(
            saved.job.external_id.as_str(),
            "801895" | "802065" | "801978"
        ) {
            NotificationState::SuppressedStale
        } else {
            NotificationState::Dispatched
        };
        assert_eq!(
            saved.notification_state, expected,
            "external_id={}",
            saved.job.external_id
        );
    }

    // Missing posted_at must still dispatch normally.
    let missing_ts = make_job(Platform::Khamsat, "900001", None, now);
    let saved_missing = engine
        .ingest_job_with_mode(
            &missing_ts,
            JobSource::Server,
            Some(2),
            NotificationDispatchMode::Live,
        )
        .unwrap()
        .unwrap();
    assert_eq!(
        saved_missing.notification_state,
        NotificationState::Dispatched
    );

    // Exact 24h boundary dispatches; 24h + 1s suppresses as SuppressedStale.
    let boundary_ok = make_job(
        Platform::Khamsat,
        "900002",
        Some(now - ChronoDuration::hours(24)),
        now,
    );
    let boundary_stale = make_job(
        Platform::Khamsat,
        "900003",
        Some(now - ChronoDuration::hours(24) - ChronoDuration::seconds(1)),
        now,
    );
    assert_eq!(
        engine
            .ingest_job_with_mode(
                &boundary_ok,
                JobSource::Server,
                Some(3),
                NotificationDispatchMode::Live
            )
            .unwrap()
            .unwrap()
            .notification_state,
        NotificationState::Dispatched
    );
    assert_eq!(
        engine
            .ingest_job_with_mode(
                &boundary_stale,
                JobSource::Server,
                Some(4),
                NotificationDispatchMode::Live
            )
            .unwrap()
            .unwrap()
            .notification_state,
        NotificationState::SuppressedStale
    );

    // Non-Khamsat listing older than 24h is NOT suppressed.
    let old_mostaql = make_job(
        Platform::Mostaql,
        "900004",
        Some(now - ChronoDuration::days(3)),
        now,
    );
    assert_eq!(
        engine
            .ingest_job_with_mode(
                &old_mostaql,
                JobSource::Server,
                Some(5),
                NotificationDispatchMode::Live
            )
            .unwrap()
            .unwrap()
            .notification_state,
        NotificationState::Dispatched
    );

    assert_eq!(store.unread_inbox_count().unwrap(), 10);
    let mut fired = sink.jobs.lock().unwrap().clone();
    fired.sort();
    assert_eq!(
        fired,
        vec![
            "khamsat:802150",
            "khamsat:802184",
            "khamsat:802185",
            "khamsat:900001",
            "khamsat:900002",
            "mostaql:900004",
        ]
    );
}

#[tokio::test]
async fn local_batch_khamsat_freshness_gate_excludes_stale_from_individual_and_summary_alerts() {
    let now = fixture_time();
    let transport = StubTransport::new();
    transport.push("https://khamsat.com/requests", 200, KHAMSAT_LIST);
    for stub in parser_for(Platform::Khamsat).parse_listing(KHAMSAT_LIST) {
        let detail_html = match stub.posted_raw.as_deref() {
            Some(ts) => KHAMSAT_DETAIL.replace("2026-05-21T21:00:00+03:00", ts),
            None => KHAMSAT_DETAIL.to_string(),
        };
        transport.set_default(&stub.url, 200, &detail_html);
    }

    // 1. Individual notifications (threshold 10 > 3 fresh jobs).
    let (_dir1, store1, sink1, engine1) = setup_engine(now, transport.clone());
    let prefs1 = NotificationPreferences {
        batch_summary_threshold: 10,
        ..NotificationPreferences::default()
    };
    engine1.set_notification_preferences(&prefs1).unwrap();
    let inserted1 = engine1
        .poll_local_scraper_once(MonitoringMode::Local, Platform::Khamsat)
        .await
        .unwrap();
    assert_eq!(inserted1, 6);
    assert_eq!(store1.unread_inbox_count().unwrap(), 6);
    let mut fired1 = sink1.jobs.lock().unwrap().clone();
    fired1.sort();
    assert_eq!(
        fired1,
        vec!["khamsat:802150", "khamsat:802184", "khamsat:802185"]
    );
    assert!(sink1.summaries.lock().unwrap().is_empty());
    for id in ["801895", "802065", "801978"] {
        let j = store1
            .get_job_by_composite_key(Platform::Khamsat, id)
            .unwrap()
            .unwrap();
        assert_eq!(j.notification_state, NotificationState::SuppressedStale);
    }

    // 2. Summary notification (threshold 3): only the 3 fresh jobs are counted, never the 3 stale.
    let transport2 = StubTransport::new();
    transport2.push("https://khamsat.com/requests", 200, KHAMSAT_LIST);
    for stub in parser_for(Platform::Khamsat).parse_listing(KHAMSAT_LIST) {
        let detail_html = match stub.posted_raw.as_deref() {
            Some(ts) => KHAMSAT_DETAIL.replace("2026-05-21T21:00:00+03:00", ts),
            None => KHAMSAT_DETAIL.to_string(),
        };
        transport2.set_default(&stub.url, 200, &detail_html);
    }
    let (_dir2, store2, sink2, engine2) = setup_engine(now, transport2);
    let prefs2 = NotificationPreferences {
        batch_summary_threshold: 3,
        ..NotificationPreferences::default()
    };
    engine2.set_notification_preferences(&prefs2).unwrap();
    let inserted2 = engine2
        .poll_local_scraper_once(MonitoringMode::Local, Platform::Khamsat)
        .await
        .unwrap();
    assert_eq!(inserted2, 6);
    assert_eq!(store2.unread_inbox_count().unwrap(), 6);
    assert!(sink2.jobs.lock().unwrap().is_empty());
    assert_eq!(
        *sink2.summaries.lock().unwrap(),
        vec![(Platform::Khamsat, 3)]
    );
}

#[test]
fn stale_suppression_respects_pause_quiet_mute_and_beats_low_quality_mute() {
    let now = fixture_time();
    let (_dir, store, sink, engine) = setup_engine(now, StubTransport::new());
    let old_ts = now - ChronoDuration::days(3);

    // Enable low-quality mute first; SuppressedStale must still win for an old Khamsat listing.
    let prefs = NotificationPreferences {
        mute_low_quality_alerts: true,
        ..NotificationPreferences::default()
    };
    engine.set_notification_preferences(&prefs).unwrap();
    let low_stale = make_job(Platform::Khamsat, "910001", Some(old_ts), now);
    assert_eq!(
        engine
            .ingest_job_with_mode(
                &low_stale,
                JobSource::Server,
                Some(1),
                NotificationDispatchMode::Live
            )
            .unwrap()
            .unwrap()
            .notification_state,
        NotificationState::SuppressedStale
    );

    // Platform mute takes precedence over stale.
    store
        .set_platform_alerts_muted(Platform::Khamsat, true)
        .unwrap();
    let muted_stale = make_job(Platform::Khamsat, "910002", Some(old_ts), now);
    assert_eq!(
        engine
            .ingest_job_with_mode(
                &muted_stale,
                JobSource::Server,
                Some(2),
                NotificationDispatchMode::Live
            )
            .unwrap()
            .unwrap()
            .notification_state,
        NotificationState::SuppressedPlatformMuted
    );

    // Quiet hours takes precedence over platform mute and stale.
    store
        .update_quiet_hours(&QuietHoursConfig {
            enabled: true,
            start_eet: "00:00".into(),
            end_eet: "00:00".into(),
        })
        .unwrap();
    let quiet_stale = make_job(Platform::Khamsat, "910003", Some(old_ts), now);
    assert_eq!(
        engine
            .ingest_job_with_mode(
                &quiet_stale,
                JobSource::Server,
                Some(3),
                NotificationDispatchMode::Live
            )
            .unwrap()
            .unwrap()
            .notification_state,
        NotificationState::SuppressedQuietHours
    );

    // Global pause takes precedence over everything.
    store.set_alerts_paused(true).unwrap();
    let paused_stale = make_job(Platform::Khamsat, "910004", Some(old_ts), now);
    assert_eq!(
        engine
            .ingest_job_with_mode(
                &paused_stale,
                JobSource::Server,
                Some(4),
                NotificationDispatchMode::Live
            )
            .unwrap()
            .unwrap()
            .notification_state,
        NotificationState::SuppressedPaused
    );

    assert!(sink.jobs.lock().unwrap().is_empty());
}

fn make_kafiil_page(ids: &[u64]) -> String {
    let cards: String = ids
        .iter()
        .map(|id| {
            format!(
                r#"<div class="project-box active"><div class="project-head"><div class="right"><div class="info">
<a href="https://kafiil.com/project/{id}-sample" class="name"><span class="tag">مفتوح</span> مشروع {id}</a>
<div class="down"><span class="text"><i class="far fa-clock"></i> منذ ساعة</span></div>
</div></div><div class="left"><p class="price">$50 - $100</p></div></div>
<div class="collapse"><div class="inner"><p class="info-content">وصف {id}</p></div></div></div>"#
            )
        })
        .collect();
    format!(r#"<!doctype html><html><body><div id="projects">{cards}</div></body></html>"#)
}

#[tokio::test]
async fn local_kafiil_recovery_poll_paginates_caps_details_and_stops_on_known_id() {
    let now = fixture_time();
    let transport = StubTransport::new();
    let p1: Vec<u64> = (7001..=7010).rev().collect();
    let p2: Vec<u64> = (6991..=7000).rev().collect();
    let p3: Vec<u64> = (6981..=6990).rev().collect();
    for (url, ids) in [
        ("https://kafiil.com/projects", &p1),
        ("https://kafiil.com/projects?page=2", &p2),
        ("https://kafiil.com/projects?page=3", &p3),
    ] {
        transport.push(url, 200, &make_kafiil_page(ids));
        for id in ids {
            transport.set_default(
                &format!("https://kafiil.com/project/{id}-sample"),
                200,
                KAFIIL_DETAIL,
            );
        }
    }

    let (_dir, store, _sink, engine) = setup_engine(now, transport.clone());
    // Seed prior health >5m ago so raw elapsed triggers catch-up on startup even though
    // check_outage_gap is false on the first poll of a desktop session.
    let mut prev = PlatformHealth::new(Platform::Kafiil);
    prev.last_success_at = Some(now - ChronoDuration::hours(1));
    store
        .save_local_scraper_health(MonitoringMode::Local, &prev)
        .unwrap();

    let inserted = engine
        .poll_local_scraper_once(MonitoringMode::Local, Platform::Kafiil)
        .await
        .unwrap();
    assert_eq!(inserted, 30);

    let reqs = transport.recorded_requests();
    assert_eq!(
        reqs.iter()
            .filter(|r| r.url.starts_with("https://kafiil.com/projects"))
            .count(),
        3
    );
    assert_eq!(
        reqs.iter().filter(|r| r.url.contains("/project/")).count(),
        15
    );

    let mut ready = 0usize;
    let mut deferred = 0usize;
    for id in 6981..=7010 {
        let dj = store
            .get_job_by_composite_key(Platform::Kafiil, &id.to_string())
            .unwrap()
            .expect("all 30 Kafiil jobs saved in SQLite");
        match dj.detail_status {
            DetailFetchStatus::Ready => ready += 1,
            DetailFetchStatus::Deferred => {
                deferred += 1;
                assert_eq!(
                    dj.detail_error.as_deref(),
                    Some("catch-up detail fetch cap reached")
                );
            }
            other => panic!("unexpected detail_status {other:?} for {id}"),
        }
    }
    assert_eq!(ready, 15);
    assert_eq!(deferred, 15);

    // Subsequent poll after another 1h gap sees known IDs on page 1 -> stops at 1 listing GET.
    let transport2 = StubTransport::new();
    transport2.push("https://kafiil.com/projects", 200, &make_kafiil_page(&p1));
    let engine2 = DesktopEngine::new(
        store.clone(),
        transport2.clone(),
        Arc::new(StaticClock(now + ChronoDuration::hours(1))),
        Arc::new(RecordingSink::default()),
    )
    .with_catchup_config(PaginatedCatchUpConfig {
        max_pages: 3,
        inter_page_delay: Duration::ZERO,
        max_detail_fetches: 15,
    });
    let inserted2 = engine2
        .poll_local_scraper_once(MonitoringMode::Local, Platform::Kafiil)
        .await
        .unwrap();
    assert_eq!(inserted2, 0);
    assert_eq!(transport2.recorded_requests().len(), 1);
}

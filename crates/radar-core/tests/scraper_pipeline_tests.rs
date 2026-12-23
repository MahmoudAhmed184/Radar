use chrono::{DateTime, Duration as ChronoDuration, TimeZone, Utc};
use radar_core::{
    BoxFuture, Clock, HealthStatus, HttpRequest, HttpResponse, HttpTransport, Platform,
    PlatformHealth, ScrapedJob, ScraperEngine, ScraperStore, TransportError, WarningKind,
    is_anti_bot_block, is_within_eet_window, next_jittered_poll_interval, parser_for,
};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};

const MOSTAQL_LIST: &str = include_str!("../../../fixtures/mostaql/list.html");
const MOSTAQL_DETAIL: &str = include_str!("../../../fixtures/mostaql/detail.html");
const KHAMSAT_LIST: &str = include_str!("../../../fixtures/khamsat/list.html");
const KHAMSAT_DETAIL: &str = include_str!("../../../fixtures/khamsat/detail.html");
const NAFEZLY_LIST: &str = include_str!("../../../fixtures/nafezly/list.html");
const NAFEZLY_DETAIL: &str = include_str!("../../../fixtures/nafezly/detail.html");
const KAFIIL_LIST: &str = include_str!("../../../fixtures/kafiil/list.html");
const KAFIIL_DETAIL: &str = include_str!("../../../fixtures/kafiil/detail.html");

struct FakeClock(Mutex<DateTime<Utc>>);
impl FakeClock {
    fn new(dt: DateTime<Utc>) -> Arc<Self> {
        Arc::new(Self(Mutex::new(dt)))
    }
    fn advance(&self, dur: ChronoDuration) {
        *self.0.lock().unwrap() += dur;
    }
}
impl Clock for FakeClock {
    fn now_utc(&self) -> DateTime<Utc> {
        *self.0.lock().unwrap()
    }
}

struct FakeTransport {
    queues: Mutex<HashMap<String, VecDeque<HttpResponse>>>,
    fallback: Mutex<HashMap<String, HttpResponse>>,
    requests: Mutex<Vec<HttpRequest>>,
}
impl FakeTransport {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            queues: Mutex::new(HashMap::new()),
            fallback: Mutex::new(HashMap::new()),
            requests: Mutex::new(Vec::new()),
        })
    }
    fn push_response(&self, url: &str, resp: HttpResponse) {
        self.queues
            .lock()
            .unwrap()
            .entry(url.to_string())
            .or_default()
            .push_back(resp);
    }
    fn set_default(&self, url: &str, resp: HttpResponse) {
        self.fallback.lock().unwrap().insert(url.to_string(), resp);
    }
    fn recorded_requests(&self) -> Vec<HttpRequest> {
        self.requests.lock().unwrap().clone()
    }
}
impl HttpTransport for FakeTransport {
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
            resp.ok_or_else(|| TransportError::Network(format!("no stub response for {}", req.url)))
        })
    }
}

fn html_resp(url: &str, status: u16, body: &str, headers: &[(&str, &str)]) -> HttpResponse {
    let mut map = BTreeMap::new();
    map.insert(
        "content-type".to_string(),
        "text/html; charset=UTF-8".to_string(),
    );
    for (k, v) in headers {
        map.insert(k.to_ascii_lowercase(), (*v).to_string());
    }
    HttpResponse {
        status,
        url: url.to_string(),
        headers: map,
        body: body.to_string(),
    }
}

#[derive(Default)]
struct MemoryScraperStore {
    keys: Mutex<HashSet<(Platform, String)>>,
    jobs: Mutex<Vec<ScrapedJob>>,
    health: Mutex<HashMap<Platform, PlatformHealth>>,
}
impl ScraperStore for MemoryScraperStore {
    fn has_job(&self, platform: Platform, external_id: &str) -> bool {
        self.keys
            .lock()
            .unwrap()
            .contains(&(platform, external_id.to_string()))
    }
    fn insert_job(&self, job: &ScrapedJob) -> Result<bool, String> {
        let mut keys = self.keys.lock().unwrap();
        if keys.insert((job.platform, job.external_id.clone())) {
            self.jobs.lock().unwrap().push(job.clone());
            Ok(true)
        } else {
            Ok(false)
        }
    }
    fn save_health(&self, health: &PlatformHealth) -> Result<(), String> {
        self.health
            .lock()
            .unwrap()
            .insert(health.platform, health.clone());
        Ok(())
    }
}

#[test]
fn all_four_platform_parsers_extract_expected_fields_from_fixtures() {
    let mostaql = parser_for(Platform::Mostaql);
    let m_list = mostaql.parse_listing(MOSTAQL_LIST);
    assert!(
        m_list.len() >= 2,
        "expected >=2 Mostaql listings, got {}",
        m_list.len()
    );
    assert_eq!(m_list[0].external_id, "1293010");
    assert_eq!(m_list[0].offers_count, Some(3));
    let m_detail = mostaql.parse_detail(MOSTAQL_DETAIL);
    assert_eq!(m_detail.budget_min, Some(500.0));
    assert_eq!(m_detail.budget_max, Some(1000.0));
    assert!(m_detail.description.unwrap_or_default().contains("RTL"));

    let khamsat = parser_for(Platform::Khamsat);
    let kh_list = khamsat.parse_listing(KHAMSAT_LIST);
    assert!(
        kh_list.len() >= 3,
        "expected >=3 Khamsat listings, got {}",
        kh_list.len()
    );
    assert_eq!(kh_list[0].external_id, "801895");
    assert_eq!(kh_list[0].budget_min, None);
    assert_eq!(kh_list[0].offers_count, Some(100));
    assert!(kh_list[0].posted_at.is_some());
    let kh_detail = khamsat.parse_detail(KHAMSAT_DETAIL);
    assert_eq!(kh_detail.budget_min, None);
    assert!(
        kh_detail
            .description
            .unwrap_or_default()
            .contains("صفحة خدمة")
    );

    let nafezly = parser_for(Platform::Nafezly);
    let n_list = nafezly.parse_listing(NAFEZLY_LIST);
    // Insecure http:// row 903 must be rejected; only 902 survives.
    assert_eq!(n_list.len(), 1);
    assert_eq!(n_list[0].external_id, "902");
    assert_eq!(n_list[0].budget_min, Some(300.0));
    assert_eq!(n_list[0].budget_max, Some(600.0));
    let n_detail = nafezly.parse_detail(NAFEZLY_DETAIL);
    assert_eq!(n_detail.budget_min, Some(100.0));
    assert_eq!(n_detail.offers_count, Some(5));
    assert!(n_detail.skills.contains(&"TypeScript".to_string()));

    let kafiil = parser_for(Platform::Kafiil);
    let k_list = kafiil.parse_listing(KAFIIL_LIST);
    assert!(
        k_list.len() >= 3,
        "expected >=3 live Kafiil listings, got {}",
        k_list.len()
    );
    assert_eq!(k_list[0].external_id, "26920");
    assert_eq!(k_list[0].budget_min, Some(25.0));
    assert_eq!(k_list[0].budget_max, Some(50.0));
    assert_eq!(k_list[0].offers_count, Some(93));
    assert!(
        !k_list[0].title.contains("مفتوح"),
        "status tag should be stripped from title"
    );
    let k_detail = kafiil.parse_detail(KAFIIL_DETAIL);
    assert_eq!(k_detail.budget_min, Some(25.0));
    assert_eq!(k_detail.budget_max, Some(50.0));
    assert_eq!(
        k_detail.offers_count,
        Some(93),
        "average bid row must not overwrite offers_count"
    );
    assert!(k_detail.description.unwrap_or_default().contains("مترجم"));
    assert!(k_detail.category.is_some());
}

#[tokio::test]
async fn two_stage_fetch_uses_conditional_headers_and_skips_detail_for_seen_jobs() {
    let clock = FakeClock::new(Utc.with_ymd_and_hms(2026, 12, 22, 10, 0, 0).unwrap()); // 12:00 EET
    let transport = FakeTransport::new();
    let store = MemoryScraperStore::default();
    let engine = ScraperEngine::new(transport.clone(), clock.clone());

    let list_url = Platform::Nafezly.listing_url();
    let detail_url = "https://nafezly.com/project/902-mobile-app";

    // Cycle 1: 200 list with ETag + Last-Modified, 200 detail.
    transport.push_response(
        list_url,
        html_resp(
            list_url,
            200,
            NAFEZLY_LIST,
            &[
                ("etag", "\"v1\""),
                ("last-modified", "Tue, 22 Dec 2026 10:00:00 GMT"),
            ],
        ),
    );
    transport.set_default(detail_url, html_resp(detail_url, 200, NAFEZLY_DETAIL, &[]));

    let r1 = engine
        .poll_platform(
            Platform::Nafezly,
            PlatformHealth::new(Platform::Nafezly),
            &store,
            true,
            false,
            "09:00",
            "21:00",
        )
        .await;
    assert_eq!(r1.inserted_jobs.len(), 1);
    assert_eq!(r1.health.status, HealthStatus::Healthy);
    assert_eq!(r1.health.last_etag.as_deref(), Some("\"v1\""));

    // Cycle 2: 304 Not Modified sends conditional headers and fetches 0 details.
    transport.push_response(list_url, html_resp(list_url, 304, "", &[]));
    let r2 = engine
        .poll_platform(
            Platform::Nafezly,
            r1.health.clone(),
            &store,
            true,
            false,
            "09:00",
            "21:00",
        )
        .await;
    assert!(r2.inserted_jobs.is_empty());
    assert_eq!(r2.health.status, HealthStatus::Healthy);

    let reqs = transport.recorded_requests();
    assert_eq!(reqs.len(), 3); // 1 list + 1 detail + 1 conditional list
    assert_eq!(reqs[2].if_none_match.as_deref(), Some("\"v1\""));
    assert_eq!(
        reqs[2].if_modified_since.as_deref(),
        Some("Tue, 22 Dec 2026 10:00:00 GMT")
    );

    // Cycle 3: 200 list with same ID 902 skips Stage 2 detail fetch entirely.
    transport.push_response(list_url, html_resp(list_url, 200, NAFEZLY_LIST, &[]));
    let r3 = engine
        .poll_platform(
            Platform::Nafezly,
            r2.health,
            &store,
            true,
            false,
            "09:00",
            "21:00",
        )
        .await;
    assert!(r3.inserted_jobs.is_empty());
    assert_eq!(transport.recorded_requests().len(), 4); // No extra detail request.
}

#[tokio::test]
async fn three_consecutive_http_blocks_back_off_exponentially_and_emit_warning() {
    let clock = FakeClock::new(Utc.with_ymd_and_hms(2026, 12, 22, 10, 0, 0).unwrap());
    let transport = FakeTransport::new();
    let store = MemoryScraperStore::default();
    let engine = ScraperEngine::new(transport.clone(), clock.clone());
    let url = Platform::Mostaql.listing_url();

    // 1st block: AWS WAF 202 challenge -> 60s backoff, no warning yet.
    transport.push_response(
        url,
        html_resp(url, 202, "", &[("x-amzn-waf-action", "challenge")]),
    );
    let r1 = engine
        .poll_platform(
            Platform::Mostaql,
            PlatformHealth::new(Platform::Mostaql),
            &store,
            true,
            false,
            "09:00",
            "21:00",
        )
        .await;
    assert!(r1.warning.is_none());
    assert_eq!(r1.health.consecutive_http_failures, 1);
    assert_eq!(r1.health.status, HealthStatus::Backoff);

    // Calling before backoff expires skips HTTP completely.
    let skipped = engine
        .poll_platform(
            Platform::Mostaql,
            r1.health.clone(),
            &store,
            true,
            false,
            "09:00",
            "21:00",
        )
        .await;
    assert_eq!(skipped.skipped_reason, Some("backoff"));
    assert_eq!(transport.recorded_requests().len(), 1);

    // 2nd block after 61s: 429 -> 120s backoff, still no warning.
    clock.advance(ChronoDuration::seconds(61));
    transport.push_response(url, html_resp(url, 429, "rate limited", &[]));
    let r2 = engine
        .poll_platform(
            Platform::Mostaql,
            r1.health,
            &store,
            true,
            false,
            "09:00",
            "21:00",
        )
        .await;
    assert!(r2.warning.is_none());
    assert_eq!(r2.health.consecutive_http_failures, 2);

    // 3rd block after 121s: 403 -> emits Scraper Health Warning.
    clock.advance(ChronoDuration::seconds(121));
    transport.push_response(url, html_resp(url, 403, "forbidden", &[]));
    let r3 = engine
        .poll_platform(
            Platform::Mostaql,
            r2.health,
            &store,
            true,
            false,
            "09:00",
            "21:00",
        )
        .await;
    assert_eq!(r3.health.consecutive_http_failures, 3);
    assert_eq!(r3.health.status, HealthStatus::Warning);
    let warning = r3
        .warning
        .expect("expected warning on 3rd consecutive block");
    assert_eq!(warning.kind, WarningKind::ConsecutiveHttpBlocks);
    assert_eq!(warning.platform, Platform::Mostaql);
}

#[tokio::test]
async fn three_consecutive_zero_parse_results_emit_health_warning() {
    let clock = FakeClock::new(Utc.with_ymd_and_hms(2026, 12, 22, 10, 0, 0).unwrap());
    let transport = FakeTransport::new();
    let store = MemoryScraperStore::default();
    let engine = ScraperEngine::new(transport.clone(), clock);
    let url = Platform::Khamsat.listing_url();

    let mut health = PlatformHealth::new(Platform::Khamsat);
    let mut last_warning = None;
    for attempt in 1..=3 {
        transport.push_response(
            url,
            html_resp(url, 200, "<html><body>empty markup</body></html>", &[]),
        );
        let res = engine
            .poll_platform(
                Platform::Khamsat,
                health,
                &store,
                true,
                false,
                "09:00",
                "21:00",
            )
            .await;
        health = res.health;
        last_warning = res.warning;
        if attempt < 3 {
            assert!(last_warning.is_none());
        }
    }
    let warning = last_warning.expect("expected zero-parse warning on 3rd empty parse");
    assert_eq!(warning.kind, WarningKind::ConsecutiveZeroParses);
    assert_eq!(warning.consecutive_count, 3);
}

#[test]
fn schedule_window_handles_daytime_overnight_and_jitter_bounds() {
    // 10:00 UTC == 12:00 EET (inside 09:00-21:00, outside 23:00-07:00)
    let noon_eet = Utc.with_ymd_and_hms(2026, 12, 22, 10, 0, 0).unwrap();
    assert!(is_within_eet_window(noon_eet, "09:00", "21:00"));
    assert!(!is_within_eet_window(noon_eet, "23:00", "07:00"));

    // 22:00 UTC == 00:00 EET (outside 09:00-21:00, inside 23:00-07:00)
    let midnight_eet = Utc.with_ymd_and_hms(2026, 12, 22, 22, 0, 0).unwrap();
    assert!(!is_within_eet_window(midnight_eet, "09:00", "21:00"));
    assert!(is_within_eet_window(midnight_eet, "23:00", "07:00"));

    let mut rng = rand::rng();
    let mut sum = 0.0;
    for _ in 0..500 {
        let secs = next_jittered_poll_interval(&mut rng).as_secs_f64();
        assert!((30.0..=45.0).contains(&secs));
        sum += secs;
    }
    let avg = sum / 500.0;
    assert!(
        (33.5..=37.5).contains(&avg),
        "expected ~35s average, got {avg}"
    );
}

#[test]
fn khamsat_parser_handles_current_requests_layout_and_detail() {
    let listing_html = r##"<!doctype html>
<html lang="ar" dir="rtl"><body>
  <ol class="rows topic-list" id="requests">
    <li class="row-item" id="request-612713">
      <div class="row-body">
        <h3 class="row-name topic-title"><a href="/requests/612713-html-deploy">نشر موقع HTML</a></h3>
        <p class="meta">
          <time datetime="2026-12-23T13:17:34Z">منذ 12 دقيقة</time>
          <a class="keep" href="/requests?category=programming">برمجة وتطوير</a>
          <a class="keep" href="/requests/612713-html-deploy#proposals"><b class="num">15</b> عرضًا</a>
        </p>
      </div>
    </li>
  </ol>
</body></html>"##;

    let detail_html = r##"<!doctype html>
<html lang="ar" dir="rtl"><body>
  <header class="intro topic-head">
    <p class="meta topic-facts">
      <time datetime="2026-12-23T13:17:34Z">منذ 13 دقيقة</time>
      <a href="/requests?category=programming">برمجة وتطوير</a>
      <a href="#proposals"><b class="num">15</b> عرضًا</a>
    </p>
  </header>
  <section class="widget topic-main" aria-label="الطلب">
    <div class="post-text"><p>Short request body for HTML deployment.</p></div>
  </section>
  <section class="widget replies" id="proposals">
    <ol class="notes">
      <li class="note" id="proposal-1">
        <time datetime="2026-12-23T13:19:16Z">منذ 11 دقيقة</time>
        <div class="post-text"><p>Very long freelancer proposal text that must not replace the actual client request body in parsed details.</p></div>
      </li>
    </ol>
  </section>
</body></html>"##;

    let list_resp = html_resp(Platform::Khamsat.listing_url(), 200, listing_html, &[]);
    assert!(!is_anti_bot_block(&list_resp));
    let detail_resp = html_resp(
        "https://khamsat.com/requests/612713-html-deploy",
        200,
        detail_html,
        &[],
    );
    assert!(!is_anti_bot_block(&detail_resp));

    let parser = parser_for(Platform::Khamsat);
    let stubs = parser.parse_listing(listing_html);
    assert_eq!(stubs.len(), 1);
    assert_eq!(stubs[0].external_id, "612713");
    assert_eq!(
        stubs[0].url,
        "https://khamsat.com/requests/612713-html-deploy"
    );
    assert_eq!(stubs[0].category.as_deref(), Some("برمجة وتطوير"));
    assert_eq!(stubs[0].offers_count, Some(15));
    assert!(stubs[0].posted_at.is_some());

    let detail = parser.parse_detail(detail_html);
    assert_eq!(
        detail.description.as_deref(),
        Some("Short request body for HTML deployment.")
    );
    assert_eq!(detail.category.as_deref(), Some("برمجة وتطوير"));
    assert_eq!(detail.offers_count, Some(15));
    assert_eq!(detail.posted_raw.as_deref(), Some("2026-12-23T13:17:34Z"));
}

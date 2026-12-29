use chrono::{DateTime, Duration as ChronoDuration, TimeZone, Utc};
use radar_core::{
    BoxFuture, Clock, HealthStatus, HttpRequest, HttpResponse, HttpTransport, Platform,
    PlatformHealth, ScrapedJob, ScraperEngine, ScraperStore, TransportError, WarningKind,
    is_anti_bot_block, is_within_cairo_window, next_jittered_poll_interval,
    parse_relative_datetime, parser_for,
};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};

const MOSTAQL_LIST: &str = include_str!("../../../fixtures/mostaql/list.html");
const MOSTAQL_DETAIL: &str = include_str!("../../../fixtures/mostaql/detail.html");
const MOSTAQL_DETAIL_RECURRING: &str =
    include_str!("../../../fixtures/mostaql/detail_recurring.html");
const KHAMSAT_LIST: &str = include_str!("../../../fixtures/khamsat/list.html");
const KHAMSAT_DETAIL: &str = include_str!("../../../fixtures/khamsat/detail.html");
const KHAMSAT_DETAIL_CLOSED: &str = include_str!("../../../fixtures/khamsat/detail_closed.html");
const NAFEZLY_LIST: &str = include_str!("../../../fixtures/nafezly/list.html");
const NAFEZLY_DETAIL: &str = include_str!("../../../fixtures/nafezly/detail.html");
const KAFIIL_LIST: &str = include_str!("../../../fixtures/kafiil/list.html");
const KAFIIL_DETAIL: &str = include_str!("../../../fixtures/kafiil/detail.html");
const KAFIIL_DETAIL_COMPLETED: &str =
    include_str!("../../../fixtures/kafiil/detail_completed.html");
const KAFIIL_DETAIL_IN_PROGRESS: &str =
    include_str!("../../../fixtures/kafiil/detail_in_progress.html");
const KAFIIL_DETAIL_CANCELLED: &str =
    include_str!("../../../fixtures/kafiil/detail_cancelled.html");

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
fn cairo_window_handles_daytime_overnight_dst_24h_and_jitter_bounds() {
    use radar_core::resolve_nullable_posted_at;

    // 10:00 UTC == 12:00 Cairo winter time (inside 09:00-21:00, outside 23:00-07:00)
    let noon_cairo = Utc.with_ymd_and_hms(2026, 12, 22, 10, 0, 0).unwrap();
    assert!(is_within_cairo_window(noon_cairo, "09:00", "21:00"));
    assert!(!is_within_cairo_window(noon_cairo, "23:00", "07:00"));

    // 22:00 UTC == 00:00 Cairo winter time (outside 09:00-21:00, inside 23:00-07:00)
    let midnight_cairo = Utc.with_ymd_and_hms(2026, 12, 22, 22, 0, 0).unwrap();
    assert!(!is_within_cairo_window(midnight_cairo, "09:00", "21:00"));
    assert!(is_within_cairo_window(midnight_cairo, "23:00", "07:00"));

    // Winter (EET = UTC+2) vs Summer (EEST = UTC+3) DST transition.
    let winter_utc = Utc.with_ymd_and_hms(2026, 12, 22, 20, 30, 0).unwrap();
    assert!(!is_within_cairo_window(winter_utc, "23:00", "07:00"));
    let summer_utc = Utc.with_ymd_and_hms(2026, 7, 15, 20, 30, 0).unwrap();
    assert!(is_within_cairo_window(summer_utc, "23:00", "07:00"));

    // 00:00–00:00 always spans full 24 hours.
    assert!(is_within_cairo_window(winter_utc, "00:00", "00:00"));
    assert!(is_within_cairo_window(summer_utc, "00:00", "00:00"));

    // Deterministic jitter bounds check (no flaky sample-mean band).
    let mut rng = rand::rng();
    for _ in 0..200 {
        let secs = next_jittered_poll_interval(&mut rng).as_secs_f64();
        assert!((30.0..=45.0).contains(&secs));
    }

    // C6: unparseable posted_at returns None instead of scraped_at.
    assert_eq!(resolve_nullable_posted_at(None, winter_utc), None);
    assert_eq!(resolve_nullable_posted_at(Some("   "), winter_utc), None);
    assert_eq!(
        resolve_nullable_posted_at(Some("unparseable-junk"), winter_utc),
        None
    );
    assert!(resolve_nullable_posted_at(Some("2026-12-22T18:00:00Z"), winter_utc).is_some());
    assert!(resolve_nullable_posted_at(Some("2026-12-22 18:00:00"), winter_utc).is_some());
    assert!(resolve_nullable_posted_at(Some("2026-12-22"), winter_utc).is_some());
    assert!(resolve_nullable_posted_at(Some("2 hours ago"), winter_utc).is_some());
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
    <li class="row-item" id="request-612707">
      <div class="row-body">
        <h3 class="row-name topic-title"><a href="/requests/612707-summary">تلخيص كتب</a></h3>
        <p class="meta">
          <time datetime="2026-12-23T10:45:06Z">منذ ساعتين</time>
          <a class="keep" href="/requests?category=writing">كتابة وترجمة</a>
          <a class="keep" href="/requests/612707-summary#proposals">لا عروض بعد</a>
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

    let zero_offers_detail_html = r##"<!doctype html>
<html lang="ar" dir="rtl"><body>
  <header class="intro topic-head">
    <p class="meta topic-facts">
      <time datetime="2026-12-23T10:45:06Z">منذ ساعتين</time>
      <a href="/requests?category=writing">كتابة وترجمة</a>
      <a href="#proposals">لا عروض بعد</a>
    </p>
  </header>
  <section class="widget topic-main" aria-label="الطلب">
    <div class="post-text"><p>Book summary request.</p></div>
  </section>
</body></html>"##;

    let list_resp = html_resp(Platform::Khamsat.listing_url(), 200, listing_html, &[]);
    assert!(!is_anti_bot_block(&list_resp, Some(Platform::Khamsat)));
    let detail_resp = html_resp(
        "https://khamsat.com/requests/612713-html-deploy",
        200,
        detail_html,
        &[],
    );
    assert!(!is_anti_bot_block(&detail_resp, Some(Platform::Khamsat)));

    let parser = parser_for(Platform::Khamsat);
    let stubs = parser.parse_listing(listing_html);
    assert_eq!(stubs.len(), 2);
    assert_eq!(stubs[0].external_id, "612713");
    assert_eq!(
        stubs[0].url,
        "https://khamsat.com/requests/612713-html-deploy"
    );
    assert_eq!(stubs[0].category.as_deref(), Some("برمجة وتطوير"));
    assert_eq!(stubs[0].offers_count, Some(15));
    assert!(stubs[0].posted_at.is_some());
    assert_eq!(stubs[1].external_id, "612707");
    assert_eq!(stubs[1].offers_count, Some(0));

    let detail = parser.parse_detail(detail_html);
    assert_eq!(
        detail.description.as_deref(),
        Some("Short request body for HTML deployment.")
    );
    assert_eq!(detail.category.as_deref(), Some("برمجة وتطوير"));
    assert_eq!(detail.offers_count, Some(15));
    assert_eq!(detail.posted_raw.as_deref(), Some("2026-12-23T13:17:34Z"));

    let zero_detail = parser.parse_detail(zero_offers_detail_html);
    assert_eq!(zero_detail.offers_count, Some(0));
    assert_eq!(zero_detail.category.as_deref(), Some("كتابة وترجمة"));
}

#[test]
fn mostaql_parser_extracts_breadcrumb_category_and_handles_live_detail_markers() {
    let detail_html = r#"<!doctype html>
<html lang="ar" dir="rtl"><body>
  <ol class="breadcrumb">
    <li class="breadcrumb-item"><a href="https://mostaql.com">الرئيسية</a></li>
    <li class="breadcrumb-item" data-index="1"><a href="https://mostaql.com/projects"><bdi>المشاريع</bdi></a></li>
    <li class="breadcrumb-item" data-index="2"><a href="https://mostaql.com/projects/training"><bdi>تدريب وتعليم عن بعد</bdi></a></li>
  </ol>
  <div id="projectDetailsTab">
    <p>نحتاج إلى معلم لغة إنجليزية لإنشاء نظام تعليمي متكامل.</p>
    <p>يشمل شرح القواعد والمحادثة.</p>
  </div>
  <div id="project-meta-panel">
    <div class="meta-rows">
      <div class="meta-row">
        <div class="meta-label">تاريخ النشر</div>
        <div class="meta-value"><time datetime="2026-12-23 12:12:26" itemprop="datePublished">منذ ساعتين</time></div>
      </div>
      <div class="meta-row">
        <div class="meta-label">الميزانية</div>
        <div class="meta-value"><span data-type="project-budget_range"><span dir="rtl">$500.00</span></span></div>
      </div>
    </div>
    <ul class="skills text-zeta list-tags">
      <li class="skills__item"><a href="https://mostaql.com/projects/skill/english" class="tag"><bdi>اللغة الإنجليزية</bdi></a></li>
      <li class="skills__item"><a href="https://mostaql.com/projects/skill/training" class="tag"><bdi>تدريب عن بعد</bdi></a></li>
    </ul>
  </div>
  <!-- /cdn-cgi/challenge-platform/passive-marker -->
</body></html>"#;

    let detail_resp = html_resp(
        "https://mostaql.com/project/1300491-english-teacher",
        200,
        detail_html,
        &[],
    );
    assert!(!is_anti_bot_block(&detail_resp, Some(Platform::Mostaql)));

    let detail = parser_for(Platform::Mostaql).parse_detail(detail_html);
    assert_eq!(
        detail.description.as_deref(),
        Some(
            "نحتاج إلى معلم لغة إنجليزية لإنشاء نظام تعليمي متكامل.\n\nيشمل شرح القواعد والمحادثة."
        )
    );
    assert_eq!(detail.budget_min, Some(500.0));
    assert_eq!(detail.budget_max, Some(500.0));
    assert_eq!(detail.currency.as_deref(), Some("USD"));
    assert_eq!(detail.category.as_deref(), Some("تدريب وتعليم عن بعد"));
    assert_eq!(
        detail.skills,
        vec!["اللغة الإنجليزية".to_string(), "تدريب عن بعد".to_string()]
    );
    assert!(detail.posted_at.is_some());
}

#[test]
fn kafiil_detail_ignores_passive_cloudflare_script_and_extracts_all_fields() {
    let detail_html = r#"<!doctype html>
<html lang="ar" dir="rtl"><body>
  <div class="down">
    <span class="text"><a href="https://kafiil.com/projects?category_id=200" class="black-anchor">برمجة, تطوير المواقع و التطبيقات</a></span>
    <span class="text" title="2026-12-22 19:42:28"><i class="fas fa-clock"></i> منذ 18 ساعة</span>
  </div>
  <div class="block">
    <div class="block-head"><p class="title">تفاصيل المشروع</p></div>
    <div class="has-padding"><p>مطلوب شراء وتركيب كود جاهز لتطبيق أندرويد دردشة فيديو عشوائية.</p></div>
  </div>
  <div class="block">
    <div class="block-head"><p class="title">عروض</p></div>
    <div class="has-padding"><p>قرأت تفاصيل المشروع بعناية وأنا جاهز للتنفيذ.</p></div>
  </div>
  <div class="block collapse-block">
    <div class="block-head"><p class="title">معلومات المشروع</p></div>
    <div class="block-body">
      <table class="info-table">
        <tr><td>تاريخ النشر</td><td>2026-12-22</td></tr>
        <tr><td>الميزانية</td><td>$50 - $100</td></tr>
        <tr><td>عدد العروض</td><td>15</td></tr>
        <tr><td>متوسط العروض</td><td>$90.27</td></tr>
      </table>
    </div>
  </div>
  <div class="hashtags">
    <a href="https://kafiil.com/projects?tags=1" class="hashtag">Android</a>
    <a href="https://kafiil.com/projects?tags=2" class="hashtag">Flutter</a>
  </div>
  <!-- /cdn-cgi/challenge-platform/scripts/jsd/main.js -->
</body></html>"#;

    let detail_resp = html_resp(
        "https://kafiil.com/project/26971-android-video-chat",
        200,
        detail_html,
        &[],
    );
    assert!(!is_anti_bot_block(&detail_resp, Some(Platform::Kafiil)));

    let detail = parser_for(Platform::Kafiil).parse_detail(detail_html);
    assert_eq!(
        detail.description.as_deref(),
        Some("مطلوب شراء وتركيب كود جاهز لتطبيق أندرويد دردشة فيديو عشوائية.")
    );
    assert_eq!(detail.budget_min, Some(50.0));
    assert_eq!(detail.budget_max, Some(100.0));
    assert_eq!(detail.currency.as_deref(), Some("USD"));
    assert_eq!(detail.offers_count, Some(15));
    assert_eq!(
        detail.category.as_deref(),
        Some("برمجة, تطوير المواقع و التطبيقات")
    );
    assert_eq!(
        detail.skills,
        vec!["Android".to_string(), "Flutter".to_string()]
    );
    assert!(detail.posted_at.is_some());
    assert_eq!(detail.posted_raw.as_deref(), Some("2026-12-22 19:42:28"));
}

#[test]
fn nafezly_detail_extracts_category_and_date_from_json_ld() {
    let detail_html = r#"<!doctype html>
<html lang="ar" dir="rtl"><body>
  <section class="main-nafez-box-styles">
    <div class="mb-1">تفاصيل المشروع</div>
    <h2 class="naskh">تنظيف ومعالجة بيانات Excel مع تقرير جودة البيانات.</h2>
  </section>
  <section class="main-nafez-box-styles">
    <div class="mb-1">بطاقة المشروع</div>
    <div class="col-12 row"><div>تاريخ النشر</div><div>منذ 5 ساعات</div></div>
    <div class="col-12 row"><div>الميزانية</div><div>10 - 25 $</div></div>
    <div class="col-12 row"><div>عدد المتقدمين</div><div>198</div></div>
  </section>
  <a class="tag-class" href="/projects/skill/excel">Microsoft Excel</a>
  <a class="tag-class" href="/projects/skill/python">بايثون</a>
  <script type="application/ld+json">
  {
    "@context": "https://schema.org",
    "@type": "JobPosting",
    "datePosted": "
    2026 - 12 - 23 ",
    "description": "line one
line two",
    "industry": "أعمال وخدمات استشارية وإدارية"
  }
  </script>
  <script type="application/ld+json">
  {
    "@context": "http://schema.org/",
    "@type": "BreadcrumbList",
    "itemListElement": [
      {"@type": "ListItem", "position": 1, "name": "الرئيسية", "item": "https://nafezly.com"},
      {"@type": "ListItem", "position": 2, "name": "المشاريع", "item": "https://nafezly.com/projects"},
      {"@type": "ListItem", "position": 3, "name": "أعمال وخدمات استشارية وإدارية", "item": "https://nafezly.com/projects?specialize=business"}
    ]
  }
  </script>
</body></html>"#;

    let detail = parser_for(Platform::Nafezly).parse_detail(detail_html);
    assert_eq!(
        detail.description.as_deref(),
        Some("تنظيف ومعالجة بيانات Excel مع تقرير جودة البيانات.")
    );
    assert_eq!(detail.budget_min, Some(10.0));
    assert_eq!(detail.budget_max, Some(25.0));
    assert_eq!(detail.currency.as_deref(), Some("USD"));
    assert_eq!(detail.offers_count, Some(198));
    assert_eq!(
        detail.category.as_deref(),
        Some("أعمال وخدمات استشارية وإدارية")
    );
    assert_eq!(
        detail.skills,
        vec!["Microsoft Excel".to_string(), "بايثون".to_string()]
    );
    assert_eq!(
        detail.posted_at,
        Some(Utc.with_ymd_and_hms(2026, 12, 23, 0, 0, 0).unwrap())
    );
    assert_eq!(detail.posted_raw.as_deref(), Some("منذ 5 ساعات"));
}

#[test]
fn parse_relative_datetime_supports_arabic_english_and_rejects_non_relative_strings() {
    let reference = Utc.with_ymd_and_hms(2026, 12, 23, 15, 0, 0).unwrap();

    let cases = [
        ("منذ 24 ثانية", 24),
        ("منذ ٢٤ ثانية", 24),
        ("منذ ۲۴ ثانية", 24),
        ("منذ ثانية", 1),
        ("منذ ثانيتين", 2),
        ("منذ 5 ثوانٍ", 5),
        ("منذ دقيقة", 60),
        ("منذ دقيقتين", 120),
        ("منذ 12 دقيقة", 12 * 60),
        ("منذ ربع ساعة", 15 * 60),
        ("منذ ثلث ساعة", 20 * 60),
        ("منذ نصف ساعة", 30 * 60),
        ("منذ ساعة إلا ربع", 45 * 60),
        ("منذ ساعة", 3_600),
        ("منذ ساعتين", 2 * 3_600),
        ("منذ ساعة ونصف", 5_400),
        ("منذ 5 ساعات", 5 * 3_600),
        ("منذ يوم", 86_400),
        ("منذ يومين", 2 * 86_400),
        ("منذ يومين و3 ساعات", 2 * 86_400 + 3 * 3_600),
        ("منذ 3 أيام", 3 * 86_400),
        ("منذ أسبوع", 7 * 86_400),
        ("منذ أسبوعين", 14 * 86_400),
        ("منذ 3 أسابيع", 21 * 86_400),
        ("منذ شهر", 30 * 86_400),
        ("منذ شهرين", 60 * 86_400),
        ("منذ 4 أشهر", 120 * 86_400),
        ("منذ سنة", 365 * 86_400),
        ("منذ سنتين", 730 * 86_400),
        ("منذ عام", 365 * 86_400),
        ("منذ عامين", 730 * 86_400),
        ("الآن", 0),
        ("منذ قليل", 0),
        ("منذ لحظات", 0),
        ("أمس", 86_400),
        ("just now", 0),
        ("now", 0),
        ("24s ago", 24),
        ("18 min ago", 18 * 60),
        ("a minute ago", 60),
        ("an hour ago", 3_600),
        ("1 hr ago", 3_600),
        ("1 hr, 20 min ago", 4_800),
        ("3 hrs ago", 3 * 3_600),
        ("about 2 hours ago", 2 * 3_600),
        ("2 days ago", 2 * 86_400),
        ("yesterday", 86_400),
        ("1 mo ago", 30 * 86_400),
        ("2 months ago", 60 * 86_400),
        ("1 yr ago", 365 * 86_400),
    ];

    for (input, expected_secs) in cases {
        assert_eq!(
            parse_relative_datetime(input, reference),
            Some(reference - ChronoDuration::seconds(expected_secs)),
            "failed parsing relative time '{input}'"
        );
    }

    for invalid in [
        "",
        "   ",
        "10 أيام",
        "5 days",
        "22 مايو 2026",
        "2026-12-23",
        "منذ 999999999999 سنة",
        "منذ 5 دنانير",
        "2 monthsx ago",
        "منذ 5 ساعات عمل",
        "منذ ",
        "ago",
    ] {
        assert_eq!(
            parse_relative_datetime(invalid, reference),
            None,
            "expected None for non-relative input '{invalid}'"
        );
    }
}

#[test]
fn scraped_job_merge_resolves_relative_times_prefers_relative_over_date_only_and_falls_back() {
    let scraped_at = Utc.with_ymd_and_hms(2026, 12, 23, 15, 0, 30).unwrap();

    // 1. Nafezly listing-only relative string -> exact UTC offset from scrape time.
    let nafezly_html = r#"<!doctype html><html lang="ar" dir="rtl"><body>
      <section class="project-box">
        <a class="text-truncate" href="/project/777-gmail">مشروع تجريبي</a>
        <span class="kufi">10 - 25 $</span>
        <span class="kufi">0 عروض</span>
        <span class="kufi">منذ 24 ثانية</span>
      </section>
    </body></html>"#;
    let stub = parser_for(Platform::Nafezly)
        .parse_listing(nafezly_html)
        .into_iter()
        .next()
        .unwrap();
    let merged = ScrapedJob::merge(stub.clone(), None, scraped_at);
    assert_eq!(
        merged.posted_at,
        Some(scraped_at - ChronoDuration::seconds(24))
    );

    // 2. Nafezly detail with JSON-LD date-only (00:00:00Z) + relative string prefers relative.
    let nafezly_detail_html = r#"<!doctype html><html lang="ar" dir="rtl"><body>
      <section class="main-nafez-box-styles">
        <div class="mb-1">بطاقة المشروع</div>
        <div class="col-12 row"><div>تاريخ النشر</div><div>منذ 5 ساعات</div></div>
      </section>
      <script type="application/ld+json">
      {"@context":"https://schema.org","@type":"JobPosting","datePosted":"2026-12-23"}
      </script>
    </body></html>"#;
    let detail = parser_for(Platform::Nafezly).parse_detail(nafezly_detail_html);
    let merged_with_detail = ScrapedJob::merge(stub.clone(), Some(detail), scraped_at);
    assert_eq!(
        merged_with_detail.posted_at,
        Some(scraped_at - ChronoDuration::hours(5))
    );

    // 3. Unparseable detail date with parseable stub relative time uses stub offset.
    let bad_detail = radar_core::JobDetailData {
        posted_raw: Some("22 مايو 2026".to_string()),
        ..Default::default()
    };
    let merged_stub_rel = ScrapedJob::merge(stub, Some(bad_detail), scraped_at);
    assert_eq!(
        merged_stub_rel.posted_at,
        Some(scraped_at - ChronoDuration::seconds(24))
    );

    // 4. Completely unparseable string leaves posted_at as None (never substitutes scraped_at, C6).
    let unparseable_stub = radar_core::ListingStub {
        platform: Platform::Nafezly,
        external_id: "778".into(),
        title: "Fallback test".into(),
        url: "https://nafezly.com/project/778".into(),
        excerpt: None,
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
        is_pinned: false,
        posted_at: None,
        posted_raw: Some("تاريخ غير معروف".into()),
    };
    let merged_unparseable = ScrapedJob::merge(unparseable_stub, None, scraped_at);
    assert_eq!(merged_unparseable.posted_at, None);
    assert_eq!(
        merged_unparseable.posted_raw.as_deref(),
        Some("تاريخ غير معروف")
    );

    // 5. Mostaql full UTC timestamp is preserved verbatim.
    let mostaql_html = r#"<table><tr class="project-row"><td>
      <h2><a href="https://mostaql.com/project/555-inv">نظام مخزون</a></h2>
      <ul class="list-meta-items">
        <li><time datetime="2026-12-23 11:02:30">منذ 4 ساعات</time></li>
      </ul>
    </td></tr></table>"#;
    let m_stub = parser_for(Platform::Mostaql)
        .parse_listing(mostaql_html)
        .into_iter()
        .next()
        .unwrap();
    let m_job = ScrapedJob::merge(m_stub, None, scraped_at);
    assert_eq!(
        m_job.posted_at,
        Some(Utc.with_ymd_and_hms(2026, 12, 23, 11, 2, 30).unwrap())
    );
}

#[test]
fn parsers_extract_contract_types_status_duration_and_client_metrics() {
    use radar_core::{ClientMetrics, MetricValue, ProjectStatus, ProjectType, RenewalPeriod};

    // Mostaql base fixture: duration, status, and client metrics.
    let m_detail = parser_for(Platform::Mostaql).parse_detail(MOSTAQL_DETAIL);
    assert_eq!(m_detail.duration_raw.as_deref(), Some("15 يوم"));
    assert_eq!(m_detail.duration_days, Some(15));
    assert_eq!(m_detail.project_status, Some(ProjectStatus::Open));
    assert_eq!(m_detail.project_type, None); // unrecognized markup stays None
    let m_metrics = ClientMetrics::from_json_str(m_detail.client_metrics_json.as_deref().unwrap())
        .expect("valid client_metrics_json");
    assert_eq!(m_metrics.hiring_rate, MetricValue::Value(87.0));
    assert_eq!(m_metrics.ongoing_communications, MetricValue::Value(3));
    assert_eq!(m_metrics.client_joined.as_deref(), Some("1 يناير 2025"));
    assert_eq!(m_metrics.open_projects, MetricValue::Missing);

    // Mostaql recurring contract variants (week, month, quarter) & fixed.
    for (type_label, renew_label, want_type, want_period) in [
        ("مبلغ ثابت", "", ProjectType::Fixed, None),
        (
            "عقد متكرر",
            "كل أسبوع",
            ProjectType::Recurring,
            Some(RenewalPeriod::Week),
        ),
        (
            "عقد متكرر",
            "شهرياً",
            ProjectType::Recurring,
            Some(RenewalPeriod::Month),
        ),
        (
            "عقد متكرر",
            "كل 3 أشهر",
            ProjectType::Recurring,
            Some(RenewalPeriod::Quarter),
        ),
    ] {
        let renew_row = if renew_label.is_empty() {
            String::new()
        } else {
            format!(
                r#"<div class="meta-row"><span class="meta-label">يتجدد كل</span><span class="meta-value">{renew_label}</span></div>"#
            )
        };
        let html = format!(
            r#"<!doctype html><html lang="ar" dir="rtl"><body>
              <div id="project-meta-panel">
                <div class="meta-row"><span class="meta-label">نوع المشروع</span><span class="meta-value">{type_label}</span></div>
                {renew_row}
                <div class="meta-row"><span class="meta-label">الميزانية</span><span class="meta-value">$250</span></div>
                <div class="meta-row"><span class="meta-label">معدل التوظيف</span><span class="meta-value">لم يحسب بعد</span></div>
              </div>
            </body></html>"#
        );
        let d = parser_for(Platform::Mostaql).parse_detail(&html);
        assert_eq!(d.project_type, Some(want_type));
        assert_eq!(d.renew_every, want_period);
        let metrics = ClientMetrics::from_json_str(d.client_metrics_json.as_deref().unwrap())
            .expect("client metrics");
        assert_eq!(metrics.hiring_rate, MetricValue::NotCalculated);
    }

    // Kafiil Stage 1 status tags & Stage 2 duration + avg_offer_amount; project_type stays None.
    let k_list = parser_for(Platform::Kafiil).parse_listing(KAFIIL_LIST);
    assert_eq!(k_list[0].project_status, Some(ProjectStatus::Open));
    assert!(
        k_list
            .iter()
            .any(|s| s.project_status == Some(ProjectStatus::Completed))
    );
    assert!(k_list.iter().all(|s| s.project_type.is_none()));
    let k_detail = parser_for(Platform::Kafiil).parse_detail(KAFIIL_DETAIL);
    assert_eq!(k_detail.duration_raw.as_deref(), Some("يوم"));
    assert_eq!(k_detail.duration_days, Some(1));
    assert_eq!(k_detail.project_type, None);
    let k_metrics = ClientMetrics::from_json_str(k_detail.client_metrics_json.as_deref().unwrap())
        .expect("kafiil metrics");
    assert_eq!(k_metrics.avg_offer_amount, MetricValue::Value(37.85));

    // Nafezly Stage 2 status, duration, and client_name; project_type stays None.
    let n_detail = parser_for(Platform::Nafezly).parse_detail(NAFEZLY_DETAIL);
    assert_eq!(n_detail.project_status, Some(ProjectStatus::Open));
    assert_eq!(n_detail.duration_raw.as_deref(), Some("7 أيام"));
    assert_eq!(n_detail.duration_days, Some(7));
    assert_eq!(n_detail.project_type, None);
    let n_metrics = ClientMetrics::from_json_str(n_detail.client_metrics_json.as_deref().unwrap())
        .expect("nafezly metrics");
    assert_eq!(n_metrics.client_name.as_deref(), Some("عميل نفذلي"));

    // Khamsat Stage 2 client_name; project_type stays None.
    let kh_detail = parser_for(Platform::Khamsat).parse_detail(KHAMSAT_DETAIL);
    assert_eq!(kh_detail.project_type, None);
    let kh_metrics =
        ClientMetrics::from_json_str(kh_detail.client_metrics_json.as_deref().unwrap())
            .expect("khamsat metrics");
    assert_eq!(kh_metrics.client_name.as_deref(), Some("عميل خمسات"));

    // Live-captured sanitized Mostaql recurring contract (`عقد متجدد`, `يتجدد كل: شهر`, `مالك`).
    let m_rec = parser_for(Platform::Mostaql).parse_detail(MOSTAQL_DETAIL_RECURRING);
    assert_eq!(m_rec.project_type, Some(ProjectType::Recurring));
    assert_eq!(m_rec.renew_every, Some(RenewalPeriod::Month));
    assert_eq!(m_rec.renew_raw.as_deref(), Some("شهر"));
    assert_eq!(m_rec.budget_min, Some(100.0));
    assert_eq!(m_rec.budget_max, Some(100.0));
    assert_eq!(m_rec.budget_raw.as_deref(), Some("$100.00"));
    assert_eq!(m_rec.project_status, Some(ProjectStatus::Open));
    let m_rec_metrics = ClientMetrics::from_json_str(m_rec.client_metrics_json.as_deref().unwrap())
        .expect("mostaql recurring metrics");
    assert_eq!(m_rec_metrics.client_name.as_deref(), Some("عميل تجريبي"));
    assert_eq!(m_rec_metrics.client_type.as_deref(), Some("مالك"));

    // Live-captured sanitized Kafiil completed detail page (no tag badge; `إكتمل فى` row).
    let k_done = parser_for(Platform::Kafiil).parse_detail(KAFIIL_DETAIL_COMPLETED);
    assert_eq!(k_done.project_status, Some(ProjectStatus::Completed));
    assert_eq!(k_done.duration_days, Some(1));
    assert_eq!(k_done.offers_count, Some(22));
    assert_eq!(k_done.project_type, None);
    let k_done_metrics =
        ClientMetrics::from_json_str(k_done.client_metrics_json.as_deref().unwrap())
            .expect("kafiil completed metrics");
    assert_eq!(k_done_metrics.client_name, None);
    assert_eq!(k_done_metrics.project_status_raw.as_deref(), Some("مكتمل"));
    assert_eq!(k_done_metrics.avg_offer_amount, MetricValue::Value(31.64));

    // Live Nafezly owner card link (`data-profile-role="owner"`) ignores nav `/u/` links.
    let n_owner_html = r#"<!doctype html><html lang="ar" dir="rtl"><body>
      <a href="/u/my-profile">حسابي الشخصي</a>
      <section class="main-nafez-box-styles">
        <div class="mb-1">بطاقة المشروع</div>
        <div class="col-12 row"><div>حالة المشروع</div><div>مفتوح</div></div>
        <div class="col-12 row"><div>المدة المتاحة</div><div>1 أيام</div></div>
        <a href="javascript:void(0)" data-profile-role="owner"><img alt="Client"></a>
        <a href="javascript:void(0)" data-profile-role="owner">صاحب المشروع التجريبي</a>
      </section>
    </body></html>"#;
    let n_owner = parser_for(Platform::Nafezly).parse_detail(n_owner_html);
    assert_eq!(n_owner.duration_days, Some(1));
    let n_owner_metrics =
        ClientMetrics::from_json_str(n_owner.client_metrics_json.as_deref().unwrap())
            .expect("nafezly owner metrics");
    assert_eq!(
        n_owner_metrics.client_name.as_deref(),
        Some("صاحب المشروع التجريبي")
    );

    // Live-captured sanitized Kafiil in-progress detail page (`تم بدأ العمل` without `إكتمل فى`).
    let k_prog = parser_for(Platform::Kafiil).parse_detail(KAFIIL_DETAIL_IN_PROGRESS);
    assert_eq!(k_prog.project_status, Some(ProjectStatus::InProgress));
    assert_eq!(k_prog.duration_days, Some(2));
    assert_eq!(k_prog.offers_count, Some(15));

    // Live-captured sanitized Khamsat closed detail page (`p.topic-facts span.row-label` = `مغلق`,
    // `p.topic-facts a.user-link` avoids logged-in header nav `/user/` link).
    let kh_closed = parser_for(Platform::Khamsat).parse_detail(KHAMSAT_DETAIL_CLOSED);
    assert_eq!(kh_closed.project_status, Some(ProjectStatus::Closed));
    assert_eq!(kh_closed.offers_count, Some(16));
    let kh_closed_metrics =
        ClientMetrics::from_json_str(kh_closed.client_metrics_json.as_deref().unwrap())
            .expect("khamsat closed metrics");
    assert_eq!(
        kh_closed_metrics.client_name.as_deref(),
        Some("عميل خمسات التجريبي")
    );
    assert_eq!(
        kh_closed_metrics.project_status_raw.as_deref(),
        Some("مغلق")
    );

    // Mostaql live `مُغلق` (with dammah diacritic) and `label-prj-completed` (`مكتمل`).
    let m_closed = parser_for(Platform::Mostaql).parse_detail(
        r#"<div id="project-meta-panel"><div class="meta-row"><div class="meta-label">حالة المشروع</div><div class="meta-value"><bdi class="label label-prj-closed">مُغلق</bdi></div></div></div>"#,
    );
    assert_eq!(m_closed.project_status, Some(ProjectStatus::Closed));
    let m_done = parser_for(Platform::Mostaql).parse_detail(
        r#"<div id="project-meta-panel"><div class="meta-row"><div class="meta-label">حالة المشروع</div><div class="meta-value"><bdi class="label label-prj-completed">مكتمل</bdi></div></div></div>"#,
    );
    assert_eq!(m_done.project_status, Some(ProjectStatus::Completed));

    // Live Mostaql `project/create` `#project__duration_cycle` options (`أسبوع`, `شهر`, `3 أشهر`).
    for (label, expected) in [
        ("أسبوع", RenewalPeriod::Week),
        ("شهر", RenewalPeriod::Month),
        ("3 أشهر", RenewalPeriod::Quarter),
    ] {
        assert_eq!(radar_core::parse_renewal_period(label), Some(expected));
    }

    // Live-captured sanitized Kafiil cancelled detail page (`.steps .step.current.closed` = `تم الإلغاء`,
    // and `صاحب المشروع` block owner link ignoring user dropdown and bidder rows).
    let k_cancel = parser_for(Platform::Kafiil).parse_detail(KAFIIL_DETAIL_CANCELLED);
    assert_eq!(k_cancel.project_status, Some(ProjectStatus::Closed));
    assert_eq!(k_cancel.duration_days, Some(2));
    assert_eq!(k_cancel.offers_count, Some(10));
    let k_cancel_metrics =
        ClientMetrics::from_json_str(k_cancel.client_metrics_json.as_deref().unwrap())
            .expect("kafiil cancelled metrics");
    assert_eq!(
        k_cancel_metrics.client_name.as_deref(),
        Some("عميل كفيل التجريبي")
    );
    assert_eq!(
        k_cancel_metrics.project_status_raw.as_deref(),
        Some("تم الإلغاء")
    );

    // Mostaql CSS `.label-prj-processing`, `.label-prj-canceled`, `.label-prj-private` `<bdi>` badges.
    for (cls, label, want) in [
        (
            "label label-prj-processing",
            "قيد التنفيذ",
            ProjectStatus::InProgress,
        ),
        ("label label-prj-canceled", "ملغي", ProjectStatus::Closed),
        ("label label-prj-private", "خاص", ProjectStatus::Unknown),
    ] {
        let html =
            format!(r#"<div id="project-meta-panel"><bdi class="{cls}">{label}</bdi></div>"#);
        assert_eq!(
            parser_for(Platform::Mostaql)
                .parse_detail(&html)
                .project_status,
            Some(want),
            "mostaql badge {cls} / {label}"
        );
    }
}

#[test]
fn cairo_dst_gap_and_fold_resolve_safely_without_panic() {
    use chrono::{NaiveDate, NaiveTime};
    use radar_core::{next_cairo_window_start_utc, resolve_cairo_local_datetime};

    // Egypt spring-forward DST gap (last Friday of April 2026: 2026-04-24 00:00 -> 01:00 EEST).
    let gap_date = NaiveDate::from_ymd_opt(2026, 4, 24).unwrap();
    let midnight = NaiveTime::from_hms_opt(0, 0, 0).unwrap();
    let gap_utc = resolve_cairo_local_datetime(gap_date, midnight)
        .expect("gap should resolve to first valid instant");
    // 01:00 EEST (UTC+3) == 2026-04-23T22:00:00Z
    assert_eq!(
        gap_utc,
        Utc.with_ymd_and_hms(2026, 4, 23, 22, 0, 0).unwrap()
    );

    // Egypt fall-back DST fold (last Thursday of October 2026: 2026-10-29 23:30 happens twice).
    let fold_date = NaiveDate::from_ymd_opt(2026, 10, 29).unwrap();
    let fold_time = NaiveTime::from_hms_opt(23, 30, 0).unwrap();
    let fold_utc = resolve_cairo_local_datetime(fold_date, fold_time)
        .expect("fold should resolve to earliest instant");
    // Earliest 23:30 is EEST (UTC+3) == 20:30 UTC
    assert_eq!(
        fold_utc,
        Utc.with_ymd_and_hms(2026, 10, 29, 20, 30, 0).unwrap()
    );

    // next_cairo_window_start_utc from outside 09:00-21:00 winter Cairo time.
    let before_open = Utc.with_ymd_and_hms(2026, 12, 22, 5, 0, 0).unwrap(); // 07:00 EET
    assert_eq!(
        next_cairo_window_start_utc(before_open, "09:00", "21:00"),
        Some(Utc.with_ymd_and_hms(2026, 12, 22, 7, 0, 0).unwrap())
    );
    // Already inside returns now_utc.
    let inside = Utc.with_ymd_and_hms(2026, 12, 22, 10, 0, 0).unwrap(); // 12:00 EET
    assert_eq!(
        next_cairo_window_start_utc(inside, "09:00", "21:00"),
        Some(inside)
    );
}

fn make_mostaql_listing_html(ids: &[u64]) -> String {
    let rows: String = ids
        .iter()
        .map(|id| {
            format!(
                r#"<tr class="project-row">
                    <td class="details-td">
                        <h2 class="mrg--bt-reset"><a href="https://mostaql.com/project/{id}-test">Project {id}</a></h2>
                    </td>
                </tr>"#
            )
        })
        .collect();
    format!("<html><body><table><tbody>{rows}</tbody></table></body></html>")
}

#[tokio::test]
async fn coverage_gap_outage_threshold_and_suppression_rules() {
    use radar_core::{CoverageCheckConfig, CoverageGapKind, coverage_gap_threshold_secs};
    use std::time::Duration;

    assert_eq!(coverage_gap_threshold_secs(Duration::from_secs(45)), 300);
    assert_eq!(coverage_gap_threshold_secs(Duration::from_secs(120)), 360);

    let t0 = Utc.with_ymd_and_hms(2026, 12, 22, 10, 0, 0).unwrap(); // 12:00 Cairo
    let clock = FakeClock::new(t0);
    let url = Platform::Mostaql.listing_url();
    let store = MemoryScraperStore::default();
    let html = make_mostaql_listing_html(&[101]);
    let transport = FakeTransport::new();
    transport.push_response(url, html_resp(url, 200, &html, &[]));
    transport.push_response(
        "https://mostaql.com/project/101-test",
        html_resp(
            "https://mostaql.com/project/101-test",
            200,
            "<html><body><div id=\"projectDetailsTab\">desc</div></body></html>",
            &[],
        ),
    );
    transport.set_default(url, html_resp(url, 304, "", &[]));
    let engine = ScraperEngine::new(transport, clock.clone());

    // 1. First poll: sets last_new_job_at and last_success_at, no outage warning.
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
    assert_eq!(r1.health.last_new_job_at, Some(t0));
    assert_eq!(r1.health.last_success_at, Some(t0));
    assert!(r1.coverage_warning.is_none());

    // 2. 304 after 299s (within 300s threshold): no warning, last_new_job_at unchanged.
    clock.advance(ChronoDuration::seconds(299));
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
    assert!(r2.coverage_warning.is_none());
    assert_eq!(r2.health.last_new_job_at, Some(t0));

    // 3. 304 after 6m gap while active (e.g., server restart after downtime): fires OutageGap!
    clock.advance(ChronoDuration::seconds(360));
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
    let cw = r3.coverage_warning.expect("expected OutageGap warning");
    assert_eq!(cw.kind, CoverageGapKind::OutageGap);
    assert_eq!(cw.gap_secs, Some(360));
    assert!(!cw.acknowledged);
    assert_eq!(r3.health.last_new_job_at, Some(t0));

    // 4. Disabled period clears overlap baseline and suppresses outage warning on recovery.
    let mut disabled_health = r3.health.clone();
    disabled_health.coverage_warning = None;
    disabled_health.last_listing_ids = vec!["101".into()];
    let r_dis = engine
        .poll_platform(
            Platform::Mostaql,
            disabled_health,
            &store,
            false,
            false,
            "09:00",
            "21:00",
        )
        .await;
    assert_eq!(r_dis.health.status, HealthStatus::Disabled);
    assert!(r_dis.health.last_listing_ids.is_empty());

    clock.advance(ChronoDuration::hours(2));
    let r_after_dis = engine
        .poll_platform_with_coverage(
            Platform::Mostaql,
            r_dis.health,
            &store,
            true,
            false,
            "09:00",
            "21:00",
            CoverageCheckConfig::default(),
        )
        .await;
    assert!(r_after_dis.coverage_warning.is_none());

    // 5. Explicit check_outage_gap = false (local restart) suppresses outage warning.
    clock.advance(ChronoDuration::hours(3));
    let r_suppressed = engine
        .poll_platform_with_coverage(
            Platform::Mostaql,
            r_after_dis.health,
            &store,
            true,
            false,
            "09:00",
            "21:00",
            CoverageCheckConfig {
                configured_poll_interval: Duration::from_secs(45),
                check_outage_gap: false,
                sleep_span_secs: 0,
                ..CoverageCheckConfig::default()
            },
        )
        .await;
    assert!(r_suppressed.coverage_warning.is_none());
}

#[tokio::test]
async fn zero_overlap_requires_ten_non_pinned_ids_and_plain_202_triggers_three_strike() {
    use radar_core::CoverageGapKind;

    let t0 = Utc.with_ymd_and_hms(2026, 12, 22, 10, 0, 0).unwrap();
    let clock = FakeClock::new(t0);
    let url = Platform::Mostaql.listing_url();
    let store = MemoryScraperStore::default();

    let first_ten: Vec<u64> = (1..=10).collect();
    let second_ten: Vec<u64> = (101..=110).collect();
    let nine_ids: Vec<u64> = (201..=209).collect();
    let transport = FakeTransport::new();
    transport.push_response(
        url,
        html_resp(url, 200, &make_mostaql_listing_html(&first_ten), &[]),
    );
    transport.push_response(
        url,
        html_resp(url, 200, &make_mostaql_listing_html(&second_ten), &[]),
    );
    transport.push_response(
        url,
        html_resp(url, 200, &make_mostaql_listing_html(&nine_ids), &[]),
    );
    for id in first_ten
        .iter()
        .chain(second_ten.iter())
        .chain(nine_ids.iter())
    {
        let durl = format!("https://mostaql.com/project/{id}-test");
        transport.set_default(
            &durl,
            html_resp(
                &durl,
                200,
                "<html><body><div id=\"projectDetailsTab\">d</div></body></html>",
                &[],
            ),
        );
    }

    let engine = ScraperEngine::new(transport, clock.clone());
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
    assert_eq!(r1.health.last_listing_ids.len(), 10);
    assert!(r1.coverage_warning.is_none());

    // Zero overlap across two polls of 10 non-pinned IDs -> ZeroOverlap warning!
    clock.advance(ChronoDuration::seconds(35));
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
    let cw = r2.coverage_warning.expect("expected ZeroOverlap warning");
    assert_eq!(cw.kind, CoverageGapKind::ZeroOverlap);

    // Fewer than 10 non-pinned listings -> must NOT raise ZeroOverlap.
    let mut h_cleared = r2.health;
    h_cleared.coverage_warning = None;
    clock.advance(ChronoDuration::seconds(35));
    let r3 = engine
        .poll_platform(
            Platform::Mostaql,
            h_cleared,
            &store,
            true,
            false,
            "09:00",
            "21:00",
        )
        .await;
    assert!(r3.coverage_warning.is_none());

    // Plain HTTP 202 (even without WAF header or known markers) triggers 3-strike warning.
    let plain_202_transport = FakeTransport::new();
    plain_202_transport.set_default(url, html_resp(url, 202, "accepted challenge page", &[]));
    let block_engine = ScraperEngine::new(plain_202_transport, clock.clone());
    let mut h_block = PlatformHealth::new(Platform::Mostaql);
    let mut last_warning = None;
    for _ in 0..3 {
        clock.advance(ChronoDuration::minutes(10));
        let res = block_engine
            .poll_platform(
                Platform::Mostaql,
                h_block,
                &store,
                true,
                false,
                "09:00",
                "21:00",
            )
            .await;
        h_block = res.health;
        last_warning = res.warning;
    }
    assert_eq!(h_block.consecutive_http_failures, 3);
    assert_eq!(h_block.status, HealthStatus::Warning);
    assert!(last_warning.is_some());

    // Waking from Idle or Disabled must not emit a false ZeroOverlap warning.
    let idle_transport = FakeTransport::new();
    let third_ten: Vec<u64> = (201..=210).collect();
    for ids in [&second_ten, &third_ten] {
        idle_transport.push_response(
            url,
            html_resp(url, 200, &make_mostaql_listing_html(ids), &[]),
        );
        for id in ids {
            let durl = format!("https://mostaql.com/project/{id}-test");
            idle_transport.set_default(
                &durl,
                html_resp(
                    &durl,
                    200,
                    "<html><body><div id=\"projectDetailsTab\">d</div></body></html>",
                    &[],
                ),
            );
        }
    }
    let idle_engine = ScraperEngine::new(idle_transport, clock.clone());
    let mut h_idle = PlatformHealth::new(Platform::Mostaql);
    h_idle.status = HealthStatus::Idle;
    h_idle.last_listing_ids = first_ten.iter().map(|id| id.to_string()).collect();
    h_idle.last_success_at = Some(t0 - ChronoDuration::hours(8));
    let after_idle = idle_engine
        .poll_platform(
            Platform::Mostaql,
            h_idle,
            &store,
            true,
            false,
            "09:00",
            "21:00",
        )
        .await;
    assert!(after_idle.coverage_warning.is_none());

    let mut h_disabled = after_idle.health;
    h_disabled.status = HealthStatus::Disabled;
    clock.advance(ChronoDuration::hours(4));
    let after_disabled = idle_engine
        .poll_platform(
            Platform::Mostaql,
            h_disabled,
            &store,
            true,
            false,
            "09:00",
            "21:00",
        )
        .await;
    assert!(after_disabled.coverage_warning.is_none());
}

#[test]
fn issue_85_fixtures_extract_client_links_attachments_deal_metrics_and_activity() {
    use radar_core::{ClientMetrics, JobAttachment, ScrapedJob};

    // 1. Khamsat detail: client link + sanitized attachments (rejecting evil.example).
    let kh_detail = parser_for(Platform::Khamsat).parse_detail(KHAMSAT_DETAIL);
    let kh_cm = ClientMetrics::from_json_str(kh_detail.client_metrics_json.as_deref().unwrap())
        .expect("khamsat detail client metrics");
    assert_eq!(kh_cm.client_id.as_deref(), Some("client"));
    assert_eq!(
        kh_cm.client_profile_url.as_deref(),
        Some("https://khamsat.com/user/client")
    );
    assert_eq!(kh_cm.client_name.as_deref(), Some("عميل خمسات"));
    let kh_atts: Vec<JobAttachment> =
        serde_json::from_str(kh_detail.attachments_json.as_deref().unwrap())
            .expect("khamsat attachments json");
    assert_eq!(
        kh_atts,
        vec![JobAttachment {
            name: "spec.pdf".into(),
            url: "https://khamsat.com/uploads/spec.pdf".into(),
        }]
    );

    // 2. Khamsat #proposals fallback offers_count & starting price hint (and header user ignored).
    const KHAMSAT_PROPOSALS: &str =
        include_str!("../../../fixtures/khamsat_request_proposals.html");
    let kh_prop_detail = parser_for(Platform::Khamsat).parse_detail(KHAMSAT_PROPOSALS);
    assert_eq!(kh_prop_detail.offers_count, Some(2));
    assert_eq!(kh_prop_detail.budget_min, Some(15.0));
    assert_eq!(kh_prop_detail.budget_max, Some(15.0));
    assert_eq!(kh_prop_detail.currency.as_deref(), Some("USD"));
    assert!(
        kh_prop_detail
            .budget_raw
            .as_deref()
            .is_some_and(|r| r.contains("$15"))
    );
    assert!(kh_prop_detail.client_metrics_json.is_none());

    // 3. Khamsat listing: last_activity_at from `آخر تفاعل` / `آخر تعليق`.
    let kh_list = parser_for(Platform::Khamsat).parse_listing(KHAMSAT_LIST);
    assert_eq!(
        kh_list[0].last_activity_at,
        Some(Utc.with_ymd_and_hms(2026, 12, 12, 11, 27, 59).unwrap())
    );
    assert_eq!(
        kh_list[1].last_activity_at,
        Some(Utc.with_ymd_and_hms(2026, 12, 12, 11, 25, 3).unwrap())
    );

    // 4. Kafiil listing & detail client links + deal metrics + category_id.
    let kf_list = parser_for(Platform::Kafiil).parse_listing(KAFIIL_LIST);
    let kf_l_cm = ClientMetrics::from_json_str(kf_list[0].client_metrics_json.as_deref().unwrap())
        .expect("kafiil listing client metrics");
    assert_eq!(kf_l_cm.client_id.as_deref(), Some("example-user"));
    assert_eq!(
        kf_l_cm.client_profile_url.as_deref(),
        Some("https://kafiil.com/u/example-user")
    );
    assert_eq!(kf_l_cm.client_name.as_deref(), Some("Example Client"));

    let kf_cancelled = parser_for(Platform::Kafiil).parse_detail(KAFIIL_DETAIL_CANCELLED);
    let kf_c_cm =
        ClientMetrics::from_json_str(kf_cancelled.client_metrics_json.as_deref().unwrap())
            .expect("kafiil cancelled detail client metrics");
    assert_eq!(kf_c_cm.client_id.as_deref(), Some("example-owner"));
    assert_eq!(
        kf_c_cm.client_profile_url.as_deref(),
        Some("https://kafiil.com/u/example-owner")
    );
    assert_eq!(kf_c_cm.client_name.as_deref(), Some("عميل كفيل التجريبي"));

    let kf_open = parser_for(Platform::Kafiil).parse_detail(KAFIIL_DETAIL);
    assert_eq!(kf_open.category_id, Some(203));

    let kf_completed = parser_for(Platform::Kafiil).parse_detail(KAFIIL_DETAIL_COMPLETED);
    assert_eq!(kf_completed.category_id, Some(202));
    assert_eq!(kf_completed.agreed_price, Some(25.0));
    assert_eq!(kf_completed.agreed_duration_days, Some(1));
    assert_eq!(kf_completed.views_count, Some(3904));
    assert_eq!(
        kf_completed.work_started_at,
        Some(Utc.with_ymd_and_hms(2026, 12, 14, 0, 0, 0).unwrap())
    );
    assert_eq!(
        kf_completed.completed_at,
        Some(Utc.with_ymd_and_hms(2026, 12, 14, 0, 0, 0).unwrap())
    );

    let kf_in_prog = parser_for(Platform::Kafiil).parse_detail(KAFIIL_DETAIL_IN_PROGRESS);
    assert_eq!(kf_in_prog.agreed_price, Some(25.0));
    assert_eq!(kf_in_prog.agreed_duration_days, Some(2));
    assert_eq!(
        kf_in_prog.work_started_at,
        Some(Utc.with_ymd_and_hms(2026, 7, 25, 0, 0, 0).unwrap())
    );
    assert_eq!(kf_in_prog.completed_at, None);

    // Merging Kafiil listing + detail without owner block keeps listing client_id/url.
    let kf_merged = ScrapedJob::merge(kf_list[0].clone(), Some(kf_completed), Utc::now());
    let kf_m_cm = ClientMetrics::from_json_str(kf_merged.client_metrics_json.as_deref().unwrap())
        .expect("merged kafiil client metrics");
    assert_eq!(kf_m_cm.client_id.as_deref(), Some("example-user"));
    assert_eq!(
        kf_m_cm.client_profile_url.as_deref(),
        Some("https://kafiil.com/u/example-user")
    );
    assert_eq!(kf_merged.views_count, Some(3904));

    // 5. Nafezly listing: client link + Stage 1 duration; detail: client link.
    let nf_list = parser_for(Platform::Nafezly).parse_listing(NAFEZLY_LIST);
    assert_eq!(nf_list[0].duration_days, Some(10));
    assert_eq!(nf_list[0].duration_raw.as_deref(), Some("10 أيام"));
    let nf_l_cm = ClientMetrics::from_json_str(nf_list[0].client_metrics_json.as_deref().unwrap())
        .expect("nafezly listing client metrics");
    assert_eq!(nf_l_cm.client_id.as_deref(), Some("client"));
    assert_eq!(
        nf_l_cm.client_profile_url.as_deref(),
        Some("https://nafezly.com/u/client")
    );
    assert_eq!(nf_l_cm.client_name.as_deref(), Some("عميل نفذلي"));

    let nf_detail = parser_for(Platform::Nafezly).parse_detail(NAFEZLY_DETAIL);
    let nf_d_cm = ClientMetrics::from_json_str(nf_detail.client_metrics_json.as_deref().unwrap())
        .expect("nafezly detail client metrics");
    assert_eq!(nf_d_cm.client_id.as_deref(), Some("client"));
    assert_eq!(
        nf_d_cm.client_profile_url.as_deref(),
        Some("https://nafezly.com/u/client")
    );
    assert_eq!(nf_d_cm.client_name.as_deref(), Some("عميل نفذلي"));
}

#[test]
fn three_strike_warning_branches_on_local_fallback() {
    use radar_core::apply_detail_block_to_health;

    let now = Utc.with_ymd_and_hms(2026, 12, 28, 12, 0, 0).unwrap();

    // Remote mode (`from_local_fallback = false`) retains datacenter IP guidance.
    let mut remote_health = PlatformHealth::new(Platform::Mostaql);
    let mut remote_warning = None;
    for _ in 0..3 {
        let (_, w) = apply_detail_block_to_health(&mut remote_health, 403, None, now, false);
        remote_warning = w;
    }
    let remote_w = remote_warning.expect("remote 3-strike warning");
    assert!(!remote_w.from_local_fallback);
    assert!(
        remote_w.message.contains("Switch to local fallback")
            && remote_w.message.contains("datacenter IP"),
        "unexpected remote warning copy: {}",
        remote_w.message
    );

    // Local mode (`from_local_fallback = true`) omits datacenter copy and guides backoff/moli/residential network.
    let mut local_health = PlatformHealth::new(Platform::Mostaql);
    let mut local_warning = None;
    for _ in 0..3 {
        let (_, w) = apply_detail_block_to_health(&mut local_health, 403, None, now, true);
        local_warning = w;
    }
    let local_w = local_warning.expect("local 3-strike warning");
    assert!(local_w.from_local_fallback);
    assert!(
        !local_w.message.to_lowercase().contains("datacenter")
            && !local_w.message.contains("Switch to local fallback"),
        "local warning must omit datacenter fallback copy: {}",
        local_w.message
    );
    assert!(
        local_w.message.contains("backoff")
            && local_w.message.contains("moli")
            && local_w.message.contains("residential network"),
        "local warning missing expected guidance: {}",
        local_w.message
    );
}

#[tokio::test]
async fn outage_gap_excludes_sleep_span_while_catching_awake_outages() {
    use radar_core::{CoverageCheckConfig, CoverageGapKind};
    use std::time::Duration;

    let t0 = Utc.with_ymd_and_hms(2026, 12, 28, 10, 0, 0).unwrap();
    let clock = FakeClock::new(t0);
    let url = Platform::Mostaql.listing_url();
    let store = MemoryScraperStore::default();
    let transport = FakeTransport::new();
    transport.push_response(url, html_resp(url, 304, "", &[]));
    transport.push_response(url, html_resp(url, 304, "", &[]));
    transport.push_response(url, html_resp(url, 304, "", &[]));

    let engine = ScraperEngine::for_local_fallback(transport, clock.clone());
    let r1 = engine
        .poll_platform_with_coverage(
            Platform::Mostaql,
            PlatformHealth::new(Platform::Mostaql),
            &store,
            true,
            false,
            "00:00",
            "00:00",
            CoverageCheckConfig::default(),
        )
        .await;
    assert!(r1.coverage_warning.is_none());

    // 8h overnight sleep with only 35s awake outside sleep -> suppressed!
    clock.advance(ChronoDuration::seconds(8 * 3600 + 35));
    let r2 = engine
        .poll_platform_with_coverage(
            Platform::Mostaql,
            r1.health,
            &store,
            true,
            false,
            "00:00",
            "00:00",
            CoverageCheckConfig {
                configured_poll_interval: Duration::from_secs(45),
                check_outage_gap: true,
                sleep_span_secs: 8 * 3600,
                ..CoverageCheckConfig::default()
            },
        )
        .await;
    assert!(
        r2.coverage_warning.is_none(),
        "overnight sleep must not trigger false OutageGap: {:?}",
        r2.coverage_warning
    );

    // 8h sleep + 10m real awake outage -> fires OutageGap reporting only the 10m awake gap.
    clock.advance(ChronoDuration::seconds(8 * 3600 + 600));
    let r3 = engine
        .poll_platform_with_coverage(
            Platform::Mostaql,
            r2.health,
            &store,
            true,
            false,
            "00:00",
            "00:00",
            CoverageCheckConfig {
                configured_poll_interval: Duration::from_secs(45),
                check_outage_gap: true,
                sleep_span_secs: 8 * 3600,
                ..CoverageCheckConfig::default()
            },
        )
        .await;
    let cw = r3
        .coverage_warning
        .expect("real awake outage outside sleep span must still warn");
    assert_eq!(cw.kind, CoverageGapKind::OutageGap);
    assert_eq!(cw.gap_secs, Some(600));
}

#[test]
fn private_403_fixtures_classify_as_inaccessible_on_nafezly_and_kafiil() {
    use radar_core::is_private_or_removed_403;

    let nafezly_403 = include_str!("../../../fixtures/nafezly/detail_forbidden_403.html");
    let kafiil_403 = include_str!("../../../fixtures/kafiil/detail_forbidden_403.html");
    assert!(
        !nafezly_403.to_ascii_lowercase().contains("<script"),
        "nafezly 403 fixture must not contain <script> tags"
    );
    assert!(
        !kafiil_403.to_ascii_lowercase().contains("<script"),
        "kafiil 403 fixture must not contain <script> tags"
    );

    // Explicit platform (including loopback mock URL and slugs containing "auth").
    let nf_live = html_resp(
        "https://nafezly.com/project/60700-sample",
        403,
        nafezly_403,
        &[("server", "cloudflare")],
    );
    assert!(is_private_or_removed_403(&nf_live, Some(Platform::Nafezly)));
    assert!(!is_anti_bot_block(&nf_live, Some(Platform::Nafezly)));
    // URL host derivation when platform is None.
    assert!(is_private_or_removed_403(&nf_live, None));
    assert!(!is_anti_bot_block(&nf_live, None));

    let nf_loopback = html_resp(
        "http://127.0.0.1:41234/project/60700-auth-service",
        403,
        nafezly_403,
        &[],
    );
    assert!(is_private_or_removed_403(
        &nf_loopback,
        Some(Platform::Nafezly)
    ));
    assert!(!is_anti_bot_block(&nf_loopback, Some(Platform::Nafezly)));
    // Without platform hint on 127.0.0.1, fails safe back to anti-bot block.
    assert!(!is_private_or_removed_403(&nf_loopback, None));
    assert!(is_anti_bot_block(&nf_loopback, None));

    // Kafiil fixture + live-like passive Cloudflare JSD beacon.
    let kf_live = html_resp(
        "https://kafiil.com/project/26998",
        403,
        kafiil_403,
        &[("server", "cloudflare"), ("cf-cache-status", "DYNAMIC")],
    );
    assert!(is_private_or_removed_403(&kf_live, Some(Platform::Kafiil)));
    assert!(!is_anti_bot_block(&kf_live, Some(Platform::Kafiil)));
    assert!(is_private_or_removed_403(&kf_live, None));
    assert!(!is_anti_bot_block(&kf_live, None));

    let kf_with_passive_jsd = kafiil_403.replace(
        "</body>",
        "<script>var u='/cdn-cgi/challenge-platform/scripts/jsd/main.js?ray=abc123def456';</script></body>",
    );
    let kf_jsd_resp = html_resp(
        "https://kafiil.com/project/26994",
        403,
        &kf_with_passive_jsd,
        &[("server", "cloudflare")],
    );
    assert!(is_private_or_removed_403(
        &kf_jsd_resp,
        Some(Platform::Kafiil)
    ));
    assert!(!is_anti_bot_block(&kf_jsd_resp, Some(Platform::Kafiil)));
    // Passive JSD beacon is only tolerated on Kafiil, not Nafezly.
    let nf_with_jsd = nafezly_403.replace(
        "</body>",
        "<!-- /cdn-cgi/challenge-platform/scripts/jsd/main.js?ray=abc123 --></body>",
    );
    let nf_jsd_resp = html_resp("https://nafezly.com/project/60700", 403, &nf_with_jsd, &[]);
    assert!(!is_private_or_removed_403(
        &nf_jsd_resp,
        Some(Platform::Nafezly)
    ));
    assert!(is_anti_bot_block(&nf_jsd_resp, Some(Platform::Nafezly)));

    // Unsupported platforms (Mostaql, Khamsat) and mismatched platforms fail safe.
    assert!(!is_private_or_removed_403(
        &nf_live,
        Some(Platform::Mostaql)
    ));
    assert!(is_anti_bot_block(&nf_live, Some(Platform::Mostaql)));
    assert!(!is_private_or_removed_403(
        &kf_live,
        Some(Platform::Khamsat)
    ));
    assert!(is_anti_bot_block(&kf_live, Some(Platform::Khamsat)));
    assert!(!is_private_or_removed_403(&nf_live, Some(Platform::Kafiil)));
    assert!(is_anti_bot_block(&nf_live, Some(Platform::Kafiil)));
}

#[test]
fn disguised_waf_and_ambiguous_403_pages_fail_safe_to_anti_bot_block() {
    use radar_core::is_private_or_removed_403;

    let nafezly_403 = include_str!("../../../fixtures/nafezly/detail_forbidden_403.html");
    let kafiil_403 = include_str!("../../../fixtures/kafiil/detail_forbidden_403.html");

    // 1. Challenge / rate-limit / auth headers force anti-bot block even on verified body.
    for (k, v) in [
        ("cf-mitigated", "challenge"),
        ("cf-chl-bypass", "1"),
        ("x-amzn-waf-action", "challenge"),
        ("retry-after", "60"),
        ("www-authenticate", "Bearer"),
        ("x-ratelimit-remaining", "0"),
    ] {
        let nf = html_resp(
            "https://nafezly.com/project/100",
            403,
            nafezly_403,
            &[(k, v)],
        );
        assert!(
            !is_private_or_removed_403(&nf, Some(Platform::Nafezly)),
            "header {k}={v} must fail safe on Nafezly"
        );
        assert!(is_anti_bot_block(&nf, Some(Platform::Nafezly)));

        let kf = html_resp(
            "https://kafiil.com/project/26998",
            403,
            kafiil_403,
            &[(k, v)],
        );
        assert!(
            !is_private_or_removed_403(&kf, Some(Platform::Kafiil)),
            "header {k}={v} must fail safe on Kafiil"
        );
        assert!(is_anti_bot_block(&kf, Some(Platform::Kafiil)));
    }

    // 2. Disguised WAF, CAPTCHA, rate-limit, and login-gate markers fail safe.
    for injected in [
        "<title>Just a moment...</title>",
        "<div>Attention Required! | Cloudflare</div>",
        "<div class=\"cf-wrapper\">blocked</div>",
        "<div>Error 1020 Access denied</div>",
        "<div>Cloudflare Ray ID: abc123</div>",
        "<script src=\"/cdn-cgi/challenge-platform/h/b/orchestrate/chl_page/v1\"></script>",
        "<div class=\"cf-turnstile\"></div>",
        "<script>window.gokuProps = {};</script>",
        "<div>Please solve captcha</div>",
        "<div>Rate limit exceeded</div>",
        "<div>Too many requests</div>",
        "<div>Access Denied</div>",
        "<input type=\"password\" name=\"pw\">",
        "<form action=\"/login\"></form>",
        "<p>يجب تسجيل الدخول</p>",
    ] {
        let nf_body = nafezly_403.replace("</body>", &format!("{injected}</body>"));
        let nf = html_resp("https://nafezly.com/project/100", 403, &nf_body, &[]);
        assert!(
            !is_private_or_removed_403(&nf, Some(Platform::Nafezly)),
            "marker {injected} must fail safe on Nafezly"
        );
        assert!(is_anti_bot_block(&nf, Some(Platform::Nafezly)));

        let kf_body = kafiil_403.replace("</body>", &format!("{injected}</body>"));
        let kf = html_resp("https://kafiil.com/project/26998", 403, &kf_body, &[]);
        assert!(
            !is_private_or_removed_403(&kf, Some(Platform::Kafiil)),
            "marker {injected} must fail safe on Kafiil"
        );
        assert!(is_anti_bot_block(&kf, Some(Platform::Kafiil)));
    }

    // 3. Listing URLs, login redirects, foreign hosts, HTML-comment spoofs, empty/unknown bodies.
    for bad_url in [
        "https://nafezly.com/projects",
        "https://nafezly.com/",
        "https://nafezly.com/login",
        "https://nafezly.com/auth/callback",
        "https://accounts.hsoub.com/login",
        "https://blocked.example.com/project/100",
    ] {
        let resp = html_resp(bad_url, 403, nafezly_403, &[]);
        assert!(
            !is_private_or_removed_403(&resp, Some(Platform::Nafezly)),
            "url {bad_url} must fail safe"
        );
        assert!(is_anti_bot_block(&resp, Some(Platform::Nafezly)));
    }

    let spoofed_comment = html_resp(
        "https://nafezly.com/project/100",
        403,
        "<html><head><title>خطأ 403 | نفذلي</title></head><body><!-- <div class=\"main-nafez-box-styles\"><h3><span class=\"fa-exclamation-triangle\"></span> 403 | غير مصرح لك بتنفيذ هذه العملية</h3></div> --></body></html>",
        &[],
    );
    assert!(!is_private_or_removed_403(
        &spoofed_comment,
        Some(Platform::Nafezly)
    ));
    assert!(is_anti_bot_block(&spoofed_comment, Some(Platform::Nafezly)));

    for body in ["", "<html><body>403 Forbidden</body></html>"] {
        let resp = html_resp("https://kafiil.com/project/26998", 403, body, &[]);
        assert!(!is_private_or_removed_403(&resp, Some(Platform::Kafiil)));
        assert!(is_anti_bot_block(&resp, Some(Platform::Kafiil)));
    }
}

#[tokio::test]
async fn scraper_engine_private_403_returns_inaccessible_and_stops_tracking_after_two_hits() {
    use radar_core::{
        DetailRefreshOutcome, MoliPriority, TrackStopReason, TrackedEventKind, TrackedJob,
        TrackingFetchOutcome, TrackingState, evaluate_tracking_poll_outcome,
    };
    use std::time::Duration;

    let nafezly_403 = include_str!("../../../fixtures/nafezly/detail_forbidden_403.html");
    let kafiil_403 = include_str!("../../../fixtures/kafiil/detail_forbidden_403.html");
    let t0 = Utc.with_ymd_and_hms(2026, 12, 29, 10, 0, 0).unwrap();
    let clock = FakeClock::new(t0);
    let transport = FakeTransport::new();

    let nf_url = "https://nafezly.com/project/60700-sample";
    let kf_url = "https://kafiil.com/project/26998";
    let waf_url = "https://nafezly.com/project/60701-waf";

    transport.push_response(nf_url, html_resp(nf_url, 403, nafezly_403, &[]));
    transport.push_response(nf_url, html_resp(nf_url, 403, nafezly_403, &[]));
    transport.push_response(kf_url, html_resp(kf_url, 403, kafiil_403, &[]));
    transport.push_response(
        waf_url,
        html_resp(waf_url, 403, nafezly_403, &[("cf-mitigated", "challenge")]),
    );
    transport.push_response(
        waf_url,
        html_resp(waf_url, 403, nafezly_403, &[("cf-mitigated", "challenge")]),
    );
    // Stage 1 listing 403 with Nafezly 403 template must still fail safe to block & backoff.
    let nf_list = Platform::Nafezly.listing_url();
    transport.push_response(nf_list, html_resp(nf_list, 403, nafezly_403, &[]));

    let engine = ScraperEngine::new(transport.clone(), clock.clone());

    // Manual detail refresh returns permanent Inaccessible on verified private 403.
    let refresh_nf = engine
        .fetch_job_detail_with_priority(Platform::Nafezly, nf_url, MoliPriority::CheckNow)
        .await;
    assert!(matches!(
        refresh_nf,
        DetailRefreshOutcome::Inaccessible {
            http_status: 403,
            ..
        }
    ));

    // Tracked polling maps verified private 403 to NotFound(403) and stops after 2 hits.
    let tracked = TrackedJob {
        platform: Platform::Nafezly,
        external_id: "60700".into(),
        is_tracked: true,
        tracking_state: TrackingState::Active,
        stop_reason: None,
        is_applied: false,
        manual_retrack_on_closed: false,
        next_poll_at: Some(t0),
        last_poll_at: None,
        last_change_at: Some(t0),
        last_manual_check_at: None,
        consecutive_not_found: 0,
        consecutive_poll_failures: 0,
        ownership_epoch: 1,
        client_updated_at: t0,
        first_seen_at: t0,
        latest_snapshot: None,
        sync_pending: false,
        has_unread_high_signal: false,
    };

    let out1 = engine
        .fetch_tracked_detail(Platform::Nafezly, nf_url, MoliPriority::BackgroundTrack)
        .await;
    assert!(matches!(out1, TrackingFetchOutcome::NotFound(403)));
    let step1 = evaluate_tracking_poll_outcome(
        &tracked,
        None,
        Some("Private Nafezly job"),
        out1,
        t0,
        Duration::from_secs(300),
    );
    assert_eq!(step1.updated.tracking_state, TrackingState::Active);
    assert_eq!(step1.updated.consecutive_not_found, 1);
    assert!(step1.event.is_none());

    let out2 = engine
        .fetch_tracked_detail(Platform::Kafiil, kf_url, MoliPriority::BackgroundTrack)
        .await;
    assert!(matches!(out2, TrackingFetchOutcome::NotFound(403)));
    let step2 = evaluate_tracking_poll_outcome(
        &step1.updated,
        None,
        Some("Private Nafezly job"),
        out2,
        t0 + ChronoDuration::minutes(5),
        Duration::from_secs(300),
    );
    assert_eq!(step2.updated.tracking_state, TrackingState::Stopped);
    assert_eq!(step2.updated.stop_reason, Some(TrackStopReason::Removed404));
    let ev = step2.event.expect("removed event on 2nd 403");
    assert_eq!(ev.event_kind, TrackedEventKind::Removed);
    assert!(ev.is_high_signal);
    assert_eq!(
        ev.changed_fields[0].new_value.as_deref(),
        Some("Private or removed (HTTP 403)")
    );

    // Disguised WAF 403 still classifies as Blocked on both detail refresh and tracked polling.
    assert!(matches!(
        engine
            .fetch_job_detail_with_priority(Platform::Nafezly, waf_url, MoliPriority::CheckNow)
            .await,
        DetailRefreshOutcome::Blocked {
            http_status: 403,
            ..
        }
    ));
    assert!(matches!(
        engine
            .fetch_tracked_detail(Platform::Nafezly, waf_url, MoliPriority::BackgroundTrack)
            .await,
        TrackingFetchOutcome::Blocked {
            http_status: 403,
            ..
        }
    ));

    // Listing poll returning Nafezly's 403 template fails safe to backoff.
    let store = MemoryScraperStore::default();
    let poll = engine
        .poll_platform(
            Platform::Nafezly,
            PlatformHealth::new(Platform::Nafezly),
            &store,
            true,
            false,
            "00:00",
            "00:00",
        )
        .await;
    assert_eq!(poll.health.consecutive_http_failures, 1);
    assert_eq!(poll.health.status, HealthStatus::Backoff);
    assert!(poll.health.backoff_until.is_some());

    // Verify all requests passed explicit platform hints.
    assert!(
        transport
            .recorded_requests()
            .iter()
            .all(|r| r.platform.is_some())
    );
}

#[tokio::test]
async fn scraper_engine_initial_detail_private_403_records_clear_failure_without_health_impact() {
    use radar_core::DetailFetchStatus;

    let nafezly_list = include_str!("../../../fixtures/nafezly/list.html");
    let nafezly_403 = include_str!("../../../fixtures/nafezly/detail_forbidden_403.html");
    let stubs = parser_for(Platform::Nafezly).parse_listing(nafezly_list);
    assert!(!stubs.is_empty());

    let t0 = Utc.with_ymd_and_hms(2026, 12, 29, 10, 0, 0).unwrap();
    let clock = FakeClock::new(t0);
    let transport = FakeTransport::new();
    let list_url = Platform::Nafezly.listing_url();
    transport.push_response(list_url, html_resp(list_url, 200, nafezly_list, &[]));
    for stub in &stubs {
        transport.push_response(&stub.url, html_resp(&stub.url, 403, nafezly_403, &[]));
    }

    let store = MemoryScraperStore::default();
    let engine = ScraperEngine::new(transport, clock);
    let res = engine
        .poll_platform(
            Platform::Nafezly,
            PlatformHealth::new(Platform::Nafezly),
            &store,
            true,
            false,
            "00:00",
            "00:00",
        )
        .await;

    assert_eq!(res.health.status, HealthStatus::Healthy);
    assert_eq!(res.health.consecutive_http_failures, 0);
    assert!(res.health.backoff_until.is_none());
    assert!(res.warning.is_none());
    assert_eq!(res.inserted_details.len(), stubs.len());
    for meta in &res.inserted_details {
        assert_eq!(meta.status, DetailFetchStatus::Failed);
        assert_eq!(
            meta.error.as_deref(),
            Some("Listing is private or removed (HTTP 403)")
        );
    }
}

/// Builds a Kafiil listing HTML page containing `ids` using the exact card markup recorded in
/// `fixtures/kafiil/list.html` so parser selectors and pagination logic run together end to end.
fn make_kafiil_listing_html(ids: &[u64]) -> String {
    let cards: String = ids
        .iter()
        .map(|id| {
            format!(
                r#"<div class="project-box active">
  <div class="project-head collapsed">
    <div class="right">
      <div class="info">
        <a href="https://kafiil.com/project/{id}-sample-project" class="name bold-text stopPropagation">
          <span class="tag">مفتوح</span>
          مشروع تجريبي رقم {id}
        </a>
        <div class="down">
          <a href="https://kafiil.com/u/example-user" class="text user">Example Client</a>
          <span class="text"><i class="far fa-clock"></i> منذ ساعتين</span>
          <span class="text"><i class="fas fa-hand-holding-usd"></i> 3 عروض</span>
        </div>
      </div>
    </div>
    <div class="left"><p class="price">$50 - $100</p></div>
  </div>
  <div id="project{id}" class="collapse">
    <div class="inner">
      <p class="info-content">وصف مختصر للمشروع رقم {id}</p>
      <div class="hashtags"><a href="https://kafiil.com/projects?tags=1" class="hashtag">Rust</a></div>
    </div>
  </div>
</div>"#
            )
        })
        .collect();
    format!(
        r#"<!doctype html><html lang="ar" dir="rtl"><head><meta charset="utf-8"><title>المشاريع</title></head><body><div id="projects">{cards}</div></body></html>"#
    )
}

fn stub_kafiil_page_and_details(transport: &FakeTransport, url: &str, ids: &[u64]) {
    transport.push_response(
        url,
        html_resp(url, 200, &make_kafiil_listing_html(ids), &[]),
    );
    for id in ids {
        let d_url = format!("https://kafiil.com/project/{id}-sample-project");
        transport.set_default(&d_url, html_resp(&d_url, 200, KAFIIL_DETAIL, &[]));
    }
}

#[test]
fn kafiil_paginated_listing_url_matches_verified_live_query_param() {
    let kafiil = parser_for(Platform::Kafiil);
    assert_eq!(kafiil.paginated_listing_url(0), None);
    assert_eq!(
        kafiil.paginated_listing_url(1).as_deref(),
        Some("https://kafiil.com/projects")
    );
    assert_eq!(
        kafiil.paginated_listing_url(2).as_deref(),
        Some("https://kafiil.com/projects?page=2")
    );
    assert_eq!(
        kafiil.paginated_listing_url(3).as_deref(),
        Some("https://kafiil.com/projects?page=3")
    );
    for other in [Platform::Mostaql, Platform::Khamsat, Platform::Nafezly] {
        assert_eq!(parser_for(other).paginated_listing_url(2), None);
    }
}

#[tokio::test]
async fn kafiil_catchup_paginates_up_to_three_pages_and_caps_stage2_details() {
    use radar_core::{
        CoverageCheckConfig, DEFAULT_CATCHUP_MAX_DETAIL_FETCHES, DEFAULT_CATCHUP_MAX_PAGES,
        DetailFetchStatus, PaginatedCatchUpConfig,
    };
    use std::time::Duration;

    let now = Utc.with_ymd_and_hms(2026, 12, 29, 12, 0, 0).unwrap();
    let clock = FakeClock::new(now);
    let transport = FakeTransport::new();
    let store = MemoryScraperStore::default();

    let p1: Vec<u64> = (3001..=3010).rev().collect();
    let p2: Vec<u64> = (2991..=3000).rev().collect();
    let p3: Vec<u64> = (2981..=2990).rev().collect();
    let p4: Vec<u64> = (2971..=2980).rev().collect();
    stub_kafiil_page_and_details(&transport, "https://kafiil.com/projects", &p1);
    stub_kafiil_page_and_details(&transport, "https://kafiil.com/projects?page=2", &p2);
    stub_kafiil_page_and_details(&transport, "https://kafiil.com/projects?page=3", &p3);
    stub_kafiil_page_and_details(&transport, "https://kafiil.com/projects?page=4", &p4);

    let engine = ScraperEngine::new(transport.clone(), clock.clone()).with_catchup_config(
        PaginatedCatchUpConfig {
            max_pages: DEFAULT_CATCHUP_MAX_PAGES,
            inter_page_delay: Duration::ZERO,
            max_detail_fetches: DEFAULT_CATCHUP_MAX_DETAIL_FETCHES,
        },
    );

    // Simulate waking from system sleep: OutageGap warning is suppressed via sleep_span_secs
    // and check_outage_gap=false, yet raw elapsed time (>5m) MUST still trigger catch-up.
    let mut prev_health = PlatformHealth::new(Platform::Kafiil);
    prev_health.status = HealthStatus::Idle;
    prev_health.last_success_at = Some(now - ChronoDuration::hours(2));
    prev_health.last_listing_ids = (1001..=1010).map(|id| id.to_string()).collect();

    let res = engine
        .poll_platform_with_coverage(
            Platform::Kafiil,
            prev_health,
            &store,
            true,
            false,
            "00:00",
            "00:00",
            CoverageCheckConfig {
                check_outage_gap: false,
                sleep_span_secs: 2 * 3600,
                ..CoverageCheckConfig::default()
            },
        )
        .await;

    assert!(res.coverage_warning.is_none(), "warning stays suppressed");
    assert_eq!(res.pages_fetched, 3);
    assert_eq!(res.inserted_jobs.len(), 30);
    assert_eq!(res.detail_fetches_deferred, 15);
    assert_eq!(res.health.status, HealthStatus::Healthy);
    assert_eq!(
        res.health.last_listing_ids,
        p1.iter().map(ToString::to_string).collect::<Vec<_>>(),
        "last_listing_ids tracks page 1 baseline only"
    );

    let reqs = transport.recorded_requests();
    let listing_urls: Vec<&str> = reqs
        .iter()
        .map(|r| r.url.as_str())
        .filter(|u| u.starts_with("https://kafiil.com/projects"))
        .collect();
    assert_eq!(
        listing_urls,
        vec![
            "https://kafiil.com/projects",
            "https://kafiil.com/projects?page=2",
            "https://kafiil.com/projects?page=3",
        ],
        "must stop at page 3 and never request page 4"
    );
    let detail_reqs: Vec<&str> = reqs
        .iter()
        .map(|r| r.url.as_str())
        .filter(|u| u.contains("/project/"))
        .collect();
    assert_eq!(detail_reqs.len(), 15, "Stage 2 detail fetches capped at 15");

    let ready_count = res
        .inserted_details
        .iter()
        .filter(|m| m.status == DetailFetchStatus::Ready)
        .count();
    let deferred_count = res
        .inserted_details
        .iter()
        .filter(|m| m.status == DetailFetchStatus::Deferred)
        .count();
    assert_eq!(ready_count, 15);
    assert_eq!(deferred_count, 15);
    assert!(
        res.inserted_details
            .iter()
            .skip(15)
            .all(|m| m.error.as_deref() == Some("catch-up detail fetch cap reached"))
    );

    // Next-page requests must not reuse page 1 conditional ETag/If-Modified-Since headers.
    assert!(
        reqs.iter()
            .filter(|r| r.url.contains("?page="))
            .all(|r| r.if_none_match.is_none() && r.if_modified_since.is_none())
    );
}

#[tokio::test]
async fn kafiil_catchup_stop_conditions_known_id_empty_parse_antibot_and_fresh_db() {
    use radar_core::{CoverageCheckConfig, PaginatedCatchUpConfig};
    use std::time::Duration;

    let now = Utc.with_ymd_and_hms(2026, 12, 29, 12, 0, 0).unwrap();
    let catchup_zero = PaginatedCatchUpConfig {
        max_pages: 3,
        inter_page_delay: Duration::ZERO,
        max_detail_fetches: 15,
    };

    // 1. Fresh DB (no prev_success_at, empty last_listing_ids) stays on page 1.
    let t1 = FakeTransport::new();
    let s1 = MemoryScraperStore::default();
    let p1: Vec<u64> = (4001..=4010).rev().collect();
    stub_kafiil_page_and_details(&t1, "https://kafiil.com/projects", &p1);
    let r1 = ScraperEngine::new(t1.clone(), FakeClock::new(now))
        .with_catchup_config(catchup_zero)
        .poll_platform(
            Platform::Kafiil,
            PlatformHealth::new(Platform::Kafiil),
            &s1,
            true,
            false,
            "00:00",
            "00:00",
        )
        .await;
    assert_eq!(r1.pages_fetched, 1);
    assert_eq!(r1.inserted_jobs.len(), 10);

    // 2. Known external_id on page 1 stops immediately without requesting page 2 (even with delay).
    let t2 = FakeTransport::new();
    let s2 = MemoryScraperStore::default();
    let mut existing = ScrapedJob::merge(
        parser_for(Platform::Kafiil)
            .parse_listing(&make_kafiil_listing_html(&[4005]))
            .remove(0),
        None,
        now,
    );
    existing.external_id = "4005".into();
    s2.insert_job(&existing).unwrap();
    stub_kafiil_page_and_details(&t2, "https://kafiil.com/projects", &p1);
    let mut h2 = PlatformHealth::new(Platform::Kafiil);
    h2.last_success_at = Some(now - ChronoDuration::minutes(30));
    let start = tokio::time::Instant::now();
    let r2 = ScraperEngine::new(t2.clone(), FakeClock::new(now))
        .with_catchup_config(PaginatedCatchUpConfig {
            max_pages: 3,
            inter_page_delay: Duration::from_secs(5),
            max_detail_fetches: 15,
        })
        .poll_platform(Platform::Kafiil, h2, &s2, true, false, "00:00", "00:00")
        .await;
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "must not sleep inter_page_delay when stopping at page 1"
    );
    assert_eq!(r2.pages_fetched, 1);
    assert_eq!(r2.inserted_jobs.len(), 9);
    assert!(
        !t2.recorded_requests()
            .iter()
            .any(|r| r.url.contains("?page=2"))
    );

    // 3. Zero overlap within catch-up window triggers page 2; known ID on page 2 stops before page 3.
    let t3 = FakeTransport::new();
    let s3 = MemoryScraperStore::default();
    let known_p2 = ScrapedJob::merge(
        parser_for(Platform::Kafiil)
            .parse_listing(&make_kafiil_listing_html(&[3995]))
            .remove(0),
        None,
        now,
    );
    s3.insert_job(&known_p2).unwrap();
    let p2_overlap: Vec<u64> = (3992..=4001).rev().collect(); // 4001 duplicates page 1 boundary
    stub_kafiil_page_and_details(&t3, "https://kafiil.com/projects", &p1);
    stub_kafiil_page_and_details(&t3, "https://kafiil.com/projects?page=2", &p2_overlap);
    let mut h3 = PlatformHealth::new(Platform::Kafiil);
    h3.status = HealthStatus::Idle;
    h3.last_success_at = Some(now - ChronoDuration::seconds(30)); // within 5m window
    h3.last_listing_ids = (1001..=1010).map(|id| id.to_string()).collect();
    let r3 = ScraperEngine::new(t3.clone(), FakeClock::new(now))
        .with_catchup_config(catchup_zero)
        .poll_platform_with_coverage(
            Platform::Kafiil,
            h3,
            &s3,
            true,
            false,
            "00:00",
            "00:00",
            CoverageCheckConfig::default(),
        )
        .await;
    assert!(r3.coverage_warning.is_none(), "Idle suppresses warning");
    assert_eq!(r3.pages_fetched, 2);
    // 10 from page 1 + 9 from page 2 (4001 deduplicated, 3995 known) = 18 unseen unique!
    assert_eq!(r3.inserted_jobs.len(), 18);
    assert_eq!(r3.detail_fetches_deferred, 3);
    assert_eq!(
        t3.recorded_requests()
            .iter()
            .filter(|r| r.url.contains("/project/"))
            .count(),
        15
    );
    assert!(
        !t3.recorded_requests()
            .iter()
            .any(|r| r.url.contains("?page=3"))
    );

    // 4. Empty parse on page 2 stops cleanly without incrementing consecutive_zero_parses.
    let t4 = FakeTransport::new();
    let s4 = MemoryScraperStore::default();
    stub_kafiil_page_and_details(&t4, "https://kafiil.com/projects", &p1);
    t4.push_response(
        "https://kafiil.com/projects?page=2",
        html_resp(
            "https://kafiil.com/projects?page=2",
            200,
            "<html><body><div id=\"projects\"></div></body></html>",
            &[],
        ),
    );
    let mut h4 = PlatformHealth::new(Platform::Kafiil);
    h4.last_success_at = Some(now - ChronoDuration::minutes(20));
    let r4 = ScraperEngine::new(t4.clone(), FakeClock::new(now))
        .with_catchup_config(catchup_zero)
        .poll_platform(Platform::Kafiil, h4, &s4, true, false, "00:00", "00:00")
        .await;
    assert_eq!(r4.pages_fetched, 2);
    assert_eq!(r4.inserted_jobs.len(), 10);
    assert_eq!(r4.health.consecutive_zero_parses, 0);
    assert_eq!(r4.health.status, HealthStatus::Healthy);
    assert!(
        !t4.recorded_requests()
            .iter()
            .any(|r| r.url.contains("?page=3"))
    );

    // 5. Anti-bot block on page 2 aborts immediately: no page 3, no Stage 2 details, no inserts,
    // preserves old ETag/last_listing_ids/last_success_at, and triggers 3-strike warning from 2->3.
    let t5 = FakeTransport::new();
    let s5 = MemoryScraperStore::default();
    t5.push_response(
        "https://kafiil.com/projects",
        html_resp(
            "https://kafiil.com/projects",
            200,
            &make_kafiil_listing_html(&p1),
            &[("etag", "\"new-etag\"")],
        ),
    );
    t5.push_response(
        "https://kafiil.com/projects?page=2",
        html_resp(
            "https://kafiil.com/projects?page=2",
            403,
            "<html><title>Just a moment...</title></html>",
            &[],
        ),
    );
    let old_ts = now - ChronoDuration::minutes(40);
    let old_ids: Vec<String> = (1001..=1010).map(|id| id.to_string()).collect();
    let mut h5 = PlatformHealth::new(Platform::Kafiil);
    h5.last_success_at = Some(old_ts);
    h5.last_etag = Some("\"old-etag\"".into());
    h5.last_listing_ids = old_ids.clone();
    h5.consecutive_http_failures = 2;
    let r5 = ScraperEngine::new(t5.clone(), FakeClock::new(now))
        .with_catchup_config(catchup_zero)
        .poll_platform(Platform::Kafiil, h5, &s5, true, false, "00:00", "00:00")
        .await;
    assert_eq!(r5.pages_fetched, 2);
    assert!(r5.inserted_jobs.is_empty());
    assert_eq!(r5.health.status, HealthStatus::Warning);
    assert_eq!(r5.health.consecutive_http_failures, 3);
    assert!(r5.warning.is_some());
    assert!(r5.health.backoff_until.is_some());
    assert_eq!(r5.health.last_etag.as_deref(), Some("\"old-etag\""));
    assert_eq!(r5.health.last_listing_ids, old_ids);
    assert_eq!(r5.health.last_success_at, Some(old_ts));
    assert!(
        !t5.recorded_requests()
            .iter()
            .any(|r| r.url.contains("?page=3") || r.url.contains("/project/"))
    );
}

#[tokio::test]
async fn kafiil_catchup_honors_inter_page_delay_and_non_kafiil_stays_single_page() {
    use radar_core::{CoverageCheckConfig, PaginatedCatchUpConfig};
    use std::time::Duration;

    let now = Utc.with_ymd_and_hms(2026, 12, 29, 12, 0, 0).unwrap();
    let t_delay = FakeTransport::new();
    let s_delay = MemoryScraperStore::default();
    let p1: Vec<u64> = (5001..=5010).rev().collect();
    let p2: Vec<u64> = (4991..=5000).rev().collect();
    stub_kafiil_page_and_details(&t_delay, "https://kafiil.com/projects", &p1);
    stub_kafiil_page_and_details(&t_delay, "https://kafiil.com/projects?page=2", &p2);
    t_delay.push_response(
        "https://kafiil.com/projects?page=3",
        html_resp(
            "https://kafiil.com/projects?page=3",
            200,
            "<html><body></body></html>",
            &[],
        ),
    );
    let mut h_delay = PlatformHealth::new(Platform::Kafiil);
    h_delay.last_success_at = Some(now - ChronoDuration::minutes(10));
    let start = tokio::time::Instant::now();
    let res = ScraperEngine::new(t_delay.clone(), FakeClock::new(now))
        .with_catchup_config(PaginatedCatchUpConfig {
            max_pages: 3,
            inter_page_delay: Duration::from_millis(30),
            max_detail_fetches: 5,
        })
        .poll_platform(
            Platform::Kafiil,
            h_delay,
            &s_delay,
            true,
            false,
            "00:00",
            "00:00",
        )
        .await;
    assert!(
        start.elapsed() >= Duration::from_millis(55),
        "expected >=2 inter-page sleeps totaling ~60ms, got {:?}",
        start.elapsed()
    );
    assert_eq!(res.pages_fetched, 3);
    assert_eq!(res.inserted_jobs.len(), 20);
    assert_eq!(res.detail_fetches_deferred, 15);

    // Non-Kafiil (Mostaql) never paginates even when raw gap exceeds threshold.
    let t_mostaql = FakeTransport::new();
    let s_mostaql = MemoryScraperStore::default();
    let m_ids: Vec<u64> = (9001..=9010).collect();
    t_mostaql.push_response(
        "https://mostaql.com/projects",
        html_resp(
            "https://mostaql.com/projects",
            200,
            &make_mostaql_listing_html(&m_ids),
            &[],
        ),
    );
    for id in &m_ids {
        let u = format!("https://mostaql.com/project/{id}-sample");
        t_mostaql.set_default(&u, html_resp(&u, 200, MOSTAQL_DETAIL, &[]));
    }
    let mut h_mostaql = PlatformHealth::new(Platform::Mostaql);
    h_mostaql.last_success_at = Some(now - ChronoDuration::hours(1));
    let m_res = ScraperEngine::new(t_mostaql.clone(), FakeClock::new(now))
        .with_catchup_config(PaginatedCatchUpConfig {
            max_pages: 3,
            inter_page_delay: Duration::ZERO,
            max_detail_fetches: 2,
        })
        .poll_platform_with_coverage(
            Platform::Mostaql,
            h_mostaql,
            &s_mostaql,
            true,
            false,
            "00:00",
            "00:00",
            CoverageCheckConfig::default(),
        )
        .await;
    assert_eq!(m_res.pages_fetched, 1);
    assert_eq!(m_res.detail_fetches_deferred, 0);
    assert!(
        !t_mostaql
            .recorded_requests()
            .iter()
            .any(|r| r.url.contains("?page="))
    );
}

const MOSTAQL_RSS: &str = include_str!("../../../fixtures/mostaql/rss.xml");
const NAFEZLY_FEED: &str = include_str!("../../../fixtures/nafezly/feed.xml");

fn xml_resp(url: &str, status: u16, body: &str, headers: &[(&str, &str)]) -> HttpResponse {
    let mut map = BTreeMap::new();
    map.insert(
        "content-type".to_string(),
        "text/xml; charset=UTF-8".to_string(),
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

#[test]
fn recorded_mostaql_and_nafezly_rss_fixtures_parse_canonically() {
    let mostaql = parser_for(Platform::Mostaql)
        .parse_rss(MOSTAQL_RSS)
        .expect("mostaql RSS fixture should parse");
    assert_eq!(mostaql.len(), 5);
    assert_eq!(mostaql[0].external_id, "1301496");
    assert_eq!(mostaql[0].url, "https://mostaql.com/project/1301496");
    assert!(mostaql[0].url.starts_with("https://mostaql.com/project/"));
    assert!(mostaql[0].excerpt.as_deref().is_some_and(|s| !s.is_empty()));
    assert_eq!(
        mostaql[0].posted_at,
        Some(Utc.with_ymd_and_hms(2026, 12, 29, 19, 49, 56).unwrap())
    );
    assert_eq!(
        mostaql[0].posted_raw.as_deref(),
        Some("Tue, 29 Dec 2026 19:49:56 +0000")
    );
    assert!(mostaql.iter().all(|s| s.platform == Platform::Mostaql));
    assert!(mostaql.iter().all(|s| !s.url.contains("/go/")));

    let nafezly = parser_for(Platform::Nafezly)
        .parse_rss(NAFEZLY_FEED)
        .expect("nafezly RSS fixture (with leading blank line) should parse");
    assert_eq!(nafezly.len(), 5);
    assert_eq!(nafezly[0].external_id, "60810");
    assert!(
        nafezly[0]
            .url
            .starts_with("https://nafezly.com/project/60810-")
    );
    assert!(
        nafezly[0]
            .excerpt
            .as_deref()
            .is_some_and(|s| s.contains('\n') && s.len() > 200),
        "expected full multi-paragraph Nafezly description from RSS"
    );
    assert_eq!(
        nafezly[0].posted_at,
        Some(Utc.with_ymd_and_hms(2026, 12, 29, 20, 17, 37).unwrap())
    );
    assert!(nafezly.iter().all(|s| s.platform == Platform::Nafezly));

    // Unsupported platforms reject RSS parsing explicitly.
    assert!(
        parser_for(Platform::Khamsat)
            .parse_rss(MOSTAQL_RSS)
            .is_err()
    );
    assert!(
        parser_for(Platform::Kafiil)
            .parse_rss(NAFEZLY_FEED)
            .is_err()
    );
}

#[test]
fn rss_parser_handles_malformed_xml_unsafe_links_html_and_plain_angle_brackets() {
    let mp = parser_for(Platform::Mostaql);
    for bad in [
        "",
        "   ",
        "<html><body>blocked</body></html>",
        "<rss version=\"2.0\"><channel><item><title>unclosed</channel></rss>",
        "<rss version=\"2.0\"></rss>",
        "<feed xmlns=\"http://www.w3.org/2005/Atom\"></feed>",
    ] {
        assert!(mp.parse_rss(bad).is_err(), "expected error for: {bad}");
    }

    let edge_xml = r#"
    <?xml version="1.0" encoding="UTF-8"?>
    <rss xmlns:content="http://purl.org/rss/1.0/modules/content/" version="2.0">
      <channel>
        <item>
          <title>Valid go link with query</title>
          <link>https://mostaql.com/go/999001?utm=rss#top</link>
          <description>Need x &lt; 5 and y &gt; 3 in Rust</description>
          <pubDate>Tue, 29 Dec 2026 12:00:00 +0000</pubDate>
        </item>
        <item>
          <title>Duplicate ID should drop</title>
          <link>https://mostaql.com/project/999001-slug?foo=bar</link>
          <description>duplicate</description>
        </item>
        <item>
          <title>Insecure HTTP link rejected</title>
          <link>http://mostaql.com/go/999002</link>
          <description>bad</description>
        </item>
        <item>
          <title>Foreign host rejected</title>
          <link>https://evil.example/go/999003</link>
          <description>bad</description>
        </item>
        <item>
          <title>Userinfo link rejected</title>
          <link>https://user:pass@mostaql.com/go/999004</link>
          <description>bad</description>
        </item>
        <item>
          <title>Create link rejected</title>
          <link>https://mostaql.com/project/create?template=999005</link>
          <description>bad</description>
        </item>
        <item>
          <title>HTML and content:encoded</title>
          <link>https://mostaql.com/project/999006-slug?utm=1#frag</link>
          <description>short</description>
          <content:encoded><![CDATA[<p>First paragraph</p><p>Second <b>bold</b> paragraph</p>]]></content:encoded>
        </item>
      </channel>
    </rss>"#;

    let parsed = mp.parse_rss(edge_xml).expect("edge feed parses");
    assert_eq!(parsed.len(), 2);
    assert_eq!(parsed[0].external_id, "999001");
    assert_eq!(parsed[0].url, "https://mostaql.com/project/999001");
    assert_eq!(
        parsed[0].excerpt.as_deref(),
        Some("Need x < 5 and y > 3 in Rust")
    );
    assert_eq!(parsed[1].external_id, "999006");
    assert_eq!(parsed[1].url, "https://mostaql.com/project/999006-slug");
    assert_eq!(
        parsed[1].excerpt.as_deref(),
        Some("First paragraph\nSecond bold paragraph")
    );
}

#[tokio::test]
async fn rss_primary_deduplicates_with_html_fills_nafezly_description_and_separates_etags() {
    use radar_core::{CoverageCheckConfig, ListingSourceMode};

    let now = Utc.with_ymd_and_hms(2026, 12, 29, 12, 0, 0).unwrap();
    let clock = FakeClock::new(now);
    let transport = FakeTransport::new();
    let store = MemoryScraperStore::default();

    // 1. Mostaql RSS item 1293010 matches fixtures/mostaql/list.html external_id 1293010.
    let matching_mostaql_rss = r#"<?xml version="1.0" encoding="UTF-8"?>
    <rss version="2.0"><channel>
      <item>
        <title>تصميم معماري</title>
        <link>https://mostaql.com/go/1293010</link>
        <description>وصف مختصر من RSS</description>
        <pubDate>Sat, 14 Nov 2026 12:06:32 +0000</pubDate>
      </item>
    </channel></rss>"#;
    transport.push_response(
        "https://mostaql.com/rss",
        xml_resp(
            "https://mostaql.com/rss",
            200,
            matching_mostaql_rss,
            &[
                ("etag", "\"rss-m-1\""),
                ("last-modified", "Tue, 29 Dec 2026 10:00:00 GMT"),
            ],
        ),
    );
    transport.set_default(
        "https://mostaql.com/project/1293010",
        html_resp(
            "https://mostaql.com/project/1293010",
            200,
            MOSTAQL_DETAIL,
            &[],
        ),
    );
    transport.set_default(
        Platform::Mostaql.listing_url(),
        html_resp(
            Platform::Mostaql.listing_url(),
            200,
            MOSTAQL_LIST,
            &[
                ("etag", "\"html-m-1\""),
                ("last-modified", "Tue, 29 Dec 2026 09:00:00 GMT"),
            ],
        ),
    );
    transport.set_default(
        "https://mostaql.com/project/1293009-ads",
        html_resp(
            "https://mostaql.com/project/1293009-ads",
            200,
            MOSTAQL_DETAIL,
            &[],
        ),
    );

    let mut m_health = PlatformHealth::new(Platform::Mostaql);
    m_health.last_etag = Some("\"html-m-prev\"".into());
    m_health.last_modified = Some("Mon, 28 Dec 2026 08:00:00 GMT".into());

    let engine = ScraperEngine::new(transport.clone(), clock.clone());
    let r1 = engine
        .poll_platform_with_source(
            Platform::Mostaql,
            m_health,
            &store,
            true,
            false,
            "00:00",
            "00:00",
            CoverageCheckConfig::default(),
            ListingSourceMode::RssPrimary,
        )
        .await;
    assert!(r1.used_rss);
    assert_eq!(r1.inserted_jobs.len(), 1);
    assert_eq!(r1.inserted_jobs[0].external_id, "1293010");
    assert_eq!(r1.health.last_rss_etag.as_deref(), Some("\"rss-m-1\""));
    assert_eq!(
        r1.health.last_rss_modified.as_deref(),
        Some("Tue, 29 Dec 2026 10:00:00 GMT")
    );
    assert_eq!(r1.health.last_etag.as_deref(), Some("\"html-m-prev\""));
    assert_eq!(
        r1.health.last_modified.as_deref(),
        Some("Mon, 28 Dec 2026 08:00:00 GMT")
    );
    // First RSS request MUST NOT carry HTML conditional headers.
    let first_req = &transport.recorded_requests()[0];
    assert_eq!(first_req.url, "https://mostaql.com/rss");
    assert_eq!(first_req.if_none_match, None);
    assert_eq!(first_req.if_modified_since, None);

    // 2. Subsequent RSS 304 sends ONLY RSS conditional headers and preserves HTML headers.
    transport.push_response(
        "https://mostaql.com/rss",
        xml_resp("https://mostaql.com/rss", 304, "", &[]),
    );
    let r2 = engine
        .poll_platform_with_source(
            Platform::Mostaql,
            r1.health,
            &store,
            true,
            false,
            "00:00",
            "00:00",
            CoverageCheckConfig::default(),
            ListingSourceMode::RssPrimary,
        )
        .await;
    let rss_304_req = transport
        .recorded_requests()
        .into_iter()
        .find(|r| r.if_none_match.as_deref() == Some("\"rss-m-1\""))
        .expect("expected RSS conditional GET");
    assert_eq!(rss_304_req.url, "https://mostaql.com/rss");
    assert_eq!(
        rss_304_req.if_modified_since.as_deref(),
        Some("Tue, 29 Dec 2026 10:00:00 GMT")
    );
    assert_eq!(r2.health.status, HealthStatus::Healthy);
    assert_eq!(r2.health.last_etag.as_deref(), Some("\"html-m-prev\""));

    // 3. Switch to HTML: inserts ONLY 1293009 (zero duplicate for 1293010!) and sends HTML headers.
    let r3 = engine
        .poll_platform_with_source(
            Platform::Mostaql,
            r2.health,
            &store,
            true,
            false,
            "00:00",
            "00:00",
            CoverageCheckConfig::default(),
            ListingSourceMode::HtmlOnly,
        )
        .await;
    assert!(!r3.used_rss);
    assert_eq!(r3.inserted_jobs.len(), 1);
    assert_eq!(r3.inserted_jobs[0].external_id, "1293009");
    let html_req = transport
        .recorded_requests()
        .into_iter()
        .find(|r| r.url == Platform::Mostaql.listing_url())
        .expect("expected HTML GET");
    assert_eq!(html_req.if_none_match.as_deref(), Some("\"html-m-prev\""));
    assert_eq!(r3.health.last_etag.as_deref(), Some("\"html-m-1\""));
    assert_eq!(r3.health.last_rss_etag.as_deref(), Some("\"rss-m-1\""));

    // 4. Nafezly RSS populates full description even if Stage 2 detail fetch returns 502.
    let nf_transport = FakeTransport::new();
    nf_transport.push_response(
        "https://nafezly.com/feed",
        xml_resp(
            "https://nafezly.com/feed",
            200,
            NAFEZLY_FEED,
            &[("etag", "\"nf-rss-1\"")],
        ),
    );
    let nf_engine = ScraperEngine::new(nf_transport.clone(), clock);
    let nf_res = nf_engine
        .poll_platform_with_source(
            Platform::Nafezly,
            PlatformHealth::new(Platform::Nafezly),
            &store,
            true,
            false,
            "00:00",
            "00:00",
            CoverageCheckConfig::default(),
            ListingSourceMode::RssPrimary,
        )
        .await;
    assert!(nf_res.used_rss);
    assert_eq!(nf_res.inserted_jobs.len(), 5);
    assert!(
        nf_res.inserted_jobs[0].description.len() > 200,
        "expected Nafezly RSS description preserved when Stage 2 fails"
    );
    assert_eq!(nf_res.health.last_rss_etag.as_deref(), Some("\"nf-rss-1\""));
    assert_eq!(nf_res.health.last_etag, None);

    // 5. Malformed RSS feed records Warning without corrupting stored ETags.
    let bad_transport = FakeTransport::new();
    bad_transport.push_response(
        "https://mostaql.com/rss",
        xml_resp(
            "https://mostaql.com/rss",
            200,
            "<rss><broken",
            &[("etag", "\"bad-etag\"")],
        ),
    );
    let bad_res = ScraperEngine::new(bad_transport, FakeClock::new(now))
        .poll_platform_with_source(
            Platform::Mostaql,
            r3.health,
            &store,
            true,
            false,
            "00:00",
            "00:00",
            CoverageCheckConfig::default(),
            ListingSourceMode::RssPrimary,
        )
        .await;
    assert_eq!(bad_res.health.status, HealthStatus::Warning);
    assert!(
        bad_res
            .health
            .last_error
            .as_deref()
            .is_some_and(|e| e.contains("malformed RSS XML"))
    );
    assert_eq!(bad_res.health.last_etag.as_deref(), Some("\"html-m-1\""));
    assert_eq!(bad_res.health.last_rss_etag.as_deref(), Some("\"rss-m-1\""));
}

#[tokio::test]
async fn rss_fallback_activates_after_three_html_blocks_and_returns_to_html_when_healthy() {
    use radar_core::{CoverageCheckConfig, ListingSourceMode, RSS_FALLBACK_BLOCK_THRESHOLD};

    let now = Utc.with_ymd_and_hms(2026, 12, 29, 12, 0, 0).unwrap();
    let clock = FakeClock::new(now);
    let transport = FakeTransport::new();
    let store = MemoryScraperStore::default();
    let engine = ScraperEngine::new(transport.clone(), clock.clone());

    let mut health = PlatformHealth::new(Platform::Mostaql);
    health.last_etag = Some("\"html-old\"".into());
    health.last_modified = Some("Mon, 28 Dec 2026 00:00:00 GMT".into());

    // 3 consecutive HTML 202 WAF blocks activate rss_fallback_active.
    for strike in 1..=RSS_FALLBACK_BLOCK_THRESHOLD {
        transport.push_response(
            Platform::Mostaql.listing_url(),
            html_resp(Platform::Mostaql.listing_url(), 202, "waf challenge", &[]),
        );
        let res = engine
            .poll_platform_with_source(
                Platform::Mostaql,
                health,
                &store,
                true,
                false,
                "00:00",
                "00:00",
                CoverageCheckConfig::default(),
                ListingSourceMode::RssFallback,
            )
            .await;
        assert!(!res.used_rss);
        assert_eq!(res.health.consecutive_http_failures, strike);
        health = res.health;
        if strike < RSS_FALLBACK_BLOCK_THRESHOLD {
            assert!(!health.rss_fallback_active);
            clock.advance(ChronoDuration::seconds(
                health
                    .backoff_until
                    .unwrap()
                    .signed_duration_since(clock.now_utc())
                    .num_seconds()
                    + 1,
            ));
        } else {
            assert!(health.rss_fallback_active);
            assert!(res.warning.is_some());
        }
    }

    // While still inside HTML backoff window, poll 4 MUST use RSS with NO HTML conditional headers!
    let req_before_rss = transport.recorded_requests().len();
    transport.push_response(
        "https://mostaql.com/rss",
        xml_resp(
            "https://mostaql.com/rss",
            200,
            MOSTAQL_RSS,
            &[("etag", "\"rss-fb-1\"")],
        ),
    );
    let r_fb = engine
        .poll_platform_with_source(
            Platform::Mostaql,
            health,
            &store,
            true,
            false,
            "00:00",
            "00:00",
            CoverageCheckConfig::default(),
            ListingSourceMode::RssFallback,
        )
        .await;
    assert!(r_fb.used_rss);
    assert_eq!(r_fb.health.status, HealthStatus::Healthy);
    assert!(r_fb.health.rss_fallback_active);
    assert_eq!(r_fb.health.total_inserted, 5);
    assert_eq!(r_fb.health.last_etag.as_deref(), Some("\"html-old\""));
    assert_eq!(r_fb.health.last_rss_etag.as_deref(), Some("\"rss-fb-1\""));
    assert!(r_fb.health.backoff_until.is_some());
    let fb_req = &transport.recorded_requests()[req_before_rss];
    assert_eq!(fb_req.url, "https://mostaql.com/rss");
    assert_eq!(fb_req.if_none_match, None);
    assert_eq!(fb_req.if_modified_since, None);

    // Once HTML backoff expires, poll 5 probes HTML using HTML ETag and clears rss_fallback_active!
    let remaining = r_fb
        .health
        .backoff_until
        .unwrap()
        .signed_duration_since(clock.now_utc())
        .num_seconds();
    clock.advance(ChronoDuration::seconds(remaining + 1));
    let req_before_html = transport.recorded_requests().len();
    transport.push_response(
        Platform::Mostaql.listing_url(),
        html_resp(
            Platform::Mostaql.listing_url(),
            200,
            MOSTAQL_LIST,
            &[("etag", "\"html-recovered\"")],
        ),
    );
    let r_rec = engine
        .poll_platform_with_source(
            Platform::Mostaql,
            r_fb.health,
            &store,
            true,
            false,
            "00:00",
            "00:00",
            CoverageCheckConfig::default(),
            ListingSourceMode::RssFallback,
        )
        .await;
    assert!(!r_rec.used_rss);
    assert!(!r_rec.health.rss_fallback_active);
    assert_eq!(r_rec.health.consecutive_http_failures, 0);
    assert_eq!(r_rec.health.backoff_until, None);
    assert_eq!(
        r_rec.health.last_etag.as_deref(),
        Some("\"html-recovered\"")
    );
    assert_eq!(r_rec.health.last_rss_etag.as_deref(), Some("\"rss-fb-1\""));
    let rec_req = &transport.recorded_requests()[req_before_html];
    assert_eq!(rec_req.url, Platform::Mostaql.listing_url());
    assert_eq!(rec_req.if_none_match.as_deref(), Some("\"html-old\""));
}

#[tokio::test]
async fn unsupported_platform_ignores_rss_mode_and_rss_block_pauses_fallback() {
    use radar_core::{CoverageCheckConfig, ListingSourceMode};

    let now = Utc.with_ymd_and_hms(2026, 12, 29, 12, 0, 0).unwrap();
    let transport = FakeTransport::new();
    let store = MemoryScraperStore::default();
    transport.push_response(
        Platform::Khamsat.listing_url(),
        html_resp(Platform::Khamsat.listing_url(), 200, KHAMSAT_LIST, &[]),
    );
    let res = ScraperEngine::new(transport.clone(), FakeClock::new(now))
        .poll_platform_with_source(
            Platform::Khamsat,
            PlatformHealth::new(Platform::Khamsat),
            &store,
            true,
            false,
            "00:00",
            "00:00",
            CoverageCheckConfig::default(),
            ListingSourceMode::RssPrimary,
        )
        .await;
    assert!(!res.used_rss);
    assert_eq!(
        transport.recorded_requests()[0].url,
        Platform::Khamsat.listing_url()
    );

    // If RSS itself hits an anti-bot block during fallback, rss_fallback_active resets to false.
    let mut active_fb = PlatformHealth::new(Platform::Mostaql);
    active_fb.rss_fallback_active = true;
    active_fb.consecutive_http_failures = 3;
    active_fb.backoff_until = Some(now + ChronoDuration::minutes(5));
    let fb_transport = FakeTransport::new();
    fb_transport.push_response(
        "https://mostaql.com/rss",
        xml_resp("https://mostaql.com/rss", 429, "rate limited", &[]),
    );
    let blocked = ScraperEngine::new(fb_transport, FakeClock::new(now))
        .poll_platform_with_source(
            Platform::Mostaql,
            active_fb,
            &store,
            true,
            false,
            "00:00",
            "00:00",
            CoverageCheckConfig::default(),
            ListingSourceMode::RssFallback,
        )
        .await;
    assert!(blocked.used_rss);
    assert!(!blocked.health.rss_fallback_active);
    assert_eq!(blocked.health.consecutive_http_failures, 4);
}

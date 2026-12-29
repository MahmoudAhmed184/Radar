use chrono::{DateTime, Duration, Utc};
use radar_core::{
    Platform, ProposalOrigin, ProposalRecord, ProposalStatus, ProposalSyncAuthStatus,
    ProposalSyncState, compute_applications_summary, compute_mostaql_quota_summary,
    extract_job_id_from_url, format_countdown_minutes, normalize_proposal_status,
    parse_kafiil_my_bids_page, parse_khamsat_logged_in_username, parse_khamsat_request_my_proposal,
    parse_mostaql_bids_page, parse_mostaql_homepage_quota, parse_nafezly_dashboard_offer_counts,
    parse_nafezly_offers_page, parser_for,
};
use std::fs;
use std::path::PathBuf;

fn fixture_path(rel: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("fixtures")
        .join(rel)
}

fn read_fixture(rel: &str) -> String {
    fs::read_to_string(fixture_path(rel)).expect("fixture should exist")
}

fn utc(s: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(s)
        .expect("valid RFC3339")
        .with_timezone(&Utc)
}

fn sample_proposal(
    id: i64,
    platform: Platform,
    source: ProposalOrigin,
    status: ProposalStatus,
    submitted_at: Option<DateTime<Utc>>,
    is_hidden: bool,
) -> ProposalRecord {
    let now = utc("2026-12-25T16:00:00Z");
    ProposalRecord {
        id,
        job_id: None,
        platform,
        external_job_id: Some(format!("100{id}")),
        external_bid_id: Some(format!("900{id}")),
        source,
        project_title: format!("Project {id}"),
        project_url: format!("https://mostaql.com/project/100{id}"),
        status,
        raw_status: None,
        bid_amount: Some(200.0),
        currency: Some("USD".into()),
        duration_days: Some(5),
        body: None,
        notes: None,
        submitted_at,
        last_seen_at: Some(now),
        is_hidden,
        is_pinned: false,
        language: None,
        skills: Vec::new(),
        category: None,
        outcome: None,
        created_at: now,
        updated_at: now,
    }
}

#[test]
fn parses_mostaql_dashboard_bids_json_fixture_with_statuses_and_row_warnings() {
    let raw = read_fixture("mostaql_dashboard_bids_page1.json");
    let page = parse_mostaql_bids_page(&raw).expect("valid json fixture");

    assert_eq!(page.total_count, Some(9));
    assert_eq!(page.raw_collection_len, 9);
    assert_eq!(page.proposals.len(), 8);
    assert_eq!(page.warnings.len(), 1);
    assert!(page.warnings[0].contains("collection[8]"));

    let p0 = &page.proposals[0];
    assert_eq!(p0.external_bid_id.as_deref(), Some("900101"));
    assert_eq!(p0.external_job_id.as_deref(), Some("1293010"));
    assert_eq!(
        p0.project_url.as_deref(),
        Some("https://mostaql.com/project/1293010-rust-extension")
    );
    assert_eq!(
        p0.project_title.as_deref(),
        Some("Build Browser Extension with Rust & TypeScript")
    );
    assert_eq!(p0.status, ProposalStatus::Pending);
    assert_eq!(p0.raw_status.as_deref(), Some("بانتظار الموافقة"));
    assert_eq!(p0.bid_amount, Some(750.0));
    assert_eq!(p0.currency.as_deref(), Some("USD"));
    assert_eq!(p0.duration_days, Some(10));
    assert_eq!(p0.submitted_at, Some(utc("2026-12-25T14:30:00Z")));
    assert_eq!(
        p0.body.as_deref(),
        Some("I can build the extension with clean Rust WASM modules.")
    );

    // Relative href resolves against https://mostaql.com.
    let p1 = &page.proposals[1];
    assert_eq!(p1.external_job_id.as_deref(), Some("1293011"));
    assert_eq!(
        p1.project_url.as_deref(),
        Some("https://mostaql.com/project/1293011-sqlite-sync")
    );
    assert_eq!(p1.status, ProposalStatus::InProgress);
    assert_eq!(p1.bid_amount, Some(500.0));
    assert_eq!(p1.currency.as_deref(), Some("USD"));

    // Remaining statuses including non-USD currency, cancelled vs withdrawn, and unknown verbatim.
    assert_eq!(page.proposals[2].status, ProposalStatus::Completed);
    assert_eq!(
        page.proposals[2].submitted_at,
        Some(utc("2026-12-10T12:00:00Z"))
    );
    assert_eq!(page.proposals[3].status, ProposalStatus::Excluded);
    assert_eq!(page.proposals[4].status, ProposalStatus::Closed);
    assert_eq!(page.proposals[4].raw_status.as_deref(), Some("مُغلق"));
    assert_eq!(page.proposals[4].bid_amount, Some(250.0));
    assert_eq!(page.proposals[4].currency.as_deref(), Some("EUR"));
    assert_eq!(page.proposals[5].status, ProposalStatus::Cancelled);
    assert_eq!(page.proposals[6].status, ProposalStatus::Withdrawn);
    assert_eq!(page.proposals[7].status, ProposalStatus::Unknown);
    assert_eq!(
        page.proposals[7].raw_status.as_deref(),
        Some("قيد المراجعة الإدارية")
    );
}

#[test]
fn parses_mostaql_html_rows_next_page_hint_and_body_fields() {
    let html = r#"
    <table><tbody>
      <tr class="bid-row">
        <td class="info-td row-td">
          <h2 class="mrg--bt-reset">
            <span class="text-zeta"><bdi class="label label-prj-closed">مُغلق</bdi></span>
            <a href="https://mostaql.com/project/1243465-law-office-site?bid=9863502">تصميم صفحة ويب لمكتب محاماة</a>
          </h2>
          <ul class="project__meta list-meta-items">
            <li class="text-muted"><i class="fa fa-money"></i> <span dir="rtl">$100.00</span></li>
            <li class="text-muted"><i class="fa fa-clock-o"></i> أضيف منذ <time datetime="2026-05-24 14:45:51">7 أشهر</time></li>
            <li class="text-muted"><i class="fa fa-calendar"></i> مدة التنفيذ 10 أيام</li>
          </ul>
          <div class="mrg--tt">
            <p class="text-wrapper-div project__brief ">
              <a href="https://mostaql.com/project/1243465-law-office-site?bid=9863502" class="details-url">
                وعليكم السلام، أستطيع تنفيذ الصفحة بتصميم متجاوب وواضح.
              </a>
            </p>
          </div>
        </td>
      </tr>
      <tr class="bid-row">
        <td class="info-td row-td">
          <h2>
            <bdi class="label label-prj-pending">بانتظار الموافقة</bdi>
            <a href="https://mostaql.com/project/1225680-notion-templates?bid=9719503">تصميم قوالب Notion</a>
          </h2>
          <ul class="project__meta">
            <li><i class="fa fa-money"></i> <span>$75.00</span></li>
            <li><i class="fa fa-calendar"></i> مدة التنفيذ يوم</li>
          </ul>
          <p class="project__brief"><a href="https://mostaql.com/project/1225680-notion-templates?bid=9719503">خبرة عملية في بناء قوالب Notion.</a></p>
        </td>
      </tr>
      <tr class="bid-row"><td><h2>No Link Row</h2></td></tr>
    </tbody></table>
    <a rel="next" href="https://mostaql.com/dashboard/bids?page=2">Next</a>
    "#;
    let page = parse_mostaql_bids_page(html).expect("valid html fallback");
    assert_eq!(page.raw_collection_len, 3);
    assert_eq!(page.proposals.len(), 2);
    assert_eq!(page.warnings.len(), 1);
    assert_eq!(page.has_next_page_hint, Some(true));

    let first = &page.proposals[0];
    assert_eq!(first.external_bid_id.as_deref(), Some("9863502"));
    assert_eq!(first.external_job_id.as_deref(), Some("1243465"));
    assert_eq!(first.duration_days, Some(10));
    assert_eq!(first.bid_amount, Some(100.0));
    assert_eq!(first.currency.as_deref(), Some("USD"));
    assert_eq!(first.status, ProposalStatus::Closed);
    assert!(
        first
            .body
            .as_deref()
            .is_some_and(|b| b.contains("أستطيع تنفيذ الصفحة"))
    );

    let second = &page.proposals[1];
    assert_eq!(second.external_bid_id.as_deref(), Some("9719503"));
    assert_eq!(second.duration_days, Some(1));
    assert!(
        second
            .body
            .as_deref()
            .is_some_and(|b| b.contains("قوالب Notion"))
    );
}

#[test]
fn normalizes_arabic_proposal_statuses() {
    for (raw, default_pending, want) in [
        (Some("بانتظار الموافقة"), false, ProposalStatus::Pending),
        (Some("قيد التنفيذ"), false, ProposalStatus::InProgress),
        (Some("جاري العمل"), false, ProposalStatus::InProgress),
        (Some("مكتمل"), false, ProposalStatus::Completed),
        (Some("مستبعد"), false, ProposalStatus::Excluded),
        (Some("مُغلق"), false, ProposalStatus::Closed),
        (Some("مغلق"), false, ProposalStatus::Closed),
        (Some("ملغي"), false, ProposalStatus::Cancelled),
        (Some("ملغى"), false, ProposalStatus::Cancelled),
        (Some("تم سحب العرض"), false, ProposalStatus::Withdrawn),
        (Some("منسحب"), false, ProposalStatus::Withdrawn),
        (
            Some("حالة جديدة غير معروفة"),
            false,
            ProposalStatus::Unknown,
        ),
        (None, false, ProposalStatus::Unknown),
        (Some("   "), true, ProposalStatus::Pending),
    ] {
        assert_eq!(
            normalize_proposal_status(raw, default_pending),
            want,
            "{raw:?}"
        );
    }
}

#[test]
fn parses_mostaql_homepage_quota_and_missing_fallback() {
    let html = read_fixture("mostaql_homepage_quota.html");
    let now = utc("2026-12-25T16:00:00Z");
    let quota = parse_mostaql_homepage_quota(&html, now).expect("quota present");
    assert_eq!(quota.available_bids, Some(8));
    assert_eq!(quota.fetched_at, now);
    assert_eq!(quota.active_projects_count, None);

    // Supports Eastern Arabic digits and active projects count.
    let arabic = r#"<a href="/dashboard/bids"><span class="text-alpha">١٢</span></a>"#;
    assert_eq!(
        parse_mostaql_homepage_quota(arabic, now).and_then(|q| q.available_bids),
        Some(12)
    );
    let home = r#"
      <a href="https://mostaql.com/dashboard/bids"><span class="text-alpha">30</span></a>
      <a href="https://mostaql.com/dashboard/bids?status=processing"><div>2 قيد التنفيذ</div></a>
    "#;
    let active = parse_mostaql_homepage_quota(home, now).unwrap();
    assert_eq!(active.available_bids, Some(30));
    assert_eq!(active.active_projects_count, Some(2));

    // Returns None when absent or non-numeric.
    assert_eq!(parse_mostaql_homepage_quota("<div>empty</div>", now), None);
    assert_eq!(
        parse_mostaql_homepage_quota(
            r#"<a href="/dashboard/bids"><span class="text-alpha">—</span></a>"#,
            now
        ),
        None
    );
}

#[test]
fn url_job_id_extractor_matches_existing_platform_scrapers() {
    let cases = [
        (Platform::Mostaql, "mostaql/list.html"),
        (Platform::Khamsat, "khamsat/list.html"),
        (Platform::Nafezly, "nafezly/list.html"),
        (Platform::Kafiil, "kafiil/list.html"),
    ];
    for (platform, rel) in cases {
        let html = read_fixture(rel);
        let jobs = parser_for(platform).parse_listing(&html);
        assert!(
            !jobs.is_empty(),
            "expected at least one listing in fixture {rel}"
        );
        for stub in jobs {
            assert_eq!(
                extract_job_id_from_url(platform, &stub.url).as_deref(),
                Some(stub.external_id.as_str()),
                "mismatch for {platform:?} url={}",
                stub.url
            );
        }
    }

    // Extra edge cases: relative paths, www host, create path rejection, wrong host rejection.
    assert_eq!(
        extract_job_id_from_url(Platform::Mostaql, "/projects/99881-app").as_deref(),
        Some("99881")
    );
    assert_eq!(
        extract_job_id_from_url(
            Platform::Khamsat,
            "https://www.khamsat.com/community/requests/445566"
        )
        .as_deref(),
        Some("445566")
    );
    assert_eq!(
        extract_job_id_from_url(Platform::Mostaql, "https://mostaql.com/project/create"),
        None
    );
    assert_eq!(
        extract_job_id_from_url(Platform::Mostaql, "https://mostaql.com/project/create/123"),
        None
    );
    assert_eq!(
        extract_job_id_from_url(Platform::Nafezly, "https://mostaql.com/project/12345"),
        None
    );
    assert_eq!(
        extract_job_id_from_url(Platform::Kafiil, "javascript:alert(1)"),
        None
    );
}

#[test]
fn quota_summary_and_applications_summary_follow_exact_window_rules() {
    let now = utc("2026-12-25T16:00:00Z");
    let proposals = vec![
        // Counted in both Last 24h and Mostaql 30d.
        sample_proposal(
            1,
            Platform::Mostaql,
            ProposalOrigin::Extension,
            ProposalStatus::Pending,
            Some(now - Duration::hours(3)),
            false,
        ),
        // Hidden Mostaql row: EXCLUDED from summary strip, INCLUDED in Mostaql 30d quota.
        sample_proposal(
            2,
            Platform::Mostaql,
            ProposalOrigin::Manual,
            ProposalStatus::Completed,
            Some(now - Duration::days(20)),
            true,
        ),
        // NULL submitted_at: EXCLUDED from 30d quota and Last 24h.
        sample_proposal(
            3,
            Platform::Mostaql,
            ProposalOrigin::Both,
            ProposalStatus::InProgress,
            None,
            false,
        ),
        // Future submitted_at: EXCLUDED from 30d quota and Last 24h.
        sample_proposal(
            4,
            Platform::Mostaql,
            ProposalOrigin::Extension,
            ProposalStatus::Pending,
            Some(now + Duration::hours(2)),
            false,
        ),
        // Older than 30 days: EXCLUDED from 30d quota.
        sample_proposal(
            5,
            Platform::Mostaql,
            ProposalOrigin::Extension,
            ProposalStatus::Closed,
            Some(now - Duration::days(31)),
            false,
        ),
        // Non-Mostaql within 24h: included in summary (All), excluded from Mostaql quota.
        sample_proposal(
            6,
            Platform::Nafezly,
            ProposalOrigin::Extension,
            ProposalStatus::Pending,
            Some(now - Duration::hours(5)),
            false,
        ),
    ];
    let sync_state = ProposalSyncState {
        platform: Platform::Mostaql,
        auth_status: ProposalSyncAuthStatus::Ok,
        last_attempted_at: Some(now - Duration::minutes(5)),
        last_synced_at: Some(now - Duration::minutes(5)),
        last_error: None,
        available_bids: Some(6),
        active_projects_count: Some(1),
        total_bids_count: None,
        waiting_bids_count: None,
        max_bids_limit: None,
        active_projects_is_manual: false,
        quota_fetched_at: Some(now - Duration::minutes(5)),
        quota_warning: None,
    };

    let quota = compute_mostaql_quota_summary(&proposals, Some(&sync_state), now);
    assert_eq!(quota.used_30d, 2);
    assert_eq!(quota.available_bids, Some(6));
    assert_eq!(quota.next_slot_at, Some(now + Duration::days(10)));
    assert_eq!(
        format_countdown_minutes(quota.next_slot_at.unwrap(), now),
        "10d 0h 0m"
    );

    // Empty Mostaql set produces next_slot_at = None.
    let empty_quota = compute_mostaql_quota_summary(&[], Some(&sync_state), now);
    assert_eq!(empty_quota.used_30d, 0);
    assert_eq!(empty_quota.next_slot_at, None);

    let all_summary = compute_applications_summary(&proposals, None, now);
    assert_eq!(all_summary.total, 5);
    assert_eq!(all_summary.last_24h, 2);
    assert_eq!(all_summary.counts.get("pending"), Some(&3));
    assert_eq!(all_summary.counts.get("completed"), None);

    let mostaql_summary = compute_applications_summary(&proposals, Some(Platform::Mostaql), now);
    assert_eq!(mostaql_summary.total, 4);
    assert_eq!(mostaql_summary.last_24h, 1);
    assert_eq!(mostaql_summary.counts.get("pending"), Some(&2));
}

#[test]
fn parses_nafezly_kafiil_and_khamsat_fixtures() {
    let now = utc("2026-12-25T16:00:00Z");

    // Nafezly populated + empty
    let naf_html = read_fixture("nafezly_my_offers.html");
    let naf_page = parse_nafezly_offers_page(&naf_html, ProposalStatus::Pending).unwrap();
    assert_eq!(naf_page.proposals.len(), 1);
    let np = &naf_page.proposals[0];
    assert_eq!(np.external_bid_id.as_deref(), Some("554411"));
    assert_eq!(np.external_job_id.as_deref(), Some("60658"));
    assert_eq!(np.status, ProposalStatus::Pending);
    assert_eq!(np.bid_amount, Some(180.0));
    assert_eq!(np.duration_days, Some(6));
    assert!(
        np.body
            .as_deref()
            .is_some_and(|b| b.contains("بوابات الدفع"))
    );

    let naf_empty = parse_nafezly_offers_page(
        "<div id=\"main-content\"><div class=\"col-lg-9\"><h5>عروض علي مشاريع</h5></div></div>",
        ProposalStatus::Completed,
    )
    .unwrap();
    assert!(naf_empty.proposals.is_empty());

    let naf_dash = r#"
      <a href="https://nafezly.com/my/offers/waiting">بإنتظار الموافقة 2</a>
      <a href="https://nafezly.com/my/offers/underway">تقوم بتنفيذ 0</a>
      <a href="https://nafezly.com/my/offers/rejected">مستبعد 1</a>
      <a href="https://nafezly.com/my/offers/finished">انجزتها 0</a>
    "#;
    let naf_counts = parse_nafezly_dashboard_offer_counts(naf_dash).expect("dashboard counts");
    assert_eq!(naf_counts.waiting, 2);
    assert_eq!(naf_counts.underway, 0);
    assert_eq!(naf_counts.rejected, 1);
    assert_eq!(naf_counts.finished, 0);

    // Kafiil populated + quota (remaining, accepted, total, waiting, and max bid cap)
    let kaf_html = read_fixture("kafiil_my_bids.html");
    let kaf_page = parse_kafiil_my_bids_page(&kaf_html, now).unwrap();
    let kaf_q = kaf_page.quota.expect("kafiil quota present");
    assert_eq!(kaf_q.available_bids, Some(8));
    assert_eq!(kaf_q.active_projects_count, Some(1));
    assert_eq!(kaf_q.total_bids_count, Some(2));
    assert_eq!(kaf_q.waiting_bids_count, Some(1));
    assert_eq!(kaf_q.max_bids_limit, Some(10));
    assert_eq!(kaf_page.proposals.len(), 1);
    let kp = &kaf_page.proposals[0];
    assert_eq!(kp.external_bid_id.as_deref(), Some("123993"));
    assert_eq!(kp.external_job_id.as_deref(), Some("26974"));
    assert_eq!(
        kp.project_title.as_deref(),
        Some("تطوير مساعد ذكي للتحاليل الطبية")
    );
    assert_eq!(kp.status, ProposalStatus::Pending);
    assert_eq!(kp.bid_amount, Some(320.0));
    assert_eq!(kp.duration_days, Some(5));
    assert!(kp.body.as_deref().is_some_and(|b| b.contains("Rust")));

    // Khamsat username + request proposal detection
    let kh_html = read_fixture("khamsat_request_proposals.html");
    let username = parse_khamsat_logged_in_username(&kh_html).expect("logged in khamsat user");
    assert_eq!(username, "demo_freelancer");
    let kh_closed_html = read_fixture("khamsat/detail_closed.html");
    assert_eq!(
        parse_khamsat_logged_in_username(&kh_closed_html).as_deref(),
        Some("logged-in-user")
    );
    assert_eq!(
        parse_khamsat_logged_in_username("<html><body><a href=\"/login\">دخول</a></body></html>"),
        None
    );

    let kh_prop = parse_khamsat_request_my_proposal(
        &kh_html,
        "https://khamsat.com/requests/612776-logo-design",
        &username,
    )
    .expect("matched own proposal note");
    assert_eq!(kh_prop.external_bid_id.as_deref(), Some("9634435"));
    assert_eq!(kh_prop.external_job_id.as_deref(), Some("612776"));
    assert_eq!(
        kh_prop.project_title.as_deref(),
        Some("تصميم شعار وهوية بصرية لعيادة طبية")
    );
    assert_eq!(kh_prop.bid_amount, Some(15.0));
    assert_eq!(kh_prop.status, ProposalStatus::Pending);
    assert!(
        kh_prop
            .body
            .as_deref()
            .is_some_and(|b| b.contains("تصميم الشعار"))
    );
    assert!(kh_prop.submitted_at.is_some());

    // Non-matching user returns None.
    assert!(
        parse_khamsat_request_my_proposal(
            &kh_html,
            "https://khamsat.com/requests/612776-logo-design",
            "someone_else"
        )
        .is_none()
    );
}

#[test]
fn derives_unambiguous_outcomes_and_detects_text_language() {
    use radar_core::{
        PersonaLanguage, ProposalOutcome, derive_outcome_from_status, detect_text_language,
    };

    assert_eq!(
        derive_outcome_from_status(ProposalStatus::InProgress),
        Some(ProposalOutcome::Won)
    );
    assert_eq!(
        derive_outcome_from_status(ProposalStatus::Completed),
        Some(ProposalOutcome::Won)
    );
    assert_eq!(
        derive_outcome_from_status(ProposalStatus::Excluded),
        Some(ProposalOutcome::Lost)
    );
    assert_eq!(
        derive_outcome_from_status(ProposalStatus::Withdrawn),
        Some(ProposalOutcome::Withdrawn)
    );
    for ambiguous in [
        ProposalStatus::Pending,
        ProposalStatus::Closed,
        ProposalStatus::Cancelled,
        ProposalStatus::Unknown,
    ] {
        assert_eq!(derive_outcome_from_status(ambiguous), None);
    }

    assert_eq!(
        detect_text_language("السلام عليكم، لدي خبرة في تطوير تطبيقات Rust"),
        PersonaLanguage::Ar
    );
    assert_eq!(
        detect_text_language("Hello, I can build your Rust backend API cleanly."),
        PersonaLanguage::En
    );
}

#[test]
fn parses_signed_in_usernames_across_all_four_platforms() {
    use radar_core::{
        parse_kafiil_logged_in_username, parse_logged_in_username,
        parse_mostaql_logged_in_username, parse_nafezly_logged_in_username,
    };

    let ms_dash = read_fixture("mostaql/dashboard.html");
    let kh_prof = read_fixture("khamsat/own_profile.html");
    let nf_dash = read_fixture("nafezly/dashboard.html");
    let kf_dash = read_fixture("kafiil/dashboard.html");

    assert_eq!(
        parse_mostaql_logged_in_username(&ms_dash).as_deref(),
        Some("sample_user")
    );
    assert_eq!(
        parse_logged_in_username(Platform::Mostaql, &ms_dash).as_deref(),
        Some("sample_user")
    );
    assert_eq!(
        parse_khamsat_logged_in_username(&kh_prof).as_deref(),
        Some("sample_user")
    );
    assert_eq!(
        parse_nafezly_logged_in_username(&nf_dash).as_deref(),
        Some("sample_user")
    );
    assert_eq!(
        parse_kafiil_logged_in_username(&kf_dash).as_deref(),
        Some("sample_user")
    );

    // Signed-out pages and Nafezly notification links must return None.
    assert_eq!(
        parse_mostaql_logged_in_username("<html><body>Guest</body></html>"),
        None
    );
    assert_eq!(
        parse_khamsat_logged_in_username("<html><body>Guest</body></html>"),
        None
    );
    assert_eq!(
        parse_nafezly_logged_in_username(
            r#"<a class="cairo" href="https://nafezly.com/u/other_user">إشعار من مستخدم آخر</a>"#
        ),
        None
    );
    assert_eq!(
        parse_kafiil_logged_in_username("<html><body>Guest</body></html>"),
        None
    );
}

#[test]
fn parses_own_freelancer_profiles_services_and_portfolios() {
    use radar_core::{
        detect_languages_from_text, merge_detected_account_defaults, parse_kafiil_own_portfolios,
        parse_kafiil_own_profile, parse_khamsat_own_profile, parse_khamsat_own_services,
        parse_mostaql_own_portfolio, parse_mostaql_own_profile, parse_nafezly_own_portfolio,
        parse_nafezly_own_profile,
    };

    let mut ms =
        parse_mostaql_own_profile(&read_fixture("mostaql/own_profile.html"), "sample_user");
    ms.portfolio_items = parse_mostaql_own_portfolio(&read_fixture("mostaql/own_portfolio.html"));
    assert_eq!(
        ms.specialization.as_deref(),
        Some("برمجة، تطوير المواقع والتطبيقات")
    );
    assert_eq!(ms.job_title.as_deref(), Some("مهندس برمجيات"));
    assert!(ms.bio.as_deref().is_some_and(|b| b.contains("Full Stack")));
    assert_eq!(ms.skills.len(), 6);
    assert_eq!(ms.languages, vec!["ar".to_string()]);
    assert_eq!(ms.portfolio_items.len(), 3);

    let mut kh =
        parse_khamsat_own_profile(&read_fixture("khamsat/own_profile.html"), "sample_user");
    let (cats, svcs) = parse_khamsat_own_services(&read_fixture("khamsat/own_services.html"));
    kh.khamsat_categories = cats;
    kh.portfolio_items = svcs;
    assert_eq!(kh.job_title.as_deref(), Some("مهندس برمجيات"));
    assert_eq!(
        kh.khamsat_categories,
        vec![
            "برمجة وتطوير".to_string(),
            "ذكاء اصطناعي وتعلم الآلة".to_string()
        ]
    );
    assert_eq!(kh.portfolio_items.len(), 2);

    // Fallback slug mapping works even when #categories-menu is stripped.
    let (fallback_cats, _) = parse_khamsat_own_services(
        r#"<section id="services"><ul class="service-grid"><li class="service-card"><h3 class="service-card-title"><a href="/designing/social-media-design/123-logo">Design</a></h3></li></ul></section>"#,
    );
    assert_eq!(fallback_cats, vec!["تصميم".to_string()]);

    let mut nf =
        parse_nafezly_own_profile(&read_fixture("nafezly/own_profile.html"), "sample_user");
    let (nf_spec, nf_port) =
        parse_nafezly_own_portfolio(&read_fixture("nafezly/own_portfolio.html"));
    nf.specialization = nf_spec;
    nf.portfolio_items = nf_port;
    assert_eq!(nf.job_title.as_deref(), Some("مهندس برمجيات"));
    // Ensures .bio-old is read once and hidden .bio-new textarea is ignored.
    assert_eq!(nf.bio.as_deref().unwrap().matches("Full Stack").count(), 1);
    assert_eq!(nf.skills.len(), 6);
    assert_eq!(
        nf.specialization.as_deref(),
        Some("برمجة، تطوير المواقع والتطبيقات")
    );
    // Header notification duplicate is excluded; only #main-content items are extracted.
    assert_eq!(nf.portfolio_items.len(), 2);
    assert!(
        nf.portfolio_items
            .iter()
            .all(|i| !i.title.contains("تم قبول عرض العمل"))
    );

    let mut kf = parse_kafiil_own_profile(&read_fixture("kafiil/own_profile.html"), "sample_user");
    kf.portfolio_items = parse_kafiil_own_portfolios(&read_fixture("kafiil/own_portfolios.html"));
    assert_eq!(
        kf.specialization.as_deref(),
        Some("برمجة, تطوير المواقع و التطبيقات")
    );
    assert_eq!(kf.job_title.as_deref(), Some("مهندس برمجيات"));
    // Prefers full main-column bio over truncated sidebar summary (`....`).
    assert!(
        kf.bio
            .as_deref()
            .is_some_and(|b| !b.contains("....") && b.contains("واضحة البنية"))
    );
    assert_eq!(kf.skills.len(), 8);
    assert_eq!(kf.portfolio_items.len(), 2);

    // Language detection avoids false positive English from isolated tech names.
    assert_eq!(
        detect_languages_from_text("أعمل بـ React وTypeScript وMySQL وSQLite"),
        vec!["ar".to_string()]
    );
    assert_eq!(
        detect_languages_from_text(
            "Experienced software engineer building reliable systems for web teams."
        ),
        vec!["en".to_string()]
    );
    assert_eq!(
        detect_languages_from_text("مطور برمجيات أتحدث English بطلاقة"),
        vec!["ar".to_string(), "en".to_string()]
    );

    let merged = merge_detected_account_defaults(vec![ms, kh, nf, kf], Vec::new());
    assert_eq!(merged.handles.len(), 4);
    // Case-insensitive dedup keeps MySQL once.
    assert_eq!(
        merged
            .target_skills
            .iter()
            .filter(|s| s.eq_ignore_ascii_case("mysql"))
            .count(),
        1
    );
    assert_eq!(merged.preferred_languages, vec!["ar".to_string()]);
    assert!(merged.bio_seed.is_some());
    assert!(
        merged
            .portfolio_seed
            .as_deref()
            .is_some_and(|s| s.chars().count() <= 3000)
    );
}

#[test]
fn parses_unused_sync_route_fixtures_and_khamsat_notification_links() {
    use radar_core::{
        parse_khamsat_notification_request_urls, parse_nafezly_dashboard_active_service_deals,
        parse_nafezly_deals_page,
    };

    let proc_json =
        parse_mostaql_bids_page(&read_fixture("mostaql/dashboard_bids_processing.json"))
            .expect("processing json parses");
    assert_eq!(proc_json.total_count, Some(0));
    assert_eq!(proc_json.raw_collection_len, 0);

    let proc_html =
        parse_mostaql_bids_page(&read_fixture("mostaql/dashboard_bids_processing.html"))
            .expect("processing html parses");
    assert_eq!(proc_html.raw_collection_len, 0);
    assert_eq!(proc_html.has_next_page_hint, Some(false));

    let nf_dash = read_fixture("nafezly/dashboard.html");
    assert_eq!(
        parse_nafezly_dashboard_active_service_deals(&nf_dash),
        Some(0)
    );
    assert_eq!(
        parse_nafezly_dashboard_active_service_deals(
            r#"<a href="https://nafezly.com/deals/list?self=1&type=service&status=pending">تحت التنفيذ 3</a>"#
        ),
        Some(3)
    );

    let empty_deals = parse_nafezly_deals_page(&read_fixture("nafezly/deals_list.html"))
        .expect("empty deals parses");
    assert!(empty_deals.proposals.is_empty());
    assert_eq!(empty_deals.active_deals_count, 0);

    let populated_deals = parse_nafezly_deals_page(
        r#"
        <main id="main-content">
          <div class="card" data-offer-id="8801">
            <a href="https://nafezly.com/project/7701-api">API Project</a>
            <span class="badge">تحت التنفيذ</span>
            <span>$250</span>
            <span>مدة التنفيذ 5 أيام</span>
          </div>
          <div class="card">
            <a href="https://nafezly.com/deals/list?self=0&type=project">مشاريعي</a>
            <a href="https://nafezly.com/project/7702-buyer">My buyer project</a>
            <span class="badge">تحت التنفيذ</span>
          </div>
        </main>
        "#,
    )
    .expect("populated deals parses");
    assert_eq!(populated_deals.proposals.len(), 1);
    assert_eq!(populated_deals.active_deals_count, 1);
    assert_eq!(
        populated_deals.proposals[0].external_job_id.as_deref(),
        Some("7701")
    );

    assert!(
        parse_khamsat_notification_request_urls(&read_fixture("khamsat/notifications.html"))
            .is_empty()
    );
    let discovered = parse_khamsat_notification_request_urls(
        r#"
        <ul id="notifications">
          <li class="notif-row"><a href="/requests/612776-logo-design">Logo</a></li>
          <li class="notif-row"><a href="https://khamsat.com/requests/612776-logo-design">Dup</a></li>
          <li class="notif-row"><a href="https://khamsat.com/requests/612777-rust-bot">Bot</a></li>
          <li class="notif-row"><a href="https://evil.example/requests/999999">Evil</a></li>
        </ul>
        "#,
    );
    assert_eq!(discovered.len(), 2);
    assert!(discovered[0].contains("612776"));
    assert!(discovered[1].contains("612777"));
}

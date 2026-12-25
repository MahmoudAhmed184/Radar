use chrono::{DateTime, Duration, Utc};
use radar_core::{
    Platform, ProposalOrigin, ProposalRecord, ProposalStatus, ProposalSyncAuthStatus,
    ProposalSyncState, compute_applications_summary, compute_mostaql_quota_summary,
    extract_job_id_from_url, format_countdown_minutes, normalize_proposal_status,
    parse_mostaql_bids_page, parse_mostaql_homepage_quota, parser_for,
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
fn parses_mostaql_html_fallback_and_next_page_hint() {
    let html = r#"
      <table><tbody>
        <tr class="bid-row" data-bid="555">
          <td>
            <h2><a href="https://mostaql.com/project/777123-api">API Service</a></h2>
            <span class="label">جاري التنفيذ</span>
            <ul class="project__meta">
              <li><i class="fa fa-money"></i> 420</li>
              <li><time datetime="2026-12-24T10:00:00Z">yesterday</time></li>
            </ul>
          </td>
        </tr>
        <tr class="bid-row"><td><h2>No Link Row</h2></td></tr>
      </tbody></table>
      <a rel="next" href="https://mostaql.com/dashboard/bids?page=2">Next</a>
    "#;
    let page = parse_mostaql_bids_page(html).expect("valid html fallback");
    assert_eq!(page.raw_collection_len, 2);
    assert_eq!(page.proposals.len(), 1);
    assert_eq!(page.warnings.len(), 1);
    assert_eq!(page.has_next_page_hint, Some(true));
    let p = &page.proposals[0];
    assert_eq!(p.external_bid_id.as_deref(), Some("555"));
    assert_eq!(p.external_job_id.as_deref(), Some("777123"));
    assert_eq!(p.status, ProposalStatus::InProgress);
    assert_eq!(p.bid_amount, Some(420.0));
    assert_eq!(p.currency.as_deref(), Some("USD"));
}

#[test]
fn normalizes_arabic_and_english_proposal_statuses() {
    assert_eq!(
        normalize_proposal_status(Some("بانتظار الموافقة"), false),
        ProposalStatus::Pending
    );
    assert_eq!(
        normalize_proposal_status(Some("قيد التنفيذ"), false),
        ProposalStatus::InProgress
    );
    assert_eq!(
        normalize_proposal_status(Some("جاري العمل"), false),
        ProposalStatus::InProgress
    );
    assert_eq!(
        normalize_proposal_status(Some("مكتمل"), false),
        ProposalStatus::Completed
    );
    assert_eq!(
        normalize_proposal_status(Some("مستبعد"), false),
        ProposalStatus::Excluded
    );
    assert_eq!(
        normalize_proposal_status(Some("مُغلق"), false),
        ProposalStatus::Closed
    );
    assert_eq!(
        normalize_proposal_status(Some("مغلق"), false),
        ProposalStatus::Closed
    );
    assert_eq!(
        normalize_proposal_status(Some("ملغي"), false),
        ProposalStatus::Cancelled
    );
    assert_eq!(
        normalize_proposal_status(Some("ملغى"), false),
        ProposalStatus::Cancelled
    );
    assert_eq!(
        normalize_proposal_status(Some("تم سحب العرض"), false),
        ProposalStatus::Withdrawn
    );
    assert_eq!(
        normalize_proposal_status(Some("منسحب"), false),
        ProposalStatus::Withdrawn
    );
    assert_eq!(
        normalize_proposal_status(Some("حالة جديدة غير معروفة"), false),
        ProposalStatus::Unknown
    );
    assert_eq!(
        normalize_proposal_status(None, false),
        ProposalStatus::Unknown
    );
    assert_eq!(
        normalize_proposal_status(Some("   "), true),
        ProposalStatus::Pending
    );
}

#[test]
fn parses_mostaql_homepage_quota_and_missing_fallback() {
    let html = read_fixture("mostaql_homepage_quota.html");
    let now = utc("2026-12-25T16:00:00Z");
    let quota = parse_mostaql_homepage_quota(&html, now).expect("quota present");
    assert_eq!(quota.available_bids, 8);
    assert_eq!(quota.fetched_at, now);
    assert_eq!(quota.active_projects_count, None);

    // Supports Eastern Arabic digits.
    let arabic = r#"<a href="/dashboard/bids"><span class="text-alpha">١٢</span></a>"#;
    assert_eq!(
        parse_mostaql_homepage_quota(arabic, now).map(|q| q.available_bids),
        Some(12)
    );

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

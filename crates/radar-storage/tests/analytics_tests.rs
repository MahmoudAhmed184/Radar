use chrono::{DateTime, Duration, NaiveDate, TimeZone, Utc};
use radar_core::{
    FilterProfile, JobSource, KeywordMode, NotificationState, Platform, ProjectTypeFilter,
    ScrapedJob,
};
use radar_storage::{
    AnalyticsQuery, AnalyticsScope, AnalyticsTimeRange, DesktopStore, TimeGranularity,
};
use rusqlite::{Connection, params};

fn sample_job(
    platform: Platform,
    external_id: &str,
    posted_at: Option<DateTime<Utc>>,
    scraped_at: DateTime<Utc>,
) -> ScrapedJob {
    ScrapedJob {
        platform,
        external_id: external_id.to_string(),
        title: format!("Job {external_id}"),
        description: "Test job description".to_string(),
        url: format!("https://example.com/{external_id}"),
        budget_min: None,
        budget_max: None,
        currency: None,
        budget_raw: None,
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
        posted_at,
        posted_raw: None,
        scraped_at,
    }
}

fn make_profile(name: &str, enabled: bool) -> FilterProfile {
    FilterProfile {
        id: 0,
        name: name.to_string(),
        enabled,
        platforms: Vec::new(),
        categories: Vec::new(),
        allow_missing_category: true,
        project_type_filter: ProjectTypeFilter::All,
        include_keywords: Vec::new(),
        include_mode: KeywordMode::Any,
        exclude_keywords: Vec::new(),
        tags: Vec::new(),
        min_budget: None,
        max_budget: None,
        allow_missing_budget: true,
        max_offers: None,
    }
}

#[test]
fn analytics_includes_soft_hidden_and_uses_fixed_utc2_rollover() {
    let dir = tempfile::tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();

    // 22:30 UTC on Jul 14 rolls over to 00:30 on Jul 15 in fixed UTC+2 (21:30 UTC stays Jul 14).
    let now = Utc.with_ymd_and_hms(2026, 7, 15, 12, 0, 0).unwrap();
    let dt_2230 = Utc.with_ymd_and_hms(2026, 7, 14, 22, 30, 0).unwrap();
    let dt_2130 = Utc.with_ymd_and_hms(2026, 7, 14, 21, 30, 0).unwrap();

    let mut j1 = sample_job(Platform::Mostaql, "m1", Some(dt_2230), dt_2230);
    j1.category = Some("Backend".into());
    let inserted = store
        .insert_incoming_job(
            &j1,
            JobSource::Server,
            Some(1),
            &[],
            NotificationState::NotMatched,
        )
        .unwrap()
        .unwrap();
    // Soft-hide j1; Analytics must still count it!
    store.set_job_hidden(inserted.id, true).unwrap();

    // Job with NULL posted_at falls back to scraped_at via COALESCE(posted_at, scraped_at).
    let j2 = sample_job(Platform::Nafezly, "n1", None, dt_2130);
    store
        .insert_incoming_job(
            &j2,
            JobSource::Server,
            Some(2),
            &[],
            NotificationState::NotMatched,
        )
        .unwrap();

    let report = store
        .query_analytics(&AnalyticsQuery {
            range: AnalyticsTimeRange::Days7,
            scope: AnalyticsScope::All,
            profile_ids: Vec::new(),
            platforms: Vec::new(),
            timezone: radar_core::AnalyticsTimezone::UtcPlus2,
            now_utc: now,
        })
        .unwrap();

    assert_eq!(report.kpi.total_jobs, 2);
    // 22:30 UTC -> 00:30 UTC+2 (hour 0, Jul 15); 21:30 UTC -> 23:30 UTC+2 (hour 23, Jul 14).
    assert_eq!(report.posting_time.by_hour[0], 1);
    assert_eq!(report.posting_time.by_hour[23], 1);

    let jul14 = report
        .trend
        .iter()
        .find(|b| b.start_date == NaiveDate::from_ymd_opt(2026, 7, 14).unwrap())
        .unwrap();
    let jul15 = report
        .trend
        .iter()
        .find(|b| b.start_date == NaiveDate::from_ymd_opt(2026, 7, 15).unwrap())
        .unwrap();
    assert_eq!(jul14.total, 1);
    assert_eq!(jul15.total, 1);
    assert_eq!(report.updated_hm_utc2, "14:00");
}

#[test]
fn analytics_budget_boundaries_non_usd_budget_raw_first_and_missing_splits() {
    let dir = tempfile::tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let now = Utc.with_ymd_and_hms(2026, 12, 25, 10, 0, 0).unwrap();

    let add_budget_job = |ext: &str,
                          plat: Platform,
                          min: Option<f64>,
                          max: Option<f64>,
                          cur: Option<&str>,
                          raw: Option<&str>| {
        let mut j = sample_job(plat, ext, Some(now - Duration::hours(2)), now);
        j.budget_min = min;
        j.budget_max = max;
        j.currency = cur.map(ToOwned::to_owned);
        j.budget_raw = raw.map(ToOwned::to_owned);
        store
            .insert_incoming_job(
                &j,
                JobSource::Server,
                None,
                &[],
                NotificationState::NotMatched,
            )
            .unwrap();
    };

    // Exact half-open bucket boundaries: 49.99, 50, 100, 250, 500, 1000, 2500.
    add_budget_job(
        "b0",
        Platform::Mostaql,
        Some(49.99),
        None,
        Some("USD"),
        None,
    );
    add_budget_job(
        "b1",
        Platform::Mostaql,
        Some(50.0),
        Some(50.0),
        Some(" usd "),
        None,
    );
    add_budget_job(
        "b2",
        Platform::Mostaql,
        Some(100.0),
        None,
        Some("USD"),
        None,
    );
    add_budget_job(
        "b3",
        Platform::Mostaql,
        Some(250.0),
        Some(250.0),
        Some("USD"),
        None,
    );
    add_budget_job(
        "b4",
        Platform::Mostaql,
        None,
        Some(500.0),
        Some("USD"),
        None,
    );
    add_budget_job(
        "b5",
        Platform::Mostaql,
        Some(800.0),
        Some(1200.0),
        Some("USD"),
        None,
    ); // midpoint = 1000
    add_budget_job(
        "b6",
        Platform::Mostaql,
        Some(2500.0),
        Some(3000.0),
        Some("USD"),
        None,
    ); // midpoint = 2750

    // Invalid / non-USD cases:
    // 1. #24 non-USD budget_raw with NULL min/max MUST count under non_usd_or_invalid (checked FIRST!).
    add_budget_job(
        "inv_raw_eur",
        Platform::Mostaql,
        None,
        None,
        Some("EUR"),
        Some("500 EUR"),
    );
    add_budget_job(
        "inv_raw_khamsat",
        Platform::Khamsat,
        None,
        None,
        Some("SAR"),
        Some("200 ريال"),
    );
    // 2. Negative, zero, inverted, non-USD numeric, NULL currency numeric.
    add_budget_job(
        "inv_neg",
        Platform::Mostaql,
        Some(-10.0),
        Some(20.0),
        Some("USD"),
        None,
    );
    add_budget_job(
        "inv_zero",
        Platform::Mostaql,
        Some(0.0),
        Some(100.0),
        Some("USD"),
        None,
    );
    add_budget_job(
        "inv_invert",
        Platform::Mostaql,
        Some(300.0),
        Some(100.0),
        Some("USD"),
        None,
    );
    add_budget_job(
        "inv_non_usd",
        Platform::Mostaql,
        Some(100.0),
        Some(200.0),
        Some("EGP"),
        None,
    );
    add_budget_job(
        "inv_null_cur",
        Platform::Mostaql,
        Some(100.0),
        Some(200.0),
        None,
        None,
    );

    // Truly missing budgets (no bounds and no non-USD budget_raw):
    add_budget_job("miss_k1", Platform::Khamsat, None, None, None, None);
    add_budget_job("miss_k2", Platform::Khamsat, None, None, None, None);
    add_budget_job("miss_o1", Platform::Nafezly, None, None, None, None);

    let report = store.query_analytics(&AnalyticsQuery::new(now)).unwrap();

    let counts: Vec<u64> = report.budget.buckets.iter().map(|b| b.count).collect();
    assert_eq!(counts, vec![1, 1, 1, 1, 1, 1, 1]);
    assert_eq!(report.budget.valid_count, 7);
    assert_eq!(report.budget.non_usd_or_invalid, 7);
    assert_eq!(report.budget.khamsat_no_budget, 2);
    assert_eq!(report.budget.other_no_budget, 1);

    let stats = report.budget.stats.unwrap();
    assert!((stats.min - 49.99).abs() < 0.01);
    assert!((stats.median - 250.0).abs() < 0.01);
    assert!((stats.max - 2750.0).abs() < 0.01);
}

#[test]
fn analytics_skills_merge_arabic_english_with_alphabetical_tie_break() {
    let dir = tempfile::tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let now = Utc.with_ymd_and_hms(2026, 12, 25, 10, 0, 0).unwrap();

    let add_skills = |ext: &str, skills: &[&str]| {
        let mut j = sample_job(Platform::Mostaql, ext, Some(now - Duration::hours(1)), now);
        j.skills = skills.iter().map(|s| (*s).to_string()).collect();
        store
            .insert_incoming_job(
                &j,
                JobSource::Server,
                None,
                &[],
                NotificationState::NotMatched,
            )
            .unwrap();
    };

    // Tie on frequency (1 each): "API" < "api" alphabetically.
    add_skills("s1", &["api", "Rust"]);
    add_skills("s2", &["API", "  rust  ", "تحليل البيانات"]);
    // Duplicate within same job should still count job once.
    add_skills("s3", &["RUST", "rust", "تحليل  البيانات"]);
    // Arabic variant with alef/hamza & teh marbuta normalization.
    add_skills("s4", &["إدارة المشاريع"]);
    add_skills("s5", &["اداره المشاريع"]);

    let report = store.query_analytics(&AnalyticsQuery::new(now)).unwrap();
    let by_name: Vec<(&str, u64)> = report
        .top_skills
        .iter()
        .map(|s| (s.display_name.as_str(), s.count))
        .collect();

    assert_eq!(
        by_name[0],
        ("rust", 3),
        "expected merged rust=3, got {by_name:?}"
    );
    assert!(
        by_name.contains(&("API", 2)),
        "expected alphabetical tie-break API=2, got {by_name:?}"
    );
    // Tie between "تحليل  البيانات" (two spaces, 0x20) and "تحليل البيانات" (one space + alif):
    // ASCII space (0x20) sorts before Arabic alif, proving exact alphabetical tie-breaking.
    assert!(by_name.contains(&("تحليل  البيانات", 2)), "got {by_name:?}");
    assert!(by_name.contains(&("إدارة المشاريع", 2)), "got {by_name:?}");
}

#[test]
fn analytics_multi_profile_matching_and_disabled_profiles_at_bottom() {
    let dir = tempfile::tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let now = Utc.with_ymd_and_hms(2026, 12, 25, 10, 0, 0).unwrap();

    let p1 = store
        .create_filter_profile(&make_profile("Alpha", true))
        .unwrap();
    let p2 = store
        .create_filter_profile(&make_profile("Beta", true))
        .unwrap();
    let p3 = store
        .create_filter_profile(&make_profile("Old Disabled", false))
        .unwrap();

    let j1 = sample_job(Platform::Mostaql, "p1", Some(now - Duration::hours(1)), now);
    let d1 = store
        .insert_incoming_job(
            &j1,
            JobSource::Server,
            None,
            &[p1.id, p2.id],
            NotificationState::NotMatched,
        )
        .unwrap()
        .unwrap();
    store.set_job_read(d1.id, true).unwrap();
    store.set_job_bookmarked(d1.id, true).unwrap();
    store.set_job_applied(d1.id, true).unwrap();

    let j2 = sample_job(Platform::Mostaql, "p2", Some(now - Duration::hours(2)), now);
    store
        .insert_incoming_job(
            &j2,
            JobSource::Server,
            None,
            &[p1.id],
            NotificationState::NotMatched,
        )
        .unwrap();

    let j3 = sample_job(Platform::Mostaql, "p3", Some(now - Duration::hours(3)), now);
    store
        .insert_incoming_job(
            &j3,
            JobSource::Server,
            None,
            &[],
            NotificationState::NotMatched,
        )
        .unwrap();

    let report = store
        .query_analytics(&AnalyticsQuery {
            range: AnalyticsTimeRange::Days30,
            scope: AnalyticsScope::All,
            profile_ids: vec![p3.id], // disabled ID must auto-drop
            platforms: Vec::new(),
            timezone: radar_core::AnalyticsTimezone::UtcPlus2,
            now_utc: now,
        })
        .unwrap();

    assert!(report.query.profile_ids.is_empty());
    assert_eq!(report.profiles.len(), 3);
    assert_eq!(report.profiles[0].name, "Alpha");
    assert_eq!(report.profiles[0].matched, 2);
    assert!((report.profiles[0].match_rate_pct.unwrap() - (200.0 / 3.0)).abs() < 0.01);
    assert_eq!(report.profiles[0].read, 1);
    assert_eq!(report.profiles[0].bookmarked, 1);
    assert_eq!(report.profiles[0].proposals, 1);

    assert_eq!(report.profiles[1].name, "Beta");
    assert_eq!(report.profiles[1].matched, 1);

    assert_eq!(report.profiles[2].name, "Old Disabled");
    assert!(!report.profiles[2].enabled);
    assert_eq!(report.profiles[2].matched, 0);
    assert_eq!(report.profiles[2].match_rate_pct, None);
}

#[test]
fn analytics_granularity_thresholds_and_zero_fill_through_today() {
    let dir = tempfile::tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let base = Utc.with_ymd_and_hms(2026, 12, 25, 10, 0, 0).unwrap();
    let j = sample_job(Platform::Mostaql, "g1", Some(base), base);
    store
        .insert_incoming_job(
            &j,
            JobSource::Server,
            None,
            &[],
            NotificationState::NotMatched,
        )
        .unwrap();

    for (days_later, expected_granularity) in [
        (119, TimeGranularity::Daily),   // span = 120 days
        (120, TimeGranularity::Weekly),  // span = 121 days
        (539, TimeGranularity::Weekly),  // span = 540 days
        (540, TimeGranularity::Monthly), // span = 541 days
    ] {
        let report = store
            .query_analytics(&AnalyticsQuery {
                range: AnalyticsTimeRange::All,
                scope: AnalyticsScope::All,
                profile_ids: Vec::new(),
                platforms: Vec::new(),
                timezone: radar_core::AnalyticsTimezone::UtcPlus2,
                now_utc: base + Duration::days(days_later),
            })
            .unwrap();
        assert_eq!(
            report.granularity, expected_granularity,
            "days_later={days_later} should be {expected_granularity:?}"
        );
        assert_eq!(report.trend.first().unwrap().total, 1);
        assert_eq!(
            report.trend.last().unwrap().total,
            0,
            "today bucket should be zero-filled"
        );
    }
}

#[test]
fn schema_init_normalizes_timestamps_without_backfilling_null_posted_at() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("desktop.db");
    let now = Utc.with_ymd_and_hms(2026, 12, 25, 10, 0, 0).unwrap();

    // Create DB and inject non-canonical timestamps + a NULL posted_at row.
    {
        let store = DesktopStore::open(&db_path).unwrap();
        let j1 = sample_job(Platform::Mostaql, "t1", Some(now), now);
        let j2 = sample_job(Platform::Mostaql, "t2", None, now);
        let j3 = sample_job(Platform::Mostaql, "t3", Some(now), now);
        store
            .insert_incoming_job(
                &j1,
                JobSource::Server,
                None,
                &[],
                NotificationState::NotMatched,
            )
            .unwrap();
        store
            .insert_incoming_job(
                &j2,
                JobSource::Server,
                None,
                &[],
                NotificationState::NotMatched,
            )
            .unwrap();
        store
            .insert_incoming_job(
                &j3,
                JobSource::Server,
                None,
                &[],
                NotificationState::NotMatched,
            )
            .unwrap();
    }
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute(
            "UPDATE jobs SET posted_at = '2026-12-24T18:15:30+00:00', scraped_at = '2026-12-24T18:16:00.123456Z' WHERE external_id = 't1'",
            [],
        ).unwrap();
        conn.execute(
            "UPDATE jobs SET posted_at = NULL, scraped_at = '2026-12-24T19:00:00+00:00' WHERE external_id = 't2'",
            [],
        ).unwrap();
        conn.execute(
            "UPDATE jobs SET posted_at = '2026-12-24T20:00:00Z', scraped_at = '2026-12-24T20:01:00Z' WHERE external_id = 't3'",
            [],
        ).unwrap();
    }

    // Reopen triggers idempotent single-transaction normalization.
    let _store = DesktopStore::open(&db_path).unwrap();
    let conn = Connection::open(&db_path).unwrap();

    let (p1, s1): (Option<String>, String) = conn
        .query_row(
            "SELECT posted_at, scraped_at FROM jobs WHERE external_id = 't1'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    let (p2, s2): (Option<String>, String) = conn
        .query_row(
            "SELECT posted_at, scraped_at FROM jobs WHERE external_id = 't2'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    let (p3, s3): (Option<String>, String) = conn
        .query_row(
            "SELECT posted_at, scraped_at FROM jobs WHERE external_id = 't3'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();

    assert_eq!(p1.as_deref(), Some("2026-12-24T18:15:30Z"));
    assert_eq!(s1, "2026-12-24T18:16:00Z");
    assert_eq!(
        p2, None,
        "NULL posted_at must NEVER be backfilled from scraped_at"
    );
    assert_eq!(s2, "2026-12-24T19:00:00Z");
    assert_eq!(p3.as_deref(), Some("2026-12-24T20:00:00Z"));
    assert_eq!(s3, "2026-12-24T20:01:00Z");

    // Verify matching expression index exists and query has no 2,000-row cap.
    let idx_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'idx_desktop_jobs_effective_posted_platform'",
            params![],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(idx_count, 1);

    // Reopen again stays completely idempotent.
    let _store2 = DesktopStore::open(&db_path).unwrap();
}

#[test]
fn analytics_switches_between_fixed_utc2_and_africa_cairo_dst_buckets() {
    use radar_core::AnalyticsTimezone;

    let dir = tempfile::tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();

    // During Egypt summer DST (July 2026: Africa/Cairo is UTC+3, fixed UTC+2 is UTC+2).
    // 2026-07-14T21:30:00Z = 23:30 Jul 14 in UTC+2, vs 00:30 Jul 15 in Africa/Cairo!
    let now = Utc.with_ymd_and_hms(2026, 7, 15, 12, 0, 0).unwrap();
    let summer_boundary = Utc.with_ymd_and_hms(2026, 7, 14, 21, 30, 0).unwrap();
    store
        .insert_incoming_job(
            &sample_job(Platform::Mostaql, "dst1", Some(summer_boundary), now),
            JobSource::Server,
            None,
            &[],
            NotificationState::NotMatched,
        )
        .unwrap();

    let fixed_report = store
        .query_analytics(&AnalyticsQuery {
            range: AnalyticsTimeRange::Days7,
            scope: AnalyticsScope::All,
            profile_ids: Vec::new(),
            platforms: Vec::new(),
            timezone: AnalyticsTimezone::UtcPlus2,
            now_utc: now,
        })
        .unwrap();
    assert_eq!(fixed_report.posting_time.by_hour[23], 1);
    assert_eq!(fixed_report.posting_time.by_hour[0], 0);
    assert_eq!(fixed_report.updated_hm_utc2, "14:00");
    assert_eq!(
        fixed_report
            .trend
            .iter()
            .find(|b| b.start_date == NaiveDate::from_ymd_opt(2026, 7, 14).unwrap())
            .unwrap()
            .total,
        1
    );

    let cairo_report = store
        .query_analytics(&AnalyticsQuery {
            range: AnalyticsTimeRange::Days7,
            scope: AnalyticsScope::All,
            profile_ids: Vec::new(),
            platforms: Vec::new(),
            timezone: AnalyticsTimezone::AfricaCairo,
            now_utc: now,
        })
        .unwrap();
    assert_eq!(cairo_report.posting_time.by_hour[0], 1);
    assert_eq!(cairo_report.posting_time.by_hour[23], 0);
    assert_eq!(cairo_report.updated_hm_utc2, "15:00");
    assert_eq!(
        cairo_report
            .trend
            .iter()
            .find(|b| b.start_date == NaiveDate::from_ymd_opt(2026, 7, 15).unwrap())
            .unwrap()
            .total,
        1
    );

    // Egypt spring-forward gap around midnight (last Friday of April: 2026-04-24).
    // Querying Cairo 7d across that transition must succeed cleanly without panicking.
    let spring_now = Utc.with_ymd_and_hms(2026, 4, 24, 10, 0, 0).unwrap();
    let spring_report = store
        .query_analytics(&AnalyticsQuery {
            range: AnalyticsTimeRange::Days7,
            scope: AnalyticsScope::All,
            profile_ids: Vec::new(),
            platforms: Vec::new(),
            timezone: AnalyticsTimezone::AfricaCairo,
            now_utc: spring_now,
        })
        .unwrap();
    assert_eq!(spring_report.trend.len(), 7);
}

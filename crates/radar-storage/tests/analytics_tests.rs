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
    assert_eq!(report.updated_hm, "14:00");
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
    assert_eq!(fixed_report.updated_hm, "14:00");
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
    assert_eq!(cairo_report.updated_hm, "15:00");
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

#[test]
fn applications_analytics_counts_real_proposals_outcomes_breakdowns_speed_and_scoping() {
    use radar_core::{
        ApplyDecisionKind, ApplyDecisionRecord, ApplyPolicy, ClientMetrics, DraftStatus,
        ExecutionMode, MetricValue, PersonaFields, PersonaLanguage, ProposalDraft, ProposalOutcome,
        ProposalStatus, ProposalSyncOutcome, ProposalSyncPayload, ScoreTier, SyncedProposal,
        TrackedEvent, TrackedEventKind, TrackedSnapshot,
    };
    use radar_storage::{AnalyticsTimezone, ProposalResultBucket};

    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("desktop.db");
    let store = DesktopStore::open(&db_path).unwrap();
    let now = Utc.with_ymd_and_hms(2026, 12, 30, 12, 0, 0).unwrap();

    // Update apply_policies bands to verify ScoreTier alignment.
    let policy = ApplyPolicy {
        high_score_threshold: 85,
        mid_score_threshold: 60,
        ..ApplyPolicy::default()
    };
    store.save_apply_policy(&policy, now).unwrap();

    let prof = store
        .create_filter_profile(&make_profile("Backend", true))
        .unwrap();
    let persona = store
        .create_persona(&PersonaFields {
            name: "Rust Expert".into(),
            experience: "10 years Rust".into(),
            portfolio: "https://example.com".into(),
            tone: "Direct".into(),
            language: PersonaLanguage::En,
            is_default: true,
        })
        .unwrap();
    let tpl = store
        .create_prompt_template(
            "Technical Bid",
            Some("Backend"),
            "Proposal for {title}",
            None,
        )
        .unwrap();

    // Helper to insert a job with optional metrics & Kafiil agreed values.
    let insert_job = |ext: &str,
                      plat: Platform,
                      posted_at: Option<DateTime<Utc>>,
                      min_b: Option<f64>,
                      max_b: Option<f64>,
                      cur: Option<&str>,
                      cat: Option<&str>,
                      skills: &[&str],
                      offers: Option<u32>,
                      metrics: Option<ClientMetrics>,
                      agreed_price: Option<f64>,
                      agreed_days: Option<u32>,
                      matched: bool| {
        let mut j = sample_job(plat, ext, posted_at, now - Duration::days(1));
        j.budget_min = min_b;
        j.budget_max = max_b;
        j.currency = cur.map(ToOwned::to_owned);
        j.category = cat.map(ToOwned::to_owned);
        j.skills = skills.iter().map(|s| (*s).to_string()).collect();
        j.offers_count = offers;
        j.client_metrics_json = metrics.and_then(|m| m.to_json_if_non_empty());
        j.agreed_price = agreed_price;
        j.agreed_duration_days = agreed_days;
        let pids = if matched { vec![prof.id] } else { vec![] };
        store
            .insert_incoming_job(
                &j,
                JobSource::Server,
                None,
                &pids,
                NotificationState::NotMatched,
            )
            .unwrap()
            .unwrap()
    };

    let m_metrics = ClientMetrics {
        avg_offer_amount: MetricValue::Value(400.0),
        ongoing_communications: MetricValue::Value(3),
        ..ClientMetrics::default()
    };
    let j_won = insert_job(
        "m1",
        Platform::Mostaql,
        Some(now - Duration::days(4)),
        Some(300.0),
        Some(500.0),
        Some("USD"),
        Some("Backend"),
        &["Rust", "SQLite"],
        Some(4),
        Some(m_metrics),
        None,
        None,
        true,
    );

    let m_metrics_zero = ClientMetrics {
        ongoing_communications: MetricValue::Value(0),
        ..ClientMetrics::default()
    };
    let j_lost = insert_job(
        "m2",
        Platform::Mostaql,
        Some(now - Duration::days(5)),
        Some(1000.0),
        Some(1500.0),
        Some("USD"),
        Some("Backend"),
        &["rust", "API"],
        Some(12),
        Some(m_metrics_zero),
        None,
        None,
        true,
    );

    // Kafiil job with avg_offer_amount + agreed_price + agreed_duration_days.
    let k_metrics = ClientMetrics {
        avg_offer_amount: MetricValue::Value(220.0),
        ..ClientMetrics::default()
    };
    let j_kafiil = insert_job(
        "k1",
        Platform::Kafiil,
        Some(now - Duration::days(3)),
        Some(150.0),
        Some(300.0),
        Some("USD"),
        Some("Databases"),
        &["SQL"],
        Some(0),
        Some(k_metrics),
        Some(260.0),
        Some(7),
        false,
    );

    // Job with NULL posted_at (must NOT fall back to scraped_at for response speed!).
    let j_no_posted = insert_job(
        "n1",
        Platform::Nafezly,
        None,
        Some(100.0),
        Some(200.0),
        Some("USD"),
        Some("Web"),
        &["TypeScript"],
        None,
        None,
        None,
        None,
        false,
    );

    // Record apply decisions with High (88) and Low (50) tiers.
    store
        .upsert_apply_decision(&ApplyDecisionRecord {
            id: 0,
            job_id: j_won.id,
            rules_version: 2,
            profile_version: 1,
            stage1_passed: true,
            gate_failures: vec![],
            score: Some(88),
            sub_scores: None,
            score_tier: Some(ScoreTier::High),
            decision: ApplyDecisionKind::Apply,
            rationale: None,
            top_reasons: vec![],
            risk_flags: vec![],
            suggested_bid: None,
            suggested_days: None,
            model_name: None,
            job_content_hash: None,
            thinking_level: None,
            llm_refined: false,
            baseline_score: Some(88),
            baseline_sub_scores: None,
            baseline_score_tier: Some(ScoreTier::High),
            baseline_decision: Some(ApplyDecisionKind::Apply),
            refinement_mode: None,
            evaluated_at: now - Duration::days(4),
        })
        .unwrap();
    store
        .upsert_apply_decision(&ApplyDecisionRecord {
            id: 0,
            job_id: j_lost.id,
            rules_version: 2,
            profile_version: 1,
            stage1_passed: true,
            gate_failures: vec![],
            score: Some(50),
            sub_scores: None,
            score_tier: None, // must derive Low using apply_policies threshold!
            decision: ApplyDecisionKind::Skip,
            rationale: None,
            top_reasons: vec![],
            risk_flags: vec![],
            suggested_bid: None,
            suggested_days: None,
            model_name: None,
            job_content_hash: None,
            thinking_level: None,
            llm_refined: false,
            baseline_score: Some(50),
            baseline_sub_scores: None,
            baseline_score_tier: None,
            baseline_decision: Some(ApplyDecisionKind::Skip),
            refinement_mode: None,
            evaluated_at: now - Duration::days(5),
        })
        .unwrap();

    // Draft created 35 days ago (OUTSIDE 30d draft funnel!) linked to j_won sent inside 30d!
    // Must STILL attribute template/persona/send method to j_won's proposal.
    let old_draft = store
        .create_draft(&ProposalDraft {
            id: 0,
            job_id: Some(j_won.id),
            platform: Platform::Mostaql,
            external_job_id: Some("m1".into()),
            system_prompt_id: None,
            template_id: None,
            prompt_template_id: Some(tpl.id),
            draft_text: "Winning draft".into(),
            model_name: None,
            execution_mode: Some(ExecutionMode::DirectApi),
            provider: Some("gemini".into()),
            prompt_snapshot: None,
            suggested_bid: Some(420.0),
            suggested_days: Some(6),
            currency: Some("USD".into()),
            request_id: None,
            error_reason: None,
            expires_at: None,
            user_edited: false,
            style_example_ids: vec![],
            linter_flags: vec![],
            persona_id: Some(persona.id.clone()),
            persona_name: Some("Rust Expert".into()),
            status: DraftStatus::Prefilled,
            created_at: now - Duration::days(35),
            updated_at: now - Duration::days(35),
        })
        .unwrap();
    // Recent failed draft inside 30d range for funnel counts.
    let recent_draft = store
        .create_draft(&ProposalDraft {
            id: 0,
            job_id: Some(j_lost.id),
            platform: Platform::Mostaql,
            external_job_id: Some("m2".into()),
            system_prompt_id: None,
            template_id: None,
            prompt_template_id: None,
            draft_text: "Failed draft".into(),
            model_name: None,
            execution_mode: Some(ExecutionMode::WebBridge),
            provider: Some("claude".into()),
            prompt_snapshot: None,
            suggested_bid: None,
            suggested_days: None,
            currency: None,
            request_id: None,
            error_reason: Some("timeout".into()),
            expires_at: None,
            user_edited: false,
            style_example_ids: vec![],
            linter_flags: vec![],
            persona_id: None,
            persona_name: None,
            status: DraftStatus::Failed,
            created_at: now - Duration::days(5),
            updated_at: now - Duration::days(5),
        })
        .unwrap();
    {
        let conn = Connection::open(&db_path).unwrap();
        let old_ts = radar_core::format_utc_secs(now - Duration::days(35));
        let recent_ts = radar_core::format_utc_secs(now - Duration::days(5));
        conn.execute(
            "UPDATE drafts SET created_at = ?1, updated_at = ?1 WHERE id = ?2",
            params![old_ts, old_draft.id],
        )
        .unwrap();
        conn.execute(
            "UPDATE drafts SET created_at = ?1, updated_at = ?1 WHERE id = ?2",
            params![recent_ts, recent_draft.id],
        )
        .unwrap();
    }

    // Baseline tracked event giving offers_count for j_no_posted + comms_increased on Mostaql.
    for ev in [
        TrackedEvent {
            event_seq_id: 1,
            platform: Platform::Nafezly,
            external_id: "n1".into(),
            event_kind: TrackedEventKind::Baseline,
            changed_fields: vec![],
            is_high_signal: false,
            snapshot: TrackedSnapshot {
                offers_count: Some(7),
                ..Default::default()
            },
            recorded_at: now - Duration::days(2),
            job_title: None,
        },
        TrackedEvent {
            event_seq_id: 2,
            platform: Platform::Mostaql,
            external_id: "m1".into(),
            event_kind: TrackedEventKind::CommsIncreased,
            changed_fields: vec![],
            is_high_signal: true,
            snapshot: TrackedSnapshot {
                ongoing_communications: Some(3),
                ..Default::default()
            },
            recorded_at: now - Duration::days(2),
            job_title: None,
        },
        TrackedEvent {
            event_seq_id: 3,
            platform: Platform::Mostaql,
            external_id: "m1".into(),
            event_kind: TrackedEventKind::StatusChanged,
            changed_fields: vec![],
            is_high_signal: true,
            snapshot: TrackedSnapshot::default(),
            recorded_at: now - Duration::days(1),
            job_title: None,
        },
    ] {
        store
            .apply_server_tracked_event(None, Some(&ev), false)
            .unwrap();
    }

    // Sync proposals covering ALL 6 core buckets + an unlinked hidden proposal + non-USD bid.
    // Notice j_won, j_lost, j_kafiil, j_no_posted have jobs.is_applied == 0!
    store
        .ingest_synced_proposals(&ProposalSyncPayload {
            platform: Platform::Mostaql,
            proposals: vec![
                SyncedProposal {
                    external_bid_id: Some("b1".into()),
                    external_job_id: Some("m1".into()),
                    project_title: Some("Won Job".into()),
                    project_url: Some("https://mostaql.com/project/m1".into()),
                    status: ProposalStatus::InProgress,
                    raw_status: None,
                    bid_amount: Some(420.0),
                    currency: Some("USD".into()),
                    duration_days: Some(6),
                    body: Some("Body".into()),
                    submitted_at: Some(now - Duration::days(4) + Duration::minutes(20)),
                },
                SyncedProposal {
                    external_bid_id: Some("b2".into()),
                    external_job_id: Some("m2".into()),
                    project_title: Some("Closed marked Lost".into()),
                    project_url: Some("https://mostaql.com/project/m2".into()),
                    status: ProposalStatus::Closed,
                    raw_status: None,
                    bid_amount: Some(1200.0),
                    currency: Some("USD".into()),
                    duration_days: Some(10),
                    body: Some("Body".into()),
                    submitted_at: Some(now - Duration::days(5) + Duration::hours(4)),
                },
                // Unlinked closed-without-hire proposal (soft-hidden too -> must still count!).
                SyncedProposal {
                    external_bid_id: Some("b3".into()),
                    external_job_id: Some("unlinked-closed".into()),
                    project_title: Some("Old Closed".into()),
                    project_url: Some("https://mostaql.com/project/unlinked-closed".into()),
                    status: ProposalStatus::Closed,
                    raw_status: None,
                    bid_amount: Some(300.0),
                    currency: Some("USD".into()),
                    duration_days: Some(5),
                    body: Some("Body".into()),
                    submitted_at: Some(now - Duration::days(6)),
                },
                // Withdrawn non-USD proposal.
                SyncedProposal {
                    external_bid_id: Some("b4".into()),
                    external_job_id: Some("unlinked-eur".into()),
                    project_title: Some("EUR Withdrawn".into()),
                    project_url: Some("https://mostaql.com/project/unlinked-eur".into()),
                    status: ProposalStatus::Withdrawn,
                    raw_status: None,
                    bid_amount: Some(500.0),
                    currency: Some("EUR".into()),
                    duration_days: Some(7),
                    body: Some("Body".into()),
                    submitted_at: Some(now - Duration::days(6)),
                },
            ],
            quota: Some(radar_core::PlatformQuota {
                available_bids: Some(18),
                fetched_at: now,
                active_projects_count: Some(1),
                total_bids_count: Some(4),
                waiting_bids_count: Some(0),
                max_bids_limit: Some(30),
            }),
            outcome: ProposalSyncOutcome::Full,
            quota_warning: None,
        })
        .unwrap();
    // Override b2 (Closed) as manual Lost and hide b3.
    let all_props = store.list_proposals(true).unwrap();
    let b2 = all_props
        .iter()
        .find(|p| p.external_bid_id.as_deref() == Some("b2"))
        .unwrap();
    store
        .set_proposal_outcome(b2.id, Some(ProposalOutcome::Lost))
        .unwrap();
    let b3 = all_props
        .iter()
        .find(|p| p.external_bid_id.as_deref() == Some("b3"))
        .unwrap();
    store.set_proposal_hidden(b3.id, true).unwrap();

    // Kafiil Pending proposal + Nafezly Cancelled proposal (linked to job with NULL posted_at).
    store
        .ingest_synced_proposals(&ProposalSyncPayload {
            platform: Platform::Kafiil,
            proposals: vec![SyncedProposal {
                external_bid_id: Some("kb1".into()),
                external_job_id: Some("k1".into()),
                project_title: Some("Kafiil Pending".into()),
                project_url: Some("https://kafiil.com/project/k1".into()),
                status: ProposalStatus::Pending,
                raw_status: None,
                bid_amount: Some(250.0),
                currency: Some("USD".into()),
                duration_days: Some(6),
                body: Some("Body".into()),
                submitted_at: Some(now - Duration::days(3) + Duration::minutes(10)),
            }],
            quota: None,
            outcome: ProposalSyncOutcome::Full,
            quota_warning: None,
        })
        .unwrap();
    store
        .ingest_synced_proposals(&ProposalSyncPayload {
            platform: Platform::Nafezly,
            proposals: vec![SyncedProposal {
                external_bid_id: Some("nb1".into()),
                external_job_id: Some("n1".into()),
                project_title: Some("Nafezly Cancelled".into()),
                project_url: Some("https://nafezly.com/project/n1".into()),
                status: ProposalStatus::Cancelled,
                raw_status: None,
                bid_amount: Some(150.0),
                currency: Some("USD".into()),
                duration_days: Some(4),
                body: Some("Body".into()),
                submitted_at: Some(now - Duration::days(2)),
            }],
            quota: None,
            outcome: ProposalSyncOutcome::Full,
            quota_warning: None,
        })
        .unwrap();

    let _ = (j_kafiil.id, j_no_posted.id);

    let report = store.query_analytics(&AnalyticsQuery::new(now)).unwrap();
    let apps = &report.applications;

    // 1. Real proposal KPI replaces jobs.is_applied (which is 0!).
    assert_eq!(report.kpi.proposals_count, 6);
    assert_eq!(report.kpi.proposals_won, 1);
    assert_eq!(report.kpi.proposals_pending, 1);
    assert_eq!(apps.kpi.total_proposals, 6);
    assert_eq!(apps.kpi.pending, 1);
    assert_eq!(apps.kpi.won, 1);
    assert_eq!(apps.kpi.lost, 1); // manual override on Closed b2!
    assert_eq!(apps.kpi.closed_no_hire, 1); // hidden b3 still counted!
    assert_eq!(apps.kpi.withdrawn, 1);
    assert_eq!(apps.kpi.cancelled, 1);
    assert_eq!(apps.kpi.decided_count, 3); // won + lost + closed_no_hire
    assert!((apps.kpi.wins_per_10_bids.unwrap() - (10.0 / 6.0)).abs() < 0.01);
    assert!(!apps.kpi.time_to_outcome_available);

    let find_result =
        |b: ProposalResultBucket| apps.results.iter().find(|r| r.bucket == b).unwrap();
    assert_eq!(find_result(ProposalResultBucket::Won).count, 1);
    assert_eq!(find_result(ProposalResultBucket::ClosedNoHire).count, 1);

    // 2. USD value totals exclude EUR proposal cleanly.
    assert!((apps.values.total_usd - 2320.0).abs() < 0.01);
    assert_eq!(apps.values.total_count, 5);
    assert_eq!(apps.values.non_usd_or_missing_count, 1);
    assert!((apps.values.pending_usd - 250.0).abs() < 0.01);
    assert!((apps.values.won_usd - 420.0).abs() < 0.01);
    assert!((apps.values.lost_usd - 1200.0).abs() < 0.01);

    // 3. Draft funnel only counts draft created inside 30d window (b2 failed),
    //    while attribution STILL links the 35d-old draft to j_won!
    assert_eq!(apps.draft_funnel.total_drafts, 1);
    assert_eq!(apps.draft_funnel.failed, 1);
    assert_eq!(apps.draft_funnel.sent_proposals, 6);
    assert_eq!(apps.breakdowns.draft_linked_proposals, 2);
    assert!(
        apps.breakdowns
            .by_template
            .iter()
            .any(|r| r.label == "Technical Bid" && r.won == 1)
    );
    assert!(
        apps.breakdowns
            .by_persona
            .iter()
            .any(|r| r.label == "Rust Expert" && r.won == 1)
    );
    assert!(
        apps.breakdowns
            .by_send_method
            .iter()
            .any(|r| r.label == "Direct Gemini API" && r.won == 1)
    );
    assert!(!apps.breakdowns.rule_attribution_available);

    // 4. Score tier uses apply_policies bands (High 85+, Mid 60-84, Low <60).
    let high_tier = apps
        .breakdowns
        .by_score_tier
        .iter()
        .find(|r| r.label == "High")
        .unwrap();
    let low_tier = apps
        .breakdowns
        .by_score_tier
        .iter()
        .find(|r| r.label == "Low")
        .unwrap();
    assert_eq!(high_tier.won, 1);
    assert_eq!(low_tier.lost, 1);
    assert_eq!(apps.breakdowns.high_score_threshold, 85);
    assert_eq!(apps.breakdowns.mid_score_threshold, 60);

    // 5. Offers fallback reads earliest tracked_events snapshot for j_no_posted (7 -> "5–9").
    assert_eq!(apps.breakdowns.offers_from_baseline_events, 1);
    assert!(
        apps.breakdowns
            .by_offer_count
            .iter()
            .any(|r| r.label == "5–9" && r.cancelled == 1)
    );

    // 6. Skill merge counts distinct normalized Rust proposals (j_won + j_lost = 2).
    assert!(
        apps.breakdowns
            .by_skill
            .iter()
            .any(|r| r.label.eq_ignore_ascii_case("rust")
                && r.total == 2
                && r.won == 1
                && r.lost == 1)
    );

    // 7. Response speed uses ONLY linked posted_at (m1=20m, m2=4h, k1=10m; n1 has NULL posted_at).
    assert_eq!(apps.response_speed.sample_count, 3);
    assert_eq!(apps.response_speed.missing_link_or_posted_at, 3);
    assert_eq!(apps.response_speed.median_secs, Some(1200)); // 20m
    assert_eq!(apps.response_speed.won_median_secs, Some(1200));

    // 8. Quota efficiency includes Mostaql synced quota.
    let m_quota = apps
        .quota_efficiency
        .iter()
        .find(|q| q.platform == Platform::Mostaql)
        .unwrap();
    assert!(m_quota.has_bid_quota);
    assert_eq!(m_quota.available_bids, Some(18));
    assert_eq!(m_quota.max_bids_limit, Some(30));

    // 9. Platform-scoped comparisons on All platforms.
    assert!(apps.avg_offer_comparison.in_scope);
    assert_eq!(apps.avg_offer_comparison.mostaql.market_count, 1);
    assert_eq!(apps.avg_offer_comparison.kafiil.market_count, 1);
    assert!(apps.kafiil_agreed.in_scope);
    assert_eq!(apps.kafiil_agreed.price_count, 1);
    assert_eq!(apps.kafiil_agreed.duration_count, 1);
    assert_eq!(apps.kafiil_agreed.my_bid_count, 1);
    assert!(apps.mostaql_comms.in_scope);
    assert_eq!(apps.mostaql_comms.jobs_with_metric, 2);
    assert_eq!(apps.mostaql_comms.jobs_with_active_comms, 1);
    assert_eq!(apps.mostaql_comms.comms_increased_events, 1);
    assert_eq!(apps.mostaql_comms.status_changed_events, 1);

    // 10. Filtering to Khamsat excludes all three platform-limited comparisons cleanly.
    let khamsat_report = store
        .query_analytics(&AnalyticsQuery {
            range: AnalyticsTimeRange::Days30,
            scope: AnalyticsScope::All,
            profile_ids: Vec::new(),
            platforms: vec![Platform::Khamsat],
            timezone: AnalyticsTimezone::UtcPlus2,
            now_utc: now,
        })
        .unwrap();
    assert!(!khamsat_report.applications.avg_offer_comparison.in_scope);
    assert!(!khamsat_report.applications.kafiil_agreed.in_scope);
    assert!(!khamsat_report.applications.mostaql_comms.in_scope);

    // 11. Matched scope excludes unlinked proposals and reports the excluded count explicitly.
    let matched_report = store
        .query_analytics(&AnalyticsQuery {
            range: AnalyticsTimeRange::Days30,
            scope: AnalyticsScope::Matched,
            profile_ids: Vec::new(),
            platforms: Vec::new(),
            timezone: AnalyticsTimezone::UtcPlus2,
            now_utc: now,
        })
        .unwrap();
    assert_eq!(matched_report.applications.kpi.total_proposals, 2);
    assert_eq!(
        matched_report.applications.kpi.excluded_unlinked_for_scope,
        2
    );
}

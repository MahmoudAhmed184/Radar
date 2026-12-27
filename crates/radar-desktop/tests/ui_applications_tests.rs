use chrono::{DateTime, Duration as ChronoDuration, TimeZone, Utc};
use radar_core::{
    AuthFetchStatus, BrowserFallback, JobSource, NotificationState, Platform, ProposalOrigin,
    ProposalOutcome, ProposalRecord, ProposalStatus, ProposalSyncAuthStatus, ProposalSyncState,
    ScrapedJob, SystemClock, WreqTransport,
};
use radar_desktop::bridge::AuthFetchDispatchResult;
use radar_desktop::proposal_sync::{AuthFetchFuture, AuthFetchPort, sync_mostaql_proposals};
use radar_desktop::ui::state::{AppState, ApplicationsTab, SidebarView};
use radar_desktop::ui::{UI_ZOOM, poll, view};
use radar_desktop::{DesktopEngine, RuneNotificationTraySink};
use radar_storage::DesktopStore;
use rune::{Env, Runtime, TextEdit};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};
use tempfile::tempdir;

fn has_elem(rt: &Runtime<AppState>, key: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| !e.exiting && e.key.as_deref() == Some(key))
}

fn tap(rt: &mut Runtime<AppState>, key: &str) {
    let (x, y) = rt
        .find(key)
        .unwrap_or_else(|| panic!("missing element with key '{key}'"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }
}

fn is_within(
    all: &[rune::ElementInfo],
    parent_idx: usize,
    mut idx: usize,
    include_self: bool,
) -> bool {
    if include_self && idx == parent_idx {
        return true;
    }
    while let Some(up) = all[idx].parent {
        if up == parent_idx {
            return true;
        }
        idx = up;
    }
    false
}

fn text_inside(rt: &Runtime<AppState>, parent_key: &str) -> String {
    let all = rt.elements();
    let p = all
        .iter()
        .position(|e| e.key.as_deref() == Some(parent_key) && !e.exiting)
        .unwrap_or_else(|| panic!("missing parent element '{parent_key}'"));
    let mut parts = Vec::new();
    for (i, e) in all.iter().enumerate() {
        if e.exiting || !is_within(&all, p, i, true) {
            continue;
        }
        if let Some(t) = &e.text {
            parts.push(t.clone());
        }
    }
    parts.join(" ")
}

fn init_applications_demo() -> AppState {
    let mut s = AppState::empty();
    s.seed_demo_data();
    s.sidebar_view = SidebarView::Applications;
    s.applications_tab = ApplicationsTab::Sent;
    s.sync_proposal_note_editor_for_selection();
    s
}

fn make_job(platform: Platform, ext_id: &str) -> ScrapedJob {
    ScrapedJob {
        platform,
        external_id: ext_id.into(),
        title: format!("Job {ext_id}"),
        description: "Rust SQLite service".into(),
        url: format!("https://mostaql.com/project/{ext_id}"),
        budget_min: Some(200.0),
        budget_max: Some(400.0),
        currency: Some("USD".into()),
        budget_raw: Some("$200 - $400".into()),
        category: Some("Programming".into()),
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
        posted_at: Some(Utc::now()),
        posted_raw: None,
        scraped_at: Utc::now(),
    }
}

fn sample_proposal(
    id: i64,
    platform: Platform,
    source: ProposalOrigin,
    status: ProposalStatus,
    submitted_at: Option<DateTime<Utc>>,
    is_hidden: bool,
) -> ProposalRecord {
    let now = submitted_at.unwrap_or_else(Utc::now);
    ProposalRecord {
        id,
        job_id: None,
        platform,
        external_job_id: Some(format!("200{id}")),
        external_bid_id: (source != ProposalOrigin::Manual).then(|| format!("800{id}")),
        source,
        project_title: format!("Proposal {id}"),
        project_url: format!("https://mostaql.com/project/200{id}"),
        status,
        raw_status: None,
        bid_amount: Some(300.0),
        currency: Some("USD".into()),
        duration_days: Some(5),
        body: Some("Synced bid body".into()),
        notes: None,
        submitted_at,
        last_seen_at: Some(now),
        is_hidden,
        is_pinned: false,
        language: None,
        skills: vec![],
        category: None,
        outcome: None,
        created_at: now,
        updated_at: now,
    }
}

#[test]
fn applications_sent_filters_summary_strip_and_no_manual_crud_or_delete() {
    let mut state = init_applications_demo();
    // Add a hidden Mostaql row submitted 2h ago to verify summary excludes hidden while Show hidden reveals it.
    let now = Utc::now();
    state.sent_applications.push(sample_proposal(
        4,
        Platform::Mostaql,
        ProposalOrigin::Extension,
        ProposalStatus::Pending,
        Some(now - ChronoDuration::hours(2)),
        true,
    ));

    let mut rt = Runtime::new(
        state,
        view,
        (1280.0 * UI_ZOOM, 800.0 * UI_ZOOM),
        Env {
            system_dark: true,
            scale: 1.0,
        },
    );
    rt.poll = Some(poll);
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }

    // Sent tab has NO Add proposal, NO Mark Sent, and NO Delete button.
    assert!(!has_elem(&rt, "submitted-new-btn"));
    assert!(!has_elem(&rt, "submitted-delete-1"));
    assert!(!has_elem(&rt, "submitted-mark-sent-btn"));
    assert!(has_elem(&rt, "submitted-hide-1"));
    assert!(has_elem(&rt, "submitted-pin-1"));

    // Visible rows exclude hidden row 4 by default.
    assert!(has_elem(&rt, "submitted-row-1"));
    assert!(has_elem(&rt, "submitted-row-2"));
    assert!(has_elem(&rt, "submitted-row-3"));
    assert!(!has_elem(&rt, "submitted-row-4"));

    // Summary strip shows Last 24h = 1 (row 2 only; hidden row 4 excluded) and status counts.
    assert!(text_inside(&rt, "applications-summary-last-24h").contains('1'));
    assert!(text_inside(&rt, "applications-summary-status-pending").contains("Pending 1"));
    assert!(text_inside(&rt, "applications-summary-status-in_progress").contains("In progress 1"));
    assert!(text_inside(&rt, "applications-summary-status-completed").contains("Completed 1"));

    // Clicking a status chip filters list while summary counts stay independent of status filter.
    tap(&mut rt, "applications-summary-status-pending");
    assert!(!has_elem(&rt, "submitted-row-1"));
    assert!(has_elem(&rt, "submitted-row-2"));
    assert!(!has_elem(&rt, "submitted-row-3"));
    assert!(text_inside(&rt, "applications-summary-status-completed").contains("Completed 1"));

    // Clicking again clears status filter.
    tap(&mut rt, "applications-summary-status-pending");
    assert!(has_elem(&rt, "submitted-row-1"));
    assert!(has_elem(&rt, "submitted-row-3"));

    // Open filter popover and toggle Show hidden -> reveals row 4 with Restore button.
    tap(&mut rt, "applications-filter-trigger");
    tap(&mut rt, "applications-show-hidden-toggle");
    tap(&mut rt, "applications-filter-trigger");
    assert!(has_elem(&rt, "submitted-row-4"));
    tap(&mut rt, "submitted-row-4");
    assert!(has_elem(&rt, "submitted-restore-4"));
    assert!(!has_elem(&rt, "submitted-hide-4"));
    assert!(!has_elem(&rt, "submitted-delete-4"));

    // Drafts tab still preserves Delete draft button.
    tap(&mut rt, "applications-tab-drafts");
    assert!(has_elem(&rt, "draft-delete-1"));
    assert!(has_elem(&rt, "draft-row-1"));
}

#[test]
fn mostaql_quota_strip_visibility_window_rules_and_minute_wake() {
    let base_dt = Utc.with_ymd_and_hms(2026, 12, 25, 16, 0, 10).unwrap();
    let base_wall = UNIX_EPOCH + Duration::from_secs(base_dt.timestamp() as u64);

    let mut state = AppState::empty();
    state.sidebar_view = SidebarView::Applications;
    state.applications_tab = ApplicationsTab::Sent;
    state.sent_applications = vec![
        sample_proposal(
            1,
            Platform::Mostaql,
            ProposalOrigin::Extension,
            ProposalStatus::Pending,
            Some(base_dt - ChronoDuration::days(10)),
            false,
        ),
        // Hidden manual row MUST still count toward Mostaql 30d used slots.
        sample_proposal(
            2,
            Platform::Mostaql,
            ProposalOrigin::Manual,
            ProposalStatus::Completed,
            Some(base_dt - ChronoDuration::days(20)),
            true,
        ),
        // NULL and future submitted_at MUST be excluded.
        sample_proposal(
            3,
            Platform::Mostaql,
            ProposalOrigin::Extension,
            ProposalStatus::Pending,
            None,
            false,
        ),
        sample_proposal(
            4,
            Platform::Mostaql,
            ProposalOrigin::Extension,
            ProposalStatus::Pending,
            Some(base_dt + ChronoDuration::hours(3)),
            false,
        ),
    ];
    state.proposal_sync_states.insert(
        Platform::Mostaql,
        ProposalSyncState {
            platform: Platform::Mostaql,
            auth_status: ProposalSyncAuthStatus::Ok,
            last_attempted_at: Some(base_dt - ChronoDuration::minutes(5)),
            last_synced_at: Some(base_dt - ChronoDuration::minutes(5)),
            last_error: None,
            available_bids: Some(7),
            active_projects_count: Some(1),
            total_bids_count: None,
            waiting_bids_count: None,
            max_bids_limit: None,
            active_projects_is_manual: false,
            quota_fetched_at: Some(base_dt - ChronoDuration::minutes(5)),
            quota_warning: Some("Quota stale".into()),
        },
    );

    let mut rt = Runtime::new(
        state,
        view,
        (1280.0 * UI_ZOOM, 800.0 * UI_ZOOM),
        Env {
            system_dark: true,
            scale: 1.0,
        },
    );
    rt.set_wall_time(base_wall);
    rt.frame(0.0);

    // Visible on All platforms.
    assert!(has_elem(&rt, "applications-mostaql-quota-strip"));
    assert!(text_inside(&rt, "mostaql-quota-used").contains('2'));
    assert!(text_inside(&rt, "mostaql-quota-available").contains('7'));
    assert!(text_inside(&rt, "mostaql-quota-active").contains('1'));
    assert!(text_inside(&rt, "mostaql-quota-next-slot").contains("10d 0h 0m"));
    assert!(text_inside(&rt, "mostaql-quota-warning").contains("Quota stale"));

    // Minute-granularity wake: at :10 past the minute, next wake is 50s later (never 1s).
    let wake = rt.wake_deadline().expect("minute wake scheduled");
    assert!(
        wake > 1.0 && wake <= 60.0,
        "expected minute wake, got {wake}"
    );

    // Visible on Mostaql, hidden on Khamsat / Nafezly / Kafiil.
    rt.update(|s, _| s.set_platform_filters(vec![Platform::Mostaql]));
    rt.frame(0.0);
    assert!(has_elem(&rt, "applications-mostaql-quota-strip"));

    for non_mostaql in [Platform::Khamsat, Platform::Nafezly, Platform::Kafiil] {
        rt.update(|s, _| s.set_platform_filters(vec![non_mostaql]));
        rt.frame(0.0);
        assert!(
            !has_elem(&rt, "applications-mostaql-quota-strip"),
            "quota strip must be hidden on {non_mostaql:?}"
        );
    }

    // Back to All with zero Mostaql rows -> Next slot renders "—".
    rt.update(|s, _| {
        s.set_platform_filters(Vec::new());
        s.sent_applications.clear();
    });
    rt.frame(0.0);
    assert!(text_inside(&rt, "mostaql-quota-next-slot").contains('—'));
}

#[test]
fn metadata_controls_hide_undo_and_shared_notes_sync_bidirectionally() {
    let mut state = init_applications_demo();
    // Job 3 is linked to sent_applications[0] (id=1).
    if let Some(j) = state.jobs.iter_mut().find(|j| j.id == 3) {
        j.is_applied = true;
    }

    let mut rt = Runtime::new(
        state,
        view,
        (1280.0 * UI_ZOOM, 800.0 * UI_ZOOM),
        Env {
            system_dark: true,
            scale: 1.0,
        },
    );
    rt.poll = Some(poll);
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }

    // Toggle pin & outcome on proposal 1.
    assert!(rt.state.sent_applications[0].is_pinned);
    tap(&mut rt, "submitted-pin-1");
    assert!(!rt.state.sent_applications[0].is_pinned);
    tap(&mut rt, "submitted-outcome-lost");
    assert_eq!(
        rt.state.sent_applications[0].outcome,
        Some(ProposalOutcome::Lost)
    );

    // Edit Private notes via toolbar sticky-note popover on linked proposal 1 -> updates jobs[id=3].notes immediately on flush.
    tap(&mut rt, "submitted-note-btn");
    assert!(has_elem(&rt, "submitted-private-notes-input"));
    rt.update(|s, _| {
        s.proposal_note_editor = TextEdit::new("  Linked bid note  ");
        s.on_proposal_note_editor_changed();
        assert!(s.flush_active_proposal_note());
    });
    assert_eq!(
        rt.state.sent_applications[0].notes.as_deref(),
        Some("Linked bid note")
    );
    assert_eq!(
        rt.state
            .jobs
            .iter()
            .find(|j| j.id == 3)
            .unwrap()
            .notes
            .as_deref(),
        Some("Linked bid note")
    );

    // Close the note popover, then hide proposal 1 -> keeps linked job 3 is_applied=true and pushes Undo toast.
    tap(&mut rt, "submitted-note-btn");
    tap(&mut rt, "submitted-hide-1");
    assert!(rt.state.sent_applications[0].is_hidden);
    assert!(rt.state.jobs.iter().find(|j| j.id == 3).unwrap().is_applied);
    assert!(!has_elem(&rt, "submitted-row-1"));
    assert_eq!(
        rt.state.toasts.entries()[0].options.undo_proposal_id,
        Some(1)
    );

    // Clicking Undo restores proposal 1.
    let (ux, uy) = rt
        .elements()
        .into_iter()
        .find(|e| !e.exiting && e.label.as_deref() == Some("Undo"))
        .map(|e| (e.rect[0] + e.rect[2] * 0.5, e.rect[1] + e.rect[3] * 0.5))
        .expect("Undo toast button");
    rt.pointer_down(ux, uy);
    rt.pointer_up(ux, uy);
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }
    assert!(!rt.state.sent_applications[0].is_hidden);
    assert!(has_elem(&rt, "submitted-row-1"));

    // Search matches private notes.
    rt.update(|s, _| {
        s.applications_search_query = TextEdit::new("linked bid note");
        s.refresh_applications_search();
    });
    rt.frame(0.0);
    assert!(has_elem(&rt, "submitted-row-1"));
    assert!(!has_elem(&rt, "submitted-row-2"));
}

#[derive(Clone)]
struct FakeAuthFetchPort {
    responses: Arc<HashMap<String, AuthFetchDispatchResult>>,
}

impl AuthFetchPort for FakeAuthFetchPort {
    fn is_connected(&self) -> bool {
        true
    }

    fn auth_fetch<'a>(
        &'a self,
        _request_id: &'a str,
        _platform: Platform,
        url: &'a str,
    ) -> AuthFetchFuture<'a> {
        let resp = self
            .responses
            .get(url)
            .cloned()
            .unwrap_or(AuthFetchDispatchResult::Offline);
        Box::pin(async move { resp })
    }
}

#[test]
fn sync_now_executes_real_auth_fetch_ingest_into_sqlite_and_updates_ui_states() {
    let rt_tokio = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    // Seed a matching job so synced proposal auto-links!
    store
        .insert_incoming_job(
            &make_job(Platform::Mostaql, "1293010"),
            JobSource::Server,
            Some(1),
            &[],
            NotificationState::NotMatched,
        )
        .unwrap();

    let root_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let bids_fixture =
        std::fs::read_to_string(root_dir.join("fixtures/mostaql_dashboard_bids_page1.json"))
            .unwrap();
    let quota_fixture =
        std::fs::read_to_string(root_dir.join("fixtures/mostaql_homepage_quota.html")).unwrap();
    let nafezly_fixture =
        std::fs::read_to_string(root_dir.join("fixtures/nafezly_my_offers.html")).unwrap();
    let kafiil_fixture =
        std::fs::read_to_string(root_dir.join("fixtures/kafiil_my_bids.html")).unwrap();
    let khamsat_fixture =
        std::fs::read_to_string(root_dir.join("fixtures/khamsat_request_proposals.html")).unwrap();

    // Seed a bookmarked Khamsat request so Khamsat sync discovers and checks it automatically.
    let mut kh_scraped = make_job(Platform::Khamsat, "612776");
    kh_scraped.url = "https://khamsat.com/requests/612776-logo-design".into();
    let kh_job = store
        .insert_incoming_job(
            &kh_scraped,
            JobSource::Server,
            Some(2),
            &[],
            NotificationState::NotMatched,
        )
        .unwrap()
        .expect("khamsat job inserted");
    store.set_job_bookmarked(kh_job.id, true).unwrap();

    let ok_html = |id: &str, url: &str, body: String| AuthFetchDispatchResult::Response {
        request_id: id.into(),
        status: AuthFetchStatus::Ok,
        http_status: Some(200),
        content_type: Some("text/html".into()),
        final_url: Some(url.into()),
        body: Some(body),
        login_detected: false,
        challenge_detected: false,
        retry_after_ms: None,
        error: None,
    };

    let mut responses = HashMap::new();
    responses.insert(
        "https://mostaql.com/dashboard/bids?page=1".to_string(),
        AuthFetchDispatchResult::Response {
            request_id: "r1".into(),
            status: AuthFetchStatus::Ok,
            http_status: Some(200),
            content_type: Some("application/json".into()),
            final_url: Some("https://mostaql.com/dashboard/bids?page=1".into()),
            body: Some(bids_fixture),
            login_detected: false,
            challenge_detected: false,
            retry_after_ms: None,
            error: None,
        },
    );
    responses.insert(
        "https://mostaql.com/dashboard/bids?page=2".to_string(),
        AuthFetchDispatchResult::Response {
            request_id: "r2".into(),
            status: AuthFetchStatus::Ok,
            http_status: Some(200),
            content_type: Some("application/json".into()),
            final_url: Some("https://mostaql.com/dashboard/bids?page=2".into()),
            body: Some(r#"{"count":9,"collection":[]}"#.into()),
            login_detected: false,
            challenge_detected: false,
            retry_after_ms: None,
            error: None,
        },
    );
    responses.insert(
        "https://mostaql.com/".to_string(),
        ok_html("q1", "https://mostaql.com/", quota_fixture),
    );
    responses.insert(
        "https://nafezly.com/".to_string(),
        ok_html(
            "n0",
            "https://nafezly.com/",
            r#"<a href="https://nafezly.com/my/offers/waiting">بإنتظار الموافقة 1</a>
               <a href="https://nafezly.com/my/offers/underway">تقوم بتنفيذ 0</a>
               <a href="https://nafezly.com/my/offers/rejected">مستبعد 0</a>
               <a href="https://nafezly.com/my/offers/finished">انجزتها 0</a>"#
                .into(),
        ),
    );
    responses.insert(
        "https://nafezly.com/my/offers/waiting".to_string(),
        ok_html(
            "n1",
            "https://nafezly.com/my/offers/waiting",
            nafezly_fixture,
        ),
    );
    responses.insert(
        "https://kafiil.com/project/my-bids".to_string(),
        ok_html("k1", "https://kafiil.com/project/my-bids", kafiil_fixture),
    );
    responses.insert(
        "https://khamsat.com/requests".to_string(),
        ok_html(
            "kh0",
            "https://khamsat.com/requests",
            khamsat_fixture.clone(),
        ),
    );
    responses.insert(
        "https://khamsat.com/requests/612776-logo-design".to_string(),
        ok_html(
            "kh1",
            "https://khamsat.com/requests/612776-logo-design",
            khamsat_fixture,
        ),
    );
    let port = FakeAuthFetchPort {
        responses: Arc::new(responses),
    };

    let run = rt_tokio
        .block_on(sync_mostaql_proposals(&port, &store, Utc::now()))
        .expect("sync succeeds");
    assert_eq!(run.ingest.inserted, 8);
    assert_eq!(run.sync_state.auth_status, ProposalSyncAuthStatus::Ok);
    assert_eq!(run.sync_state.available_bids, Some(8));
    assert!(
        store
            .get_job_by_composite_key(Platform::Mostaql, "1293010")
            .unwrap()
            .unwrap()
            .is_applied
    );

    // Mount live AppState backed by the same DesktopStore and check sync status indicator states.
    let transport = Arc::new(
        WreqTransport::chrome_default()
            .unwrap()
            .with_browser_fallback(BrowserFallback::from_env()),
    );
    let sink = Arc::new(RuneNotificationTraySink::new(Arc::new(Mutex::new(None))));
    let engine = DesktopEngine::new(store.clone(), transport, Arc::new(SystemClock), sink);
    let mut state = AppState::from_engine(engine, rt_tokio.handle().clone(), false);
    state.auth_fetch_port = Some(Arc::new(port));
    state.sidebar_view = SidebarView::Applications;
    state.applications_tab = ApplicationsTab::Sent;
    state.reload_ai_from_store();

    let mut rt = Runtime::new(
        state,
        view,
        (1280.0 * UI_ZOOM, 800.0 * UI_ZOOM),
        Env {
            system_dark: true,
            scale: 1.0,
        },
    );
    rt.poll = Some(poll);
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }

    assert!(text_inside(&rt, "applications-sync-label").contains("Synced"));
    assert!(has_elem(&rt, "applications-sync-now-btn"));

    // Verify expired & error states render clearly.
    rt.update(|s, _| {
        let st = s.proposal_sync_states.get_mut(&Platform::Mostaql).unwrap();
        st.auth_status = ProposalSyncAuthStatus::Expired;
        st.last_error = Some("Please sign in to Mostaql".into());
    });
    rt.frame(0.0);
    assert!(text_inside(&rt, "applications-sync-label").contains("Session expired"));
    assert!(text_inside(&rt, "applications-sync-error").contains("Please sign in to Mostaql"));

    rt.update(|s, _| {
        let st = s.proposal_sync_states.get_mut(&Platform::Mostaql).unwrap();
        st.auth_status = ProposalSyncAuthStatus::Error;
        st.last_error = Some("HTTP 502".into());
    });
    rt.frame(0.0);
    assert!(text_inside(&rt, "applications-sync-label").contains("Sync failed"));
    assert!(text_inside(&rt, "applications-sync-error").contains("HTTP 502"));

    // Clicking Sync now on All platforms triggers async sync across ALL 4 marketplaces.
    tap(&mut rt, "applications-sync-now-btn");
    for _ in 0..80 {
        if rt.state.proposal_sync_in_flight.is_empty() {
            break;
        }
        rt.state.drain_proposal_sync_results();
        std::thread::sleep(Duration::from_millis(10));
    }
    rt.frame(0.0);
    assert!(rt.state.proposal_sync_in_flight.is_empty());
    for plat in Platform::ALL {
        assert_eq!(
            rt.state
                .proposal_sync_states
                .get(&plat)
                .unwrap()
                .auth_status,
            ProposalSyncAuthStatus::Ok,
            "expected {plat:?} to reach Ok status"
        );
    }
    // Verify Kafiil quota (all 5 fields), Nafezly underway count, Mostaql derived active count,
    // and auto-linked Khamsat request proposal persisted and render in Applications rail.
    let mostaql_st = store.get_proposal_sync_state(Platform::Mostaql).unwrap();
    assert!(mostaql_st.active_projects_count.is_some());
    let kafiil_st = store.get_proposal_sync_state(Platform::Kafiil).unwrap();
    assert_eq!(kafiil_st.available_bids, Some(8));
    assert_eq!(kafiil_st.active_projects_count, Some(1));
    assert_eq!(kafiil_st.total_bids_count, Some(2));
    assert_eq!(kafiil_st.waiting_bids_count, Some(1));
    assert_eq!(kafiil_st.max_bids_limit, Some(10));
    let nafezly_st = store.get_proposal_sync_state(Platform::Nafezly).unwrap();
    assert_eq!(nafezly_st.active_projects_count, Some(0));

    assert!(has_elem(&rt, "applications-kafiil-quota-strip"));
    assert!(text_inside(&rt, "kafiil-quota-available").contains('8'));
    assert!(text_inside(&rt, "kafiil-quota-max-cap").contains("10"));
    assert!(text_inside(&rt, "kafiil-quota-total").contains('2'));
    assert!(text_inside(&rt, "kafiil-quota-waiting").contains('1'));
    assert!(text_inside(&rt, "kafiil-quota-accepted").contains('1'));
    assert!(has_elem(&rt, "applications-nafezly-quota-strip"));
    assert!(text_inside(&rt, "nafezly-quota-underway").contains('0'));
    let all_props = store.list_proposals(true).unwrap();
    assert_eq!(
        all_props
            .iter()
            .filter(|p| p.platform == Platform::Nafezly)
            .count(),
        1
    );
    assert_eq!(
        all_props
            .iter()
            .filter(|p| p.platform == Platform::Kafiil)
            .count(),
        1
    );
    assert_eq!(
        all_props
            .iter()
            .filter(|p| p.platform == Platform::Khamsat)
            .count(),
        1
    );
    assert!(
        store
            .get_job_by_composite_key(Platform::Khamsat, "612776")
            .unwrap()
            .unwrap()
            .is_applied
    );
    assert!(text_inside(&rt, "applications-sync-label").contains("Synced"));

    // Verify not_connected state renders clearly when port is absent and all platforms reset.
    rt.update(|s, _| {
        s.auth_fetch_port = None;
        for plat in Platform::ALL {
            let st = s.proposal_sync_states.get_mut(&plat).unwrap();
            st.auth_status = ProposalSyncAuthStatus::NotConnected;
            st.last_error = None;
        }
    });
    rt.frame(0.0);
    assert!(text_inside(&rt, "applications-sync-label").contains("Extension not connected"));
}

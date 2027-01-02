use chrono::{Duration, TimeZone, Utc};
use radar_core::{
    BrowserFallback, ClientMetrics, JobSource, MetricValue, NotificationState, Platform,
    ProjectStatus, ProposalOutcome, ProposalStatus, ProposalSyncOutcome, ProposalSyncPayload,
    ScrapedJob, SyncedProposal, SystemClock, WreqTransport,
};
use radar_desktop::actions::RecordingUrlLauncher;
use radar_desktop::ui::state::{AppState, SidebarView};
use radar_desktop::ui::{UI_ZOOM, poll, view};
use radar_desktop::{DesktopEngine, RuneNotificationTraySink};
use radar_storage::DesktopStore;
use rune::{Env, Runtime};
use std::sync::{Arc, Mutex};
use tempfile::tempdir;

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

fn has_elem(rt: &Runtime<AppState>, key: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| !e.exiting && e.key.as_deref() == Some(key))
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
            parts.push(t.as_str());
        }
        if let Some(l) = &e.label {
            parts.push(l.as_str());
        }
    }
    parts.join(" ")
}

fn make_job(
    platform: Platform,
    ext_id: &str,
    title: &str,
    client_id: Option<&str>,
    posted_at: chrono::DateTime<Utc>,
    status: Option<ProjectStatus>,
) -> ScrapedJob {
    let client_metrics_json = client_id.and_then(|cid| {
        ClientMetrics {
            client_id: Some(cid.into()),
            client_name: Some("Ahmed Client".into()),
            hiring_rate: MetricValue::Value(40.0),
            ..ClientMetrics::default()
        }
        .to_json_if_non_empty()
    });
    ScrapedJob {
        platform,
        external_id: ext_id.into(),
        title: title.into(),
        description: "Full project scope for UI client history test.".into(),
        url: format!("https://{}/project/{ext_id}", platform.host()),
        budget_min: Some(200.0),
        budget_max: Some(400.0),
        currency: Some("USD".into()),
        budget_raw: Some("$200 - $400".into()),
        category: Some("Programming".into()),
        skills: vec!["Rust".into()],
        offers_count: Some(5),
        offers_count_is_lower_bound: false,
        project_type: None,
        renew_every: None,
        renew_raw: None,
        duration_raw: None,
        duration_days: Some(7),
        project_status: status,
        client_metrics_json,
        attachments_json: None,
        last_activity_at: None,
        agreed_price: None,
        agreed_duration_days: None,
        views_count: None,
        work_started_at: None,
        completed_at: None,
        category_id: None,
        posted_at: Some(posted_at),
        posted_raw: None,
        scraped_at: posted_at,
    }
}

#[test]
fn inbox_renders_repeat_client_history_repost_links_and_hides_noise_for_new_clients() {
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let now = Utc.with_ymd_and_hms(2027, 1, 2, 12, 0, 0).unwrap();

    // Earlier closed similar listing (repost source) with bid overridden to Lost + note.
    let old_job_id = store
        .insert_incoming_job(
            &make_job(
                Platform::Mostaql,
                "3001",
                "Urgent: Build Rust scraper service with SQLite sync!",
                Some("repeat_ahmed"),
                now - Duration::days(10),
                Some(ProjectStatus::Closed),
            ),
            JobSource::LocalFallback,
            None,
            &[],
            NotificationState::NotMatched,
        )
        .unwrap()
        .unwrap()
        .id;
    store
        .set_job_note(old_job_id, "Ignored my follow-up message.")
        .unwrap();
    store
        .ingest_synced_proposals(&ProposalSyncPayload {
            platform: Platform::Mostaql,
            proposals: vec![SyncedProposal {
                external_bid_id: Some("bid-3001".into()),
                external_job_id: Some("3001".into()),
                project_title: Some("Build Rust scraper service with SQLite sync".into()),
                project_url: Some("https://mostaql.com/project/3001".into()),
                status: ProposalStatus::Completed,
                raw_status: None,
                bid_amount: Some(320.0),
                currency: Some("USD".into()),
                duration_days: Some(5),
                body: Some("Bid body".into()),
                submitted_at: Some(now - Duration::days(10)),
            }],
            quota: None,
            outcome: ProposalSyncOutcome::Full,
            quota_warning: None,
        })
        .unwrap();
    let prop_id = store
        .list_proposals(true)
        .unwrap()
        .into_iter()
        .find(|p| p.external_bid_id.as_deref() == Some("bid-3001"))
        .unwrap()
        .id;
    store
        .set_proposal_outcome(prop_id, Some(ProposalOutcome::Lost))
        .unwrap();

    // Current reposted job from the same client.
    let cur_job_id = store
        .insert_incoming_job(
            &make_job(
                Platform::Mostaql,
                "3002",
                "Build Rust scraper service with SQLite sync",
                Some("repeat_ahmed"),
                now - Duration::hours(2),
                Some(ProjectStatus::Open),
            ),
            JobSource::LocalFallback,
            None,
            &[],
            NotificationState::NotMatched,
        )
        .unwrap()
        .unwrap()
        .id;

    // Unrelated job without repeat client history (must show zero noise).
    let fresh_job_id = store
        .insert_incoming_job(
            &make_job(
                Platform::Nafezly,
                "4001",
                "Create landing page in React",
                Some("brand_new_client"),
                now - Duration::hours(1),
                Some(ProjectStatus::Open),
            ),
            JobSource::LocalFallback,
            None,
            &[],
            NotificationState::NotMatched,
        )
        .unwrap()
        .unwrap()
        .id;

    let url_rec = RecordingUrlLauncher::default();
    let transport = Arc::new(
        WreqTransport::chrome_default()
            .unwrap()
            .with_browser_fallback(BrowserFallback::from_env()),
    );
    let sink = Arc::new(RuneNotificationTraySink::new(Arc::new(Mutex::new(None))));
    let mut state = AppState::empty();
    state.url_launcher = Arc::new(url_rec.clone());
    state.engine = Some(DesktopEngine::new(
        store,
        transport,
        Arc::new(SystemClock),
        sink,
    ));
    state.sidebar_view = SidebarView::Inbox;
    state.reload_from_store_immediate();
    state.reload_ai_from_store();
    state.select_job(fresh_job_id);

    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(state, view, (1280.0 * UI_ZOOM, 800.0 * UI_ZOOM), env);
    rt.poll = Some(poll);
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);

    // Non-repeat client shows no history or repost noise.
    assert!(!has_elem(&rt, "detail-client-history"));
    assert!(!has_elem(&rt, "inbox-repost-banner"));
    assert!(!has_elem(&rt, "inbox-client-history-line"));

    // Selecting repeat reposted job shows repost banner + inspector history with manual outcome & note.
    rt.update(|st, _| st.select_job(cur_job_id));
    rt.frame(1.0 / 60.0);
    assert!(has_elem(&rt, "inbox-repost-banner"));
    assert!(has_elem(&rt, "detail-client-history"));
    let banner_txt = text_inside(&rt, "inbox-repost-banner");
    assert!(banner_txt.contains("Likely repost"), "got: {banner_txt}");
    assert!(
        banner_txt.contains("closed without hire"),
        "got: {banner_txt}"
    );
    let hist_txt = text_inside(&rt, "detail-client-history");
    assert!(hist_txt.contains("1 prior job"), "got: {hist_txt}");
    assert!(hist_txt.contains("1 lost"), "got: {hist_txt}");
    assert!(hist_txt.contains("$320"), "got: {hist_txt}");
    assert!(
        hist_txt.contains("Ignored my follow-up message."),
        "got: {hist_txt}"
    );

    // External link opens earlier listing URL.
    let ext_btn_key = format!("repost-open-url-{old_job_id}");
    assert!(has_elem(&rt, &ext_btn_key));
    tap(&mut rt, &ext_btn_key);
    assert_eq!(url_rec.opened(), vec!["https://mostaql.com/project/3001"]);

    // Updating outcome manually immediately refreshes inspector history.
    rt.update(|st, _| st.set_sent_proposal_outcome(prop_id, Some(ProposalOutcome::Won)));
    rt.frame(1.0 / 60.0);
    let hist_after_override = text_inside(&rt, "detail-client-history");
    assert!(
        hist_after_override.contains("1 won"),
        "expected refreshed Won outcome, got: {hist_after_override}"
    );
    // Winning proposal on earlier job means it now counts as Hired, so repost banner clears!
    assert!(!has_elem(&rt, "inbox-repost-banner"));

    // Collapsed right rail still shows compact client history line.
    rt.update(|st, _| st.toggle_inspector());
    rt.frame(1.0 / 60.0);
    assert!(!has_elem(&rt, "detail-client-history"));
    assert!(has_elem(&rt, "inbox-client-history-line"));
    tap(&mut rt, "inbox-client-history-show-btn");
    assert!(has_elem(&rt, "detail-client-history"));

    // Reset outcome back to Lost so View jump button appears in repost banner, then click it.
    rt.update(|st, _| st.set_sent_proposal_outcome(prop_id, Some(ProposalOutcome::Lost)));
    rt.frame(1.0 / 60.0);
    let view_btn_key = format!("repost-open-in-app-{old_job_id}");
    assert!(has_elem(&rt, &view_btn_key));
    tap(&mut rt, &view_btn_key);
    assert_eq!(rt.state.selected_job_id, Some(old_job_id));
    // Viewing the older original job does NOT flag the newer post as an earlier repost.
    assert!(!has_elem(&rt, "inbox-repost-banner"));
    assert!(has_elem(&rt, "detail-client-history"));

    // Compact viewport check (960x620) renders without overflow.
    rt.update(|st, _| st.select_job(cur_job_id));
    let mut rt_compact = Runtime::new(rt.state, view, (960.0 * UI_ZOOM, 620.0 * UI_ZOOM), env);
    rt_compact.poll = Some(poll);
    rt_compact.frame(0.0);
    rt_compact.frame(1.0 / 60.0);
    assert!(has_elem(&rt_compact, "inbox-repost-banner"));
    assert!(has_elem(&rt_compact, "detail-client-history"));
}

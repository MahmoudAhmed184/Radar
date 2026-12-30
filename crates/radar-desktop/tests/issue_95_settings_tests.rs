use chrono::{Duration as ChronoDuration, TimeZone, Utc};
use radar_core::{
    AnalyticsTimeRange, AnalyticsTimezone, BoxFuture, Clock, HealthWarning,
    HistoryAutoPruneSchedule, HttpRequest, HttpResponse, HttpTransport, JobSource, MonitoringMode,
    NotificationState, NotificationTraySink, Platform, ProposalOrigin, ProposalRecord,
    ProposalStatus, ProposalSyncAuthStatus, ProposalSyncState, ScrapedJob, TrackedEvent,
    TrackedEventKind, TrackedSnapshot, TransportError,
};
use radar_desktop::engine::{DesktopEngine, LocalTrackingLoopState};
use radar_desktop::ui::state::{AppState, SettingsTab, SidebarView, should_defer_new_arrivals};
use radar_desktop::ui::view;
use radar_desktop::{BridgeServer, SecretStore};
use radar_server::{AppState as ServerAppState, build_router};
use radar_storage::{DesktopStore, ServerStore};
use rune::{Env, Runtime, TextEdit};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use tempfile::tempdir;
use tokio::net::TcpListener;

#[derive(Clone)]
struct MutableClock(Arc<Mutex<chrono::DateTime<Utc>>>);

impl Clock for MutableClock {
    fn now_utc(&self) -> chrono::DateTime<Utc> {
        *self.0.lock().unwrap()
    }
}

struct NoopTransport;

impl HttpTransport for NoopTransport {
    fn get(&self, req: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
        Box::pin(async move {
            Ok(HttpResponse {
                status: 200,
                url: req.url,
                headers: BTreeMap::new(),
                body: String::new(),
            })
        })
    }
}

struct NoopSink;

impl NotificationTraySink for NoopSink {
    fn notify_job(&self, _job: &ScrapedJob, _profiles: &[String]) -> Result<(), String> {
        Ok(())
    }

    fn notify_job_summary(&self, _platform: Platform, _count: usize) -> Result<(), String> {
        Ok(())
    }

    fn notify_health_warning(&self, _warning: &HealthWarning) -> Result<(), String> {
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
        Ok(())
    }

    fn set_unread_badge(&self, _unread: u32) {}
}

fn sample_job(platform: Platform, ext_id: &str, scraped_at: chrono::DateTime<Utc>) -> ScrapedJob {
    ScrapedJob {
        platform,
        external_id: ext_id.into(),
        title: format!("Rust task {ext_id}"),
        description: "Build a native desktop tool in Rust".into(),
        url: format!("https://mostaql.com/project/{ext_id}"),
        budget_min: Some(200.0),
        budget_max: Some(400.0),
        currency: Some("USD".into()),
        budget_raw: Some("$200 - $400".into()),
        category: Some("برمجة".into()),
        skills: vec!["Rust".into()],
        offers_count: Some(3),
        offers_count_is_lower_bound: false,
        project_type: None,
        renew_every: None,
        renew_raw: None,
        duration_raw: Some("5 days".into()),
        duration_days: Some(5),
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
        posted_at: Some(scraped_at),
        posted_raw: Some("just now".into()),
        scraped_at,
    }
}

fn build_engine(store: DesktopStore, clock: MutableClock) -> DesktopEngine {
    DesktopEngine::new(
        store,
        Arc::new(NoopTransport),
        Arc::new(clock),
        Arc::new(NoopSink),
    )
}

#[tokio::test]
async fn appearance_inbox_analytics_and_prefill_settings_persist_and_apply_live() {
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let now = Utc.with_ymd_and_hms(2026, 7, 15, 12, 0, 0).unwrap();
    let clock = MutableClock(Arc::new(Mutex::new(now)));
    let engine = build_engine(store.clone(), clock);
    let secrets = SecretStore::in_memory();
    let bridge = BridgeServer::new(store.clone(), secrets);

    let job_row = store
        .insert_incoming_job(
            &sample_job(Platform::Mostaql, "101", now),
            JobSource::Server,
            Some(1),
            &[],
            NotificationState::Dispatched,
        )
        .unwrap()
        .unwrap();

    let mut s = AppState::from_engine(engine.clone(), tokio::runtime::Handle::current(), true);
    s.bridge_server = Some(bridge.clone());
    s.sent_applications.push(ProposalRecord {
        id: 1,
        job_id: None,
        platform: Platform::Mostaql,
        external_job_id: Some("99".into()),
        external_bid_id: Some("bid-99".into()),
        source: ProposalOrigin::Extension,
        project_title: "Past Rust job".into(),
        project_url: "https://mostaql.com/project/99".into(),
        status: ProposalStatus::Completed,
        raw_status: None,
        bid_amount: Some(300.0),
        currency: Some("USD".into()),
        duration_days: Some(7),
        body: Some("My previous winning proposal style example in Rust.".into()),
        notes: None,
        submitted_at: Some(now - ChronoDuration::days(5)),
        last_seen_at: Some(now),
        is_hidden: false,
        is_pinned: false,
        language: None,
        skills: vec!["Rust".into()],
        category: Some("برمجة".into()),
        outcome: Some(radar_core::ProposalOutcome::Won),
        created_at: now - ChronoDuration::days(5),
        updated_at: now - ChronoDuration::days(5),
    });
    s.proposal_sync_states.insert(
        Platform::Mostaql,
        ProposalSyncState {
            platform: Platform::Mostaql,
            auth_status: ProposalSyncAuthStatus::Ok,
            last_attempted_at: Some(now - ChronoDuration::hours(48)),
            last_synced_at: Some(now - ChronoDuration::hours(48)),
            last_error: None,
            available_bids: Some(15),
            active_projects_count: Some(1),
            total_bids_count: Some(10),
            waiting_bids_count: Some(2),
            max_bids_limit: Some(20),
            active_projects_is_manual: false,
            quota_fetched_at: Some(now - ChronoDuration::hours(48)),
            quota_warning: None,
        },
    );

    // 1. UI zoom validates bounds and persists.
    s.ui_zoom_input = TextEdit::new("2.50");
    s.save_ui_zoom_input();
    assert!((s.ui_zoom - 1.25).abs() < f32::EPSILON);
    assert!(s.ui_zoom_error.is_some());
    s.set_ui_zoom(1.5);
    assert!((store.get_sync_state().unwrap().ui_zoom - 1.5).abs() < f32::EPSILON);

    // 2. Start minimized persists.
    assert!(!s.start_minimized);
    s.toggle_start_minimized();
    assert!(store.get_sync_state().unwrap().start_minimized);

    // 3. Preferred browser persists and updates BridgeServer live.
    s.set_preferred_browser("/usr/bin/firefox");
    assert_eq!(
        store.get_sync_state().unwrap().preferred_browser,
        "/usr/bin/firefox"
    );
    assert_eq!(bridge.preferred_browser(), "/usr/bin/firefox");

    // 4. Inbox auto-read toggle controls select_job behavior.
    s.toggle_inbox_auto_mark_read();
    assert!(!store.get_sync_state().unwrap().inbox_auto_mark_read);
    s.select_job(job_row.id);
    assert!(
        !s.jobs.iter().find(|j| j.id == job_row.id).unwrap().is_read,
        "selecting unread job must NOT auto-mark read when inbox_auto_mark_read is off"
    );
    s.toggle_inbox_auto_mark_read();
    s.select_job(job_row.id);
    assert!(s.jobs.iter().find(|j| j.id == job_row.id).unwrap().is_read);

    // 5. Deferred arrival banner toggle disables deferral and flushes buffered jobs immediately.
    s.list_at_top = false;
    assert!(should_defer_new_arrivals(&s));
    let mut incoming = job_row.clone();
    incoming.id = 999;
    incoming.job.external_id = "999".into();
    assert!(!s.ingest_ui_job(incoming));
    assert_eq!(s.pending_new_job_ids.len(), 1);
    s.toggle_inbox_show_deferred_banner();
    assert!(!should_defer_new_arrivals(&s));
    assert!(s.pending_new_job_ids.is_empty());

    // 6. Analytics timezone & time range persist and restore on fresh AppState::from_engine.
    s.set_analytics_timezone(AnalyticsTimezone::AfricaCairo);
    s.set_analytics_time_range(AnalyticsTimeRange::Days90);
    let restored = AppState::from_engine(engine.clone(), tokio::runtime::Handle::current(), true);
    assert_eq!(restored.analytics_timezone, AnalyticsTimezone::AfricaCairo);
    assert_eq!(restored.analytics.time_range, AnalyticsTimeRange::Days90);

    // 7. Prefill quota_stale_hours & max_example_chars save and 0 disables stale UI badge.
    s.pol_max_example_chars_input = TextEdit::new("400");
    s.save_scoring_policy_instant(true);
    assert_eq!(s.apply_policy.max_example_chars, 6000);
    s.pol_max_example_chars_input = TextEdit::new("8500");
    s.pol_quota_stale_hours_input = TextEdit::new("0");
    s.save_scoring_policy_instant(true);
    assert_eq!(s.apply_policy.max_example_chars, 8500);
    assert_eq!(s.apply_policy.quota_stale_hours, 0);
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    s.open_settings(SettingsTab::Guardrails);
    let mut rt = Runtime::new(s, view, (1280.0 * 1.25, 800.0 * 1.25), env);
    let pump = |rt: &mut Runtime<AppState>| {
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }
    };
    pump(&mut rt);
    let all_scoring = rt.elements();
    let has_key = |els: &[rune::ElementInfo], k: &str| {
        els.iter()
            .any(|e| e.key.as_deref() == Some(k) && !e.exiting)
    };
    let has_text = |els: &[rune::ElementInfo], needle: &str| {
        els.iter().any(|e| {
            !e.exiting
                && (e.text.as_deref().is_some_and(|t| t.contains(needle))
                    || e.label.as_deref().is_some_and(|t| t.contains(needle)))
        })
    };
    assert!(has_key(&all_scoring, "pol-quota-stale-hours-input"));
    // Check Mostaql quota row itself is NOT "Out of date" (quota_stale_hours=0 disables it).
    rt.update(|st, _| st.open_platform_settings(Some(Platform::Mostaql)));
    pump(&mut rt);
    let plat_els = rt.elements();
    assert!(
        !has_text(&plat_els, "Out of date"),
        "quota_stale_hours=0 must disable Out of date badge on stale quotas"
    );

    // 8. default_include_style_examples initializes new Composer drafts with style examples.
    rt.update(|st, _| {
        st.toggle_default_include_style_examples();
        assert!(st.ai_settings.default_include_style_examples);
        st.open_composer_for_job(job_row.id);
    });
    let comp = rt.state.composer.as_ref().expect("composer opened");
    assert!(comp.include_style_examples);
    assert!(
        !comp.selected_example_ids.is_empty(),
        "new draft should preselect style examples when default_include_style_examples is on"
    );

    // 9. close_cold_launched_tab persists and General/Appearance/Inbox/Analytics/Bridge/Drafting/Maintenance render cleanly.
    rt.update(|st, _| {
        st.close_composer();
        st.toggle_close_cold_launched_tab();
        assert!(!st.ai_settings.close_cold_launched_tab);
        assert!(!store.get_ai_settings().unwrap().close_cold_launched_tab);
        st.open_settings(SettingsTab::General);
    });
    pump(&mut rt);
    let gen_els = rt.elements();
    for key in [
        "settings-start-minimized-toggle",
        "settings-preferred-browser-input",
        "settings-preferred-browser-save-btn",
    ] {
        assert!(has_key(&gen_els, key), "missing {key} in General tab");
    }
    assert!(
        has_text(&gen_els, "Preferred browser"),
        "missing Preferred browser row in General tab"
    );

    rt.update(|st, _| {
        st.settings_tab = SettingsTab::Appearance;
    });
    pump(&mut rt);
    assert!(has_key(&rt.elements(), "settings-ui-zoom-seg"));

    rt.update(|st, _| {
        st.settings_tab = SettingsTab::Inbox;
    });
    pump(&mut rt);
    let inbox_els = rt.elements();
    assert!(has_key(&inbox_els, "settings-inbox-auto-read-toggle"));
    assert!(has_key(&inbox_els, "settings-inbox-deferred-banner-toggle"));

    rt.update(|st, _| {
        st.settings_tab = SettingsTab::Analytics;
    });
    pump(&mut rt);
    assert!(has_key(&rt.elements(), "settings-analytics-tz-seg"));
    assert!(has_key(
        &rt.elements(),
        "settings-analytics-range-reset-btn"
    ));

    rt.update(|st, _| {
        st.settings_tab = SettingsTab::Bridge;
    });
    pump(&mut rt);
    assert!(has_key(&rt.elements(), "bridge-close-launched-tab-toggle"));

    rt.update(|st, _| {
        st.settings_tab = SettingsTab::Drafting;
    });
    pump(&mut rt);
    let drafting_els = rt.elements();
    assert!(has_key(
        &drafting_els,
        "prompts-default-include-examples-toggle"
    ));
    assert!(has_key(&drafting_els, "pol-max-example-chars-input"));

    rt.update(|st, _| {
        st.settings_tab = SettingsTab::Maintenance;
    });
    pump(&mut rt);
    let storage_els = rt.elements();
    for key in [
        "storage-cleanup-cutoff-input",
        "storage-auto-prune-seg",
        "storage-tracked-retention-input",
    ] {
        assert!(
            has_key(&storage_els, key),
            "missing {key} in Maintenance tab"
        );
    }

    // Check Analytics renders Cairo label when switched.
    rt.update(|st, _| {
        st.settings_open = false;
        st.sidebar_view = SidebarView::Analytics;
        st.refresh_analytics();
    });
    pump(&mut rt);
    rt.update(|st, _| {
        let _ = st.drain_analytics_async_result();
    });
    pump(&mut rt);
    assert!(
        has_text(&rt.elements(), "Cairo"),
        "Analytics view should display Cairo timezone label when Africa/Cairo is selected"
    );
}

#[tokio::test]
async fn storage_auto_prune_and_shared_tracked_retention_sync_with_server() {
    let dir = tempdir().unwrap();
    let now = Utc.with_ymd_and_hms(2026, 12, 28, 12, 0, 0).unwrap();
    let clock = MutableClock(Arc::new(Mutex::new(now)));

    // Spin up a real radar-server instance.
    let srv_store = ServerStore::open(dir.path().join("server.db")).unwrap();
    let srv_state = Arc::new(ServerAppState::new(
        srv_store.clone(),
        Arc::new(NoopTransport),
        Arc::new(clock.clone()),
    ));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, build_router(srv_state)).await;
    });

    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    store.set_server_base_url(&base_url).unwrap();
    store.set_monitoring_mode(MonitoringMode::Radar).unwrap();
    let engine = build_engine(store.clone(), clock);

    // Seed one old unprotected job (50 days old) and one recent job (5 days old).
    let old_ts = now - ChronoDuration::days(50);
    store
        .insert_incoming_job(
            &sample_job(Platform::Mostaql, "old-1", old_ts),
            JobSource::Server,
            Some(1),
            &[],
            NotificationState::NotMatched,
        )
        .unwrap();
    store
        .insert_incoming_job(
            &sample_job(Platform::Mostaql, "new-1", now - ChronoDuration::days(5)),
            JobSource::Server,
            Some(2),
            &[],
            NotificationState::NotMatched,
        )
        .unwrap();

    // Custom cutoff 45 days + Off schedule does nothing.
    store.set_cleanup_cutoff_days(45).unwrap();
    assert!(engine.maybe_run_scheduled_history_prune().is_none());
    assert_eq!(
        store
            .preview_history_cleanup_at(45, now)
            .unwrap()
            .total_jobs,
        2
    );

    // Daily schedule prunes old-1 and skips subsequent run before 24h elapses.
    store
        .set_history_auto_prune_schedule(HistoryAutoPruneSchedule::Daily)
        .unwrap();
    let res = engine
        .maybe_run_scheduled_history_prune()
        .expect("expected daily auto-prune to run");
    assert_eq!(res.deleted_count, 1);
    assert!(engine.maybe_run_scheduled_history_prune().is_none());
    assert_eq!(
        store
            .preview_history_cleanup_at(45, now)
            .unwrap()
            .total_jobs,
        1
    );

    // Seed two tracked events (40d ago and 5d ago) and verify desktop prune honors 30d retention.
    let job = sample_job(Platform::Mostaql, "tr-1", now);
    let snap = TrackedSnapshot::from_job(&job);
    let mk_ev = |seq: i64, days_ago: i64| TrackedEvent {
        event_seq_id: seq,
        platform: Platform::Mostaql,
        external_id: "tr-1".into(),
        event_kind: TrackedEventKind::FieldChanged,
        changed_fields: Vec::new(),
        is_high_signal: false,
        snapshot: snap.clone(),
        recorded_at: now - ChronoDuration::days(days_ago),
        job_title: Some(job.title.clone()),
    };
    store
        .apply_server_tracked_event(None, Some(&mk_ev(1, 40)), true)
        .unwrap();
    store
        .apply_server_tracked_event(None, Some(&mk_ev(2, 5)), true)
        .unwrap();
    let mut loop_state = LocalTrackingLoopState::default();
    store.set_tracked_event_retention_days(30).unwrap();
    let deleted = engine.maybe_prune_local_tracked_events(&mut loop_state);
    assert_eq!(
        deleted, 1,
        "expected 40-day-old event pruned at 30d retention"
    );

    // DesktopEngine::update_server_retention_days updates real radar-server via PUT /config/retention.
    let updated_cfg = engine.update_server_retention_days(30).await.unwrap();
    assert_eq!(updated_cfg.tracked_event_retention_days, 30);
    assert_eq!(
        srv_store.get_config().unwrap().tracked_event_retention_days,
        30
    );

    server_task.abort();
}

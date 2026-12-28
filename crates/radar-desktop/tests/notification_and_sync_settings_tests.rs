use chrono::{TimeZone, Utc};
use radar_core::{
    BoxFuture, Clock, CoverageGapKind, CoverageWarning, HealthWarning, HttpRequest, HttpResponse,
    HttpTransport, MonitoringMode, NotificationClickAction, NotificationPreferences,
    NotificationTraySink, Platform, PlatformHealth, ScrapedJob, ServerEvent, TrackedEvent,
    TrackedEventKind, TrackedJob, TrackedSnapshot, TrackingState, TransportError, WarningKind,
};
use radar_desktop::ui::state::{AppState, SettingsTab};
use radar_desktop::ui::view;
use radar_desktop::{
    BridgeServer, DesktopEngine, ProposalSyncGate, ProposalSyncTrigger, SecretStore,
    run_proposal_sync_coordinator,
};
use radar_storage::DesktopStore;
use rune::{Env, Runtime};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::tempdir;
use tokio::sync::{mpsc, watch};

struct FixedClock(chrono::DateTime<Utc>);
impl Clock for FixedClock {
    fn now_utc(&self) -> chrono::DateTime<Utc> {
        self.0
    }
}

struct StubTransport {
    html: String,
}
impl HttpTransport for StubTransport {
    fn get(&self, _req: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
        let html = self.html.clone();
        Box::pin(async move {
            Ok(HttpResponse {
                status: 200,
                url: "https://nafezly.com/projects".into(),
                body: html,
                headers: BTreeMap::new(),
            })
        })
    }
}

#[derive(Default)]
struct RecordingSink {
    jobs: Mutex<Vec<String>>,
    summaries: Mutex<Vec<(Platform, usize)>>,
    health_warnings: Mutex<Vec<Platform>>,
    coverage_gaps: Mutex<Vec<Platform>>,
    tracked_events: Mutex<Vec<String>>,
    applied_prefs: Mutex<Vec<NotificationPreferences>>,
}

impl NotificationTraySink for RecordingSink {
    fn notify_job(&self, job: &ScrapedJob, _: &[String]) -> Result<(), String> {
        self.jobs.lock().unwrap().push(job.composite_key());
        Ok(())
    }
    fn notify_job_summary(&self, platform: Platform, count: usize) -> Result<(), String> {
        self.summaries.lock().unwrap().push((platform, count));
        Ok(())
    }
    fn notify_health_warning(&self, w: &HealthWarning) -> Result<(), String> {
        self.health_warnings.lock().unwrap().push(w.platform);
        Ok(())
    }
    fn notify_coverage_gap(&self, w: &CoverageWarning) -> Result<(), String> {
        self.coverage_gaps.lock().unwrap().push(w.platform);
        Ok(())
    }
    fn apply_notification_preferences(&self, prefs: NotificationPreferences) {
        self.applied_prefs.lock().unwrap().push(prefs);
    }
    fn notify_admin_message(&self, _: &str, _: &str, _: Option<&str>) -> Result<(), String> {
        Ok(())
    }
    fn notify_tracked_event(&self, ev: &TrackedEvent, _: &str) -> Result<(), String> {
        self.tracked_events.lock().unwrap().push(ev.composite_key());
        Ok(())
    }
    fn notify_test(&self) -> Result<(), String> {
        Ok(())
    }
    fn set_unread_badge(&self, _: u32) {}
}

fn nafezly_html(ids: &[u32]) -> String {
    let mut out = String::from("<html><body>");
    for id in ids {
        out.push_str(&format!(
            r#"<section class="project-box">
                <a class="text-truncate" href="/project/{id}-sample">مشروع تجريبي رقم {id}</a>
                <span class="kufi">100 - 200 $</span>
                <span class="kufi">1 عرض</span>
                <span class="kufi">منذ 5 دقائق</span>
            </section>"#
        ));
    }
    out.push_str("</body></html>");
    out
}

fn settle_frames(rt: &mut Runtime<AppState>, count: usize) {
    for _ in 0..count {
        rt.frame(1.0 / 60.0);
    }
}

#[tokio::test]
async fn engine_honors_batch_threshold_and_alert_type_toggles() {
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let now = Utc.with_ymd_and_hms(2026, 12, 28, 12, 0, 0).unwrap();
    let clock = Arc::new(FixedClock(now));
    let sink = Arc::new(RecordingSink::default());
    let transport = Arc::new(StubTransport {
        html: nafezly_html(&[101, 102, 103]),
    });

    // Enable local scraping for Nafezly only.
    store.set_monitoring_mode(MonitoringMode::Local).unwrap();
    for p in Platform::ALL {
        store
            .set_local_scraper_enabled(MonitoringMode::Local, p, p == Platform::Nafezly)
            .unwrap();
    }

    let engine = DesktopEngine::new(store.clone(), transport, clock, sink.clone());
    // Startup hydrates sink with persisted defaults.
    assert_eq!(sink.applied_prefs.lock().unwrap().len(), 1);

    // Threshold = 2 -> 3 jobs must emit a single summary instead of 3 individual popups.
    let mut prefs = NotificationPreferences {
        batch_summary_threshold: 2,
        ..NotificationPreferences::default()
    };
    engine.set_notification_preferences(&prefs).unwrap();
    let inserted = engine
        .poll_local_scraper_once(MonitoringMode::Local, Platform::Nafezly)
        .await
        .unwrap();
    assert_eq!(inserted, 3);
    assert!(sink.jobs.lock().unwrap().is_empty());
    assert_eq!(
        *sink.summaries.lock().unwrap(),
        vec![(Platform::Nafezly, 3)]
    );

    // Threshold = 5 -> 3 new jobs must emit 3 individual popups.
    let transport2 = Arc::new(StubTransport {
        html: nafezly_html(&[201, 202, 203]),
    });
    let engine2 = DesktopEngine::new(
        store.clone(),
        transport2,
        Arc::new(FixedClock(now)),
        sink.clone(),
    );
    prefs.batch_summary_threshold = 5;
    engine2.set_notification_preferences(&prefs).unwrap();
    let inserted2 = engine2
        .poll_local_scraper_once(MonitoringMode::Local, Platform::Nafezly)
        .await
        .unwrap();
    assert_eq!(inserted2, 3);
    assert_eq!(sink.jobs.lock().unwrap().len(), 3);
    assert_eq!(sink.summaries.lock().unwrap().len(), 1);

    // Health warning & coverage-gap OS alert toggles.
    let mut ph = PlatformHealth::new(Platform::Mostaql);
    let cw = CoverageWarning {
        kind: CoverageGapKind::OutageGap,
        platform: Platform::Mostaql,
        detected_at: now,
        previous_success_at: Some(now - chrono::Duration::minutes(15)),
        gap_secs: Some(900),
        message: "15m scrape outage".into(),
        acknowledged: false,
    };
    ph.coverage_warning = Some(cw.clone());
    let hw = HealthWarning {
        platform: Platform::Mostaql,
        kind: WarningKind::ConsecutiveHttpBlocks,
        consecutive_count: 3,
        last_http_status: Some(403),
        message: "HTTP 403 block".into(),
        occurred_at: now,
        from_local_fallback: false,
    };
    let health_json = serde_json::to_string(&ServerEvent::Health {
        health: Box::new(ph.clone()),
        warning: Some(hw.clone()),
    })
    .unwrap();

    // Disable health warnings, leave coverage-gap OS alerts off (default).
    prefs.health_warnings_enabled = false;
    prefs.coverage_gap_os_alerts = false;
    engine2.set_notification_preferences(&prefs).unwrap();
    engine2.handle_sse_frame("health", &health_json);
    assert!(sink.health_warnings.lock().unwrap().is_empty());
    assert!(sink.coverage_gaps.lock().unwrap().is_empty());

    // Enable both -> both fire once, and a duplicate delivery of the same coverage gap is deduped.
    prefs.health_warnings_enabled = true;
    prefs.coverage_gap_os_alerts = true;
    engine2.set_notification_preferences(&prefs).unwrap();
    engine2.handle_sse_frame("health", &health_json);
    engine2.handle_sse_frame("health", &health_json);
    assert_eq!(sink.health_warnings.lock().unwrap().len(), 2);
    assert_eq!(*sink.coverage_gaps.lock().unwrap(), vec![Platform::Mostaql]);

    // Tracked alert toggle.
    let snap = TrackedSnapshot {
        project_status: None,
        project_status_raw: Some("closed".into()),
        offers_count: Some(5),
        avg_offer_amount: None,
        ongoing_communications: None,
        client_hiring_rate: None,
        client_open_projects: None,
        client_in_progress_projects: None,
        client_name: None,
        client_joined: None,
    };
    let tracked = TrackedJob {
        platform: Platform::Mostaql,
        external_id: "9001".into(),
        is_tracked: true,
        tracking_state: TrackingState::Active,
        stop_reason: None,
        is_applied: false,
        manual_retrack_on_closed: false,
        next_poll_at: Some(now + chrono::Duration::minutes(10)),
        last_poll_at: Some(now),
        last_change_at: Some(now),
        last_manual_check_at: None,
        consecutive_not_found: 0,
        consecutive_poll_failures: 0,
        ownership_epoch: 1,
        client_updated_at: now,
        first_seen_at: now,
        latest_snapshot: Some(snap.clone()),
        sync_pending: false,
        has_unread_high_signal: false,
    };
    let ev1 = TrackedEvent {
        event_seq_id: 1,
        platform: Platform::Mostaql,
        external_id: "9001".into(),
        event_kind: TrackedEventKind::StatusChanged,
        changed_fields: Vec::new(),
        is_high_signal: true,
        snapshot: snap,
        recorded_at: now,
        job_title: Some("Tracked Rust Job".into()),
    };
    let ev2 = TrackedEvent {
        event_seq_id: 2,
        ..ev1.clone()
    };
    store.set_monitoring_mode(MonitoringMode::Radar).unwrap();

    prefs.tracked_alerts_enabled = false;
    engine2.set_notification_preferences(&prefs).unwrap();
    engine2.handle_sse_frame(
        "tracked",
        &serde_json::to_string(&ServerEvent::Tracked {
            tracked: Box::new(tracked.clone()),
            event: Some(Box::new(ev1)),
        })
        .unwrap(),
    );
    assert!(sink.tracked_events.lock().unwrap().is_empty());

    prefs.tracked_alerts_enabled = true;
    engine2.set_notification_preferences(&prefs).unwrap();
    engine2.handle_sse_frame(
        "tracked",
        &serde_json::to_string(&ServerEvent::Tracked {
            tracked: Box::new(tracked),
            event: Some(Box::new(ev2)),
        })
        .unwrap(),
    );
    assert_eq!(sink.tracked_events.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn proposal_sync_coordinator_handles_disabled_toggle_and_live_settings_wake() {
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let mut ai = store.get_ai_settings().unwrap();
    ai.bridge_enabled = true;
    ai.proposal_auto_sync_enabled = false;
    ai.proposal_auto_sync_interval_mins = 10;
    store.update_ai_settings(&ai).unwrap();

    let engine = DesktopEngine::new(
        store.clone(),
        Arc::new(StubTransport {
            html: String::new(),
        }),
        Arc::new(FixedClock(Utc::now())),
        Arc::new(RecordingSink::default()),
    );
    let bridge = BridgeServer::new(store.clone(), SecretStore::in_memory());
    let gate = ProposalSyncGate::default();
    let (trigger_tx, trigger_rx) = mpsc::unbounded_channel();
    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    let task = tokio::spawn(run_proposal_sync_coordinator(
        engine,
        bridge,
        gate,
        trigger_rx,
        shutdown_rx,
    ));

    // Toggle settings live and wake coordinator while disabled and while enabled.
    tokio::time::sleep(Duration::from_millis(20)).await;
    ai.proposal_auto_sync_enabled = true;
    ai.proposal_auto_sync_interval_mins = 5;
    store.update_ai_settings(&ai).unwrap();
    trigger_tx
        .send(ProposalSyncTrigger::SettingsChanged)
        .unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;

    // Coordinator shuts down promptly without panicking or hanging.
    shutdown_tx.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(2), task)
        .await
        .expect("coordinator exited cleanly")
        .expect("no panic");
}

#[test]
fn settings_notifications_and_connections_ui_controls_validate_persist_and_signal() {
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let sink = Arc::new(RecordingSink::default());
    let engine = DesktopEngine::new(
        store.clone(),
        Arc::new(StubTransport {
            html: String::new(),
        }),
        Arc::new(FixedClock(Utc::now())),
        sink,
    );
    let tokio_rt = tokio::runtime::Runtime::new().unwrap();
    let mut state = AppState::from_engine(engine, tokio_rt.handle().clone(), true);
    let (tx, mut rx) = mpsc::unbounded_channel();
    state.proposal_sync_trigger = Some(tx);
    state.settings_open = true;
    state.settings_tab = SettingsTab::Notifications;

    let env = Env {
        system_dark: false,
        scale: 1.0,
    };
    let mut rt = Runtime::new(state, view, (1220.0, 760.0), env);
    settle_frames(&mut rt, 4);

    // Notifications pane exposes all new controls.
    for key in [
        "notif-tracked-alerts-toggle",
        "notif-health-warnings-toggle",
        "notif-coverage-gap-os-toggle",
        "notif-sound-toggle",
        "notif-tray-badge-toggle",
        "notif-batch-threshold-input",
        "notif-batch-threshold-save-btn",
        "notif-click-action-seg",
        "notif-click-open-window",
        "notif-click-open-url",
    ] {
        assert!(
            rt.elements()
                .iter()
                .any(|e| !e.exiting && e.key.as_deref() == Some(key)),
            "missing Notifications control key: {key}"
        );
    }

    // Search discovers both tabs via new keywords.
    assert!(SettingsTab::Notifications.matches_search("coverage gap"));
    assert!(SettingsTab::Notifications.matches_search("batch threshold"));
    assert!(SettingsTab::Notifications.matches_search("tray badge"));
    assert!(SettingsTab::Applications.matches_search("auto-sync"));
    assert!(SettingsTab::Applications.matches_search("post-prefill"));

    // Invalid batch threshold rejected; valid persisted.
    rt.state.notification_batch_threshold_input = rune::TextEdit::new("1");
    rt.state.save_notification_batch_threshold();
    assert!(rt.state.notification_batch_threshold_error.is_some());
    assert_eq!(
        store.get_sync_state().unwrap().notification_batch_threshold,
        4
    );

    rt.state.notification_batch_threshold_input = rune::TextEdit::new("10");
    rt.state.save_notification_batch_threshold();
    assert!(rt.state.notification_batch_threshold_error.is_none());
    rt.state
        .set_notification_click_action(NotificationClickAction::OpenJobUrl);
    rt.state.notification_prefs.coverage_gap_os_alerts = true;
    rt.state.notification_prefs.sound_enabled = false;
    rt.state.persist_notification_preferences();

    let saved_np = store.get_sync_state().unwrap().notification_preferences();
    assert_eq!(saved_np.batch_summary_threshold, 10);
    assert_eq!(
        saved_np.default_click_action,
        NotificationClickAction::OpenJobUrl
    );
    assert!(saved_np.coverage_gap_os_alerts);
    assert!(!saved_np.sound_enabled);

    // Switch to Applications tab and verify proposal auto-sync controls.
    rt.update(|s, _| s.open_settings(SettingsTab::Applications));
    settle_frames(&mut rt, 4);
    for key in [
        "proposal-auto-sync-toggle",
        "proposal-auto-sync-interval-input",
        "proposal-auto-sync-interval-save-btn",
        "proposal-post-prefill-delay-input",
        "proposal-post-prefill-delay-save-btn",
    ] {
        assert!(
            rt.elements()
                .iter()
                .any(|e| !e.exiting && e.key.as_deref() == Some(key)),
            "missing Applications control key: {key}"
        );
    }

    // Independent auto-sync toggle persists & wakes coordinator live.
    rt.state.ai_settings.bridge_enabled = true;
    rt.state.toggle_proposal_auto_sync();
    assert!(!store.get_ai_settings().unwrap().proposal_auto_sync_enabled);
    assert!(store.get_ai_settings().unwrap().bridge_enabled);
    assert!(matches!(
        rx.try_recv().unwrap(),
        ProposalSyncTrigger::SettingsChanged
    ));

    // Invalid interval/delay rejected without overwriting DB.
    rt.state.proposal_auto_sync_interval_input = rune::TextEdit::new("4");
    rt.state.save_application_sync_settings();
    assert!(rt.state.proposal_auto_sync_error.is_some());
    assert_eq!(
        store
            .get_ai_settings()
            .unwrap()
            .proposal_auto_sync_interval_mins,
        15
    );

    rt.state.proposal_auto_sync_interval_input = rune::TextEdit::new("25");
    rt.state.proposal_post_prefill_delay_input = rune::TextEdit::new("700");
    rt.state.save_application_sync_settings();
    assert!(rt.state.proposal_auto_sync_error.is_some());
    assert_eq!(
        store
            .get_ai_settings()
            .unwrap()
            .proposal_post_prefill_delay_secs,
        90
    );

    // Valid values persist & signal coordinator live.
    rt.state.proposal_post_prefill_delay_input = rune::TextEdit::new("180");
    rt.state.save_application_sync_settings();
    assert!(rt.state.proposal_auto_sync_error.is_none());
    let saved_ai = store.get_ai_settings().unwrap();
    assert_eq!(saved_ai.proposal_auto_sync_interval_mins, 25);
    assert_eq!(saved_ai.proposal_post_prefill_delay_secs, 180);
    assert!(matches!(
        rx.try_recv().unwrap(),
        ProposalSyncTrigger::SettingsChanged
    ));

    // Coverage-gap popup view="sources" routes to Settings -> Sources.
    rt.state.settings_open = false;
    rt.state.open_from_notification(None, Some("sources"));
    assert!(rt.state.settings_open);
    assert_eq!(rt.state.settings_tab, SettingsTab::Sources);
}

#[tokio::test]
async fn mute_low_quality_alerts_suppresses_low_popups_but_saves_jobs_and_notifies_mid_high() {
    use radar_core::{
        ApplyPolicy, FreelancerProfile, JobSource, NotificationDispatchMode, NotificationState,
        ScoreTier,
    };

    #[derive(Default)]
    struct QualitySink {
        calls: Mutex<Vec<(String, ScoreTier)>>,
    }
    impl NotificationTraySink for QualitySink {
        fn notify_job(&self, job: &ScrapedJob, _: &[String]) -> Result<(), String> {
            self.calls
                .lock()
                .unwrap()
                .push((job.composite_key(), ScoreTier::Mid));
            Ok(())
        }
        fn notify_job_with_quality(
            &self,
            job: &ScrapedJob,
            _: &[String],
            tier: ScoreTier,
        ) -> Result<(), String> {
            self.calls.lock().unwrap().push((job.composite_key(), tier));
            Ok(())
        }
        fn notify_job_summary(&self, _: Platform, _: usize) -> Result<(), String> {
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
        fn set_unread_badge(&self, _: u32) {}
    }

    let now = Utc.with_ymd_and_hms(2026, 12, 28, 12, 0, 0).unwrap();
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    store
        .save_freelancer_profile(
            &FreelancerProfile {
                min_budget: Some(300.0),
                max_budget: Some(2000.0),
                target_skills: vec!["Rust".into(), "SQLite".into()],
                preferred_languages: vec!["en".into()],
                ..FreelancerProfile::default()
            },
            now,
        )
        .unwrap();
    store
        .save_apply_policy(&ApplyPolicy::default(), now)
        .unwrap();
    store
        .set_notification_preferences(&NotificationPreferences {
            mute_low_quality_alerts: true,
            ..NotificationPreferences::default()
        })
        .unwrap();

    let sink = Arc::new(QualitySink::default());
    let engine = DesktopEngine::new(
        store.clone(),
        Arc::new(StubTransport {
            html: String::new(),
        }),
        Arc::new(FixedClock(now)),
        sink.clone(),
    );

    let low_job = ScrapedJob {
        platform: Platform::Mostaql,
        external_id: "low-1".into(),
        title: "Need free unpaid test wordpress blog translation".into(),
        description: "Please do a free test first and message me on whatsapp outside the platform."
            .into(),
        url: "https://mostaql.com/project/low-1".into(),
        budget_min: Some(25.0),
        budget_max: Some(40.0),
        currency: Some("USD".into()),
        budget_raw: Some("$25 - $40".into()),
        category: None,
        skills: vec!["Translation".into()],
        offers_count: Some(25),
        offers_count_is_lower_bound: true,
        project_type: None,
        renew_every: None,
        renew_raw: None,
        duration_raw: None,
        duration_days: Some(3),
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
        posted_at: Some(now),
        posted_raw: None,
        scraped_at: now,
    };
    let good_job = ScrapedJob {
        platform: Platform::Nafezly,
        external_id: "mid-1".into(),
        title: "Build Rust SQLite CLI monitoring tool".into(),
        description: "Looking for an experienced Rust and SQLite engineer.".into(),
        url: "https://nafezly.com/project/mid-1".into(),
        budget_min: Some(500.0),
        budget_max: Some(900.0),
        currency: Some("USD".into()),
        budget_raw: Some("$500 - $900".into()),
        category: None,
        skills: vec!["Rust".into(), "SQLite".into()],
        offers_count: Some(2),
        offers_count_is_lower_bound: false,
        project_type: None,
        renew_every: None,
        renew_raw: None,
        duration_raw: None,
        duration_days: Some(7),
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
        posted_at: Some(now),
        posted_raw: None,
        scraped_at: now,
    };

    let saved_low = engine
        .ingest_job_with_mode(
            &low_job,
            JobSource::Server,
            Some(1),
            NotificationDispatchMode::Live,
        )
        .unwrap()
        .expect("low job still saved to inbox");
    assert_eq!(
        saved_low.notification_state,
        NotificationState::SuppressedLowQuality
    );
    let saved_good = engine
        .ingest_job_with_mode(
            &good_job,
            JobSource::Server,
            Some(2),
            NotificationDispatchMode::Live,
        )
        .unwrap()
        .expect("good job saved to inbox");
    assert_eq!(saved_good.notification_state, NotificationState::Dispatched);

    let calls = sink.calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, "nafezly:mid-1");
    assert_ne!(calls[0].1, ScoreTier::Low);

    // Settings -> Notifications exposes the Mute Low quality job alerts toggle and persists it.
    let mut state = AppState::from_engine(engine, tokio::runtime::Handle::current(), true);
    state.open_settings(SettingsTab::Notifications);
    let mut rt = Runtime::new(state, view, (1220.0, 760.0), Env::default());
    settle_frames(&mut rt, 4);
    assert!(
        rt.elements()
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some("notif-mute-low-quality-toggle")),
        "expected notif-mute-low-quality-toggle in Notifications settings"
    );
    rt.update(|s, _| {
        s.notification_prefs.mute_low_quality_alerts = false;
        s.persist_notification_preferences();
    });
    assert!(!store.get_sync_state().unwrap().mute_low_quality_alerts);
}

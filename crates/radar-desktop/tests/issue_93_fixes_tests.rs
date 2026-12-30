use chrono::{Duration as ChronoDuration, TimeZone, Utc};
use radar_core::{
    AiSettings, ApplyPolicy, BoxFuture, Clock, DesktopJob, FreelancerProfile, HealthWarning,
    HttpRequest, HttpResponse, HttpTransport, JobSource, MonitoringMode, NotificationState,
    Platform, ProposalOrigin, ProposalOutcome, ProposalRecord, ProposalStatus, QuietHoursConfig,
    ScrapedJob, ServerEvent, TrackedEvent, TrackedEventKind, TrackedFieldChange, TrackedJob,
    TrackedSnapshot, TrackingState, TransportError, UpsertTrackedRequest, WarningKind,
};
use radar_desktop::ui::state::{AppState, SettingsTab};
use radar_desktop::ui::view;
use radar_desktop::{BridgeRuntimeConfig, DesktopEngine, ProposalSyncTrigger};
use radar_server::{AppState as ServerAppState, build_router};
use radar_storage::{DesktopStore, ServerStore};
use rune::{Env, Runtime, TextEdit};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use tempfile::tempdir;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, watch};

#[derive(Clone)]
struct FakeClock(Arc<Mutex<chrono::DateTime<Utc>>>);

impl FakeClock {
    fn new(now: chrono::DateTime<Utc>) -> Self {
        Self(Arc::new(Mutex::new(now)))
    }

    fn set(&self, now: chrono::DateTime<Utc>) {
        *self.0.lock().unwrap() = now;
    }

    fn advance(&self, delta: ChronoDuration) {
        let mut g = self.0.lock().unwrap();
        *g += delta;
    }
}

impl Clock for FakeClock {
    fn now_utc(&self) -> chrono::DateTime<Utc> {
        *self.0.lock().unwrap()
    }
}

#[derive(Default)]
struct CapturingSink {
    health_warnings: Mutex<Vec<HealthWarning>>,
    tracked_events: Mutex<Vec<TrackedEvent>>,
    tracked_summaries: Mutex<Vec<Vec<TrackedEvent>>>,
}

impl radar_core::NotificationTraySink for CapturingSink {
    fn notify_job(&self, _: &ScrapedJob, _: &[String]) -> Result<(), String> {
        Ok(())
    }
    fn notify_job_summary(&self, _: Platform, _: usize) -> Result<(), String> {
        Ok(())
    }
    fn notify_health_warning(&self, warning: &HealthWarning) -> Result<(), String> {
        self.health_warnings.lock().unwrap().push(warning.clone());
        Ok(())
    }
    fn notify_admin_message(&self, _: &str, _: &str, _: Option<&str>) -> Result<(), String> {
        Ok(())
    }
    fn notify_tracked_event(&self, event: &TrackedEvent, _: &str) -> Result<(), String> {
        self.tracked_events.lock().unwrap().push(event.clone());
        Ok(())
    }
    fn notify_tracked_summary(&self, events: &[TrackedEvent]) -> Result<(), String> {
        self.tracked_summaries.lock().unwrap().push(events.to_vec());
        Ok(())
    }
    fn notify_test(&self) -> Result<(), String> {
        Ok(())
    }
    fn set_unread_badge(&self, _: u32) {}
}

struct ScriptedTransport {
    status: Mutex<u16>,
    body: Mutex<String>,
}

impl ScriptedTransport {
    fn new(status: u16, body: impl Into<String>) -> Self {
        Self {
            status: Mutex::new(status),
            body: Mutex::new(body.into()),
        }
    }
}

impl HttpTransport for ScriptedTransport {
    fn get(&self, req: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
        let status = *self.status.lock().unwrap();
        let body = self.body.lock().unwrap().clone();
        Box::pin(async move {
            Ok(HttpResponse {
                status,
                url: req.url,
                headers: BTreeMap::new(),
                body,
            })
        })
    }
}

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

fn any_text_contains(rt: &Runtime<AppState>, needle: &str) -> bool {
    rt.elements().iter().any(|e| {
        !e.exiting
            && (e.text.as_deref().is_some_and(|t| t.contains(needle))
                || e.label.as_deref().is_some_and(|l| l.contains(needle)))
    })
}

fn sample_job(platform: Platform, id: &str, now: chrono::DateTime<Utc>) -> ScrapedJob {
    ScrapedJob {
        platform,
        external_id: id.into(),
        title: format!("Rust Desktop App {id}"),
        description: "Build a clean desktop feature in Rust.".into(),
        url: format!("https://{}/project/{id}", platform.host()),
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
        duration_raw: Some("7 days".into()),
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
    }
}

#[test]
fn bridge_port_validation_live_signals_and_bind_error_ui() {
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let clock = Arc::new(FakeClock::new(
        Utc.with_ymd_and_hms(2026, 12, 24, 10, 0, 0).unwrap(),
    ));
    let transport = Arc::new(ScriptedTransport::new(200, "{}"));
    let sink = Arc::new(CapturingSink::default());
    let engine = DesktopEngine::new(store.clone(), transport, clock, sink);

    let (cfg_tx, mut cfg_rx) = watch::channel(BridgeRuntimeConfig {
        enabled: true,
        port: 8788,
    });
    let (sync_tx, mut sync_rx) = mpsc::unbounded_channel();

    let mut state = AppState::empty();
    state.engine = Some(engine);
    state.bridge_config_tx = Some(cfg_tx);
    state.proposal_sync_trigger = Some(sync_tx);
    state.reload_from_store_immediate();
    state.open_settings(SettingsTab::Bridge);

    let mut rt = Runtime::new(state, view, (1180.0, 760.0), Env::default());
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }

    // 1. Reject reserved port 8787: keeps previous valid port (8788), shows inline error + toast,
    //    does not persist or signal supervisor.
    rt.state.bridge_port_input = TextEdit::new("8787");
    rt.update(|st, _| st.save_bridge_settings());
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.ai_settings.bridge_port, 8788);
    assert_eq!(store.get_ai_settings().unwrap().bridge_port, 8788);
    assert!(
        rt.state
            .bridge_port_error
            .as_deref()
            .is_some_and(|e| e.contains("8787"))
    );
    assert!(any_text_contains(&rt, "reserved for radar-server"));
    assert!(!cfg_rx.has_changed().unwrap());

    // 2. Reject port 0 and non-numeric input similarly.
    rt.state.bridge_port_input = TextEdit::new("0");
    rt.state.save_bridge_settings();
    assert_eq!(rt.state.ai_settings.bridge_port, 8788);
    assert!(rt.state.bridge_port_error.is_some());

    rt.state.bridge_port_input = TextEdit::new("notaport");
    rt.state.save_bridge_settings();
    assert_eq!(rt.state.ai_settings.bridge_port, 8788);
    assert!(rt.state.bridge_port_error.is_some());

    // 3. Valid port 8795 clears error, persists to SQLite, and signals both bridge supervisor &
    //    proposal sync coordinator live.
    rt.state.bridge_port_input = TextEdit::new("8795");
    rt.update(|st, _| st.auto_save_bridge_settings());
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.bridge_port_error, None);
    assert_eq!(rt.state.ai_settings.bridge_port, 8795);
    assert_eq!(store.get_ai_settings().unwrap().bridge_port, 8795);
    assert!(cfg_rx.has_changed().unwrap());
    assert_eq!(
        *cfg_rx.borrow_and_update(),
        BridgeRuntimeConfig {
            enabled: true,
            port: 8795
        }
    );
    assert!(matches!(
        sync_rx.try_recv(),
        Ok(ProposalSyncTrigger::SettingsChanged)
    ));

    // 4. Toggling bridge_enabled off signals live shutdown and renders Disabled status.
    tap(&mut rt, "bridge-enabled-toggle");
    assert!(!rt.state.ai_settings.bridge_enabled);
    assert!(!store.get_ai_settings().unwrap().bridge_enabled);
    assert_eq!(
        *cfg_rx.borrow_and_update(),
        BridgeRuntimeConfig {
            enabled: false,
            port: 8795
        }
    );
    assert!(matches!(
        sync_rx.try_recv(),
        Ok(ProposalSyncTrigger::SettingsChanged)
    ));
    assert!(any_text_contains(&rt, "Disabled"));

    // 5. Re-enabling bridge with a bind error surfaces the bind error inline in Settings -> Bridge.
    tap(&mut rt, "bridge-enabled-toggle");
    assert!(rt.state.ai_settings.bridge_enabled);
    rt.update(|st, _| {
        st.bridge_status.last_error =
            Some("Failed to bind bridge on 127.0.0.1:8795: Address already in use".into());
    });
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }
    assert!(any_text_contains(&rt, "Address already in use"));
}

#[tokio::test]
async fn unified_notification_gating_covers_direct_detail_refresh_tracked_and_summary() {
    let dir = tempdir().unwrap();
    let srv_store = ServerStore::open(dir.path().join("server.db")).unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    store
        .update_quiet_hours(&QuietHoursConfig {
            enabled: true,
            start_eet: "23:00".into(),
            end_eet: "07:00".into(),
        })
        .unwrap();

    // Outside quiet hours: 10:00 UTC == 12:00 EET.
    let now = Utc.with_ymd_and_hms(2026, 12, 24, 10, 0, 0).unwrap();
    let clock = Arc::new(FakeClock::new(now));

    let srv_state = Arc::new(ServerAppState::new(
        srv_store.clone(),
        Arc::new(ScriptedTransport::new(200, "<html></html>")),
        clock.clone(),
    ));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let server_url = format!("http://{}", listener.local_addr().unwrap());
    let router = build_router(srv_state);
    let srv_handle = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });

    // Scripted transport returning HTTP 429 (anti-bot block) for local detail refresh tests.
    let transport = Arc::new(ScriptedTransport::new(429, "Too Many Requests"));
    let sink = Arc::new(CapturingSink::default());
    let engine = DesktopEngine::new(store.clone(), transport, clock.clone(), sink.clone());
    store.set_monitoring_mode(MonitoringMode::Radar).unwrap();
    let (generation, url) = engine.set_server_url(&server_url).unwrap();

    let mq_job = sample_job(Platform::Mostaql, "g-1", now);
    let kh_job = sample_job(Platform::Khamsat, "kh-1", now);
    srv_store.insert_job_if_unseen(&mq_job).unwrap();
    srv_store.insert_job_if_unseen(&kh_job).unwrap();
    store
        .insert_incoming_job(
            &mq_job,
            JobSource::Server,
            Some(1),
            &[],
            NotificationState::NotMatched,
        )
        .unwrap();
    store
        .insert_incoming_job(
            &kh_job,
            JobSource::Server,
            Some(2),
            &[],
            NotificationState::NotMatched,
        )
        .unwrap();

    let (tracked_mq, _, _) = srv_store
        .upsert_tracked(
            Platform::Mostaql,
            "g-1",
            &UpsertTrackedRequest {
                client_updated_at: now,
                baseline_snapshot: Some(TrackedSnapshot::from_job(&mq_job)),
                ..UpsertTrackedRequest::default()
            },
            now,
        )
        .unwrap();
    let (tracked_kh, _, _) = srv_store
        .upsert_tracked(
            Platform::Khamsat,
            "kh-1",
            &UpsertTrackedRequest {
                client_updated_at: now,
                baseline_snapshot: Some(TrackedSnapshot::from_job(&kh_job)),
                ..UpsertTrackedRequest::default()
            },
            now,
        )
        .unwrap();

    let mk_event = |platform: Platform, id: &str, snap: TrackedSnapshot, seq: i64| TrackedEvent {
        event_seq_id: seq,
        platform,
        external_id: id.into(),
        event_kind: TrackedEventKind::CommsIncreased,
        changed_fields: vec![TrackedFieldChange {
            field: "ongoing_communications".into(),
            label: "Ongoing comms".into(),
            old_value: Some("0".into()),
            new_value: Some("2".into()),
            is_high_signal: true,
        }],
        is_high_signal: true,
        snapshot: snap,
        recorded_at: now + ChronoDuration::minutes(1),
        job_title: Some(format!("Rust Desktop App {id}")),
    };

    let high_mq = mk_event(
        Platform::Mostaql,
        "g-1",
        tracked_mq.latest_snapshot.clone().unwrap_or_default(),
        0,
    );
    let mk_tracked_sse = |seq: i64| {
        let mut ev = high_mq.clone();
        ev.event_seq_id = seq;
        serde_json::to_string(&ServerEvent::Tracked {
            tracked: Box::new(TrackedJob {
                platform: Platform::Mostaql,
                external_id: "g-1".into(),
                is_tracked: true,
                tracking_state: TrackingState::Active,
                stop_reason: None,
                is_applied: false,
                manual_retrack_on_closed: false,
                next_poll_at: Some(now + ChronoDuration::minutes(10)),
                last_poll_at: Some(now),
                last_change_at: Some(now),
                last_manual_check_at: None,
                consecutive_not_found: 0,
                consecutive_poll_failures: 0,
                ownership_epoch: 1,
                client_updated_at: now,
                first_seen_at: now,
                latest_snapshot: Some(TrackedSnapshot::from_job(&mq_job)),
                sync_pending: false,
                has_unread_high_signal: false,
            }),
            event: Some(Box::new(ev)),
        })
        .unwrap()
    };

    // 1. When alerts_paused = true: emit_warning_direct, detail-refresh 3-strike warning,
    //    and tracked catch-up summary are ALL suppressed.
    store.set_alerts_paused(true).unwrap();
    let warning = HealthWarning {
        platform: Platform::Mostaql,
        kind: WarningKind::ConsecutiveHttpBlocks,
        consecutive_count: 3,
        last_http_status: Some(429),
        message: "3 consecutive 429 blocks".into(),
        occurred_at: now,
        from_local_fallback: true,
    };
    engine.emit_warning_direct(&warning);
    assert!(sink.health_warnings.lock().unwrap().is_empty());

    // Detail-refresh hitting 3 consecutive 429 blocks in Local mode updates health while suppressing
    // the OS warning popup when alerts_paused = true.
    store.set_monitoring_mode(MonitoringMode::Local).unwrap();
    for _ in 0..3 {
        let _ = engine.refresh_job_detail(Platform::Mostaql, "g-1").await;
        clock.advance(ChronoDuration::minutes(35));
    }
    assert!(
        sink.health_warnings.lock().unwrap().is_empty(),
        "detail-refresh health warnings must honor alerts_paused"
    );
    store.set_monitoring_mode(MonitoringMode::Radar).unwrap();

    // Record missed high-signal event on server and run catch-up while alerts_paused = true.
    srv_store
        .record_tracked_poll_result(&tracked_mq, Some(&high_mq), None)
        .unwrap();
    engine
        .catch_up_tracked_events_for_generation(generation, &url)
        .await
        .unwrap();
    assert!(
        sink.tracked_summaries.lock().unwrap().is_empty(),
        "tracked summary must be suppressed while alerts_paused = true"
    );

    // Tracked SSE event while alerts_paused = true is also suppressed.
    let seq_after_catchup = store.get_sync_state().unwrap().last_event_seq_id;
    engine.handle_sse_frame("tracked", &mk_tracked_sse(seq_after_catchup + 1));
    assert!(sink.tracked_events.lock().unwrap().is_empty());

    // 2. Unpause alerts, mute Mostaql, leave Khamsat unmuted:
    //    - Mostaql direct warning & tracked SSE event stay suppressed.
    //    - Tracked summary with 1 Mostaql + 1 Khamsat event delivers ONLY Khamsat.
    store.set_alerts_paused(false).unwrap();
    store
        .set_platform_alerts_muted(Platform::Mostaql, true)
        .unwrap();
    engine.emit_warning_direct(&warning);
    assert!(sink.health_warnings.lock().unwrap().is_empty());

    let high_kh = mk_event(
        Platform::Khamsat,
        "kh-1",
        tracked_kh.latest_snapshot.clone().unwrap_or_default(),
        0,
    );
    // Insert 2 server events with seq > store.last_event_seq_id (record an extra dummy event first
    // if needed so server seq exceeds the SSE seq we just applied).
    srv_store
        .record_tracked_poll_result(&tracked_kh, Some(&high_kh), None)
        .unwrap();
    srv_store
        .record_tracked_poll_result(&tracked_kh, Some(&high_kh), None)
        .unwrap();
    srv_store
        .record_tracked_poll_result(&tracked_mq, Some(&high_mq), None)
        .unwrap();
    engine
        .catch_up_tracked_events_for_generation(generation, &url)
        .await
        .unwrap();
    {
        let summaries = sink.tracked_summaries.lock().unwrap();
        assert_eq!(summaries.len(), 1);
        assert_eq!(summaries[0].len(), 1);
        assert_eq!(summaries[0][0].platform, Platform::Khamsat);
    }

    let seq_after_catchup_2 = store.get_sync_state().unwrap().last_event_seq_id;
    engine.handle_sse_frame("tracked", &mk_tracked_sse(seq_after_catchup_2 + 1));
    assert!(sink.tracked_events.lock().unwrap().is_empty());

    // 3. Unmute Mostaql outside quiet hours -> emit_warning_direct and tracked SSE event dispatch.
    store
        .set_platform_alerts_muted(Platform::Mostaql, false)
        .unwrap();
    engine.emit_warning_direct(&warning);
    engine.handle_sse_frame("tracked", &mk_tracked_sse(seq_after_catchup_2 + 2));
    assert_eq!(sink.health_warnings.lock().unwrap().len(), 1);
    assert_eq!(sink.tracked_events.lock().unwrap().len(), 1);

    // 4. Inside quiet hours (23:00 UTC == 01:00 EET) -> emit_warning_direct is suppressed.
    clock.set(Utc.with_ymd_and_hms(2026, 12, 24, 23, 0, 0).unwrap());
    engine.emit_warning_direct(&warning);
    assert_eq!(sink.health_warnings.lock().unwrap().len(), 1);

    srv_handle.abort();
}

#[test]
fn style_example_limit_is_single_authoritative_cap_across_composer_and_prompt() {
    let now = Utc.with_ymd_and_hms(2026, 12, 24, 10, 0, 0).unwrap();
    let mut state = AppState::empty();
    state.jobs = vec![DesktopJob {
        id: 1,
        job: sample_job(Platform::Mostaql, "job-1", now),
        source: JobSource::Local,
        server_seq_id: None,
        is_read: false,
        is_bookmarked: false,
        is_applied: false,
        is_hidden: false,
        is_matched: true,
        matched_profile_ids: vec![],
        notification_state: NotificationState::Dispatched,
        detail_status: radar_core::DetailFetchStatus::Ready,
        detail_fetched_at: Some(now),
        detail_last_attempt_at: Some(now),
        detail_error: None,
        notes: None,
    }];
    state.sent_applications = (1..=8)
        .map(|i| ProposalRecord {
            id: i,
            job_id: None,
            platform: Platform::Mostaql,
            external_job_id: None,
            external_bid_id: None,
            source: ProposalOrigin::Manual,
            project_title: format!("Won Rust Project #{i}"),
            project_url: format!("https://mostaql.com/project/{i}"),
            status: ProposalStatus::Completed,
            raw_status: None,
            bid_amount: Some(300.0),
            currency: Some("USD".into()),
            duration_days: Some(7),
            body: Some(format!("Sample winning proposal body #{i} in Rust.")),
            notes: None,
            submitted_at: Some(now - ChronoDuration::days(i)),
            last_seen_at: None,
            is_hidden: false,
            is_pinned: i <= 2,
            language: Some("en".into()),
            skills: vec!["Rust".into()],
            category: Some("Programming".into()),
            outcome: Some(ProposalOutcome::Won),
            created_at: now - ChronoDuration::days(i),
            updated_at: now - ChronoDuration::days(i),
        })
        .collect();

    // Configure authoritative limit = 5 (previously truncated to 3 in proposal.rs and 6 in composer.rs).
    state.apply_policy.style_example_limit = 5;
    state.open_composer_for_job(1);
    state.toggle_composer_include_examples();

    let comp = state.composer.as_ref().unwrap();
    assert_eq!(comp.selected_example_ids.len(), 5);
    assert!(
        comp.preview_prompt
            .contains("[[BEGIN_UNTRUSTED_EXAMPLE_5]]"),
        "prompt formatting must include all 5 selected examples, not cap at 3"
    );

    // Attempting to add a 6th example is blocked by `style_example_limit = 5`.
    let unselected_id = (1..=8)
        .find(|id| !comp.selected_example_ids.contains(id))
        .unwrap();
    state.toggle_composer_example(unselected_id);
    assert_eq!(
        state.composer.as_ref().unwrap().selected_example_ids.len(),
        5
    );

    // Headless Composer UI renders exactly `style_example_limit` (5) checkboxes, not hardcoded 6.
    let mut rt = Runtime::new(state, view, (1220.0, 820.0), Env::default());
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }
    let rendered_ex_count = (1..=8)
        .filter(|id| has_elem(&rt, &format!("composer-ex-{id}")))
        .count();
    assert_eq!(rendered_ex_count, 5);

    // Raise limit to 7 -> Composer UI renders 7 checkboxes and preselection + prompt format all 7.
    rt.update(|st, _| {
        st.apply_policy.style_example_limit = 7;
        st.toggle_composer_include_examples(); // off
        st.toggle_composer_include_examples(); // on with limit=7
    });
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }
    let comp7 = rt.state.composer.as_ref().unwrap();
    assert_eq!(comp7.selected_example_ids.len(), 7);
    assert!(
        comp7
            .preview_prompt
            .contains("[[BEGIN_UNTRUSTED_EXAMPLE_7]]")
    );
    let rendered_ex_count_7 = (1..=8)
        .filter(|id| has_elem(&rt, &format!("composer-ex-{id}")))
        .count();
    assert_eq!(rendered_ex_count_7, 7);
}

#[test]
fn active_project_limit_does_not_overwrite_profile_cap_and_cleanup_cutoff_persists_across_restarts()
{
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("desktop.db");
    let now = Utc.with_ymd_and_hms(2026, 12, 24, 10, 0, 0).unwrap();

    {
        let store = DesktopStore::open(&db_path).unwrap();
        let fp = FreelancerProfile {
            active_project_cap: 1,
            ..FreelancerProfile::default()
        };
        let pol = ApplyPolicy {
            active_project_limit: 5,
            ..ApplyPolicy::default()
        };
        store.save_freelancer_profile(&fp, now).unwrap();
        store.save_apply_policy(&pol, now).unwrap();

        let clock = Arc::new(FakeClock::new(now));
        let transport = Arc::new(ScriptedTransport::new(200, "{}"));
        let sink = Arc::new(CapturingSink::default());
        let engine = DesktopEngine::new(store.clone(), transport, clock, sink);

        let mut state = AppState::empty();
        state.engine = Some(engine);
        state.reload_from_store_immediate();

        // Reload displays policy.active_project_limit (5), NOT min(5, profile.active_project_cap=1).
        assert_eq!(state.pol_active_limit_input.text, "5");

        // Saving Prefill/Scoring settings updates only ApplyPolicy.active_project_limit.
        state.pol_active_limit_input = TextEdit::new("4");
        state.save_scoring_policy_instant(true);
        assert_eq!(store.get_apply_policy().unwrap().active_project_limit, 4);
        assert_eq!(
            store.get_freelancer_profile().unwrap().active_project_cap,
            1
        );

        // Verify cleanup preset control renders in Settings -> Maintenance and persists across restarts.
        state.open_settings(SettingsTab::Maintenance);
        let mut rt = Runtime::new(state, view, (1220.0, 820.0), Env::default());
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }
        assert!(has_elem(&rt, "cleanup-preset-30"));
        assert!(has_elem(&rt, "cleanup-preset-180"));
        rt.update(|st, _| st.set_cleanup_cutoff_days(180));
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(rt.state.cleanup_cutoff_days, 180);
        assert_eq!(rt.state.cleanup_cutoff_input.text, "180");
        assert!(any_text_contains(&rt, "older than 180 days"));
        assert_eq!(store.get_sync_state().unwrap().cleanup_cutoff_days, 180);

        // Also confirm storage rejects invalid bridge_port (8787 and 0).
        let bad_8787 = AiSettings {
            bridge_port: 8787,
            ..AiSettings::default()
        };
        assert!(store.update_ai_settings(&bad_8787).is_err());
        let bad_0 = AiSettings {
            bridge_port: 0,
            ..AiSettings::default()
        };
        assert!(store.update_ai_settings(&bad_0).is_err());
    }

    // Reopen DesktopStore & fresh AppState to simulate full application restart.
    let reopened = DesktopStore::open(&db_path).unwrap();
    let clock = Arc::new(FakeClock::new(
        Utc.with_ymd_and_hms(2026, 12, 24, 12, 0, 0).unwrap(),
    ));
    let transport = Arc::new(ScriptedTransport::new(200, "{}"));
    let sink = Arc::new(CapturingSink::default());
    let engine = DesktopEngine::new(reopened, transport, clock, sink);
    let mut fresh_state = AppState::empty();
    fresh_state.engine = Some(engine);
    fresh_state.reload_from_store_immediate();

    assert_eq!(fresh_state.cleanup_cutoff_days, 180);
    assert_eq!(fresh_state.cleanup_cutoff_input.text, "180");
    assert_eq!(fresh_state.apply_policy.active_project_limit, 4);
    assert_eq!(fresh_state.freelancer_profile.active_project_cap, 1);
}

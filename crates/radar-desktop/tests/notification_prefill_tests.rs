use chrono::{DateTime, TimeZone, Utc};
use radar_core::{
    AutofillStatus, Clock, DetailFetchStatus, HealthWarning, JobSource, NotificationState,
    NotificationTraySink, PREFILL_NOTIFICATION_ACTION_ID, PREFILL_NOTIFICATION_ACTION_LABEL,
    Platform, PrefillPricingConfig, PrefillRequest, ScrapedJob, ServerJob,
};
use radar_desktop::{
    AutofillDispatchOutcome, MemoryClipboard, NotificationClickRoute, NotificationPrefillDeps,
    NotificationPrefillOutcome, PrefillTransportPort, RecordingUrlLauncher, build_job_notification,
    classify_notification_click, handle_notification_prefill,
};
use radar_storage::DesktopStore;
use std::sync::{Arc, Mutex};
use tempfile::tempdir;

#[derive(Clone)]
struct FixedClock(DateTime<Utc>);

impl Clock for FixedClock {
    fn now_utc(&self) -> DateTime<Utc> {
        self.0
    }
}

type FailureRecord = (String, String, String, Option<String>);

#[derive(Default)]
struct RecordingSink {
    badges: Mutex<Vec<u32>>,
    prefill_failures: Mutex<Vec<FailureRecord>>,
}

impl NotificationTraySink for RecordingSink {
    fn notify_job(&self, _: &ScrapedJob, _: &[String]) -> Result<(), String> {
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
    fn notify_prefill_failure(
        &self,
        job_key: &str,
        title: &str,
        body: &str,
        job_url: Option<&str>,
    ) -> Result<(), String> {
        self.prefill_failures.lock().unwrap().push((
            job_key.to_string(),
            title.to_string(),
            body.to_string(),
            job_url.map(ToOwned::to_owned),
        ));
        Ok(())
    }
    fn notify_test(&self) -> Result<(), String> {
        Ok(())
    }
    fn set_unread_badge(&self, count: u32) {
        self.badges.lock().unwrap().push(count);
    }
}

struct ScriptedTransport {
    outcome: AutofillDispatchOutcome,
    calls: Arc<Mutex<Vec<(PrefillRequest, bool)>>>,
}

impl ScriptedTransport {
    fn new(outcome: AutofillDispatchOutcome) -> Self {
        Self {
            outcome,
            calls: Arc::new(Mutex::new(Vec::new())),
        }
    }
}

impl PrefillTransportPort for ScriptedTransport {
    fn is_connected(&self) -> bool {
        !matches!(self.outcome, AutofillDispatchOutcome::Disconnected { .. })
    }

    fn dispatch_autofill(&self, req: &PrefillRequest, submit: bool) -> AutofillDispatchOutcome {
        self.calls.lock().unwrap().push((req.clone(), submit));
        self.outcome.clone()
    }
}

fn sample_job(platform: Platform, external_id: &str, url: &str) -> ScrapedJob {
    ScrapedJob {
        platform,
        external_id: external_id.to_string(),
        title: "Build Rust API".to_string(),
        description: "Need backend developer".to_string(),
        url: url.to_string(),
        budget_min: Some(100.0),
        budget_max: Some(300.0),
        currency: Some("USD".to_string()),
        budget_raw: None,
        category: Some("برمجة، تطوير المواقع والتطبيقات".to_string()),
        skills: vec!["Rust".to_string()],
        offers_count: Some(2),
        offers_count_is_lower_bound: false,
        project_type: None,
        renew_every: None,
        renew_raw: None,
        duration_raw: Some("5 أيام".to_string()),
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
        posted_at: Some(Utc.with_ymd_and_hms(2026, 12, 25, 9, 0, 0).unwrap()),
        posted_raw: None,
        scraped_at: Utc.with_ymd_and_hms(2026, 12, 25, 9, 5, 0).unwrap(),
    }
}

fn insert_job(store: &DesktopStore, seq: i64, job: ScrapedJob) -> i64 {
    let sj = ServerJob {
        seq_id: seq,
        job,
        detail_status: DetailFetchStatus::Ready,
        detail_fetched_at: None,
        detail_last_attempt_at: None,
        detail_error: None,
    };
    let (saved, _) = store
        .upsert_server_job(&sj, JobSource::Server, &[], NotificationState::NotMatched)
        .unwrap();
    saved.id
}

#[test]
fn build_job_notification_attaches_prefill_action_for_all_four_platforms() {
    assert_eq!(PREFILL_NOTIFICATION_ACTION_ID, "prefill");
    assert_eq!(PREFILL_NOTIFICATION_ACTION_LABEL, "Prefill");
    assert_eq!(
        radar_desktop::JOB_NOTIFICATION_EXPIRE_AFTER,
        std::time::Duration::from_secs(30)
    );
    for (platform, url) in [
        (Platform::Mostaql, "https://mostaql.com/project/101"),
        (
            Platform::Khamsat,
            "https://khamsat.com/community/requests/1",
        ),
        (Platform::Nafezly, "https://nafezly.com/project/60652"),
        (Platform::Kafiil, "https://kafiil.com/project/26974"),
    ] {
        let job = sample_job(platform, "101", url);
        let note = build_job_notification(&job, &["Rust".to_string()]);
        let dbg = format!("{note:?}");
        assert!(
            dbg.contains(PREFILL_NOTIFICATION_ACTION_ID)
                && dbg.contains(PREFILL_NOTIFICATION_ACTION_LABEL),
            "expected Prefill button for {platform}: {dbg}"
        );
        assert!(
            dbg.contains("expires_after: Some(30s)"),
            "expected 30s expiry on job notification for {platform}: {dbg}"
        );
    }

    let bad = sample_job(Platform::Mostaql, "102", "http://mostaql.com/project/102");
    let dbg_bad = format!("{:?}", build_job_notification(&bad, &[]));
    assert!(
        !dbg_bad.contains(PREFILL_NOTIFICATION_ACTION_ID),
        "must omit Prefill action for invalid URL: {dbg_bad}"
    );
}

#[test]
fn classify_notification_click_routes_body_prefill_external_and_unknown() {
    // Body click (`default` mapped to None by rune-notify).
    assert_eq!(
        classify_notification_click(None, Some("mostaql:1"), None, None, Some("tok-1")),
        NotificationClickRoute::OpenWindow {
            job_key: Some("mostaql:1".into()),
            view: None,
            activation_token: Some("tok-1".into()),
        }
    );

    // Prefill action button.
    assert_eq!(
        classify_notification_click(
            Some("prefill"),
            Some("kafiil:26974"),
            None,
            None,
            Some("tok-pf"),
        ),
        NotificationClickRoute::Prefill {
            job_key: "kafiil:26974".into(),
            activation_token: Some("tok-pf".into()),
        }
    );

    // Prefill action with missing job_key degrades safely to no-op.
    assert_eq!(
        classify_notification_click(Some("prefill"), None, None, None, None),
        NotificationClickRoute::IgnoreUnknownAction {
            action: "prefill".into(),
        }
    );

    // Legacy or unknown action is ignored without opening window or browser.
    assert_eq!(
        classify_notification_click(
            Some("mark_read"),
            Some("mostaql:1"),
            None,
            Some("https://mostaql.com/project/1"),
            Some("tok-x"),
        ),
        NotificationClickRoute::IgnoreUnknownAction {
            action: "mark_read".into(),
        }
    );

    // Body click with external_url forwards activation token.
    assert_eq!(
        classify_notification_click(
            None,
            None,
            Some("inbox"),
            Some("https://mostaql.com/project/1"),
            Some("tok-ext"),
        ),
        NotificationClickRoute::OpenExternalUrl {
            url: "https://mostaql.com/project/1".into(),
            activation_token: Some("tok-ext".into()),
        }
    );
}

#[test]
fn notification_builders_honor_sound_preference_and_job_url_click_action() {
    use radar_core::{
        CoverageGapKind, CoverageWarning, HealthWarning, NotificationClickAction,
        NotificationPreferences, NotificationTraySink, WarningKind,
    };
    use radar_desktop::{
        RuneNotificationTraySink, build_coverage_gap_notification,
        build_health_warning_notification, build_job_notification_with_sound,
        build_job_summary_notification, build_wake_job_summary_notification_with_sound,
        classify_notification_click_with_action,
    };
    use std::sync::{Arc, Mutex};

    let job = sample_job(Platform::Mostaql, "555", "https://mostaql.com/project/555");
    let job_loud = format!("{:?}", build_job_notification_with_sound(&job, &[], true));
    let job_mute = format!("{:?}", build_job_notification_with_sound(&job, &[], false));
    assert!(job_loud.contains("sound: true"), "{job_loud}");
    assert!(job_mute.contains("sound: false"), "{job_mute}");
    assert!(
        job_loud.contains("score_tier")
            && (job_loud.contains("High") || job_loud.contains("Mid") || job_loud.contains("Low")),
        "expected instant static tier in notification payload: {job_loud}"
    );
    for (tier, expected) in [
        (radar_core::ScoreTier::High, "[Mostaql · High]"),
        (radar_core::ScoreTier::Mid, "[Mostaql · Mid]"),
        (radar_core::ScoreTier::Low, "[Mostaql · Low]"),
    ] {
        let q = format!(
            "{:?}",
            radar_desktop::build_job_notification_with_quality(&job, &["Rust".into()], tier, true)
        );
        assert!(q.contains(expected), "expected {expected} in {q}");
        assert!(
            q.contains(&format!("\"score_tier\": \"{}\"", tier.as_str()))
                || q.contains(tier.as_str()),
            "expected score_tier metadata for {tier}: {q}"
        );
    }
    assert!(
        job_loud.contains("job_url") && job_loud.contains("https://mostaql.com/project/555"),
        "expected validated job_url metadata: {job_loud}"
    );

    // Default NotificationTraySink::notify_job_with_quality delegates cleanly to notify_job.
    struct LegacySink(std::sync::Mutex<usize>);
    impl NotificationTraySink for LegacySink {
        fn notify_job(&self, _: &ScrapedJob, _: &[String]) -> Result<(), String> {
            *self.0.lock().unwrap() += 1;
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
    let legacy = LegacySink(std::sync::Mutex::new(0));
    legacy
        .notify_job_with_quality(&job, &[], radar_core::ScoreTier::High)
        .unwrap();
    assert_eq!(*legacy.0.lock().unwrap(), 1);

    let sum_mute = format!(
        "{:?}",
        build_job_summary_notification(Platform::Nafezly, 5, false)
    );
    assert!(sum_mute.contains("sound: false"), "{sum_mute}");
    let sum_loud = format!(
        "{:?}",
        build_job_summary_notification(Platform::Nafezly, 5, true)
    );
    assert!(sum_loud.contains("sound: true"), "{sum_loud}");

    let wake_mute = format!(
        "{:?}",
        build_wake_job_summary_notification_with_sound(&[(Platform::Mostaql, 2)], false).unwrap()
    );
    assert!(wake_mute.contains("sound: false"), "{wake_mute}");

    let hw = HealthWarning {
        platform: Platform::Kafiil,
        kind: WarningKind::ConsecutiveHttpBlocks,
        consecutive_count: 3,
        last_http_status: Some(403),
        message: "Repeated 403 responses".into(),
        occurred_at: Utc::now(),
        from_local_fallback: false,
    };
    assert!(
        format!("{:?}", build_health_warning_notification(&hw, false)).contains("sound: false")
    );
    assert!(format!("{:?}", build_health_warning_notification(&hw, true)).contains("sound: true"));

    let cw = CoverageWarning {
        kind: CoverageGapKind::OutageGap,
        platform: Platform::Khamsat,
        detected_at: Utc::now(),
        previous_success_at: None,
        gap_secs: Some(600),
        message: "Possible 10m gap".into(),
        acknowledged: false,
    };
    let cw_dbg = format!("{:?}", build_coverage_gap_notification(&cw, false));
    assert!(cw_dbg.contains("sound: false"), "{cw_dbg}");
    assert!(cw_dbg.contains("coverage-gap-khamsat"), "{cw_dbg}");
    assert!(cw_dbg.contains("sources"), "{cw_dbg}");

    // Default click action routing.
    assert_eq!(
        classify_notification_click_with_action(
            None,
            Some("mostaql:555"),
            None,
            None,
            Some("https://mostaql.com/project/555"),
            Some("tok-url"),
            NotificationClickAction::OpenJobUrl,
        ),
        NotificationClickRoute::OpenExternalUrl {
            url: "https://mostaql.com/project/555".into(),
            activation_token: Some("tok-url".into()),
        }
    );
    assert_eq!(
        classify_notification_click_with_action(
            None,
            Some("mostaql:555"),
            None,
            None,
            Some("https://mostaql.com/project/555"),
            Some("tok-win"),
            NotificationClickAction::OpenWindow,
        ),
        NotificationClickRoute::OpenWindow {
            job_key: Some("mostaql:555".into()),
            view: None,
            activation_token: Some("tok-win".into()),
        }
    );
    // Unsafe job_url falls back safely to OpenWindow.
    assert_eq!(
        classify_notification_click_with_action(
            None,
            Some("mostaql:555"),
            None,
            None,
            Some("javascript:alert(1)"),
            None,
            NotificationClickAction::OpenJobUrl,
        ),
        NotificationClickRoute::OpenWindow {
            job_key: Some("mostaql:555".into()),
            view: None,
            activation_token: None,
        }
    );
    // Prefill button always routes to Prefill regardless of body click action.
    assert_eq!(
        classify_notification_click_with_action(
            Some("prefill"),
            Some("mostaql:555"),
            None,
            None,
            Some("https://mostaql.com/project/555"),
            None,
            NotificationClickAction::OpenJobUrl,
        ),
        NotificationClickRoute::Prefill {
            job_key: "mostaql:555".into(),
            activation_token: None,
        }
    );

    // Tray badge toggle suppresses count and restores immediately on re-enable.
    let sink = RuneNotificationTraySink::new(Arc::new(Mutex::new(None)));
    sink.set_unread_badge(5);
    assert_eq!(sink.last_rendered_badge(), Some((5, true)));

    let mut prefs = NotificationPreferences {
        tray_unread_badge_enabled: false,
        sound_enabled: false,
        ..NotificationPreferences::default()
    };
    sink.apply_notification_preferences(prefs);
    assert_eq!(sink.last_rendered_badge(), Some((0, false)));
    assert!(!sink.notification_preferences().sound_enabled);

    sink.set_unread_badge(9);
    assert_eq!(sink.last_rendered_badge(), Some((0, false)));

    prefs.tray_unread_badge_enabled = true;
    sink.apply_notification_preferences(prefs);
    assert_eq!(sink.last_rendered_badge(), Some((9, true)));
}

#[test]
fn prefill_handler_marks_read_dispatches_pricing_and_preserves_applied_and_hidden() {
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let clock = FixedClock(Utc.with_ymd_and_hms(2026, 12, 25, 10, 0, 0).unwrap());
    let sink = RecordingSink::default();
    let clipboard = MemoryClipboard::default();
    let launcher = RecordingUrlLauncher::default();

    store
        .set_prefill_settings(PrefillPricingConfig {
            price_position_pct: 50,
            extra_days: 2,
        })
        .unwrap();
    store
        .create_default_template("Default", None, "Fallback proposal body", true)
        .unwrap();

    let job_id = insert_job(
        &store,
        1,
        sample_job(
            Platform::Kafiil,
            "26974",
            "https://kafiil.com/project/26974",
        ),
    );
    // Test already-applied + hidden job stays executable and unchanged.
    store.set_job_applied(job_id, true).unwrap();
    store.set_job_hidden(job_id, true).unwrap();

    let transport = ScriptedTransport::new(AutofillDispatchOutcome::Prefilled {
        request_id: "ignored".into(),
        tab_url: Some("https://kafiil.com/project/26974".into()),
        form_limits: None,
    });
    let deps = NotificationPrefillDeps {
        store: &store,
        clock: &clock,
        sink: &sink,
        transport: &transport,
        clipboard: &clipboard,
        launcher: &launcher,
        bridge_enabled: true,
        proposal_sync_trigger: None,
        form_limits_cache: None,
        auth_fetch: None,
    };

    let outcome = handle_notification_prefill(&deps, "kafiil:26974", Some("wayland-tok-1"));
    assert!(matches!(
        outcome,
        NotificationPrefillOutcome::Dispatched {
            proposal_source: "template",
            ..
        }
    ));

    let after = store.get_job_by_id(job_id).unwrap().unwrap();
    assert!(after.is_read);
    assert!(after.is_applied);
    assert!(after.is_hidden);
    assert_eq!(*sink.badges.lock().unwrap(), vec![0]);
    assert!(sink.prefill_failures.lock().unwrap().is_empty());
    assert!(launcher.opened().is_empty());
    assert!(clipboard.snapshot().is_empty());

    let calls = transport.calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0.platform, "kafiil");
    assert_eq!(calls[0].0.external_job_id, "26974");
    assert_eq!(calls[0].0.proposal_text, "Fallback proposal body");
    // #32 math: min=100, max=300, pct=50 -> 200; duration=5 + extra_days=2 -> 7.
    assert_eq!(calls[0].0.amount, Some(200.0));
    assert_eq!(calls[0].0.delivery_days, Some(7));
}

#[test]
fn prefill_handler_no_ops_on_missing_job_and_invalid_url() {
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let clock = FixedClock(Utc.with_ymd_and_hms(2026, 12, 25, 10, 0, 0).unwrap());
    let sink = RecordingSink::default();
    let clipboard = MemoryClipboard::default();
    let launcher = RecordingUrlLauncher::default();
    let transport = ScriptedTransport::new(AutofillDispatchOutcome::Prefilled {
        request_id: "r".into(),
        tab_url: None,
        form_limits: None,
    });
    let deps = NotificationPrefillDeps {
        store: &store,
        clock: &clock,
        sink: &sink,
        transport: &transport,
        clipboard: &clipboard,
        launcher: &launcher,
        bridge_enabled: true,
        proposal_sync_trigger: None,
        form_limits_cache: None,
        auth_fetch: None,
    };

    assert!(matches!(
        handle_notification_prefill(&deps, "mostaql:missing", Some("tok")),
        NotificationPrefillOutcome::NoOp { .. }
    ));

    let bad_id = insert_job(
        &store,
        1,
        sample_job(Platform::Mostaql, "555", "http://mostaql.com/project/555"),
    );
    assert!(matches!(
        handle_notification_prefill(&deps, "mostaql:555", Some("tok")),
        NotificationPrefillOutcome::NoOp { .. }
    ));

    assert!(!store.get_job_by_id(bad_id).unwrap().unwrap().is_read);
    assert!(sink.badges.lock().unwrap().is_empty());
    assert!(sink.prefill_failures.lock().unwrap().is_empty());
    assert!(transport.calls.lock().unwrap().is_empty());
    assert!(launcher.opened().is_empty());
}

#[test]
fn prefill_handler_opens_browser_silently_when_no_proposal_exists() {
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let clock = FixedClock(Utc.with_ymd_and_hms(2026, 12, 25, 10, 0, 0).unwrap());
    let sink = RecordingSink::default();
    let clipboard = MemoryClipboard::new("existing clipboard");
    let launcher = RecordingUrlLauncher::default();
    let transport = ScriptedTransport::new(AutofillDispatchOutcome::Prefilled {
        request_id: "r".into(),
        tab_url: None,
        form_limits: None,
    });
    let job_id = insert_job(
        &store,
        1,
        sample_job(Platform::Mostaql, "777", "https://mostaql.com/project/777"),
    );
    let deps = NotificationPrefillDeps {
        store: &store,
        clock: &clock,
        sink: &sink,
        transport: &transport,
        clipboard: &clipboard,
        launcher: &launcher,
        bridge_enabled: true,
        proposal_sync_trigger: None,
        form_limits_cache: None,
        auth_fetch: None,
    };

    let outcome = handle_notification_prefill(&deps, "mostaql:777", Some("tok-wayland"));
    assert_eq!(
        outcome,
        NotificationPrefillOutcome::NoProposalOpenedBrowser {
            job_id,
            job_url: "https://mostaql.com/project/777".into(),
        }
    );
    assert!(store.get_job_by_id(job_id).unwrap().unwrap().is_read);
    assert_eq!(*sink.badges.lock().unwrap(), vec![0]);
    assert!(transport.calls.lock().unwrap().is_empty());
    assert_eq!(clipboard.snapshot(), "existing clipboard");
    assert_eq!(
        launcher.opened_with_tokens(),
        vec![(
            "https://mostaql.com/project/777".into(),
            Some("tok-wayland".into())
        )]
    );
    assert!(sink.prefill_failures.lock().unwrap().is_empty());
}

#[test]
fn prefill_handler_surfaces_actionable_notifications_and_fallbacks_on_bridge_failures() {
    let cases = [
        (
            "disconnected",
            AutofillDispatchOutcome::Disconnected {
                request_id: "r1".into(),
                reason: "Extension offline.".into(),
            },
            true,
            "bridge disconnected",
            "Settings → Bridge",
        ),
        (
            "expired",
            AutofillDispatchOutcome::Expired {
                request_id: "r2".into(),
                reason: "Timed out waiting for extension.".into(),
            },
            true,
            "timed out",
            "Settings → Bridge",
        ),
        (
            "permission_required_tab_already_open",
            AutofillDispatchOutcome::Rejected {
                request_id: "r3".into(),
                status: AutofillStatus::PermissionRequired,
                reason: "Missing host access.".into(),
                tab_url: Some("https://nafezly.com/project/60652".into()),
                form_limits: None,
            },
            false,
            "site permission",
            "Nafezly",
        ),
        (
            "unsupported",
            AutofillDispatchOutcome::Rejected {
                request_id: "r4".into(),
                status: AutofillStatus::Unsupported,
                reason: "Unsupported bid form layout.".into(),
                tab_url: None,
                form_limits: None,
            },
            true,
            "unsupported",
            "Unsupported bid form layout.",
        ),
    ];

    for (label, dispatch_outcome, should_open_browser, expected_title, expected_body) in cases {
        let dir = tempdir().unwrap();
        let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
        let clock = FixedClock(Utc.with_ymd_and_hms(2026, 12, 25, 10, 0, 0).unwrap());
        let sink = RecordingSink::default();
        let clipboard = MemoryClipboard::default();
        let launcher = RecordingUrlLauncher::default();
        store
            .create_default_template("Default", None, "My proposal text", true)
            .unwrap();
        insert_job(
            &store,
            1,
            sample_job(
                Platform::Nafezly,
                "60652",
                "https://nafezly.com/project/60652",
            ),
        );
        let transport = ScriptedTransport::new(dispatch_outcome);
        let deps = NotificationPrefillDeps {
            store: &store,
            clock: &clock,
            sink: &sink,
            transport: &transport,
            clipboard: &clipboard,
            launcher: &launcher,
            bridge_enabled: true,
            proposal_sync_trigger: None,
            form_limits_cache: None,
            auth_fetch: None,
        };

        let outcome = handle_notification_prefill(&deps, "nafezly:60652", Some("tok-fail"));
        assert!(
            matches!(
                outcome,
                NotificationPrefillOutcome::Failed {
                    copied_to_clipboard: true,
                    opened_browser,
                    ..
                } if opened_browser == should_open_browser
            ),
            "unexpected outcome for {label}: {outcome:?}"
        );
        assert_eq!(clipboard.snapshot(), "My proposal text", "case {label}");
        if should_open_browser {
            assert_eq!(
                launcher.opened_with_tokens(),
                vec![(
                    "https://nafezly.com/project/60652".into(),
                    Some("tok-fail".into())
                )],
                "case {label}"
            );
        } else {
            assert!(launcher.opened().is_empty(), "case {label}");
        }
        let failures = sink.prefill_failures.lock().unwrap();
        assert_eq!(failures.len(), 1, "case {label}");
        assert!(
            failures[0].1.to_lowercase().contains(expected_title),
            "case {label}: title {:?} missing {expected_title:?}",
            failures[0].1
        );
        assert!(
            failures[0].2.contains(expected_body),
            "case {label}: body {:?} missing {expected_body:?}",
            failures[0].2
        );
    }
}

struct MockPrecheckAuthFetch {
    html: String,
    calls: Mutex<Vec<String>>,
}

impl radar_desktop::AuthFetchPort for MockPrecheckAuthFetch {
    fn is_connected(&self) -> bool {
        true
    }

    fn auth_fetch<'a>(
        &'a self,
        request_id: &'a str,
        _platform: Platform,
        url: &'a str,
    ) -> radar_desktop::AuthFetchFuture<'a> {
        self.calls.lock().unwrap().push(url.to_string());
        let id = request_id.to_string();
        let body = self.html.clone();
        let final_url = url.to_string();
        Box::pin(async move {
            radar_desktop::AuthFetchDispatchResult::Response {
                request_id: id,
                status: radar_core::AuthFetchStatus::Ok,
                http_status: Some(200),
                content_type: Some("text/html".into()),
                final_url: Some(final_url),
                body: Some(body),
                login_detected: false,
                challenge_detected: false,
                retry_after_ms: None,
                error: None,
            }
        })
    }
}

#[test]
fn prefill_handler_handles_already_bid_and_auth_fetch_precheck_cleanly() {
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let clock = FixedClock(Utc.with_ymd_and_hms(2026, 12, 25, 10, 0, 0).unwrap());
    let sink = RecordingSink::default();
    let clipboard = MemoryClipboard::default();
    let launcher = RecordingUrlLauncher::default();
    let cache = radar_desktop::PrefillFormLimitsCache::new();
    let (sync_tx, mut sync_rx) = tokio::sync::mpsc::unbounded_channel();

    store
        .create_default_template("Default", None, "My proposal text", true)
        .unwrap();
    let job_id = insert_job(
        &store,
        1,
        sample_job(
            Platform::Mostaql,
            "88001",
            "https://mostaql.com/project/88001",
        ),
    );
    assert!(!store.get_job_by_id(job_id).unwrap().unwrap().is_applied);

    let transport = ScriptedTransport::new(AutofillDispatchOutcome::AlreadyBid {
        request_id: "ab-1".into(),
        reason: "You have already submitted a proposal on this project.".into(),
        tab_url: Some("https://mostaql.com/project/88001".into()),
    });
    let deps = NotificationPrefillDeps {
        store: &store,
        clock: &clock,
        sink: &sink,
        transport: &transport,
        clipboard: &clipboard,
        launcher: &launcher,
        bridge_enabled: true,
        proposal_sync_trigger: Some(&sync_tx),
        form_limits_cache: Some(&cache),
        auth_fetch: None,
    };

    let outcome = handle_notification_prefill(&deps, "mostaql:88001", None);
    assert!(matches!(
        outcome,
        NotificationPrefillOutcome::Dispatched {
            outcome: AutofillDispatchOutcome::AlreadyBid { .. },
            ..
        }
    ));
    assert!(store.get_job_by_id(job_id).unwrap().unwrap().is_applied);
    assert!(clipboard.snapshot().is_empty());
    assert!(launcher.opened().is_empty());
    let trigger = sync_rx
        .try_recv()
        .expect("expected immediate proposal sync");
    assert!(matches!(
        trigger,
        radar_desktop::ProposalSyncTrigger::DelayedPlatform {
            platform: Platform::Mostaql,
            delay,
        } if delay.is_zero()
    ));

    // Optional auth_fetch pre-check clamps live form limits and clears days on recurring Mostaql forms.
    let job2_id = insert_job(
        &store,
        2,
        sample_job(
            Platform::Mostaql,
            "88002",
            "https://mostaql.com/project/88002",
        ),
    );
    let precheck_port = MockPrecheckAuthFetch {
        html: r#"
        <html><body>
          <form id="project__bid" action="https://mostaql.com/bid">
            <input type="tel" id="bid__cost" name="cost" min="150" data-min="150" />
            <label for="bid__period">يتجدد تلقائيا كل</label>
            <input type="text" id="bid__period" value="شهر" readonly="" />
            <textarea id="bid__details" name="details"></textarea>
          </form>
        </body></html>"#
            .into(),
        calls: Mutex::new(Vec::new()),
    };
    let transport_ok = ScriptedTransport::new(AutofillDispatchOutcome::Prefilled {
        request_id: "ok-2".into(),
        tab_url: Some("https://mostaql.com/project/88002".into()),
        form_limits: None,
    });
    let deps2 = NotificationPrefillDeps {
        store: &store,
        clock: &clock,
        sink: &sink,
        transport: &transport_ok,
        clipboard: &clipboard,
        launcher: &launcher,
        bridge_enabled: true,
        proposal_sync_trigger: Some(&sync_tx),
        form_limits_cache: Some(&cache),
        auth_fetch: Some(&precheck_port),
    };
    let outcome2 = handle_notification_prefill(&deps2, "mostaql:88002", None);
    assert!(matches!(
        outcome2,
        NotificationPrefillOutcome::Dispatched {
            job_id: jid,
            outcome: AutofillDispatchOutcome::Prefilled { .. },
            ..
        } if jid == job2_id
    ));
    let calls = transport_ok.calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0.amount, Some(150.0));
    assert_eq!(calls[0].0.delivery_days, None);
    assert_eq!(
        cache
            .resolve(Platform::Mostaql, Some("mostaql:88002"))
            .bid_min,
        Some(150.0)
    );
}

#[test]
fn prefill_handler_schedules_delayed_sync_on_prefilled_and_partial_respecting_settings() {
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let clock = FixedClock(Utc.with_ymd_and_hms(2026, 12, 25, 10, 0, 0).unwrap());
    let sink = RecordingSink::default();
    let clipboard = MemoryClipboard::default();
    let launcher = RecordingUrlLauncher::default();
    store
        .create_default_template("Default", None, "Notification prefill body", true)
        .unwrap();
    insert_job(
        &store,
        1,
        sample_job(
            Platform::Mostaql,
            "10201",
            "https://mostaql.com/project/10201",
        ),
    );
    insert_job(
        &store,
        2,
        sample_job(
            Platform::Nafezly,
            "10202",
            "https://nafezly.com/project/10202",
        ),
    );

    let mut ai = store.get_ai_settings().unwrap();
    ai.bridge_enabled = true;
    ai.proposal_auto_sync_enabled = true;
    ai.proposal_post_prefill_delay_secs = 75;
    store.update_ai_settings(&ai).unwrap();

    let (sync_tx, mut sync_rx) = tokio::sync::mpsc::unbounded_channel();

    // 1. Prefilled schedules DelayedPlatform with configured post-prefill delay.
    let transport_prefilled = ScriptedTransport::new(AutofillDispatchOutcome::Prefilled {
        request_id: "ok-102".into(),
        tab_url: Some("https://mostaql.com/project/10201".into()),
        form_limits: None,
    });
    let deps_prefilled = NotificationPrefillDeps {
        store: &store,
        clock: &clock,
        sink: &sink,
        transport: &transport_prefilled,
        clipboard: &clipboard,
        launcher: &launcher,
        bridge_enabled: true,
        proposal_sync_trigger: Some(&sync_tx),
        form_limits_cache: None,
        auth_fetch: None,
    };
    let res1 = handle_notification_prefill(&deps_prefilled, "mostaql:10201", None);
    assert!(matches!(
        res1,
        NotificationPrefillOutcome::Dispatched {
            outcome: AutofillDispatchOutcome::Prefilled { .. },
            ..
        }
    ));
    let trig1 = sync_rx
        .try_recv()
        .expect("expected DelayedPlatform trigger on notification Prefilled");
    assert!(matches!(
        trig1,
        radar_desktop::ProposalSyncTrigger::DelayedPlatform {
            platform: Platform::Mostaql,
            delay,
        } if delay == std::time::Duration::from_secs(75)
    ));

    // 2. Partial also schedules DelayedPlatform with configured post-prefill delay.
    let transport_partial = ScriptedTransport::new(AutofillDispatchOutcome::Partial {
        request_id: "part-102".into(),
        summary: "Delivery days left blank.".into(),
        tab_url: Some("https://nafezly.com/project/10202".into()),
        form_limits: None,
    });
    let deps_partial = NotificationPrefillDeps {
        store: &store,
        clock: &clock,
        sink: &sink,
        transport: &transport_partial,
        clipboard: &clipboard,
        launcher: &launcher,
        bridge_enabled: true,
        proposal_sync_trigger: Some(&sync_tx),
        form_limits_cache: None,
        auth_fetch: None,
    };
    let res2 = handle_notification_prefill(&deps_partial, "nafezly:10202", None);
    assert!(matches!(
        res2,
        NotificationPrefillOutcome::Dispatched {
            outcome: AutofillDispatchOutcome::Partial { .. },
            ..
        }
    ));
    let trig2 = sync_rx
        .try_recv()
        .expect("expected DelayedPlatform trigger on notification Partial");
    assert!(matches!(
        trig2,
        radar_desktop::ProposalSyncTrigger::DelayedPlatform {
            platform: Platform::Nafezly,
            delay,
        } if delay == std::time::Duration::from_secs(75)
    ));

    // 3. Respects proposal_auto_sync_enabled = false for both Prefilled and Partial.
    ai.proposal_auto_sync_enabled = false;
    store.update_ai_settings(&ai).unwrap();
    let _ = handle_notification_prefill(&deps_prefilled, "mostaql:10201", None);
    let _ = handle_notification_prefill(&deps_partial, "nafezly:10202", None);
    assert!(
        sync_rx.try_recv().is_err(),
        "must not schedule delayed sync when proposal_auto_sync_enabled is false"
    );

    // 4. Respects bridge_enabled = false.
    ai.proposal_auto_sync_enabled = true;
    store.update_ai_settings(&ai).unwrap();
    let deps_disabled_bridge = NotificationPrefillDeps {
        store: &store,
        clock: &clock,
        sink: &sink,
        transport: &transport_prefilled,
        clipboard: &clipboard,
        launcher: &launcher,
        bridge_enabled: false,
        proposal_sync_trigger: Some(&sync_tx),
        form_limits_cache: None,
        auth_fetch: None,
    };
    let res3 = handle_notification_prefill(&deps_disabled_bridge, "mostaql:10201", None);
    assert!(matches!(res3, NotificationPrefillOutcome::Failed { .. }));
    assert!(
        sync_rx.try_recv().is_err(),
        "must not schedule delayed sync when bridge_enabled is false"
    );
}

#[test]
fn notification_prefill_follows_apply_rules_open_propose_and_reuses_saved_drafts() {
    use radar_core::{
        ApplyAction, ApplyRule, DraftStatus, ExecutionMode, PersonaLanguage, ProposalDraft,
    };

    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let clock = FixedClock(Utc.with_ymd_and_hms(2026, 12, 25, 10, 0, 0).unwrap());
    let sink = RecordingSink::default();
    let clipboard = MemoryClipboard::default();
    let launcher = RecordingUrlLauncher::default();

    let default_tpl = store
        .create_default_template("Global Default", None, "Global default body", true)
        .unwrap();
    let rust_tpl = store
        .create_default_template("Rust Template", None, "Custom Rust template body", false)
        .unwrap();

    // Job 1: Rust job ($100-$300, 5d) matched by Rule 1 (open_propose)
    let job_open_id = insert_job(
        &store,
        1,
        sample_job(
            Platform::Mostaql,
            "63001",
            "https://mostaql.com/project/63001",
        ),
    );
    // Job 2: Python job ($100-$300, 5d) matched by Rule 2 (prefill_template + custom template & pricing)
    let mut py_job = sample_job(
        Platform::Nafezly,
        "63002",
        "https://nafezly.com/project/63002",
    );
    py_job.title = "Build Python ETL pipeline".into();
    py_job.description = "Need Python data pipeline".into();
    py_job.skills = vec!["Python".into()];
    let job_tpl_id = insert_job(&store, 2, py_job);

    // Rule 1: Mostaql -> open_propose + price 80% + extra 3 days
    store
        .create_apply_rule(&ApplyRule {
            name: "Mostaql Composer Rule".into(),
            enabled: true,
            platforms: vec![Platform::Mostaql],
            apply_action: Some(ApplyAction::OpenPropose),
            notification_apply_action: Some(ApplyAction::OpenPropose),
            price_position_pct: Some(80),
            extra_days: Some(3),
            ..ApplyRule::default()
        })
        .unwrap();
    // Rule 2: Nafezly -> prefill_template + Rust Template + price 50% + extra 4 days
    store
        .create_apply_rule(&ApplyRule {
            name: "Nafezly Template Rule".into(),
            enabled: true,
            platforms: vec![Platform::Nafezly],
            language: Some(PersonaLanguage::En),
            apply_action: Some(ApplyAction::PrefillTemplate),
            notification_apply_action: Some(ApplyAction::PrefillTemplate),
            default_template_id: Some(rust_tpl.id),
            price_position_pct: Some(50),
            extra_days: Some(4),
            ..ApplyRule::default()
        })
        .unwrap();

    let transport = ScriptedTransport::new(AutofillDispatchOutcome::Prefilled {
        request_id: "ok-63".into(),
        tab_url: Some("https://nafezly.com/project/63002".into()),
        form_limits: None,
    });
    let deps = NotificationPrefillDeps {
        store: &store,
        clock: &clock,
        sink: &sink,
        transport: &transport,
        clipboard: &clipboard,
        launcher: &launcher,
        bridge_enabled: true,
        proposal_sync_trigger: None,
        form_limits_cache: None,
        auth_fetch: None,
    };

    // 1. No saved draft + open_propose rule -> returns OpenComposer with ZERO transport/browser/AI calls!
    let outcome_open = handle_notification_prefill(&deps, "mostaql:63001", None);
    assert_eq!(
        outcome_open,
        NotificationPrefillOutcome::OpenComposer {
            job_id: job_open_id,
            job_key: "mostaql:63001".to_string(),
        }
    );
    assert!(
        transport.calls.lock().unwrap().is_empty(),
        "open_propose must not dispatch autofill or background AI calls"
    );
    assert!(launcher.opened().is_empty());

    // 2. Nafezly job matches Rule 2 -> prefills with rule's template & pricing ($200 = 50% of $100-$300, 5 + 4 = 9 days).
    let outcome_tpl = handle_notification_prefill(&deps, "nafezly:63002", None);
    assert!(matches!(
        outcome_tpl,
        NotificationPrefillOutcome::Dispatched {
            job_id: jid,
            outcome: AutofillDispatchOutcome::Prefilled { .. },
            ..
        } if jid == job_tpl_id
    ));
    {
        let calls = transport.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0.proposal_text, "Custom Rust template body");
        assert_ne!(calls[0].0.proposal_text, default_tpl.body);
        assert_eq!(calls[0].0.amount, Some(200.0));
        assert_eq!(calls[0].0.delivery_days, Some(9));
    }

    // 3. Now save a Draft for Job 1 (which still matches the open_propose rule).
    // Notification Prefill MUST reuse the saved draft (with its bid/days fallback via Rule 1) instead of opening Composer!
    store
        .create_draft(&ProposalDraft {
            id: 0,
            job_id: Some(job_open_id),
            platform: Platform::Mostaql,
            external_job_id: Some("63001".into()),
            system_prompt_id: None,
            template_id: None,
            prompt_template_id: None,
            draft_text: "My saved tailored Rust draft".into(),
            model_name: Some("gemini".into()),
            execution_mode: Some(ExecutionMode::DirectApi),
            provider: Some("gemini".into()),
            prompt_snapshot: None,
            suggested_bid: Some(275.0),
            suggested_days: None, // should fall back to Rule 1's extra_days=3 => 5+3=8
            currency: Some("USD".into()),
            request_id: None,
            error_reason: None,
            expires_at: None,
            user_edited: true,
            style_example_ids: vec![],
            linter_flags: vec![],
            persona_id: None,
            persona_name: None,
            status: DraftStatus::Draft,
            created_at: clock.0,
            updated_at: clock.0,
        })
        .unwrap();

    let outcome_reused = handle_notification_prefill(&deps, "mostaql:63001", None);
    assert!(matches!(
        outcome_reused,
        NotificationPrefillOutcome::Dispatched {
            job_id: jid,
            outcome: AutofillDispatchOutcome::Prefilled { .. },
            ..
        } if jid == job_open_id
    ));
    let calls = transport.calls.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[1].0.proposal_text, "My saved tailored Rust draft");
    assert_eq!(calls[1].0.amount, Some(275.0));
    assert_eq!(calls[1].0.delivery_days, Some(8));
}

#[test]
fn notification_prefill_returns_ai_generate_and_prefill_when_no_saved_draft_exists() {
    use radar_core::{ApplyAction, ApplyRule};

    let dir = tempfile::tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let clock = FixedClock(Utc.with_ymd_and_hms(2026, 12, 30, 12, 0, 0).unwrap());
    let sink = RecordingSink::default();
    let clipboard = MemoryClipboard::default();
    let launcher = RecordingUrlLauncher::default();
    let transport = ScriptedTransport::new(AutofillDispatchOutcome::Prefilled {
        request_id: "ok-165".into(),
        tab_url: Some("https://mostaql.com/project/16501".into()),
        form_limits: None,
    });

    let job_id = insert_job(
        &store,
        1,
        sample_job(
            Platform::Mostaql,
            "16501",
            "https://mostaql.com/project/16501",
        ),
    );
    store
        .create_default_template("Default", None, "Fallback template body", true)
        .unwrap();
    store
        .create_apply_rule(&ApplyRule {
            name: "AI Rule".into(),
            enabled: true,
            platforms: vec![Platform::Mostaql],
            apply_action: Some(ApplyAction::AiGenerateAndPrefill),
            notification_apply_action: Some(ApplyAction::AiGenerateAndPrefill),
            ..ApplyRule::default()
        })
        .unwrap();

    let deps = NotificationPrefillDeps {
        store: &store,
        clock: &clock,
        sink: &sink,
        transport: &transport,
        clipboard: &clipboard,
        launcher: &launcher,
        bridge_enabled: true,
        proposal_sync_trigger: None,
        form_limits_cache: None,
        auth_fetch: None,
    };

    let outcome = handle_notification_prefill(&deps, "mostaql:16501", None);
    assert_eq!(
        outcome,
        NotificationPrefillOutcome::AiGenerateAndPrefill {
            job_id,
            job_key: "mostaql:16501".to_string(),
            auto_submit_requested: false,
        }
    );
    assert!(
        transport.calls.lock().unwrap().is_empty(),
        "AiGenerateAndPrefill must hand off instead of falling back to static template"
    );

    // Direct Gemini API mode without privacy consent must return NeedsGeminiPrivacy so main.rs
    // raises the window to ask for confirmation instead of silently failing from the tray.
    let mut ai = store.get_ai_settings().unwrap_or_default();
    ai.drafting.mode = radar_core::ExecutionMode::DirectApi;
    ai.gemini_privacy_confirmed = false;
    store.update_ai_settings(&ai).unwrap();
    let needs_privacy = handle_notification_prefill(&deps, "mostaql:16501", None);
    assert_eq!(
        needs_privacy,
        NotificationPrefillOutcome::NeedsGeminiPrivacy {
            job_id,
            job_key: "mostaql:16501".to_string(),
        }
    );

    ai.gemini_privacy_confirmed = true;
    store.update_ai_settings(&ai).unwrap();
    let confirmed = handle_notification_prefill(&deps, "mostaql:16501", None);
    assert_eq!(
        confirmed,
        NotificationPrefillOutcome::AiGenerateAndPrefill {
            job_id,
            job_key: "mostaql:16501".to_string(),
            auto_submit_requested: false,
        }
    );
}

#[test]
fn notification_auto_submit_passes_blocks_safely_excludes_saved_drafts_and_handles_ambiguity() {
    use radar_core::{
        AUTO_SUBMIT_ACTION_AMBIGUOUS, AUTO_SUBMIT_ACTION_BLOCKED_PREFILLED,
        AUTO_SUBMIT_ACTION_SUBMITTED, AutoSubmitMode, DraftStatus, ExecutionMode, ProposalDraft,
    };

    let now = Utc.with_ymd_and_hms(2026, 12, 30, 12, 0, 0).unwrap();
    let clock = FixedClock(now);
    let clean_body = "Hello, I have built several production Rust backend APIs with SQLite and Tokio and can deliver this cleanly.";

    // 1. Passing armed template auto-submit sends submit=true, marks applied, and audits submitted.
    {
        let dir = tempdir().unwrap();
        let store = DesktopStore::open(dir.path().join("ok.db")).unwrap();
        let sink = RecordingSink::default();
        let clipboard = MemoryClipboard::default();
        let launcher = RecordingUrlLauncher::default();
        let transport = ScriptedTransport::new(AutofillDispatchOutcome::Submitted {
            request_id: "sub-1".into(),
            tab_url: Some("https://mostaql.com/project/16601".into()),
            form_limits: None,
        });
        let job_id = insert_job(
            &store,
            1,
            sample_job(
                Platform::Mostaql,
                "16601",
                "https://mostaql.com/project/16601",
            ),
        );
        store
            .create_default_template("Default", None, clean_body, true)
            .unwrap();
        store
            .set_auto_submit_settings(AutoSubmitMode::DefaultOn, Some(50), now)
            .unwrap();
        store.set_notification_apply_auto_submit(true).unwrap();
        store
            .set_platform_auto_submit_enabled(Platform::Mostaql, true)
            .unwrap();
        store
            .update_account_quota_readback(Platform::Mostaql, Some(10), None, now)
            .unwrap();

        let deps = NotificationPrefillDeps {
            store: &store,
            clock: &clock,
            sink: &sink,
            transport: &transport,
            clipboard: &clipboard,
            launcher: &launcher,
            bridge_enabled: true,
            proposal_sync_trigger: None,
            form_limits_cache: None,
            auth_fetch: None,
        };
        let _ = handle_notification_prefill(&deps, "mostaql:16601", None);
        let calls = transport.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert!(calls[0].1, "expected submit=true when all guardrails pass");
        drop(calls);
        let job = store.get_job_by_id(job_id).unwrap().unwrap();
        assert!(job.is_applied);
        let audit = store.list_automation_audit_log(10).unwrap();
        assert_eq!(audit.len(), 1);
        assert_eq!(audit[0].action_taken, AUTO_SUBMIT_ACTION_SUBMITTED);
    }

    // 2. Guardrail block (stale/missing quota or high min_score) sends submit=false, leaves prefilled, notifies & audits.
    {
        let dir = tempdir().unwrap();
        let store = DesktopStore::open(dir.path().join("blk.db")).unwrap();
        let sink = RecordingSink::default();
        let clipboard = MemoryClipboard::default();
        let launcher = RecordingUrlLauncher::default();
        let transport = ScriptedTransport::new(AutofillDispatchOutcome::Prefilled {
            request_id: "blk-1".into(),
            tab_url: Some("https://mostaql.com/project/16602".into()),
            form_limits: None,
        });
        let job_id = insert_job(
            &store,
            1,
            sample_job(
                Platform::Mostaql,
                "16602",
                "https://mostaql.com/project/16602",
            ),
        );
        store
            .create_default_template("Default", None, clean_body, true)
            .unwrap();
        store
            .set_auto_submit_settings(AutoSubmitMode::DefaultOn, Some(99), now)
            .unwrap();
        store.set_notification_apply_auto_submit(true).unwrap();
        store
            .set_platform_auto_submit_enabled(Platform::Mostaql, true)
            .unwrap();
        // Also leave quota missing to ensure fail-closed works regardless of enforce_account_guardrails.
        let deps = NotificationPrefillDeps {
            store: &store,
            clock: &clock,
            sink: &sink,
            transport: &transport,
            clipboard: &clipboard,
            launcher: &launcher,
            bridge_enabled: true,
            proposal_sync_trigger: None,
            form_limits_cache: None,
            auth_fetch: None,
        };
        let _ = handle_notification_prefill(&deps, "mostaql:16602", None);
        let calls = transport.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert!(
            !calls[0].1,
            "blocked guardrail must downgrade to submit=false"
        );
        drop(calls);
        assert!(!store.get_job_by_id(job_id).unwrap().unwrap().is_applied);
        assert!(!sink.prefill_failures.lock().unwrap().is_empty());
        let audit = store.list_automation_audit_log(10).unwrap();
        assert_eq!(audit.len(), 1);
        assert_eq!(audit[0].action_taken, AUTO_SUBMIT_ACTION_BLOCKED_PREFILLED);
    }

    // 3. Timeout/Expired when submit=true is ambiguous: NO Copy & Open, NOT applied, audits submit_ambiguous.
    {
        let dir = tempdir().unwrap();
        let store = DesktopStore::open(dir.path().join("amb.db")).unwrap();
        let sink = RecordingSink::default();
        let clipboard = MemoryClipboard::default();
        let launcher = RecordingUrlLauncher::default();
        let transport = ScriptedTransport::new(AutofillDispatchOutcome::Expired {
            request_id: "amb-1".into(),
            reason: "Timed out waiting for extension".into(),
        });
        let job_id = insert_job(
            &store,
            1,
            sample_job(
                Platform::Mostaql,
                "16603",
                "https://mostaql.com/project/16603",
            ),
        );
        store
            .create_default_template("Default", None, clean_body, true)
            .unwrap();
        store
            .set_auto_submit_settings(AutoSubmitMode::DefaultOn, None, now)
            .unwrap();
        store.set_notification_apply_auto_submit(true).unwrap();
        store
            .set_platform_auto_submit_enabled(Platform::Mostaql, true)
            .unwrap();
        store
            .update_account_quota_readback(Platform::Mostaql, Some(10), None, now)
            .unwrap();

        let deps = NotificationPrefillDeps {
            store: &store,
            clock: &clock,
            sink: &sink,
            transport: &transport,
            clipboard: &clipboard,
            launcher: &launcher,
            bridge_enabled: true,
            proposal_sync_trigger: None,
            form_limits_cache: None,
            auth_fetch: None,
        };
        let _ = handle_notification_prefill(&deps, "mostaql:16603", None);
        assert!(transport.calls.lock().unwrap()[0].1);
        assert!(launcher.opened().is_empty(), "must not open duplicate tab");
        assert!(!store.get_job_by_id(job_id).unwrap().unwrap().is_applied);
        let audit = store.list_automation_audit_log(10).unwrap();
        assert_eq!(audit.len(), 1);
        assert_eq!(audit[0].action_taken, AUTO_SUBMIT_ACTION_AMBIGUOUS);
    }

    // 4. Saved draft reuse is excluded from auto-submit (always submit=false).
    {
        let dir = tempdir().unwrap();
        let store = DesktopStore::open(dir.path().join("draft.db")).unwrap();
        let sink = RecordingSink::default();
        let clipboard = MemoryClipboard::default();
        let launcher = RecordingUrlLauncher::default();
        let transport = ScriptedTransport::new(AutofillDispatchOutcome::Prefilled {
            request_id: "dr-1".into(),
            tab_url: Some("https://mostaql.com/project/16604".into()),
            form_limits: None,
        });
        let job_id = insert_job(
            &store,
            1,
            sample_job(
                Platform::Mostaql,
                "16604",
                "https://mostaql.com/project/16604",
            ),
        );
        store
            .create_draft(&ProposalDraft {
                id: 0,
                job_id: Some(job_id),
                platform: Platform::Mostaql,
                external_job_id: Some("16604".into()),
                system_prompt_id: None,
                template_id: None,
                prompt_template_id: None,
                draft_text: clean_body.into(),
                model_name: None,
                execution_mode: Some(ExecutionMode::DirectApi),
                provider: None,
                prompt_snapshot: None,
                suggested_bid: Some(200.0),
                suggested_days: Some(5),
                currency: Some("USD".into()),
                request_id: None,
                error_reason: None,
                expires_at: None,
                user_edited: true,
                style_example_ids: Vec::new(),
                linter_flags: Vec::new(),
                persona_id: None,
                persona_name: None,
                status: DraftStatus::Draft,
                created_at: now,
                updated_at: now,
            })
            .unwrap();
        store
            .set_auto_submit_settings(AutoSubmitMode::DefaultOn, None, now)
            .unwrap();
        store.set_notification_apply_auto_submit(true).unwrap();
        store
            .set_platform_auto_submit_enabled(Platform::Mostaql, true)
            .unwrap();
        store
            .update_account_quota_readback(Platform::Mostaql, Some(10), None, now)
            .unwrap();

        let deps = NotificationPrefillDeps {
            store: &store,
            clock: &clock,
            sink: &sink,
            transport: &transport,
            clipboard: &clipboard,
            launcher: &launcher,
            bridge_enabled: true,
            proposal_sync_trigger: None,
            form_limits_cache: None,
            auth_fetch: None,
        };
        let _ = handle_notification_prefill(&deps, "mostaql:16604", None);
        assert!(
            !transport.calls.lock().unwrap()[0].1,
            "saved draft reuse must stay prefill-only"
        );
    }
}

#[test]
fn notification_defaults_and_rule_overrides_are_independent_of_app_and_global_mode() {
    let dir = tempfile::TempDir::new().unwrap();
    let store = DesktopStore::open(dir.path().join("notif-indep.db")).unwrap();
    let now = Utc::now();
    let clock = FixedClock(now);
    let sink = RecordingSink::default();
    let clipboard = MemoryClipboard::default();
    let launcher = RecordingUrlLauncher::default();
    let transport = ScriptedTransport::new(AutofillDispatchOutcome::Prefilled {
        request_id: "np-ind-1".into(),
        tab_url: Some("https://mostaql.com/project/77011".into()),
        form_limits: None,
    });
    let job_id = insert_job(
        &store,
        1,
        sample_job(
            Platform::Mostaql,
            "77011",
            "https://mostaql.com/project/77011",
        ),
    );
    store
        .create_default_template(
            "Global Static",
            None,
            "Hello, I have built several production Rust backend APIs with SQLite and Tokio and can deliver this cleanly.",
            true,
        )
        .unwrap();
    store
        .set_default_apply_action(radar_core::ApplyAction::AiGenerateAndPrefill)
        .unwrap();
    store
        .set_app_apply_action(radar_core::ApplyAction::OpenPropose)
        .unwrap();
    store.set_app_apply_auto_submit(false).unwrap();
    store
        .set_notification_apply_action(radar_core::ApplyAction::PrefillTemplate)
        .unwrap();
    store.set_notification_apply_auto_submit(true).unwrap();
    store
        .set_platform_auto_submit_enabled(Platform::Mostaql, true)
        .unwrap();
    store
        .update_account_quota_readback(Platform::Mostaql, Some(10), None, now)
        .unwrap();
    store
        .set_auto_submit_settings(radar_core::AutoSubmitMode::Off, Some(50), now)
        .unwrap();
    let rule = store
        .create_apply_rule(&radar_core::ApplyRule {
            name: "Arrival AI Rule".into(),
            enabled: true,
            apply_action: Some(radar_core::ApplyAction::AiGenerateAndPrefill),
            ..radar_core::ApplyRule::default()
        })
        .unwrap();

    let deps = NotificationPrefillDeps {
        store: &store,
        clock: &clock,
        sink: &sink,
        transport: &transport,
        clipboard: &clipboard,
        launcher: &launcher,
        bridge_enabled: true,
        proposal_sync_trigger: None,
        form_limits_cache: None,
        auth_fetch: None,
    };

    // 1. rule.apply_action=AI and global auto_submit_mode=Off must NOT override notification's own settings.
    let out1 = handle_notification_prefill(&deps, "mostaql:77011", None);
    assert!(matches!(
        out1,
        NotificationPrefillOutcome::Dispatched {
            proposal_source: "template",
            ..
        }
    ));
    assert!(
        transport.calls.lock().unwrap()[0].1,
        "notification_apply_auto_submit=true must arm submit even when global auto_submit_mode=Off; audit={:?}",
        store.list_automation_audit_log(10).unwrap()
    );

    // 2. Explicit rule override on notification_apply_action overrides Notifications default to OpenComposer.
    let mut updated = rule;
    updated.notification_apply_action = Some(radar_core::ApplyAction::OpenPropose);
    updated.notification_apply_auto_submit = Some(false);
    store.update_apply_rule(&updated).unwrap();
    let out2 = handle_notification_prefill(&deps, "mostaql:77011", None);
    assert!(matches!(
        out2,
        NotificationPrefillOutcome::OpenComposer { job_id: id, .. } if id == job_id
    ));

    // 3. Turning on notification_apply_override_rules ignores all Apply Rule overrides for popup Prefill.
    store.set_notification_apply_override_rules(true).unwrap();
    let out3 = handle_notification_prefill(&deps, "mostaql:77011", None);
    assert!(matches!(
        out3,
        NotificationPrefillOutcome::Dispatched {
            proposal_source: "template",
            ..
        }
    ));
    assert!(
        transport.calls.lock().unwrap()[1].1,
        "notification_apply_override_rules=true must bypass rule.notification_apply_auto_submit=false"
    );
}

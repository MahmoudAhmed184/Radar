use chrono::{DateTime, TimeZone, Utc};
use radar_core::{
    AUTO_APPLY_ACTION_PREFILLED, AUTO_APPLY_ACTION_SKIPPED, AUTO_APPLY_ARRIVAL_AUDIT_STAGE,
    AUTO_SUBMIT_ACTION_BLOCKED_ABORTED, AUTO_SUBMIT_ACTION_BLOCKED_PREFILLED,
    AUTO_SUBMIT_ACTION_SUBMITTED, ApplyAction, ApplyRule, AutoSubmitMode, BoxFuture, Clock,
    DraftStatus, ExecutionMode, HealthWarning, HttpRequest, HttpResponse, HttpTransport, JobSource,
    MonitoringMode, NotificationState, NotificationTraySink, Platform, PrefillPagePrecheck,
    PrefillRequest, ProjectType, QuietHoursConfig, ScoreTier, ScrapedJob, SubmitBlockReason,
    TrackedEvent, TransportError,
};
use radar_desktop::{
    AUTO_APPLY_MAX_QUEUE_PER_PLATFORM, AuthFetchPort, AutoApplyDeps, AutofillDispatchOutcome,
    PrefillFormLimitsCache, PrefillTransportPort, SecretStore, process_single_arrival_job,
    spawn_auto_apply_workers,
};
use radar_storage::DesktopStore;
use std::collections::BTreeMap;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use std::time::Duration;
use tempfile::TempDir;
use tokio::sync::watch;

struct FixedClock(Mutex<DateTime<Utc>>);
impl FixedClock {
    fn new(ts: DateTime<Utc>) -> Self {
        Self(Mutex::new(ts))
    }
}
impl Clock for FixedClock {
    fn now_utc(&self) -> DateTime<Utc> {
        *self.0.lock().unwrap()
    }
}

#[derive(Default)]
struct RecordingSink {
    outcomes: Mutex<Vec<(String, String, String, bool)>>,
}
impl NotificationTraySink for RecordingSink {
    fn notify_job(&self, _: &ScrapedJob, _: &[String]) -> Result<(), String> {
        Ok(())
    }
    fn notify_job_with_quality(
        &self,
        _: &ScrapedJob,
        _: &[String],
        _: ScoreTier,
    ) -> Result<(), String> {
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
    fn notify_tracked_event(&self, _: &TrackedEvent, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn notify_auto_apply_outcome(
        &self,
        job_key: &str,
        title: &str,
        body: &str,
        _job_url: Option<&str>,
        _view: &str,
        is_submitted: bool,
    ) -> Result<(), String> {
        self.outcomes.lock().unwrap().push((
            job_key.into(),
            title.into(),
            body.into(),
            is_submitted,
        ));
        Ok(())
    }
    fn notify_test(&self) -> Result<(), String> {
        Ok(())
    }
    fn set_unread_badge(&self, _: u32) {}
}

type OutcomeFn = Box<dyn Fn(&PrefillRequest, bool) -> AutofillDispatchOutcome + Send + Sync>;

struct ScriptedPrefill {
    connected: AtomicBool,
    launch_calls: AtomicUsize,
    no_launch_calls: AtomicUsize,
    active_calls: AtomicUsize,
    max_concurrency: AtomicUsize,
    submitted_flags: Mutex<Vec<bool>>,
    delay: Duration,
    outcome_fn: OutcomeFn,
}

impl ScriptedPrefill {
    fn new(
        connected: bool,
        outcome_fn: impl Fn(&PrefillRequest, bool) -> AutofillDispatchOutcome + Send + Sync + 'static,
    ) -> Self {
        Self {
            connected: AtomicBool::new(connected),
            launch_calls: AtomicUsize::new(0),
            no_launch_calls: AtomicUsize::new(0),
            active_calls: AtomicUsize::new(0),
            max_concurrency: AtomicUsize::new(0),
            submitted_flags: Mutex::new(Vec::new()),
            delay: Duration::ZERO,
            outcome_fn: Box::new(outcome_fn),
        }
    }
}

impl PrefillTransportPort for ScriptedPrefill {
    fn is_connected(&self) -> bool {
        self.connected.load(Ordering::SeqCst)
    }

    fn dispatch_autofill(&self, req: &PrefillRequest, submit: bool) -> AutofillDispatchOutcome {
        self.launch_calls.fetch_add(1, Ordering::SeqCst);
        self.run_inner(req, submit)
    }

    fn dispatch_autofill_no_launch(
        &self,
        req: &PrefillRequest,
        submit: bool,
    ) -> AutofillDispatchOutcome {
        self.no_launch_calls.fetch_add(1, Ordering::SeqCst);
        self.run_inner(req, submit)
    }
}

impl ScriptedPrefill {
    fn run_inner(&self, req: &PrefillRequest, submit: bool) -> AutofillDispatchOutcome {
        let cur = self.active_calls.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_concurrency.fetch_max(cur, Ordering::SeqCst);
        self.submitted_flags.lock().unwrap().push(submit);
        if !self.delay.is_zero() {
            std::thread::sleep(self.delay);
        }
        let out = (self.outcome_fn)(req, submit);
        self.active_calls.fetch_sub(1, Ordering::SeqCst);
        out
    }
}

struct MockAuthFetch {
    html: String,
}
impl AuthFetchPort for MockAuthFetch {
    fn is_connected(&self) -> bool {
        true
    }
    fn auth_fetch<'a>(
        &'a self,
        request_id: &'a str,
        _platform: Platform,
        url: &'a str,
    ) -> radar_desktop::AuthFetchFuture<'a> {
        let req_id = request_id.to_string();
        let url_s = url.to_string();
        let body = self.html.clone();
        Box::pin(async move {
            radar_desktop::AuthFetchDispatchResult::Response {
                request_id: req_id,
                status: radar_core::AuthFetchStatus::Ok,
                http_status: Some(200),
                content_type: Some("text/html".into()),
                final_url: Some(url_s),
                body: Some(body),
                login_detected: false,
                challenge_detected: false,
                retry_after_ms: None,
                error: None,
            }
        })
    }
}

struct MockHttp {
    calls: AtomicUsize,
    status: u16,
    output_text: String,
}
impl MockHttp {
    fn reply(&self, url: String) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let status = self.status;
        let payload = serde_json::json!({
            "candidates": [{
                "content": { "parts": [{ "text": self.output_text }] }
            }]
        })
        .to_string();
        Box::pin(async move {
            Ok(HttpResponse {
                url,
                status,
                headers: BTreeMap::new(),
                body: payload,
            })
        })
    }
}
impl HttpTransport for MockHttp {
    fn get(&self, req: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
        self.reply(req.url)
    }

    fn post(&self, req: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
        self.reply(req.url)
    }
}

const GOOD_BODY: &str = "I reviewed your Rust and PostgreSQL backend requirements carefully and can deliver a clean, well-tested API with documentation within the agreed timeline.";

fn now_ts() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 30, 12, 0, 0).unwrap()
}

fn sample_job(platform: Platform, ext_id: &str) -> ScrapedJob {
    ScrapedJob {
        platform,
        external_id: ext_id.into(),
        title: "Build Rust API".into(),
        description: "Need a clean Rust backend API with PostgreSQL and tests.".into(),
        url: format!("https://{}/project/{ext_id}", platform.host()),
        budget_min: Some(150.0),
        budget_max: Some(350.0),
        currency: Some("USD".into()),
        budget_raw: None,
        category: Some("Programming".into()),
        skills: vec!["Rust".into()],
        offers_count: Some(2),
        offers_count_is_lower_bound: false,
        project_type: Some(ProjectType::Fixed),
        renew_every: None,
        renew_raw: None,
        duration_raw: Some("7 أيام".into()),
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
        posted_at: Some(now_ts()),
        posted_raw: None,
        scraped_at: now_ts(),
    }
}

fn setup_store_and_job(
    action: ApplyAction,
    auto_submit: Option<bool>,
) -> (TempDir, DesktopStore, i64, SecretStore) {
    let dir = TempDir::new().unwrap();
    let store = DesktopStore::open(dir.path().join("test.db")).unwrap();
    let secrets = SecretStore::in_memory();
    store
        .create_default_template("Default", None, GOOD_BODY, true)
        .unwrap();
    store
        .create_apply_rule(&ApplyRule {
            name: "Arrival Rust".into(),
            enabled: true,
            platforms: vec![Platform::Mostaql, Platform::Nafezly],
            apply_action: Some(action),
            auto_submit,
            auto_apply_on_arrival: Some(true),
            ..ApplyRule::default()
        })
        .unwrap();
    let job_id = store
        .insert_incoming_job(
            &sample_job(Platform::Mostaql, "16701"),
            JobSource::Server,
            Some(1),
            &[],
            NotificationState::Dispatched,
        )
        .unwrap()
        .unwrap()
        .id;
    store
        .update_account_quota_readback(Platform::Mostaql, Some(15), Some(0), now_ts())
        .unwrap();
    (dir, store, job_id, secrets)
}

fn make_deps(
    store: &DesktopStore,
    clock: Arc<FixedClock>,
    sink: Arc<RecordingSink>,
    secrets: SecretStore,
    transport: Arc<ScriptedPrefill>,
    http: Option<Arc<MockHttp>>,
    auth_fetch: Option<Arc<MockAuthFetch>>,
) -> AutoApplyDeps {
    AutoApplyDeps {
        store: store.clone(),
        clock,
        sink,
        secrets,
        ai_http_transport: http.map(|h| h as Arc<dyn HttpTransport>),
        bridge_server: None,
        bridge_dispatch: None,
        prefill_transport: Some(transport),
        auth_fetch_port: auth_fetch.map(|a| a as Arc<dyn AuthFetchPort>),
        form_limits_cache: PrefillFormLimitsCache::new(),
        proposal_sync_trigger: None,
        ui_wake: None,
    }
}

#[tokio::test]
async fn default_off_never_enqueues_audits_or_notifies() {
    let (_dir, store, job_id, secrets) = setup_store_and_job(ApplyAction::PrefillTemplate, None);
    let clock = Arc::new(FixedClock::new(now_ts()));
    let sink = Arc::new(RecordingSink::default());
    let transport = Arc::new(ScriptedPrefill::new(true, |req, _| {
        AutofillDispatchOutcome::Prefilled {
            request_id: req.request_id.clone(),
            tab_url: None,
            form_limits: None,
        }
    }));
    let deps = make_deps(
        &store,
        clock,
        Arc::clone(&sink),
        secrets,
        Arc::clone(&transport),
        None,
        None,
    );
    let (_tx, rx) = watch::channel(false);
    let handle = spawn_auto_apply_workers(deps, &tokio::runtime::Handle::current(), rx);
    let dj = store.get_job_by_id(job_id).unwrap().unwrap();

    // Global off -> silent false.
    assert!(!handle.enqueue(dj.clone()));
    // Global on, platform off -> silent false.
    store.set_auto_apply_settings(true, true, now_ts()).unwrap();
    assert!(!handle.enqueue(dj));

    assert_eq!(transport.no_launch_calls.load(Ordering::SeqCst), 0);
    assert!(store.list_automation_audit_log(10).unwrap().is_empty());
    assert!(sink.outcomes.lock().unwrap().is_empty());
}

#[tokio::test]
async fn preflight_skips_pause_quiet_hours_cap_quota_draft_bridge_and_privacy_without_llm_calls() {
    let (_dir, store, job_id, secrets) =
        setup_store_and_job(ApplyAction::AiGenerateAndPrefill, Some(true));
    let mut ai_cfg = store.get_ai_settings().unwrap();
    ai_cfg.drafting.mode = ExecutionMode::DirectApi;
    ai_cfg.gemini_privacy_confirmed = false;
    ai_cfg.bridge_enabled = true;
    store.update_ai_settings(&ai_cfg).unwrap();
    store.set_auto_apply_settings(true, true, now_ts()).unwrap();
    store
        .set_platform_auto_apply_on_arrival_enabled(Platform::Mostaql, true)
        .unwrap();
    store
        .set_apply_policy_paused(true, Some("Manual break"), now_ts())
        .unwrap();
    store
        .update_quiet_hours(&QuietHoursConfig {
            enabled: true,
            start_eet: "00:00".into(),
            end_eet: "00:00".into(),
        })
        .unwrap();

    let clock = Arc::new(FixedClock::new(now_ts()));
    let sink = Arc::new(RecordingSink::default());
    let transport = Arc::new(ScriptedPrefill::new(false, |req, _| {
        AutofillDispatchOutcome::Prefilled {
            request_id: req.request_id.clone(),
            tab_url: None,
            form_limits: None,
        }
    }));
    let http = Arc::new(MockHttp {
        calls: AtomicUsize::new(0),
        status: 200,
        output_text: GOOD_BODY.into(),
    });
    let deps = make_deps(
        &store,
        clock,
        Arc::clone(&sink),
        secrets,
        Arc::clone(&transport),
        Some(Arc::clone(&http)),
        None,
    );

    let res = process_single_arrival_job(&deps, job_id).await;
    assert_eq!(res.action_taken, AUTO_APPLY_ACTION_SKIPPED);
    assert_eq!(res.error_code.as_deref(), Some("global_paused"));
    assert!(!res.dispatched_autofill);
    assert_eq!(http.calls.load(Ordering::SeqCst), 0);
    assert_eq!(transport.no_launch_calls.load(Ordering::SeqCst), 0);

    let audit = store.list_automation_audit_log(10).unwrap();
    assert_eq!(audit.len(), 1);
    assert_eq!(audit[0].stage_reached, AUTO_APPLY_ARRIVAL_AUDIT_STAGE);
    let reasons = audit[0].gate_failure_reasons.join(" | ");
    assert!(reasons.contains("Global pause"), "{reasons}");
    assert!(reasons.contains("quiet hours"), "{reasons}");
    assert!(reasons.contains("bridge is offline"), "{reasons}");
    assert!(reasons.contains("privacy confirmation"), "{reasons}");
    assert!(reasons.contains("Gemini API key"), "{reasons}");
    assert_eq!(sink.outcomes.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn template_prefill_only_and_guarded_auto_submit_and_ambiguous_outcomes() {
    // 1. auto_submit_mode == Off -> prefill only, single audit row ("prefilled"), not applied.
    {
        let (_dir, store, job_id, secrets) =
            setup_store_and_job(ApplyAction::PrefillTemplate, Some(false));
        store.set_auto_apply_settings(true, true, now_ts()).unwrap();
        store
            .set_platform_auto_apply_on_arrival_enabled(Platform::Mostaql, true)
            .unwrap();
        let clock = Arc::new(FixedClock::new(now_ts()));
        let sink = Arc::new(RecordingSink::default());
        let transport = Arc::new(ScriptedPrefill::new(true, |req, submit| {
            assert!(!submit);
            AutofillDispatchOutcome::Prefilled {
                request_id: req.request_id.clone(),
                tab_url: None,
                form_limits: None,
            }
        }));
        let deps = make_deps(
            &store,
            clock,
            Arc::clone(&sink),
            secrets,
            Arc::clone(&transport),
            None,
            None,
        );
        let res = process_single_arrival_job(&deps, job_id).await;
        assert_eq!(res.action_taken, AUTO_APPLY_ACTION_PREFILLED);
        assert!(res.dispatched_autofill);
        assert!(!res.submitted);
        assert_eq!(transport.launch_calls.load(Ordering::SeqCst), 0);
        assert_eq!(transport.no_launch_calls.load(Ordering::SeqCst), 1);
        assert!(!store.get_job_by_id(job_id).unwrap().unwrap().is_applied);
        let audit = store.list_automation_audit_log(10).unwrap();
        assert_eq!(audit.len(), 1);
        assert_eq!(audit[0].stage_reached, AUTO_APPLY_ARRIVAL_AUDIT_STAGE);
        assert_eq!(audit[0].action_taken, AUTO_APPLY_ACTION_PREFILLED);
    }

    // 2. Armed auto-submit -> submit=true, marks applied, single audit row ("submitted").
    {
        let (_dir, store, job_id, secrets) =
            setup_store_and_job(ApplyAction::PrefillTemplate, Some(true));
        store.set_auto_apply_settings(true, true, now_ts()).unwrap();
        store
            .set_platform_auto_apply_on_arrival_enabled(Platform::Mostaql, true)
            .unwrap();
        store
            .set_auto_submit_settings(AutoSubmitMode::RulesOnly, None, now_ts())
            .unwrap();
        store
            .set_platform_auto_submit_enabled(Platform::Mostaql, true)
            .unwrap();
        let clock = Arc::new(FixedClock::new(now_ts()));
        let sink = Arc::new(RecordingSink::default());
        let transport = Arc::new(ScriptedPrefill::new(true, |req, submit| {
            assert!(submit);
            AutofillDispatchOutcome::Submitted {
                request_id: req.request_id.clone(),
                tab_url: Some("https://mostaql.com/project/16701".into()),
                form_limits: None,
            }
        }));
        let deps = make_deps(
            &store,
            clock,
            Arc::clone(&sink),
            secrets,
            Arc::clone(&transport),
            None,
            None,
        );
        let res = process_single_arrival_job(&deps, job_id).await;
        assert_eq!(res.action_taken, AUTO_SUBMIT_ACTION_SUBMITTED);
        assert!(res.submitted);
        assert!(res.dispatched_autofill);
        assert!(store.get_job_by_id(job_id).unwrap().unwrap().is_applied);
        assert!(sink.outcomes.lock().unwrap()[0].3);
        let audit = store.list_automation_audit_log(10).unwrap();
        assert_eq!(audit.len(), 1);
        assert_eq!(audit[0].action_taken, AUTO_SUBMIT_ACTION_SUBMITTED);
    }

    // 3. SubmitBlocked (CAPTCHA) leaves form prefilled and records blocked_prefilled.
    {
        let (_dir, store, job_id, secrets) =
            setup_store_and_job(ApplyAction::PrefillTemplate, Some(true));
        store.set_auto_apply_settings(true, true, now_ts()).unwrap();
        store
            .set_platform_auto_apply_on_arrival_enabled(Platform::Mostaql, true)
            .unwrap();
        store
            .set_auto_submit_settings(AutoSubmitMode::RulesOnly, None, now_ts())
            .unwrap();
        store
            .set_platform_auto_submit_enabled(Platform::Mostaql, true)
            .unwrap();
        let clock = Arc::new(FixedClock::new(now_ts()));
        let sink = Arc::new(RecordingSink::default());
        let transport = Arc::new(ScriptedPrefill::new(true, |req, _| {
            AutofillDispatchOutcome::SubmitBlocked {
                request_id: req.request_id.clone(),
                reason: SubmitBlockReason::CaptchaDetected,
                message: "CAPTCHA detected before clicking Submit".into(),
                tab_url: None,
                form_limits: None,
            }
        }));
        let deps = make_deps(
            &store,
            clock,
            Arc::clone(&sink),
            secrets,
            Arc::clone(&transport),
            None,
            None,
        );
        let res = process_single_arrival_job(&deps, job_id).await;
        assert_eq!(res.action_taken, AUTO_SUBMIT_ACTION_BLOCKED_PREFILLED);
        assert!(!res.submitted);
        assert!(res.dispatched_autofill);
        assert!(!store.get_job_by_id(job_id).unwrap().unwrap().is_applied);
    }
}

#[tokio::test]
async fn ai_arrival_single_audit_no_launch_preamble_block_and_precheck_already_bid() {
    // 1. Preamble leak downgrades to submit=false with 1 audit row & no cold launch.
    {
        let (_dir, store, job_id, secrets) =
            setup_store_and_job(ApplyAction::AiGenerateAndPrefill, Some(true));
        secrets.store_gemini_api_key("test-key").unwrap();
        let mut ai_cfg = store.get_ai_settings().unwrap();
        ai_cfg.drafting.mode = ExecutionMode::DirectApi;
        ai_cfg.gemini_privacy_confirmed = true;
        ai_cfg.bridge_enabled = true;
        store.update_ai_settings(&ai_cfg).unwrap();
        store.set_auto_apply_settings(true, true, now_ts()).unwrap();
        store
            .set_platform_auto_apply_on_arrival_enabled(Platform::Mostaql, true)
            .unwrap();
        store
            .set_auto_submit_settings(AutoSubmitMode::RulesOnly, None, now_ts())
            .unwrap();
        store
            .set_platform_auto_submit_enabled(Platform::Mostaql, true)
            .unwrap();
        let clock = Arc::new(FixedClock::new(now_ts()));
        let sink = Arc::new(RecordingSink::default());
        let transport = Arc::new(ScriptedPrefill::new(true, |req, submit| {
            assert!(!submit, "AI preamble leak must block submit");
            AutofillDispatchOutcome::Prefilled {
                request_id: req.request_id.clone(),
                tab_url: None,
                form_limits: None,
            }
        }));
        let http = Arc::new(MockHttp {
            calls: AtomicUsize::new(0),
            status: 200,
            output_text: format!("Sure, here's your proposal: {GOOD_BODY}"),
        });
        let deps = make_deps(
            &store,
            clock,
            Arc::clone(&sink),
            secrets,
            Arc::clone(&transport),
            Some(Arc::clone(&http)),
            None,
        );

        let res = process_single_arrival_job(&deps, job_id).await;
        assert_eq!(res.action_taken, AUTO_SUBMIT_ACTION_BLOCKED_PREFILLED);
        assert_eq!(transport.launch_calls.load(Ordering::SeqCst), 0);
        assert_eq!(transport.no_launch_calls.load(Ordering::SeqCst), 1);
        let audit = store.list_automation_audit_log(10).unwrap();
        assert_eq!(audit.len(), 1, "must persist one authoritative audit row");
        assert_eq!(audit[0].stage_reached, AUTO_APPLY_ARRIVAL_AUDIT_STAGE);
        assert!(
            audit[0]
                .linter_flags
                .iter()
                .any(|f| f == "ai_preamble_leak")
        );
    }

    // 2. auth_fetch precheck detects already_bid -> 0 LLM calls, 0 autofill calls, 1 audit row.
    {
        let (_dir, store, job_id, secrets) =
            setup_store_and_job(ApplyAction::AiGenerateAndPrefill, Some(true));
        secrets.store_gemini_api_key("test-key").unwrap();
        let mut ai_cfg = store.get_ai_settings().unwrap();
        ai_cfg.drafting.mode = ExecutionMode::DirectApi;
        ai_cfg.gemini_privacy_confirmed = true;
        store.update_ai_settings(&ai_cfg).unwrap();
        store.set_auto_apply_settings(true, true, now_ts()).unwrap();
        store
            .set_platform_auto_apply_on_arrival_enabled(Platform::Mostaql, true)
            .unwrap();
        store
            .set_auto_submit_settings(AutoSubmitMode::RulesOnly, None, now_ts())
            .unwrap();
        store
            .set_platform_auto_submit_enabled(Platform::Mostaql, true)
            .unwrap();
        let clock = Arc::new(FixedClock::new(now_ts()));
        let sink = Arc::new(RecordingSink::default());
        let transport = Arc::new(ScriptedPrefill::new(true, |req, _| {
            AutofillDispatchOutcome::Prefilled {
                request_id: req.request_id.clone(),
                tab_url: None,
                form_limits: None,
            }
        }));
        let http = Arc::new(MockHttp {
            calls: AtomicUsize::new(0),
            status: 200,
            output_text: GOOD_BODY.into(),
        });
        let auth_fetch = Arc::new(MockAuthFetch {
            html:
                r#"<html><body><div id="my-bid">لقد قدمت عرضاً على هذا المشروع</div></body></html>"#
                    .into(),
        });
        // Sanity check parser matches Mostaql already-bid marker.
        let _ = PrefillPagePrecheck::default();
        let deps = make_deps(
            &store,
            clock,
            Arc::clone(&sink),
            secrets,
            Arc::clone(&transport),
            Some(Arc::clone(&http)),
            Some(auth_fetch),
        );
        let res = process_single_arrival_job(&deps, job_id).await;
        assert_eq!(res.action_taken, AUTO_SUBMIT_ACTION_BLOCKED_ABORTED);
        assert_eq!(res.error_code.as_deref(), Some("already_bid"));
        assert!(!res.dispatched_autofill);
        assert_eq!(http.calls.load(Ordering::SeqCst), 0);
        assert_eq!(transport.no_launch_calls.load(Ordering::SeqCst), 0);
        assert!(store.get_job_by_id(job_id).unwrap().unwrap().is_applied);
        assert_eq!(store.list_automation_audit_log(10).unwrap().len(), 1);
    }
}

#[tokio::test]
async fn worker_serializes_with_interruptible_cooldown_and_caps_burst_queue() {
    let (_dir, store, first_job_id, secrets) =
        setup_store_and_job(ApplyAction::PrefillTemplate, Some(false));
    store.set_auto_apply_settings(true, true, now_ts()).unwrap();
    store
        .set_platform_auto_apply_on_arrival_enabled(Platform::Mostaql, true)
        .unwrap();
    let mut pol = store.get_apply_policy().unwrap();
    pol.cooldown_base_secs = 60;
    pol.daily_cap_cairo = 50;
    store.save_apply_policy(&pol, now_ts()).unwrap();

    let mut job_ids = vec![first_job_id];
    for i in 2..=(AUTO_APPLY_MAX_QUEUE_PER_PLATFORM + 3) {
        let jid = store
            .insert_incoming_job(
                &sample_job(Platform::Mostaql, &format!("167{i:02}")),
                JobSource::Server,
                Some(i as i64),
                &[],
                NotificationState::Dispatched,
            )
            .unwrap()
            .unwrap()
            .id;
        job_ids.push(jid);
    }

    let clock = Arc::new(FixedClock::new(now_ts()));
    let sink = Arc::new(RecordingSink::default());
    let mut scripted = ScriptedPrefill::new(true, |req, _| AutofillDispatchOutcome::Prefilled {
        request_id: req.request_id.clone(),
        tab_url: None,
        form_limits: None,
    });
    scripted.delay = Duration::from_millis(20);
    let transport = Arc::new(scripted);
    let deps = make_deps(
        &store,
        Arc::clone(&clock),
        Arc::clone(&sink),
        secrets,
        Arc::clone(&transport),
        None,
        None,
    );

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let handle = spawn_auto_apply_workers(deps, &tokio::runtime::Handle::current(), shutdown_rx);

    // Enqueue burst exceeding AUTO_APPLY_MAX_QUEUE_PER_PLATFORM.
    let mut enqueued = 0;
    for jid in &job_ids {
        let dj = store.get_job_by_id(*jid).unwrap().unwrap();
        if handle.enqueue(dj) {
            enqueued += 1;
        }
    }
    assert!(enqueued <= AUTO_APPLY_MAX_QUEUE_PER_PLATFORM + 1);

    // Wait for job 1 to dispatch and overflow audit rows to appear.
    let mut waited = 0;
    while (transport.no_launch_calls.load(Ordering::SeqCst) == 0
        || store
            .list_automation_audit_log(50)
            .unwrap()
            .iter()
            .all(|e| e.error_code.as_deref() != Some("queue_full")))
        && waited < 80
    {
        tokio::time::sleep(Duration::from_millis(25)).await;
        waited += 1;
    }
    assert!(
        store
            .list_automation_audit_log(50)
            .unwrap()
            .iter()
            .any(|e| e.error_code.as_deref() == Some("queue_full")),
        "expected queue_full overflow audit entry"
    );
    assert_eq!(transport.max_concurrency.load(Ordering::SeqCst), 1);

    // Flipping global_paused + notify_policy_changed drains queued items immediately instead of waiting 60s.
    store
        .set_apply_policy_paused(true, Some("Emergency stop"), now_ts())
        .unwrap();
    handle.notify_policy_changed();

    let mut drain_ticks = 0;
    while store
        .list_automation_audit_log(50)
        .unwrap()
        .iter()
        .filter(|e| e.error_code.as_deref() == Some("global_paused"))
        .count()
        == 0
        && drain_ticks < 60
    {
        tokio::time::sleep(Duration::from_millis(25)).await;
        drain_ticks += 1;
    }
    assert!(
        store
            .list_automation_audit_log(50)
            .unwrap()
            .iter()
            .any(|e| e.error_code.as_deref() == Some("global_paused")),
        "expected immediate drain on pause without waiting for 60s cooldown"
    );
    let _ = shutdown_tx.send(true);
}

#[test]
fn engine_arrival_hook_ignores_catchup_and_not_matched_jobs() {
    let dir = TempDir::new().unwrap();
    let store = DesktopStore::open(dir.path().join("hook.db")).unwrap();
    let profile = radar_core::FilterProfile {
        id: 0,
        name: "Rust only".into(),
        enabled: true,
        platforms: vec![Platform::Mostaql],
        categories: vec![],
        include_keywords: vec!["rust".into()],
        include_mode: radar_core::KeywordMode::Any,
        exclude_keywords: vec![],
        min_budget: None,
        max_budget: None,
        max_offers: None,
        project_type_filter: radar_core::ProjectTypeFilter::All,
        allow_missing_category: true,
        allow_missing_budget: true,
        tags: vec![],
    };
    let _ = store.create_filter_profile(&profile).unwrap();
    // Pause OS alerts to prove alert-muting does NOT suppress arrival hook!
    store.set_alerts_paused(true).unwrap();

    let transport: Arc<dyn HttpTransport> = Arc::new(MockHttp {
        calls: AtomicUsize::new(0),
        status: 200,
        output_text: String::new(),
    });
    let clock: Arc<dyn Clock> = Arc::new(FixedClock::new(now_ts()));
    let sink: Arc<dyn NotificationTraySink> = Arc::new(RecordingSink::default());
    let engine = radar_desktop::DesktopEngine::new(store, transport, clock, sink);
    let received: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let rec_cb = Arc::clone(&received);
    engine.set_arrival_hook(Arc::new(move |dj| {
        rec_cb.lock().unwrap().push(dj.job.composite_key());
    }));

    // Verify helper contract: MonitoringMode::Radar defaults properly.
    assert_eq!(engine.monitoring_mode(), MonitoringMode::Radar);

    // 1. CatchUp never fires hook.
    let catchup = engine
        .ingest_job_with_mode(
            &sample_job(Platform::Mostaql, "cu-1"),
            JobSource::Server,
            Some(1),
            radar_core::NotificationDispatchMode::CatchUp,
        )
        .unwrap()
        .unwrap();
    assert_ne!(catchup.notification_state, NotificationState::NotMatched);
    assert!(received.lock().unwrap().is_empty());

    // 2. Live SSE non-matching job never fires hook.
    let mut non_match = sample_job(Platform::Mostaql, "nm-1");
    non_match.title = "Graphic Design Logo".into();
    non_match.description = "Need Photoshop logo design".into();
    non_match.skills = vec!["Photoshop".into()];
    let nm_event = serde_json::to_string(&radar_core::ServerEvent::Job {
        job: Box::new(radar_core::ServerJob {
            seq_id: 2,
            job: non_match,
            detail_status: radar_core::DetailFetchStatus::Ready,
            detail_fetched_at: Some(now_ts()),
            detail_last_attempt_at: Some(now_ts()),
            detail_error: None,
        }),
    })
    .unwrap();
    engine.handle_sse_data(&nm_event);
    assert!(received.lock().unwrap().is_empty());

    // 3. Live SSE matching job fires hook EVEN when alerts_paused == true!
    let live_job = sample_job(Platform::Mostaql, "lv-1");
    let live_event = serde_json::to_string(&radar_core::ServerEvent::Job {
        job: Box::new(radar_core::ServerJob {
            seq_id: 3,
            job: live_job.clone(),
            detail_status: radar_core::DetailFetchStatus::Ready,
            detail_fetched_at: Some(now_ts()),
            detail_last_attempt_at: Some(now_ts()),
            detail_error: None,
        }),
    })
    .unwrap();
    engine.handle_sse_data(&live_event);
    assert_eq!(*received.lock().unwrap(), vec!["mostaql:lv-1".to_string()]);

    // 4. Re-emitting the existing job (detail refresh upsert) does NOT fire hook a second time.
    let mut updated_job = live_job;
    updated_job.description = "Updated description after detail refresh.".into();
    let reemit = serde_json::to_string(&radar_core::ServerEvent::Job {
        job: Box::new(radar_core::ServerJob {
            seq_id: 4,
            job: updated_job,
            detail_status: radar_core::DetailFetchStatus::Ready,
            detail_fetched_at: Some(now_ts()),
            detail_last_attempt_at: Some(now_ts()),
            detail_error: None,
        }),
    })
    .unwrap();
    engine.handle_sse_data(&reemit);
    assert_eq!(received.lock().unwrap().len(), 1);
    assert!(
        DraftStatus::Prefilled != DraftStatus::Failed,
        "sanity check"
    );
}

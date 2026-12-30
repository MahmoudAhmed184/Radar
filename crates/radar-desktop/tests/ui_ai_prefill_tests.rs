use radar_core::{
    ApplyAction, ApplyRule, BridgeTarget, DraftStatus, EstimateExecutionMode, ExecutionMode,
    HttpRequest, HttpResponse, HttpTransport, JobCategory, KeywordMode, PersonaLanguage, Platform,
    PrefillRequest, ProjectType, TransportError,
};
use radar_desktop::ui::ai_prefill::AiPrefillStage;
use radar_desktop::ui::state::{AppState, SettingsTab};
use radar_desktop::ui::{handle_shortcut_key, poll, view};
use radar_desktop::{
    AutofillDispatchOutcome, BridgeDispatchPort, BridgeDispatchResult, PrefillTransportPort,
};
use radar_storage::DesktopStore;
use rune::{Env, Key, KeyEvent, Mods, Runtime};
use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tempfile::tempdir;

type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
type HttpHandler = dyn Fn(&HttpRequest) -> (u16, String) + Send + Sync;
type BridgeHandler = dyn Fn(BridgeTarget, &str) -> BridgeDispatchResult + Send + Sync;

struct ScriptedHttp {
    calls: Arc<Mutex<Vec<(String, String)>>>,
    delay: Duration,
    gate: Option<tokio::sync::watch::Receiver<bool>>,
    handler: Arc<HttpHandler>,
}

impl ScriptedHttp {
    fn new(
        delay: Duration,
        handler: impl Fn(&HttpRequest) -> (u16, String) + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            calls: Arc::new(Mutex::new(Vec::new())),
            delay,
            gate: None,
            handler: Arc::new(handler),
        })
    }

    fn with_gate(
        delay: Duration,
        gate: tokio::sync::watch::Receiver<bool>,
        handler: impl Fn(&HttpRequest) -> (u16, String) + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            calls: Arc::new(Mutex::new(Vec::new())),
            delay,
            gate: Some(gate),
            handler: Arc::new(handler),
        })
    }

    fn calls(&self) -> Vec<(String, String)> {
        self.calls.lock().unwrap().clone()
    }
}

impl HttpTransport for ScriptedHttp {
    fn get(&self, _: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
        unreachable!("unexpected GET")
    }

    fn post(&self, req: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
        let body = req.body.clone().unwrap_or_default();
        let calls = Arc::clone(&self.calls);
        let delay = self.delay;
        let mut gate = self.gate.clone();
        let handler = Arc::clone(&self.handler);
        Box::pin(async move {
            calls.lock().unwrap().push((req.url.clone(), body));
            if let Some(ref mut rx) = gate {
                while !*rx.borrow() {
                    if rx.changed().await.is_err() {
                        break;
                    }
                }
            }
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            let (status, resp_body) = handler(&req);
            Ok(HttpResponse {
                status,
                url: req.url,
                headers: BTreeMap::new(),
                body: resp_body,
            })
        })
    }
}

struct ScriptedBridge {
    calls: Mutex<Vec<(BridgeTarget, String)>>,
    active: AtomicUsize,
    max_concurrent: AtomicUsize,
    delay: Duration,
    handler: Box<BridgeHandler>,
}

impl ScriptedBridge {
    fn new(
        delay: Duration,
        handler: impl Fn(BridgeTarget, &str) -> BridgeDispatchResult + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
            active: AtomicUsize::new(0),
            max_concurrent: AtomicUsize::new(0),
            delay,
            handler: Box::new(handler),
        })
    }

    fn calls(&self) -> Vec<(BridgeTarget, String)> {
        self.calls.lock().unwrap().clone()
    }

    fn max_concurrent(&self) -> usize {
        self.max_concurrent.load(Ordering::SeqCst)
    }
}

impl BridgeDispatchPort for ScriptedBridge {
    fn is_connected(&self) -> bool {
        true
    }

    fn dispatch_ai_generate(
        &self,
        _request_id: &str,
        target: BridgeTarget,
        prompt: &str,
        _auto_click: bool,
    ) -> BridgeDispatchResult {
        let cur = self.active.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_concurrent.fetch_max(cur, Ordering::SeqCst);
        self.calls
            .lock()
            .unwrap()
            .push((target, prompt.to_string()));
        if !self.delay.is_zero() {
            std::thread::sleep(self.delay);
        }
        let res = (self.handler)(target, prompt);
        self.active.fetch_sub(1, Ordering::SeqCst);
        res
    }
}

struct ScriptedPrefillTransport {
    calls: Mutex<Vec<(PrefillRequest, bool)>>,
    outcome_fn: Box<dyn Fn(&PrefillRequest) -> AutofillDispatchOutcome + Send + Sync>,
}

impl ScriptedPrefillTransport {
    fn ok() -> Arc<Self> {
        Self::with_fn(|req| AutofillDispatchOutcome::Prefilled {
            request_id: req.request_id.clone(),
            tab_url: Some(req.job_url.clone()),
            form_limits: None,
        })
    }

    fn with_fn(
        outcome_fn: impl Fn(&PrefillRequest) -> AutofillDispatchOutcome + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
            outcome_fn: Box::new(outcome_fn),
        })
    }

    fn calls(&self) -> Vec<PrefillRequest> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .map(|(r, _)| r.clone())
            .collect()
    }

    fn submit_flags(&self) -> Vec<bool> {
        self.calls.lock().unwrap().iter().map(|(_, s)| *s).collect()
    }
}

impl PrefillTransportPort for ScriptedPrefillTransport {
    fn is_connected(&self) -> bool {
        true
    }

    fn dispatch_autofill(&self, req: &PrefillRequest, submit: bool) -> AutofillDispatchOutcome {
        self.calls.lock().unwrap().push((req.clone(), submit));
        (self.outcome_fn)(req)
    }
}

fn demo_state() -> AppState {
    let mut s = AppState::empty();
    s.secrets = radar_desktop::SecretStore::in_memory();
    s.seed_demo_data();
    s.settings_open = false;
    s.filter_form_open = false;
    s.cmd_palette_open = false;
    s.dismiss_all_toasts();
    s
}

fn has_elem(rt: &Runtime<AppState>, key: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| !e.exiting && e.key.as_deref() == Some(key))
}

fn elem_of(rt: &Runtime<AppState>, key: &str) -> rune::ElementInfo {
    rt.elements()
        .into_iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("missing element with key '{key}'"))
}

fn tap(rt: &mut Runtime<AppState>, key: &str) {
    rt.click(key);
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }
}

fn wait_until_drained(rt: &mut Runtime<AppState>, mut pred: impl FnMut(&AppState) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        rt.update(|st, _| {
            st.drain_ai_prefill_async_results();
            st.drain_prefill_async_results();
        });
        rt.frame(1.0 / 60.0);
        if pred(&rt.state) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("timed out waiting for async AI Generate & Prefill condition");
}

fn gemini_ok_body(text: &str) -> String {
    serde_json::json!({
        "candidates": [{
            "content": {
                "parts": [{ "text": text }]
            }
        }],
        "modelVersion": "gemini-2.5-flash"
    })
    .to_string()
}

fn gemini_estimate_json(bid_min: i64, bid_max: i64, days: u32) -> String {
    serde_json::json!({
        "bid_min_usd": bid_min,
        "bid_max_usd": bid_max,
        "delivery_days": days,
        "confidence": "medium",
        "rationale": "Comparable Rust API scope"
    })
    .to_string()
}

#[test]
fn settings_apply_rules_supports_ai_prefill_globally_and_per_rule() {
    let mut s = demo_state();
    s.seed_demo_apply_rules();
    s.open_settings(SettingsTab::ApplyRules);
    let mut rt = Runtime::new(s, view, (1280.0, 800.0), Env::default());
    rt.poll = Some(poll);
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }

    assert!(has_elem(&rt, "default-apply-ai-prefill"));
    tap(&mut rt, "default-apply-ai-prefill");
    assert_eq!(
        rt.state.default_apply_action,
        ApplyAction::AiGenerateAndPrefill
    );

    // Create a rule overriding apply_action to AiGenerateAndPrefill.
    tap(&mut rt, "new-apply-rule-btn");
    assert!(has_elem(&rt, "ar-act-ai-prefill"));
    rt.update(|st, _| {
        st.apply_rule_editor.as_mut().unwrap().name = rune::TextEdit::new("Auto AI Rust");
    });
    rt.update(|_, tx| tx.scroll_to_y("ar-editor-scroll", 400.0));
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    tap(&mut rt, "ar-act-ai-prefill");
    assert_eq!(
        rt.state.apply_rule_editor.as_ref().unwrap().apply_action,
        Some(ApplyAction::AiGenerateAndPrefill)
    );
    tap(&mut rt, "ar-save-btn");
    assert!(rt.state.apply_rule_editor.is_none());
    let created = rt.state.apply_rules.last().unwrap();
    assert_eq!(created.name, "Auto AI Rust");
    assert_eq!(
        created.apply_action,
        Some(ApplyAction::AiGenerateAndPrefill)
    );
}

#[test]
fn direct_gemini_ai_prefill_runs_non_blocking_with_concurrent_estimate_and_rule_stacking() {
    let tokio_rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();

    let mut s = demo_state();
    s.all_drafts.clear();
    // Job 2 lacks budget/duration so AI offer estimate runs concurrently with proposal drafting.
    let job2 = s.jobs.iter_mut().find(|j| j.id == 2).unwrap();
    job2.job.platform = Platform::Mostaql;
    job2.job.url = "https://mostaql.com/project/801895".into();
    job2.job.category = Some("برمجة، تطوير المواقع والتطبيقات".into());
    job2.job.budget_min = None;
    job2.job.budget_max = None;
    job2.job.duration_days = None;
    job2.job.duration_raw = None;
    job2.is_applied = false;
    job2.is_read = false;

    let en_persona = s
        .personas
        .iter()
        .find(|p| p.language == PersonaLanguage::En)
        .unwrap()
        .clone();
    s.apply_rules = vec![
        ApplyRule {
            id: 1,
            name: "AI Action Top".into(),
            enabled: true,
            sort_order: 0,
            platforms: vec![Platform::Mostaql],
            categories: vec![JobCategory::ProgrammingDevelopment],
            apply_action: Some(ApplyAction::AiGenerateAndPrefill),
            persona_id: Some(en_persona.id.clone()),
            prompt_template_id: Some(2),
            price_position_pct: Some(50),
            ..ApplyRule::default()
        },
        ApplyRule {
            id: 2,
            name: "Stack Style & Days".into(),
            enabled: true,
            sort_order: 1,
            platforms: vec![Platform::Mostaql],
            system_prompt_id: Some(1),
            include_style_examples: Some(true),
            extra_days: Some(3),
            ..ApplyRule::default()
        },
    ];
    s.ai_settings.gemini_privacy_confirmed = true;
    s.ai_settings.drafting.mode = ExecutionMode::DirectApi;
    s.ai_settings.estimates.mode = EstimateExecutionMode::DirectApi;
    s.secrets
        .store_gemini_api_key("test-only-dummy-key")
        .unwrap();

    let (gate_tx, gate_rx) = tokio::sync::watch::channel(false);
    let http = ScriptedHttp::with_gate(Duration::ZERO, gate_rx, |req| {
        let body = req.body.as_deref().unwrap_or("");
        if body.contains("responseSchema") {
            (200, gemini_ok_body(&gemini_estimate_json(400, 600, 10)))
        } else {
            (
                200,
                gemini_ok_body("Tailored Rust systems proposal generated via Direct Gemini."),
            )
        }
    });
    let prefill_transport = ScriptedPrefillTransport::ok();
    s.ai_http_transport = Some(http.clone());
    s.prefill_transport = Some(prefill_transport.clone());
    s.tokio_handle = Some(tokio_rt.handle().clone());
    s.selected_job_id = Some(2);

    let mut rt = Runtime::new(s, view, (1280.0, 800.0), Env::default());
    rt.poll = Some(poll);
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }

    // Main Apply button resolves to AiGenerateAndPrefill via Rule 1.
    tap(&mut rt, "apply-btn");

    // While HTTP calls are blocked on the gate, job 2 is deterministically in Generating stage and
    // inline progress is visible on both the job card and reading pane.
    assert!(matches!(
        rt.state.ai_prefill_in_flight.get(&2),
        Some(AiPrefillStage::Generating { .. })
    ));
    assert!(has_elem(&rt, "job-ai-prefill-status-2"));
    assert!(has_elem(&rt, "detail-ai-prefill-status"));
    assert!(elem_of(&rt, "apply-btn").disabled);

    // Switching to Job 1 is non-blocking and Job 1's Apply button remains enabled!
    rt.update(|st, _| st.selected_job_id = Some(1));
    for _ in 0..2 {
        rt.frame(1.0 / 60.0);
    }
    assert!(!elem_of(&rt, "apply-btn").disabled);
    assert!(has_elem(&rt, "job-ai-prefill-status-2"));

    // Wait until both draft and offer estimate HTTP requests have arrived concurrently while
    // blocked on the watch gate (if sequential, the first request would block forever at len=1).
    let wait_deadline = Instant::now() + Duration::from_secs(5);
    while http.calls().len() < 2 && Instant::now() < wait_deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        http.calls().len(),
        2,
        "expected draft + estimate HTTP calls to run concurrently"
    );
    let _ = gate_tx.send(true);

    // Wait for generation + concurrent estimate + bridge prefill completion.
    wait_until_drained(&mut rt, |st| {
        st.ai_prefill_in_flight.is_empty() && !prefill_transport.calls().is_empty()
    });

    // Saved draft carries resolved Apply Rule settings and estimate.
    assert_eq!(rt.state.all_drafts.len(), 1);
    let draft = &rt.state.all_drafts[0];
    assert_eq!(draft.job_id, Some(2));
    assert_eq!(draft.status, DraftStatus::Prefilled);
    assert_eq!(draft.execution_mode, Some(ExecutionMode::DirectApi));
    assert_eq!(draft.provider.as_deref(), Some("gemini"));
    assert_eq!(draft.persona_id.as_deref(), Some(en_persona.id.as_str()));
    assert_eq!(draft.system_prompt_id, Some(1));
    assert_eq!(draft.prompt_template_id, Some(2));
    assert_eq!(draft.suggested_bid, Some(500.0)); // 50% of AI $400-$600
    assert_eq!(draft.suggested_days, Some(10)); // AI delivery estimate saved on job
    assert!(rt.state.job_estimates.contains_key(&2));

    // Prefill request sent to extension bridge with exact generated proposal & numbers; job marked read, NOT applied.
    let prefill_calls = prefill_transport.calls();
    assert_eq!(prefill_calls.len(), 1);
    assert!(prefill_calls[0].proposal_text.contains("Direct Gemini"));
    assert_eq!(prefill_calls[0].amount, Some(500.0));
    assert_eq!(prefill_calls[0].delivery_days, Some(10));
    let job2_after = rt.state.jobs.iter().find(|j| j.id == 2).unwrap();
    assert!(job2_after.is_read);
    assert!(!job2_after.is_applied);

    // Ensure privacy/secrets are cleaned up in test process keyring if any.
    let _ = rt.state.secrets.delete_gemini_api_key();
}

#[test]
fn existing_draft_is_reused_by_main_apply_but_manual_menu_ai_prefill_creates_fresh_draft() {
    let mut s = demo_state();
    // Job 1 in demo data already has saved draft id=1.
    assert!(
        s.all_drafts.iter().any(|d| d.job_id == Some(1)),
        "expected demo draft on job 1"
    );
    let initial_draft_count = s.all_drafts.len();
    s.default_apply_action = ApplyAction::AiGenerateAndPrefill;
    s.ai_settings.drafting.mode = ExecutionMode::WebBridge;
    s.ai_settings.estimates.mode = EstimateExecutionMode::WebBridge;
    let bridge = ScriptedBridge::new(Duration::ZERO, |_, _| BridgeDispatchResult::Completed {
        request_id: "req-manual".into(),
        output: "Fresh AI draft generated via manual menu.".into(),
        tab_url: None,
    });
    let prefill_transport = ScriptedPrefillTransport::ok();
    s.bridge_dispatch = Some(bridge.clone());
    s.prefill_transport = Some(prefill_transport.clone());
    s.selected_job_id = Some(1);

    let mut rt = Runtime::new(s, view, (1280.0, 800.0), Env::default());
    rt.poll = Some(poll);
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }

    // 1. Main Apply reuses existing draft with ZERO AI calls!
    tap(&mut rt, "apply-btn");
    assert!(bridge.calls().is_empty(), "must reuse existing draft");
    assert_eq!(prefill_transport.calls().len(), 1);
    assert!(
        prefill_transport.calls()[0]
            .proposal_text
            .contains("RTL-safe Rust")
    );
    assert_eq!(rt.state.all_drafts.len(), initial_draft_count);

    // 2. Manual `▾ -> AI Prefill` generates a fresh draft without overwriting the existing one!
    tap(&mut rt, "apply-menu-btn");
    assert!(has_elem(&rt, "apply-menu-ai-prefill"));
    tap(&mut rt, "apply-menu-ai-prefill");
    assert_eq!(bridge.calls().len(), 1);
    assert_eq!(prefill_transport.calls().len(), 2);
    assert!(
        prefill_transport.calls()[1]
            .proposal_text
            .contains("Fresh AI draft")
    );
    assert_eq!(rt.state.all_drafts.len(), initial_draft_count + 1);
    assert!(
        rt.state
            .all_drafts
            .iter()
            .any(|d| d.draft_text.contains("RTL-safe Rust")),
        "previous draft must remain intact"
    );
}

#[test]
fn web_bridge_serializes_estimate_after_draft_and_skips_estimate_when_draft_fails() {
    let tokio_rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();

    // Part A: both succeed -> max_concurrent == 1 (no collision on shared chat tab).
    let mut s = demo_state();
    s.all_drafts.clear();
    let job2 = s.jobs.iter_mut().find(|j| j.id == 2).unwrap();
    job2.job.budget_min = None;
    job2.job.budget_max = None;
    job2.job.duration_days = None;
    job2.job.duration_raw = None;
    job2.is_applied = false;
    s.ai_settings.drafting.mode = ExecutionMode::WebBridge;
    s.ai_settings.drafting.bridge_target = BridgeTarget::Claude;
    s.ai_settings.estimates.mode = EstimateExecutionMode::WebBridge;
    s.ai_settings.estimates.bridge_target = BridgeTarget::Claude;
    let bridge_ok = ScriptedBridge::new(Duration::from_millis(40), |_, prompt| {
        if prompt.contains("bid_min_usd") {
            BridgeDispatchResult::Completed {
                request_id: "req-est".into(),
                output: gemini_estimate_json(300, 500, 8),
                tab_url: None,
            }
        } else {
            BridgeDispatchResult::Completed {
                request_id: "req-draft".into(),
                output: "Web Bridge generated proposal.".into(),
                tab_url: None,
            }
        }
    });
    let prefill_ok = ScriptedPrefillTransport::ok();
    s.bridge_dispatch = Some(bridge_ok.clone());
    s.prefill_transport = Some(prefill_ok.clone());
    s.tokio_handle = Some(tokio_rt.handle().clone());
    s.selected_job_id = Some(2);

    let mut rt = Runtime::new(s, view, (1280.0, 800.0), Env::default());
    rt.poll = Some(poll);
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    rt.update(|st, _| st.trigger_ai_prefill(2));
    wait_until_drained(&mut rt, |st| {
        st.ai_prefill_in_flight.is_empty() && !prefill_ok.calls().is_empty()
    });
    assert_eq!(bridge_ok.calls().len(), 2);
    assert_eq!(bridge_ok.max_concurrent(), 1);
    assert_eq!(prefill_ok.calls().len(), 1);
    assert_eq!(prefill_ok.calls()[0].delivery_days, Some(8));

    // Part B: bridge draft fails (e.g. closed AI tab / expired) -> estimate skipped, toast has Open in Composer!
    let mut s2 = demo_state();
    s2.all_drafts.clear();
    let job2_b = s2.jobs.iter_mut().find(|j| j.id == 2).unwrap();
    job2_b.job.budget_min = None;
    job2_b.job.budget_max = None;
    job2_b.is_applied = false;
    s2.ai_settings.drafting.mode = ExecutionMode::WebBridge;
    s2.ai_settings.estimates.mode = EstimateExecutionMode::WebBridge;
    let bridge_fail = ScriptedBridge::new(Duration::ZERO, |_, _| BridgeDispatchResult::Expired);
    let prefill_fail_check = ScriptedPrefillTransport::ok();
    s2.bridge_dispatch = Some(bridge_fail.clone());
    s2.prefill_transport = Some(prefill_fail_check.clone());
    s2.tokio_handle = Some(tokio_rt.handle().clone());
    s2.selected_job_id = Some(2);

    let mut rt2 = Runtime::new(s2, view, (1280.0, 800.0), Env::default());
    rt2.poll = Some(poll);
    for _ in 0..3 {
        rt2.frame(1.0 / 60.0);
    }
    rt2.update(|st, _| st.trigger_ai_prefill(2));
    wait_until_drained(&mut rt2, |st| {
        st.ai_prefill_in_flight.is_empty() && !st.toasts.entries().is_empty()
    });
    assert_eq!(
        bridge_fail.calls().len(),
        1,
        "must skip estimate when draft fails"
    );
    assert!(prefill_fail_check.calls().is_empty());
    assert!(rt2.state.all_drafts.is_empty());
    let toast = &rt2.state.toasts.entries()[0].options;
    assert_eq!(toast.open_composer_for_job, Some((2, None)));
    assert!(toast.message.contains("timed out"));

    // Clicking "Open in Composer" opens Composer on Job 2 cleanly!
    let tid = rt2.state.toasts.entries()[0].id;
    assert!(has_elem(&rt2, &format!("toast-{tid}")));
    rt2.update(|st, _| st.open_composer_for_job(2));
    assert_eq!(rt2.state.composer.as_ref().unwrap().job_id, 2);
}

#[test]
fn direct_api_429_and_bridge_prefill_failure_preserve_draft_and_offer_composer_fallback() {
    let tokio_rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();

    // 1. Direct Gemini 429 rate limit failure -> no corrupt draft saved, Open in Composer toast.
    let mut s = demo_state();
    s.all_drafts.clear();
    s.ai_settings.gemini_privacy_confirmed = true;
    s.ai_settings.drafting.mode = ExecutionMode::DirectApi;
    s.secrets
        .store_gemini_api_key("test-only-dummy-key")
        .unwrap();
    let http_429 = ScriptedHttp::new(Duration::ZERO, |_| {
        (
            429,
            r#"{"error":{"code":429,"message":"Quota exceeded"}}"#.to_string(),
        )
    });
    s.ai_http_transport = Some(http_429);
    s.prefill_transport = Some(ScriptedPrefillTransport::ok());
    s.tokio_handle = Some(tokio_rt.handle().clone());
    s.selected_job_id = Some(2);

    let mut rt = Runtime::new(s, view, (1280.0, 800.0), Env::default());
    rt.poll = Some(poll);
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    rt.update(|st, _| st.trigger_ai_prefill(2));
    wait_until_drained(&mut rt, |st| {
        st.ai_prefill_in_flight.is_empty() && !st.toasts.entries().is_empty()
    });
    assert!(rt.state.all_drafts.is_empty());
    let fail_toast = &rt.state.toasts.entries()[0].options;
    assert_eq!(fail_toast.open_composer_for_job, Some((2, None)));
    let _ = rt.state.secrets.delete_gemini_api_key();

    // 2. Direct Gemini succeeds, draft is saved, then browser bridge prefill fails (Disconnected):
    //    saved draft stays intact (`Draft`, NOT `Failed`), toast offers Open in Composer with draft_id!
    let mut s2 = demo_state();
    s2.all_drafts.clear();
    s2.ai_settings.gemini_privacy_confirmed = true;
    s2.ai_settings.drafting.mode = ExecutionMode::DirectApi;
    s2.secrets
        .store_gemini_api_key("test-only-dummy-key")
        .unwrap();
    s2.ai_http_transport = Some(ScriptedHttp::new(Duration::ZERO, |_| {
        (
            200,
            gemini_ok_body("Saved proposal despite offline bridge."),
        )
    }));
    s2.prefill_transport = Some(ScriptedPrefillTransport::with_fn(|req| {
        AutofillDispatchOutcome::Disconnected {
            request_id: req.request_id.clone(),
            reason: "Companion disconnected mid-flight.".into(),
        }
    }));
    s2.tokio_handle = Some(tokio_rt.handle().clone());
    s2.selected_job_id = Some(2);

    let mut rt2 = Runtime::new(s2, view, (1280.0, 800.0), Env::default());
    rt2.poll = Some(poll);
    for _ in 0..3 {
        rt2.frame(1.0 / 60.0);
    }
    rt2.update(|st, _| st.trigger_ai_prefill(2));
    wait_until_drained(&mut rt2, |st| {
        st.ai_prefill_in_flight.is_empty() && !st.all_drafts.is_empty()
    });
    assert_eq!(rt2.state.all_drafts.len(), 1);
    let saved = &rt2.state.all_drafts[0];
    assert_eq!(
        saved.status,
        DraftStatus::Draft,
        "must preserve draft on prefill failure"
    );
    assert!(saved.draft_text.contains("offline bridge"));
    let prefill_fail_toast = rt2
        .state
        .toasts
        .entries()
        .iter()
        .find(|e| e.options.open_composer_for_job.is_some())
        .expect("expected Open in Composer fallback toast");
    assert_eq!(
        prefill_fail_toast.options.open_composer_for_job,
        Some((2, Some(saved.id)))
    );
    let _ = rt2.state.secrets.delete_gemini_api_key();
}

#[test]
fn privacy_dialog_and_already_applied_confirm_gate_ai_prefill() {
    let mut s = demo_state();
    s.all_drafts.clear();
    let job2 = s.jobs.iter_mut().find(|j| j.id == 2).unwrap();
    job2.is_applied = true;
    s.ai_settings.drafting.mode = ExecutionMode::DirectApi;
    s.ai_settings.gemini_privacy_confirmed = false;
    s.secrets
        .store_gemini_api_key("test-only-dummy-key")
        .unwrap();
    s.ai_http_transport = Some(ScriptedHttp::new(Duration::ZERO, |_| {
        (200, gemini_ok_body("Confirmed!"))
    }));
    s.prefill_transport = Some(ScriptedPrefillTransport::ok());
    s.selected_job_id = Some(2);

    let mut rt = Runtime::new(s, view, (1280.0, 800.0), Env::default());
    rt.poll = Some(poll);
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }

    // 1. Already-applied confirmation dialog intercepts before privacy dialog or AI call.
    rt.update(|st, _| st.trigger_ai_prefill(2));
    assert!(rt.state.prefill_already_applied.is_some());
    assert!(!rt.state.gemini_privacy_dialog_open);

    // Confirming already-applied opens Gemini privacy dialog (since unconfirmed).
    tap(&mut rt, "prefill-already-applied-confirm");
    assert!(rt.state.gemini_privacy_dialog_open);
    assert_eq!(rt.state.pending_ai_prefill, Some(2));

    // Canceling clears pending_ai_prefill without running anything.
    tap(&mut rt, "gemini-privacy-cancel");
    assert!(!rt.state.gemini_privacy_dialog_open);
    assert_eq!(rt.state.pending_ai_prefill, None);
    assert!(rt.state.ai_prefill_in_flight.is_empty());

    // Confirming runs AI prefill (and note `A` shortcut works on unapplied jobs too).
    rt.update(|st, _| {
        st.jobs.iter_mut().find(|j| j.id == 2).unwrap().is_applied = false;
        st.default_apply_action = ApplyAction::AiGenerateAndPrefill;
        assert!(handle_shortcut_key(
            st,
            &KeyEvent {
                key: Key::Text("a".into()),
                mods: Mods::default(),
            }
        ));
    });
    assert!(rt.state.gemini_privacy_dialog_open);
    assert_eq!(rt.state.pending_ai_prefill, Some(2));
    let _ = rt.state.secrets.delete_gemini_api_key();
}

#[test]
fn open_from_notification_to_ai_prefill_loads_job_from_store_and_triggers_workflow() {
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let sj = radar_core::ServerJob {
        seq_id: 1,
        job: radar_core::ScrapedJob {
            platform: Platform::Mostaql,
            external_id: "16501".into(),
            title: "Build Rust API".into(),
            description: "Need Rust backend service".into(),
            url: "https://mostaql.com/project/16501".into(),
            budget_min: Some(400.0),
            budget_max: Some(800.0),
            currency: Some("USD".into()),
            budget_raw: Some("$400 - $800".into()),
            category: Some("برمجة، تطوير المواقع والتطبيقات".into()),
            skills: vec!["Rust".into()],
            offers_count: Some(2),
            offers_count_is_lower_bound: false,
            project_type: Some(ProjectType::Fixed),
            renew_every: None,
            renew_raw: None,
            duration_raw: Some("10 أيام".into()),
            duration_days: Some(10),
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
            posted_at: Some(chrono::Utc::now()),
            posted_raw: None,
            scraped_at: chrono::Utc::now(),
        },
        detail_status: radar_core::DetailFetchStatus::Ready,
        detail_fetched_at: None,
        detail_last_attempt_at: None,
        detail_error: None,
    };
    let (saved_job, _) = store
        .upsert_server_job(
            &sj,
            radar_core::JobSource::Server,
            &[],
            radar_core::NotificationState::Dispatched,
        )
        .unwrap();
    store
        .create_apply_rule(&ApplyRule {
            name: "Notify AI Rule".into(),
            enabled: true,
            platforms: vec![Platform::Mostaql],
            include_keywords: vec!["rust".into()],
            include_mode: KeywordMode::Any,
            apply_action: Some(ApplyAction::AiGenerateAndPrefill),
            ..ApplyRule::default()
        })
        .unwrap();

    let mut s = AppState::empty();
    s.jobs = vec![saved_job.clone()];
    s.apply_rules = store.list_apply_rules().unwrap();
    s.ai_settings.drafting.mode = ExecutionMode::WebBridge;
    let bridge = ScriptedBridge::new(Duration::ZERO, |_, _| BridgeDispatchResult::Completed {
        request_id: "req-notif".into(),
        output: "Generated from notification action.".into(),
        tab_url: None,
    });
    let prefill = ScriptedPrefillTransport::ok();
    s.bridge_dispatch = Some(bridge.clone());
    s.prefill_transport = Some(prefill.clone());

    let needs_window = s.open_from_notification_to_ai_prefill("mostaql:16501", false);
    assert!(!needs_window);
    assert_eq!(bridge.calls().len(), 1);
    assert_eq!(prefill.calls().len(), 1);
    assert!(
        prefill.calls()[0]
            .proposal_text
            .contains("notification action")
    );
    assert_eq!(s.all_drafts.len(), 1);
    assert_eq!(s.all_drafts[0].job_id, Some(saved_job.id));
    assert_eq!(s.all_drafts[0].status, DraftStatus::Prefilled);
}

#[test]
fn ai_prefill_auto_submit_passes_clean_blocks_preamble_and_aborts_on_generation_error() {
    use radar_core::{
        AUTO_SUBMIT_ACTION_BLOCKED_ABORTED, AUTO_SUBMIT_ACTION_BLOCKED_PREFILLED,
        AUTO_SUBMIT_ACTION_SUBMITTED, AutoSubmitMode, ProposalSyncState,
    };

    let make_state = |output: Result<&'static str, &'static str>, submit_ok: bool| {
        let mut s = demo_state();
        s.all_drafts.clear();
        s.apply_policy.global_paused = false;
        s.apply_policy.auto_submit_mode = AutoSubmitMode::DefaultOn;
        s.apply_policy.auto_submit_min_score = None;
        s.apply_policy.credit_floor = 0;
        s.apply_policy.quota_stale_hours = 0;
        s.platform_preferences
            .iter_mut()
            .find(|p| p.platform == Platform::Mostaql)
            .unwrap()
            .auto_submit_enabled = true;
        let now = chrono::Utc::now();
        s.proposal_sync_states.insert(
            Platform::Mostaql,
            ProposalSyncState {
                platform: Platform::Mostaql,
                auth_status: radar_core::ProposalSyncAuthStatus::Ok,
                last_attempted_at: Some(now),
                last_synced_at: Some(now),
                last_error: None,
                available_bids: Some(12),
                active_projects_count: None,
                total_bids_count: None,
                waiting_bids_count: None,
                max_bids_limit: None,
                active_projects_is_manual: false,
                quota_fetched_at: Some(now),
                quota_warning: None,
            },
        );
        s.default_apply_action = ApplyAction::AiGenerateAndPrefill;
        s.ai_settings.drafting.mode = ExecutionMode::WebBridge;
        let job_id = s
            .jobs
            .iter()
            .find(|j| j.job.platform == Platform::Mostaql && !j.is_applied)
            .unwrap()
            .id;
        s.selected_job_id = Some(job_id);
        let output_owned = output.map(str::to_string).map_err(str::to_string);
        let bridge = ScriptedBridge::new(Duration::ZERO, move |_, _| match &output_owned {
            Ok(txt) => BridgeDispatchResult::Completed {
                request_id: "ai-as".into(),
                output: txt.clone(),
                tab_url: None,
            },
            Err(err) => BridgeDispatchResult::Failed {
                status: radar_core::AiGenerateStatus::ExtractionFailed,
                reason: err.clone(),
                tab_url: None,
            },
        });
        let prefill = ScriptedPrefillTransport::with_fn(move |req| {
            if submit_ok {
                AutofillDispatchOutcome::Submitted {
                    request_id: req.request_id.clone(),
                    tab_url: Some(req.job_url.clone()),
                    form_limits: None,
                }
            } else {
                AutofillDispatchOutcome::Prefilled {
                    request_id: req.request_id.clone(),
                    tab_url: Some(req.job_url.clone()),
                    form_limits: None,
                }
            }
        });
        s.bridge_dispatch = Some(bridge);
        s.prefill_transport = Some(prefill.clone());
        (s, job_id, prefill)
    };

    // 1. Clean AI proposal -> submit=true, job marked applied, audited submitted.
    {
        let (mut s, job_id, prefill) = make_state(
            Ok(
                "I built multiple production Rust APIs with SQLite and Tokio. I can deliver this milestone cleanly with tests.",
            ),
            true,
        );
        s.trigger_apply(job_id);
        assert_eq!(prefill.submit_flags(), vec![true]);
        assert!(s.jobs.iter().find(|j| j.id == job_id).unwrap().is_applied);
        assert_eq!(
            s.auto_submit_audit_log[0].action_taken,
            AUTO_SUBMIT_ACTION_SUBMITTED
        );
    }

    // 2. Preamble leak / code fence -> submit=false (prefilled), NOT applied, audited blocked_prefilled.
    {
        let (mut s, job_id, prefill) = make_state(
            Ok(
                "Sure, here is your proposal:\n```md\nI can build this Rust API cleanly with full tests.\n```",
            ),
            false,
        );
        s.trigger_apply(job_id);
        assert_eq!(prefill.submit_flags(), vec![false]);
        assert!(!s.jobs.iter().find(|j| j.id == job_id).unwrap().is_applied);
        assert_eq!(
            s.auto_submit_audit_log[0].action_taken,
            AUTO_SUBMIT_ACTION_BLOCKED_PREFILLED
        );
    }

    // 3. Generation error -> no dispatch, audited blocked_aborted.
    {
        let (mut s, job_id, prefill) = make_state(Err("rate limit"), false);
        s.trigger_apply(job_id);
        assert!(prefill.calls().is_empty());
        assert_eq!(
            s.auto_submit_audit_log[0].action_taken,
            AUTO_SUBMIT_ACTION_BLOCKED_ABORTED
        );
    }

    // 4. Manual menu `trigger_ai_prefill` stays prefill-only (submit=false).
    {
        let (mut s, job_id, prefill) = make_state(
            Ok(
                "I built multiple production Rust APIs with SQLite and Tokio. I can deliver this milestone cleanly with tests.",
            ),
            false,
        );
        s.trigger_ai_prefill(job_id);
        assert_eq!(prefill.submit_flags(), vec![false]);
    }
}

use chrono::{Duration, Utc};
use radar_core::{
    BoxFuture, ClientMetrics, DetailFetchMeta, DetailFetchStatus, DraftStatus, ExecutionMode,
    HttpRequest, HttpResponse, HttpTransport, JobSource, MetricValue, NotificationState,
    NotificationTraySink, PersonaFields, PersonaLanguage, Platform, PrefillPricingConfig,
    PrefillRequest, ProposalDraft, ScrapedJob, SettingsImportMode, SystemClock, TransportError,
};
use radar_desktop::ui::assistant_prefill::AssistantPrefillStage;
use radar_desktop::ui::state::{AppState, SettingsTab};
use radar_desktop::ui::{handle_shortcut_key, view};
use radar_desktop::{
    AutofillDispatchOutcome, DesktopEngine, MemoryClipboard, PrefillTransportPort,
    RecordingUrlLauncher, SecretStore,
};
use radar_storage::DesktopStore;
use rune::{Env, Key, KeyEvent, Mods, Runtime, TextEdit};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tempfile::tempdir;
use tokio::sync::Notify;

struct MockGeminiTransport {
    calls: AtomicUsize,
    seen_requests: Mutex<Vec<HttpRequest>>,
    status: u16,
    body: String,
    gate: Option<(Arc<Notify>, Arc<Notify>)>,
}

impl MockGeminiTransport {
    fn ok(reply_text: &str) -> Self {
        let body = serde_json::json!({
            "candidates": [{
                "finishReason": "STOP",
                "content": { "parts": [{ "text": reply_text }] }
            }]
        })
        .to_string();
        Self {
            calls: AtomicUsize::new(0),
            seen_requests: Mutex::new(Vec::new()),
            status: 200,
            body,
            gate: None,
        }
    }

    fn http_error(status: u16, msg: &str) -> Self {
        let body = serde_json::json!({ "error": { "message": msg } }).to_string();
        Self {
            calls: AtomicUsize::new(0),
            seen_requests: Mutex::new(Vec::new()),
            status,
            body,
            gate: None,
        }
    }

    fn gated(reply_text: &str, entered: Arc<Notify>, release: Arc<Notify>) -> Self {
        let mut s = Self::ok(reply_text);
        s.gate = Some((entered, release));
        s
    }

    fn call_count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn requests(&self) -> Vec<HttpRequest> {
        self.seen_requests.lock().unwrap().clone()
    }
}

impl HttpTransport for MockGeminiTransport {
    fn get(&self, _req: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
        Box::pin(async { Err(TransportError::Network("unexpected GET".into())) })
    }

    fn post(&self, req: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let url = req.url.clone();
        self.seen_requests.lock().unwrap().push(req);
        let status = self.status;
        let body = self.body.clone();
        let gate = self.gate.clone();
        Box::pin(async move {
            if let Some((entered, release)) = gate {
                entered.notify_waiters();
                release.notified().await;
            }
            Ok(HttpResponse {
                status,
                url,
                body,
                headers: BTreeMap::new(),
            })
        })
    }
}

struct MockPrefillTransport {
    next: Mutex<AutofillDispatchOutcome>,
    seen: Mutex<Vec<PrefillRequest>>,
}

impl MockPrefillTransport {
    fn new(outcome: AutofillDispatchOutcome) -> Self {
        Self {
            next: Mutex::new(outcome),
            seen: Mutex::new(Vec::new()),
        }
    }

    fn set_next(&self, outcome: AutofillDispatchOutcome) {
        *self.next.lock().unwrap() = outcome;
    }

    fn calls(&self) -> Vec<PrefillRequest> {
        self.seen.lock().unwrap().clone()
    }
}

impl PrefillTransportPort for MockPrefillTransport {
    fn is_connected(&self) -> bool {
        true
    }

    fn dispatch_autofill(&self, req: &PrefillRequest) -> AutofillDispatchOutcome {
        self.seen.lock().unwrap().push(req.clone());
        let mut out = self.next.lock().unwrap().clone();
        match &mut out {
            AutofillDispatchOutcome::Prefilled { request_id, .. }
            | AutofillDispatchOutcome::Partial { request_id, .. }
            | AutofillDispatchOutcome::Disconnected { request_id, .. }
            | AutofillDispatchOutcome::Expired { request_id, .. }
            | AutofillDispatchOutcome::Rejected { request_id, .. } => {
                *request_id = req.request_id.clone();
            }
        }
        out
    }
}

fn make_job(ext_id: &str, title: &str, desc: &str, metrics: Option<ClientMetrics>) -> ScrapedJob {
    let now = Utc::now();
    ScrapedJob {
        platform: Platform::Mostaql,
        external_id: ext_id.to_string(),
        title: title.to_string(),
        description: desc.to_string(),
        url: format!("https://mostaql.com/project/{ext_id}-test"),
        budget_min: Some(200.0),
        budget_max: Some(600.0),
        currency: Some("USD".to_string()),
        budget_raw: Some("$200 - $600".to_string()),
        category: Some("برمجة".to_string()),
        skills: vec!["Rust".to_string()],
        offers_count: Some(2),
        project_type: None,
        renew_every: None,
        renew_raw: None,
        duration_raw: Some("10 أيام".to_string()),
        duration_days: Some(10),
        project_status: None,
        client_metrics_json: metrics.and_then(|m| m.to_json_if_non_empty()),
        posted_at: Some(now - Duration::minutes(10)),
        posted_raw: Some("10 min ago".to_string()),
        scraped_at: now,
    }
}

struct TestHarness {
    _dir: tempfile::TempDir,
    rt: tokio::runtime::Runtime,
    store: DesktopStore,
    state: AppState,
    prefill: Arc<MockPrefillTransport>,
}

struct NoopTraySink;

impl NotificationTraySink for NoopTraySink {
    fn notify_job(
        &self,
        _job: &radar_core::ScrapedJob,
        _matched_profiles: &[String],
    ) -> Result<(), String> {
        Ok(())
    }

    fn notify_job_summary(&self, _platform: Platform, _count: usize) -> Result<(), String> {
        Ok(())
    }

    fn notify_health_warning(&self, _warning: &radar_core::HealthWarning) -> Result<(), String> {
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

    fn set_unread_badge(&self, _unread_count: u32) {}
}

fn setup_harness(
    llm: Arc<MockGeminiTransport>,
    prefill_outcome: AutofillDispatchOutcome,
) -> TestHarness {
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let engine = DesktopEngine::new(
        store.clone(),
        llm.clone(),
        Arc::new(SystemClock),
        Arc::new(NoopTraySink),
    );
    let mut state = AppState::from_engine(engine, rt.handle().clone(), true);
    state.secrets = SecretStore::in_memory();
    state.secrets.store_gemini_api_key("test-key-1").unwrap();
    state.ai_settings.default_execution_mode = ExecutionMode::DirectApi;
    state.ai_settings.gemini_model_id = "gemini-helium".to_string();
    state.gemini_model_input = TextEdit::new("gemini-helium");
    state.ai_settings.gemini_privacy_confirmed = true;
    state.store_prefill_settings_for_test(PrefillPricingConfig {
        price_position_pct: 50,
        extra_days: 2,
    });
    state
        .engine
        .as_ref()
        .unwrap()
        .store
        .update_ai_settings_and_invalidate_consent(
            &state.ai_settings,
            state.secrets.read_gemini_key_revision(),
        )
        .unwrap();
    state.ai_http_transport = Some(llm);
    let prefill = Arc::new(MockPrefillTransport::new(prefill_outcome));
    state.prefill_transport = Some(prefill.clone());
    state.clipboard = Arc::new(MemoryClipboard::new(""));
    state.url_launcher = Arc::new(RecordingUrlLauncher::default());
    state.reload_ai_from_store();
    TestHarness {
        _dir: dir,
        rt,
        store,
        state,
        prefill,
    }
}

trait PrefillTestExt {
    fn store_prefill_settings_for_test(&mut self, cfg: PrefillPricingConfig);
}

impl PrefillTestExt for AppState {
    fn store_prefill_settings_for_test(&mut self, cfg: PrefillPricingConfig) {
        self.prefill_settings = cfg;
        if let Some(eng) = &self.engine {
            eng.store.set_prefill_settings(cfg).unwrap();
        }
    }
}

fn insert_job(store: &DesktopStore, job: &ScrapedJob) -> i64 {
    store
        .insert_incoming_job_with_detail(
            job,
            JobSource::Server,
            None,
            &[],
            NotificationState::Dispatched,
            &DetailFetchMeta {
                status: DetailFetchStatus::Ready,
                fetched_at: Some(Utc::now()),
                last_attempt_at: None,
                error: None,
            },
        )
        .unwrap()
        .unwrap()
        .id
}

fn pump_until_drained(h: &mut TestHarness) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        let a = h.state.drain_assistant_async_results();
        let p = h.state.drain_prefill_async_results();
        if !a && !p && h.state.assistant_in_flight.is_empty() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("timed out waiting for assistant async results");
}

fn all_text<S: 'static>(rt: &Runtime<S>) -> String {
    let mut parts = Vec::new();
    for e in rt.elements() {
        if e.exiting {
            continue;
        }
        if let Some(t) = &e.text {
            parts.push(t.as_str().to_string());
        }
        if let Some(l) = &e.label {
            parts.push(l.as_str().to_string());
        }
    }
    parts.join(" ")
}

fn tap<S: 'static>(rt: &mut Runtime<S>, key: &str) {
    let (x, y) = rt
        .find(key)
        .unwrap_or_else(|| panic!("missing element with key '{key}'"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }
}

#[test]
fn standing_consent_clears_on_secret_key_replace_delete_and_settings_changes() {
    let llm = Arc::new(MockGeminiTransport::ok("Generated proposal."));
    let mut h = setup_harness(
        llm,
        AutofillDispatchOutcome::Prefilled {
            request_id: String::new(),
            tab_url: None,
        },
    );

    assert!(!h.state.is_active_standing_consent_valid());
    let rev0 = h.state.secrets.read_gemini_key_revision();
    assert!(rev0 >= 1);

    h.state.enable_standing_consent_now();
    assert!(h.state.is_active_standing_consent_valid());

    // Replacing key via AppState bumps SecretStore key_revision and clears consent.
    h.state.gemini_key_input = TextEdit::new("test-key-2");
    h.state.request_save_gemini_api_key();
    assert!(h.state.secrets.read_gemini_key_revision() > rev0);
    assert!(!h.state.is_active_standing_consent_valid());
    assert!(!h.store.get_ai_standing_consent().unwrap().enabled);

    // Re-enable, then delete key -> clears consent.
    h.state.enable_standing_consent_now();
    assert!(h.state.is_active_standing_consent_valid());
    h.state.delete_gemini_api_key();
    assert!(!h.state.is_active_standing_consent_valid());
    assert!(!h.store.get_ai_standing_consent().unwrap().enabled);

    // Re-save key, enable consent, then reject invalid custom base URL without clearing valid config.
    h.state.gemini_key_input = TextEdit::new("test-key-3");
    h.state.request_save_gemini_api_key();
    h.state.enable_standing_consent_now();
    h.state.gemini_base_url_input = TextEdit::new("http://remote.example.com");
    h.state.save_ai_settings_inputs();
    assert!(h.state.gemini_base_url_error.is_some());
    assert!(h.state.is_active_standing_consent_valid());

    // Changing custom base URL to a valid HTTPS proxy clears consent.
    h.state.gemini_base_url_input = TextEdit::new("https://proxy.example.com/gemini");
    h.state.save_ai_settings_inputs();
    assert!(h.state.gemini_base_url_error.is_none());
    assert!(!h.state.is_active_standing_consent_valid());
    assert!(!h.store.get_ai_standing_consent().unwrap().enabled);

    // Changing model clears consent.
    h.state.enable_standing_consent_now();
    h.state.gemini_model_input = TextEdit::new("gemini-2.5-pro");
    h.state.save_ai_settings_inputs();
    assert!(!h.state.is_active_standing_consent_valid());

    // Changing provider clears consent.
    h.state.enable_standing_consent_now();
    h.state.ai_settings.default_execution_mode = ExecutionMode::WebBridge;
    h.state.save_ai_settings_inputs();
    assert!(!h.state.is_active_standing_consent_valid());

    // Settings import forces consent off.
    h.state.enable_standing_consent_now();
    assert!(h.state.is_active_standing_consent_valid());
    let export = h.store.export_settings().unwrap();
    h.store
        .import_settings(&export, SettingsImportMode::Merge)
        .unwrap();
    h.state.reload_ai_from_store();
    assert!(!h.state.is_active_standing_consent_valid());
}

#[test]
fn draft_reuse_makes_zero_llm_calls_shows_provenance_and_sends_32_numbers() {
    let llm = Arc::new(MockGeminiTransport::ok("Should never be called."));
    let mut h = setup_harness(
        llm.clone(),
        AutofillDispatchOutcome::Prefilled {
            request_id: String::new(),
            tab_url: None,
        },
    );
    let job_id = insert_job(
        &h.store,
        &make_job("9001", "Rust CLI tool", "Build fast CLI tool", None),
    );
    let now = Utc::now();
    h.store
        .create_draft(&ProposalDraft {
            id: 0,
            job_id: Some(job_id),
            platform: Platform::Mostaql,
            external_job_id: Some("9001".to_string()),
            system_prompt_id: None,
            template_id: None,
            prompt_template_id: None,
            draft_text: "Existing saved draft body ready for prefill.".to_string(),
            model_name: Some("gemini-helium".to_string()),
            execution_mode: Some(ExecutionMode::DirectApi),
            provider: Some("gemini".to_string()),
            prompt_snapshot: None,
            suggested_bid: None,
            suggested_days: None,
            currency: Some("USD".to_string()),
            request_id: None,
            error_reason: None,
            expires_at: None,
            user_edited: false,
            style_example_ids: Vec::new(),
            linter_flags: Vec::new(),
            persona_id: None,
            persona_name: Some("Systems Architect".to_string()),
            status: DraftStatus::Draft,
            created_at: now - Duration::minutes(15),
            updated_at: now - Duration::minutes(15),
        })
        .unwrap();
    h.state.reload_from_store_immediate();
    h.state.reload_ai_from_store();
    h.state.selected_job_id = Some(job_id);

    // Headless UI renders provenance line and Regenerate button while saved draft exists.
    let mut rt = Runtime::new(h.state, view, (960.0, 620.0), Env::default());
    rt.frame(1.0 / 60.0);
    let rendered = all_text(&rt);
    assert!(
        rendered.contains("Draft from Systems Architect"),
        "missing provenance in UI text: {rendered}"
    );
    assert!(rt.find("assistant-regenerate-btn").is_some());
    assert!(rt.find("assistant-reuse-prefill-btn").is_some());
    h.state = rt.state;

    // Trigger with standing consent OFF — draft reuse still runs with zero LLM calls.
    h.state.trigger_prefill_with_assistant(job_id, false);
    pump_until_drained(&mut h);

    assert_eq!(llm.call_count(), 0);
    let calls = h.prefill.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(
        calls[0].proposal_text,
        "Existing saved draft body ready for prefill."
    );
    // #32 pricing: min=200, max=600, pct=50 => 400; duration=10, extra=2 => 12.
    assert_eq!(calls[0].amount, Some(400.0));
    assert_eq!(calls[0].delivery_days, Some(12));
    assert!(h.state.assistant_in_flight.is_empty());
}

#[test]
fn regenerate_without_standing_consent_opens_composer_with_preview_reason() {
    let llm = Arc::new(MockGeminiTransport::ok("Should never be called."));
    let mut h = setup_harness(
        llm.clone(),
        AutofillDispatchOutcome::Prefilled {
            request_id: String::new(),
            tab_url: None,
        },
    );
    let job_id = insert_job(
        &h.store,
        &make_job("9002", "API integration", "Connect REST endpoints", None),
    );
    h.state.reload_from_store_immediate();
    h.state.reload_ai_from_store();
    h.state.selected_job_id = Some(job_id);

    // Standing consent is OFF -> explicit Regenerate opens Propose composer explaining why.
    h.state.trigger_prefill_with_assistant(job_id, true);
    assert_eq!(llm.call_count(), 0);
    let comp = h.state.composer.as_ref().expect("composer must open");
    assert!(comp.preview_required_reason.is_some());
}

#[test]
fn hard_gate_pause_defaults_focus_to_cancel_and_override_is_single_call_only() {
    let llm = Arc::new(MockGeminiTransport::ok(
        "Tailored Rust proposal after one-call override.",
    ));
    let mut h = setup_harness(
        llm.clone(),
        AutofillDispatchOutcome::Prefilled {
            request_id: String::new(),
            tab_url: None,
        },
    );
    // Add a hard exclusion and enable standing consent.
    let mut fp = h.store.get_freelancer_profile().unwrap();
    fp.hard_exclusions = vec!["wordpress".to_string()];
    h.store.save_freelancer_profile(&fp, Utc::now()).unwrap();
    h.state.reload_ai_from_store();

    // Add a second non-default persona and select it as in-session override.
    let alt = h
        .store
        .create_persona(&PersonaFields {
            name: "WP Rescue Specialist".to_string(),
            experience: "10 years Rust".to_string(),
            portfolio: "https://example.com".to_string(),
            tone: "direct".to_string(),
            language: PersonaLanguage::En,
            is_default: false,
        })
        .unwrap();
    h.state.reload_ai_from_store();
    h.state.active_persona_override_id = Some(alt.id.clone());
    h.state.enable_standing_consent_now();

    let job1 = insert_job(
        &h.store,
        &make_job("9010", "WordPress migration", "Move off wordpress", None),
    );
    let job2 = insert_job(
        &h.store,
        &make_job("9011", "Second WordPress fix", "Debug wordpress", None),
    );
    h.state.reload_from_store_immediate();
    h.state.reload_ai_from_store();

    // Even with standing consent valid, hard gate MUST pause.
    h.state.trigger_prefill_with_assistant(job1, false);
    assert!(h.state.assistant_hard_gate_dialog.is_some());
    assert_eq!(llm.call_count(), 0);
    assert!(h.state.should_block_single_key_shortcuts());

    // Headless UI verifies Cancel has default initial focus and Enter cancels safely.
    let mut rt = Runtime::new(h.state, view, (1120.0, 740.0), Env::default());
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);
    let cancel_focused = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("assistant-hard-gate-cancel"))
        .expect("Cancel button missing")
        .focused;
    assert!(
        cancel_focused,
        "Cancel must receive default initial focus in hard-gate dialog"
    );
    // Single-key shortcuts are blocked while dialog is open.
    assert!(!handle_shortcut_key(
        &mut rt.state,
        &KeyEvent {
            key: Key::Text("j".into()),
            mods: Mods::default(),
        }
    ));
    // Pressing Enter activates focused Cancel (0 LLM calls).
    rt.key(KeyEvent {
        key: Key::Enter,
        mods: Mods::default(),
    });
    for _ in 0..20 {
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.state.assistant_hard_gate_dialog.is_none());
    assert_eq!(llm.call_count(), 0);

    // Re-trigger and click Generate anyway on a fresh Runtime.
    h.state = rt.state;
    h.state.trigger_prefill_with_assistant(job1, false);
    assert!(h.state.assistant_hard_gate_dialog.is_some());
    let mut rt2 = Runtime::new(h.state, view, (1120.0, 740.0), Env::default());
    rt2.frame(1.0 / 60.0);
    rt2.frame(1.0 / 60.0);
    tap(&mut rt2, "assistant-hard-gate-confirm");
    h.state = rt2.state;
    pump_until_drained(&mut h);

    assert_eq!(llm.call_count(), 1);
    let saved_drafts = h.store.list_drafts().unwrap();
    let d = saved_drafts
        .iter()
        .find(|d| d.job_id == Some(job1))
        .expect("draft persisted");
    assert_eq!(d.provider.as_deref(), Some("gemini"));
    assert_eq!(d.model_name.as_deref(), Some("gemini-helium"));
    assert_eq!(d.persona_name.as_deref(), Some("WP Rescue Specialist"));
    assert_eq!(h.prefill.calls().len(), 1);
    assert_eq!(h.prefill.calls()[0].amount, Some(400.0));
    assert_eq!(h.prefill.calls()[0].delivery_days, Some(12));

    // Next failing job MUST still pause (one-call override does not disable hard gates globally).
    h.state.trigger_prefill_with_assistant(job2, false);
    assert!(h.state.assistant_hard_gate_dialog.is_some());
    assert_eq!(llm.call_count(), 1);
}

#[test]
fn missing_optional_client_metrics_follow_three_state_toggles() {
    let llm = Arc::new(MockGeminiTransport::ok("Proposal for new client."));
    let mut h = setup_harness(
        llm.clone(),
        AutofillDispatchOutcome::Prefilled {
            request_id: String::new(),
            tab_url: None,
        },
    );
    h.state.enable_standing_consent_now();

    let metrics = ClientMetrics {
        hiring_rate: MetricValue::NotCalculated,
        open_projects: MetricValue::Missing,
        ..ClientMetrics::default()
    };
    let job_id = insert_job(
        &h.store,
        &make_job(
            "9020",
            "New client job",
            "Clean Rust project",
            Some(metrics),
        ),
    );
    h.state.reload_from_store_immediate();
    h.state.reload_ai_from_store();

    // Default policy allows NotCalculated and Missing -> proceeds without hard-gate pause.
    h.state.trigger_prefill_with_assistant(job_id, false);
    assert!(h.state.assistant_hard_gate_dialog.is_none());
    pump_until_drained(&mut h);
    assert_eq!(llm.call_count(), 1);

    // Flipping allow_new_client_metrics to false pauses on NotCalculated.
    let mut pol = h.store.get_apply_policy().unwrap();
    pol.allow_new_client_metrics = false;
    h.store.save_apply_policy(&pol, Utc::now()).unwrap();
    h.state.reload_ai_from_store();
    h.state.trigger_prefill_with_assistant(job_id, true);
    assert!(h.state.assistant_hard_gate_dialog.is_some());
    assert_eq!(llm.call_count(), 1);
}

#[test]
fn user_edited_draft_reuse_shows_explicit_override_warning_on_hard_gate_failure() {
    let llm = Arc::new(MockGeminiTransport::ok("Should not run."));
    let mut h = setup_harness(
        llm.clone(),
        AutofillDispatchOutcome::Prefilled {
            request_id: String::new(),
            tab_url: None,
        },
    );
    let mut fp = h.store.get_freelancer_profile().unwrap();
    fp.hard_exclusions = vec!["wix".to_string()];
    h.store.save_freelancer_profile(&fp, Utc::now()).unwrap();
    let job_id = insert_job(
        &h.store,
        &make_job("9025", "Wix rebuild", "Replace wix site", None),
    );
    let now = Utc::now();
    h.store
        .create_draft(&ProposalDraft {
            id: 0,
            job_id: Some(job_id),
            platform: Platform::Mostaql,
            external_job_id: Some("9025".to_string()),
            system_prompt_id: None,
            template_id: None,
            prompt_template_id: None,
            draft_text: "User-written draft text.".to_string(),
            model_name: None,
            execution_mode: Some(ExecutionMode::DirectApi),
            provider: None,
            prompt_snapshot: None,
            suggested_bid: None,
            suggested_days: None,
            currency: Some("USD".to_string()),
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
    h.state.reload_from_store_immediate();
    h.state.reload_ai_from_store();

    h.state.trigger_prefill_with_assistant(job_id, false);
    assert!(h.state.assistant_hard_gate_dialog.is_some());
    assert!(
        h.state
            .assistant_hard_gate_dialog
            .as_ref()
            .unwrap()
            .is_user_written()
    );
    let mut rt = Runtime::new(h.state, view, (1120.0, 740.0), Env::default());
    rt.frame(1.0 / 60.0);
    assert!(rt.find("assistant-hard-gate-user-draft-warning").is_some());
    assert_eq!(llm.call_count(), 0);
}

#[test]
fn concurrency_lock_blocks_double_click_and_releases_on_completion() {
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let llm = Arc::new(MockGeminiTransport::gated(
        "Single generated draft.",
        entered.clone(),
        release.clone(),
    ));
    let mut h = setup_harness(
        llm.clone(),
        AutofillDispatchOutcome::Prefilled {
            request_id: String::new(),
            tab_url: None,
        },
    );
    h.state.enable_standing_consent_now();
    let job_id = insert_job(
        &h.store,
        &make_job("9030", "Concurrent job", "Async Rust work", None),
    );
    h.state.reload_from_store_immediate();
    h.state.reload_ai_from_store();

    // First click acquires per-job lock synchronously.
    h.state.trigger_prefill_with_assistant(job_id, false);
    assert_eq!(
        h.state.assistant_in_flight.get(&job_id).copied(),
        Some(AssistantPrefillStage::Generating)
    );
    // Second rapid click is rejected immediately.
    h.state.trigger_prefill_with_assistant(job_id, false);
    h.rt.block_on(async {
        tokio::time::timeout(std::time::Duration::from_secs(2), entered.notified())
            .await
            .unwrap();
    });
    assert_eq!(llm.call_count(), 1);
    release.notify_waiters();
    pump_until_drained(&mut h);
    assert_eq!(llm.call_count(), 1);
    assert!(h.state.assistant_in_flight.is_empty());
}

#[test]
fn provider_failure_performs_zero_retries_and_releases_lock() {
    let llm = Arc::new(MockGeminiTransport::http_error(500, "Upstream down"));
    let mut h = setup_harness(
        llm.clone(),
        AutofillDispatchOutcome::Prefilled {
            request_id: String::new(),
            tab_url: None,
        },
    );
    h.state.enable_standing_consent_now();
    let job_id = insert_job(
        &h.store,
        &make_job("9040", "Failing LLM job", "Test zero retry", None),
    );
    h.state.reload_from_store_immediate();
    h.state.reload_ai_from_store();

    h.state.trigger_prefill_with_assistant(job_id, false);
    pump_until_drained(&mut h);

    assert_eq!(llm.call_count(), 1, "must perform zero automatic retries");
    assert!(h.state.assistant_in_flight.is_empty());
    assert!(h.store.list_drafts().unwrap().is_empty());
}

#[test]
fn prefill_failure_preserves_saved_draft_and_retry_uses_zero_llm_calls() {
    let llm = Arc::new(MockGeminiTransport::ok(
        "Paid draft that must never be lost on prefill failure.",
    ));
    let mut h = setup_harness(
        llm.clone(),
        AutofillDispatchOutcome::Disconnected {
            request_id: String::new(),
            reason: "Extension offline".to_string(),
        },
    );
    h.state.ai_settings.gemini_base_url = Some("https://proxy.example.com/gemini".to_string());
    h.state.gemini_base_url_input = TextEdit::new("https://proxy.example.com/gemini");
    h.state.save_ai_settings_inputs();
    h.state.enable_standing_consent_now();

    let job_id = insert_job(
        &h.store,
        &make_job("9050", "Prefill fail job", "Preserve draft test", None),
    );
    h.state.reload_from_store_immediate();
    h.state.reload_ai_from_store();
    h.state.selected_job_id = Some(job_id);

    h.state.trigger_prefill_with_assistant(job_id, false);
    pump_until_drained(&mut h);

    // Custom base URL was honored on the single Gemini HTTP request.
    assert_eq!(llm.call_count(), 1);
    assert!(
        llm.requests()[0]
            .url
            .starts_with("https://proxy.example.com/gemini/v1beta/models/")
    );

    // Lock released, draft kept in `Draft` status (NOT `Failed`!).
    assert!(h.state.assistant_in_flight.is_empty());
    let saved = h
        .store
        .list_drafts()
        .unwrap()
        .into_iter()
        .find(|d| d.job_id == Some(job_id))
        .expect("saved draft must survive prefill failure");
    assert_eq!(saved.status, DraftStatus::Draft);
    assert!(saved.draft_text.contains("must never be lost"));
    assert_eq!(saved.error_reason.as_deref(), Some("Extension offline"));
    assert!(h.state.assistant_prefill_error.is_some());

    // Headless UI shows error callout with Retry prefill and Copy & Open.
    let mut rt = Runtime::new(h.state, view, (1120.0, 740.0), Env::default());
    rt.frame(1.0 / 60.0);
    assert!(rt.find("assistant-prefill-error").is_some());
    assert!(rt.find("assistant-retry-prefill-btn").is_some());
    assert!(rt.find("assistant-copy-open-btn").is_some());

    // Reconnect mock transport and click Retry prefill -> 0 additional LLM calls!
    h.prefill.set_next(AutofillDispatchOutcome::Prefilled {
        request_id: String::new(),
        tab_url: None,
    });
    tap(&mut rt, "assistant-retry-prefill-btn");
    h.state = rt.state;
    pump_until_drained(&mut h);
    assert_eq!(llm.call_count(), 1);
    assert!(h.state.assistant_prefill_error.is_none());
    assert!(h.state.assistant_in_flight.is_empty());
}

#[test]
fn settings_drafting_disclosure_withdraw_and_storage_no_raw_table_names() {
    let mut s = AppState::empty();
    s.seed_demo_data();
    s.ai_settings.default_execution_mode = ExecutionMode::DirectApi;
    s.ai_settings.gemini_model_id = "gemini-helium".to_string();
    s.ai_settings.gemini_base_url = Some("https://proxy.example.com/gemini".to_string());
    s.gemini_base_url_input = TextEdit::new("https://proxy.example.com/gemini");
    s.open_settings(SettingsTab::Drafting);

    let mut rt = Runtime::new(s, view, (1120.0, 740.0), Env::default());
    rt.frame(1.0 / 60.0);
    let txt = all_text(&rt);
    assert!(txt.contains("Standing consent"));
    assert!(txt.contains("gemini-helium"));
    assert!(txt.contains("https://proxy.example.com/gemini"));
    assert!(rt.find("standing-consent-withdraw-btn").is_none());

    tap(&mut rt, "standing-consent-toggle");
    assert!(rt.state.is_active_standing_consent_valid());
    assert!(rt.find("standing-consent-withdraw-btn").is_some());

    tap(&mut rt, "standing-consent-withdraw-btn");
    assert!(!rt.state.is_active_standing_consent_valid());
    assert!(rt.find("standing-consent-withdraw-btn").is_none());

    // Settings -> Storage must not leak raw SQLite table names.
    rt.state.open_settings(SettingsTab::Storage);
    rt.frame(1.0 / 60.0);
    let storage_txt = all_text(&rt);
    for raw_table in [
        "ai_standing_consent",
        "proposal_sync_state",
        "prefill_settings",
        "freelancer_personas",
        "apply_audit_log",
        "jobs_fts",
    ] {
        assert!(
            !storage_txt.contains(raw_table),
            "Storage settings leaked raw table name '{raw_table}'"
        );
    }
}

#[test]
fn prefill_menu_includes_assistant_at_compact_960x620() {
    let mut s = AppState::empty();
    s.seed_demo_data();
    s.prefill_menu_open = true;
    let mut rt = Runtime::new(s, view, (960.0, 620.0), Env::default());
    rt.frame(1.0 / 60.0);
    assert!(rt.find("prefill-menu-assistant").is_some());
    assert!(rt.find("prefill-btn").is_some());
    assert!(rt.find("propose-btn").is_some());
}

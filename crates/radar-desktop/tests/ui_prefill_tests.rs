use radar_core::{
    AutofillFieldOutcome, AutofillFieldResult, AutofillStatus, DraftStatus, ExecutionMode,
    Platform, PrefillRequest,
};
use radar_desktop::bridge::{AutofillDispatchResult, map_autofill_dispatch_result};
use radar_desktop::ui::state::{AppState, SettingsTab};
use radar_desktop::ui::view;
use radar_desktop::{
    AutofillDispatchOutcome, MemoryClipboard, PrefillTransportPort, RecordingUrlLauncher,
};
use rune::{Env, Runtime};
use std::sync::{Arc, Mutex};

struct FakePrefillTransport {
    next: Mutex<AutofillDispatchOutcome>,
    seen: Mutex<Vec<PrefillRequest>>,
}

impl FakePrefillTransport {
    fn new(outcome: AutofillDispatchOutcome) -> Self {
        Self {
            next: Mutex::new(outcome),
            seen: Mutex::new(Vec::new()),
        }
    }

    fn calls(&self) -> Vec<PrefillRequest> {
        self.seen.lock().unwrap().clone()
    }
}

impl PrefillTransportPort for FakePrefillTransport {
    fn is_connected(&self) -> bool {
        true
    }

    fn dispatch_autofill(&self, req: &PrefillRequest, _submit: bool) -> AutofillDispatchOutcome {
        self.seen.lock().unwrap().push(req.clone());
        let mut out = self.next.lock().unwrap().clone();
        match &mut out {
            AutofillDispatchOutcome::Prefilled { request_id, .. }
            | AutofillDispatchOutcome::Submitted { request_id, .. }
            | AutofillDispatchOutcome::SubmitBlocked { request_id, .. }
            | AutofillDispatchOutcome::Partial { request_id, .. }
            | AutofillDispatchOutcome::AlreadyBid { request_id, .. }
            | AutofillDispatchOutcome::Disconnected { request_id, .. }
            | AutofillDispatchOutcome::Expired { request_id, .. }
            | AutofillDispatchOutcome::Rejected { request_id, .. } => {
                *request_id = req.request_id.clone();
            }
        }
        out
    }
}

fn demo_state() -> AppState {
    let mut s = AppState::empty();
    s.seed_demo_data();
    s.settings_open = false;
    s.filter_form_open = false;
    s.cmd_palette_open = false;
    s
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

fn all_text(rt: &Runtime<AppState>) -> String {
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

#[test]
fn prefill_button_enabled_at_960x620_including_kafiil() {
    let mut s = demo_state();
    let kafiil_id = s
        .jobs
        .iter()
        .find(|j| j.job.platform == Platform::Kafiil)
        .unwrap()
        .id;
    let mostaql_id = s
        .jobs
        .iter()
        .find(|j| j.job.platform == Platform::Mostaql)
        .unwrap()
        .id;
    s.selected_job_id = Some(mostaql_id);

    let mut rt = Runtime::new(s, view, (960.0, 620.0), Env::default());
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.find("apply-split").is_some());
    assert!(rt.find("apply-btn").is_some());
    assert!(rt.find("apply-menu-btn").is_some());

    // Switch to Kafiil on the same Runtime.
    rt.update(|st, _| st.selected_job_id = Some(kafiil_id));
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.find("apply-btn").is_some());
    assert!(
        rt.elements()
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some("apply-btn") && !e.disabled)
    );

    // Kafiil Prefill dispatches cleanly over the bridge and leaves is_applied unchanged.
    let mut dispatch_s = demo_state();
    let transport = Arc::new(FakePrefillTransport::new(
        AutofillDispatchOutcome::Prefilled {
            request_id: String::new(),
            tab_url: Some("https://kafiil.com/project/26920".into()),
            form_limits: None,
        },
    ));
    dispatch_s.prefill_transport = Some(transport.clone());
    let kafiil_job = dispatch_s
        .jobs
        .iter_mut()
        .find(|j| j.job.platform == Platform::Kafiil)
        .unwrap();
    kafiil_job.is_read = false;
    kafiil_job.is_applied = false;
    let kafiil_job_id = kafiil_job.id;

    dispatch_s.trigger_prefill_template(kafiil_job_id);
    let updated = dispatch_s
        .jobs
        .iter()
        .find(|j| j.id == kafiil_job_id)
        .unwrap();
    assert!(updated.is_read);
    assert!(!updated.is_applied);
    let calls = transport.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].platform, "kafiil");
    assert_eq!(calls[0].job_url, "https://kafiil.com/project/26920");
    let draft = dispatch_s
        .all_drafts
        .iter()
        .find(|d| {
            d.job_id == Some(kafiil_job_id) && d.execution_mode == Some(ExecutionMode::Prefill)
        })
        .unwrap();
    assert_eq!(draft.status, DraftStatus::Prefilled);
}

#[test]
fn valid_dispatch_marks_read_and_leaves_is_applied_unchanged() {
    let mut s = demo_state();
    let transport = Arc::new(FakePrefillTransport::new(
        AutofillDispatchOutcome::Prefilled {
            request_id: String::new(),
            tab_url: Some("https://mostaql.com/project/1293010-design".into()),
            form_limits: None,
        },
    ));
    s.prefill_transport = Some(transport.clone());

    let job = s
        .jobs
        .iter_mut()
        .find(|j| j.job.platform == Platform::Mostaql)
        .unwrap();
    job.is_read = false;
    job.is_applied = false;
    let job_id = job.id;

    s.trigger_prefill_template(job_id);
    let updated = s.jobs.iter().find(|j| j.id == job_id).unwrap();
    assert!(updated.is_read);
    assert!(!updated.is_applied);
    assert_eq!(transport.calls().len(), 1);
    let draft = s
        .all_drafts
        .iter()
        .find(|d| d.job_id == Some(job_id) && d.execution_mode == Some(ExecutionMode::Prefill))
        .unwrap();
    assert_eq!(draft.status, DraftStatus::Prefilled);
}

#[test]
fn disconnected_toast_persists_and_copy_and_open_leaves_draft_failed() {
    let mut s = demo_state();
    let clip = Arc::new(MemoryClipboard::new(""));
    let opener = Arc::new(RecordingUrlLauncher::default());
    s.clipboard = clip.clone();
    s.url_launcher = opener.clone();
    s.prefill_transport = Some(Arc::new(FakePrefillTransport::new(
        AutofillDispatchOutcome::Disconnected {
            request_id: String::new(),
            reason: "Companion extension offline".into(),
        },
    )));
    let job_id = s
        .jobs
        .iter()
        .find(|j| j.job.platform == Platform::Mostaql)
        .unwrap()
        .id;

    s.trigger_prefill_template(job_id);
    assert_eq!(s.pending_toasts_snapshot().len(), 1);
    assert!(s.pending_toasts_snapshot()[0].persistent);
    let (body, url) = s.pending_toasts_snapshot()[0]
        .copy_and_open
        .clone()
        .unwrap();

    s.copy_and_open_fallback(&body, &url);
    assert_eq!(clip.snapshot(), body);
    assert_eq!(opener.opened(), vec![url]);
    let draft = s
        .all_drafts
        .iter()
        .find(|d| d.job_id == Some(job_id) && d.execution_mode == Some(ExecutionMode::Prefill))
        .unwrap();
    assert_eq!(draft.status, DraftStatus::Failed);
}

#[test]
fn already_applied_confirm_missing_template_and_templates_tab_dirty_guard() {
    let mut s = demo_state();
    let job = s
        .jobs
        .iter_mut()
        .find(|j| j.job.platform == Platform::Mostaql)
        .unwrap();
    job.is_applied = true;
    let job_id = job.id;

    // Already-applied confirmation dialog opens before queueing any draft.
    let before = s.all_drafts.len();
    s.trigger_prefill_template(job_id);
    assert!(s.prefill_already_applied.is_some());
    assert_eq!(s.all_drafts.len(), before);

    // Clear templates: missing template opens persistent toast linking to Templates.
    s.prefill_already_applied = None;
    s.jobs
        .iter_mut()
        .find(|j| j.id == job_id)
        .unwrap()
        .is_applied = false;
    s.default_templates.clear();
    s.trigger_prefill_template(job_id);
    assert_eq!(s.all_drafts.len(), before);
    assert!(
        s.pending_toasts_snapshot()
            .last()
            .unwrap()
            .open_templates_tab
    );

    // Leaving Settings -> Prefill auto-saves dirty default template editor without a dialog.
    s.open_settings(SettingsTab::Prefill);
    s.open_new_default_template_editor();
    s.default_tpl_editor.as_mut().unwrap().name = rune::TextEdit::new("Draft Name");
    s.request_switch_settings_tab(SettingsTab::Appearance);
    assert!(s.unsaved_dialog.is_none());
    assert_eq!(s.settings_tab, SettingsTab::Appearance);
}

#[test]
fn preview_shows_computed_bid_delivery_and_skip_reasons() {
    let mut s = demo_state();
    let transport = Arc::new(FakePrefillTransport::new(
        AutofillDispatchOutcome::Prefilled {
            request_id: String::new(),
            tab_url: Some("https://mostaql.com/project/1293010-design".into()),
            form_limits: None,
        },
    ));
    s.prefill_transport = Some(transport.clone());
    s.sync_prefill_settings_from_store(
        radar_core::PrefillPricingConfig {
            price_position_pct: 50,
            extra_days: 2,
        },
        true,
    );

    // Split menu opens preview modal end-to-end.
    let mut rt = Runtime::new(s, view, (1280.0, 800.0), Env::default());
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    tap(&mut rt, "apply-menu-btn");
    tap(&mut rt, "apply-menu-preview-template");
    assert!(rt.state.prefill_preview.is_some());
    assert!(rt.find("prefill-preview-apply-btn").is_some());
    assert!(rt.find("prefill-preview-edit-composer-btn").is_some());
    assert!(rt.find("prefill-preview-rule-summary").is_some());

    // Job 1 in demo data: $500-$1000 USD, Fixed, 15 days => $750 and 17 days.
    let rendered = all_text(&rt);
    assert!(rendered.contains("Bid: $750"), "got: {rendered}");
    assert!(rendered.contains("Delivery: 17 days"), "got: {rendered}");

    // Dispatch carries computed amount & delivery_days and stores suggested_days on draft.
    rt.state.trigger_prefill_template(1);
    let calls = transport.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].amount, Some(750.0));
    assert_eq!(calls[0].delivery_days, Some(17));
    let draft = rt
        .state
        .all_drafts
        .iter()
        .find(|d| d.job_id == Some(1) && d.execution_mode == Some(ExecutionMode::Prefill))
        .unwrap();
    assert_eq!(draft.suggested_bid, Some(750.0));
    assert_eq!(draft.suggested_days, Some(17));

    // Recurring non-USD job shows clear skip reasons in preview (same Runtime).
    rt.update(|st, _| {
        let j = st.jobs.iter_mut().find(|j| j.id == 1).unwrap();
        j.job.currency = Some("EUR".into());
        j.job.project_type = Some(radar_core::ProjectType::Recurring);
        st.open_prefill_preview(1);
    });
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    let skip_text = all_text(&rt);
    assert!(
        skip_text.contains("Bid: Blank (non-USD budget)"),
        "got: {skip_text}"
    );
    assert!(
        skip_text.contains("Delivery: Blank (recurring contract)"),
        "got: {skip_text}"
    );

    // Pure dispatch-result mapping handles Partial status.
    let mapped = map_autofill_dispatch_result(
        "r-1",
        AutofillDispatchResult::Result {
            request_id: "r-1".into(),
            status: AutofillStatus::Partial,
            fields: vec![AutofillFieldResult {
                field: "bid_usd".into(),
                outcome: AutofillFieldOutcome::Missing,
            }],
            form_limits: None,
            tab_url: None,
            submit_block_reason: None,
            error: None,
        },
    );
    assert!(matches!(
        mapped,
        AutofillDispatchOutcome::Partial { summary, .. } if summary.contains("bid_usd")
    ));
}

#[test]
fn settings_templates_pricing_instant_save_validation_and_clamping() {
    let mut s = demo_state();
    s.open_settings(SettingsTab::Prefill);
    assert_eq!(s.prefill_settings.price_position_pct, 0);
    assert_eq!(s.prefill_settings.extra_days, 0);

    // Transient valid typing saves immediately.
    s.prefill_price_pct_input = rune::TextEdit::new("40");
    s.save_prefill_settings_instant(false);
    assert_eq!(s.prefill_settings.price_position_pct, 40);

    // Transient invalid typing leaves saved value untouched without reverting mid-keystroke.
    s.prefill_price_pct_input = rune::TextEdit::new("abc");
    s.save_prefill_settings_instant(false);
    assert_eq!(s.prefill_settings.price_position_pct, 40);
    assert_eq!(s.prefill_price_pct_input.text, "abc");

    // Switching tabs flushes: reverts invalid input, toasts error, and switches without blocking dialog.
    s.request_switch_settings_tab(SettingsTab::Appearance);
    assert!(s.unsaved_dialog.is_none());
    assert_eq!(s.settings_tab, SettingsTab::Appearance);
    assert_eq!(s.prefill_settings.price_position_pct, 40);
    assert_eq!(s.prefill_price_pct_input.text, "40");
    assert!(
        s.pending_toasts_snapshot()
            .iter()
            .any(|t| t.message.contains("Price position"))
    );

    // Out-of-range numeric values clamp on save/leave and normalize text inputs.
    s.open_settings(SettingsTab::Prefill);
    s.prefill_price_pct_input = rune::TextEdit::new("150");
    s.prefill_extra_days_input = rune::TextEdit::new("120");
    s.request_switch_settings_tab(SettingsTab::Appearance);
    assert!(s.unsaved_dialog.is_none());
    assert_eq!(s.settings_tab, SettingsTab::Appearance);
    assert_eq!(s.prefill_settings.price_position_pct, 100);
    assert_eq!(s.prefill_settings.extra_days, 90);
    assert_eq!(s.prefill_price_pct_input.text, "100");
    assert_eq!(s.prefill_extra_days_input.text, "90");

    // Closing Settings flushes edited values cleanly with no dialog.
    s.open_settings(SettingsTab::Prefill);
    s.prefill_extra_days_input = rune::TextEdit::new("12");
    s.request_close_settings();
    assert!(s.unsaved_dialog.is_none());
    assert!(!s.settings_open);
    assert_eq!(s.prefill_settings.extra_days, 12);
}

struct FakeBridgeDispatch {
    response: Mutex<radar_desktop::BridgeDispatchResult>,
    calls: Mutex<usize>,
}

impl FakeBridgeDispatch {
    fn new(res: radar_desktop::BridgeDispatchResult) -> Self {
        Self {
            response: Mutex::new(res),
            calls: Mutex::new(0),
        }
    }

    fn call_count(&self) -> usize {
        *self.calls.lock().unwrap()
    }
}

impl radar_desktop::BridgeDispatchPort for FakeBridgeDispatch {
    fn is_connected(&self) -> bool {
        true
    }

    fn dispatch_ai_generate(
        &self,
        _request_id: &str,
        _provider: radar_core::BridgeTarget,
        _prompt: &str,
        _auto_click: bool,
    ) -> radar_desktop::BridgeDispatchResult {
        *self.calls.lock().unwrap() += 1;
        self.response.lock().unwrap().clone()
    }
}

struct FakeGeminiHttp {
    response_body: String,
    calls: Mutex<usize>,
}

impl FakeGeminiHttp {
    fn new(body: impl Into<String>) -> Self {
        Self {
            response_body: body.into(),
            calls: Mutex::new(0),
        }
    }

    fn call_count(&self) -> usize {
        *self.calls.lock().unwrap()
    }
}

impl radar_core::HttpTransport for FakeGeminiHttp {
    fn get(
        &self,
        _req: radar_core::HttpRequest,
    ) -> radar_core::BoxFuture<'_, Result<radar_core::HttpResponse, radar_core::TransportError>>
    {
        unreachable!()
    }

    fn post(
        &self,
        _req: radar_core::HttpRequest,
    ) -> radar_core::BoxFuture<'_, Result<radar_core::HttpResponse, radar_core::TransportError>>
    {
        *self.calls.lock().unwrap() += 1;
        let body = self.response_body.clone();
        Box::pin(async move {
            Ok(radar_core::HttpResponse {
                status: 200,
                url: "https://generativelanguage.googleapis.com".into(),
                headers: std::collections::BTreeMap::new(),
                body,
            })
        })
    }
}

#[test]
fn preview_shows_historical_median_provenance_and_hides_ai_button_for_recurring() {
    let mut s = demo_state();
    let now = chrono::Utc::now();
    // Make job 1 missing duration in Programming & Dev ($250-$450 USD).
    {
        let j = s.jobs.iter_mut().find(|j| j.id == 1).unwrap();
        j.job.duration_days = None;
        j.job.duration_raw = None;
        j.job.project_type = Some(radar_core::ProjectType::Fixed);
        j.job.budget_min = Some(250.0);
        j.job.budget_max = Some(450.0);
        j.job.currency = Some("USD".into());
        j.job.category = Some("برمجة، تطوير المواقع والتطبيقات".into());
    }
    // Clear seeded proposals so only our 3 controlled won proposals match: [10, 14, 22] => median 14.
    s.sent_applications.clear();
    for (id, days) in [(801, 10), (802, 14), (803, 22)] {
        s.sent_applications.push(radar_core::ProposalRecord {
            id,
            job_id: None,
            platform: Platform::Mostaql,
            external_job_id: Some(id.to_string()),
            external_bid_id: Some(format!("bid-{id}")),
            source: radar_core::ProposalOrigin::Manual,
            project_title: format!("Won {id}"),
            project_url: format!("https://mostaql.com/project/{id}"),
            status: radar_core::ProposalStatus::Completed,
            raw_status: None,
            bid_amount: Some(320.0),
            currency: Some("USD".into()),
            duration_days: Some(days),
            body: Some("Proposal".into()),
            notes: None,
            submitted_at: Some(now),
            last_seen_at: Some(now),
            is_hidden: false,
            is_pinned: false,
            language: Some("en".into()),
            skills: vec![],
            category: Some("Programming, Web & Apps".into()),
            outcome: Some(radar_core::ProposalOutcome::Won),
            created_at: now,
            updated_at: now,
        });
    }
    let transport = Arc::new(FakePrefillTransport::new(
        AutofillDispatchOutcome::Prefilled {
            request_id: String::new(),
            tab_url: Some("https://mostaql.com/project/1293010-design".into()),
            form_limits: None,
        },
    ));
    s.prefill_transport = Some(transport.clone());

    let mut rt = Runtime::new(s, view, (1280.0, 800.0), Env::default());
    rt.update(|st, _| st.open_prefill_preview(1));
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }

    let rendered = all_text(&rt);
    assert!(rendered.contains("Delivery: 14 days"), "got: {rendered}");
    assert!(rendered.contains("Historical median"), "got: {rendered}");
    assert!(rendered.contains("Medium confidence"), "got: {rendered}");
    assert!(rendered.contains("3 won proposals"), "got: {rendered}");
    // Prefill Preview is pure read-only preview (no AI estimate button inside Preview).
    assert!(rt.find("prefill-preview-ai-estimate-btn").is_none());

    // Clicking Prefill in preview dispatches 14 days without calling AI.
    tap(&mut rt, "prefill-preview-apply-btn");
    let calls = transport.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].delivery_days, Some(14));

    // Recurring job omits delivery days in preview.
    rt.update(|st, _| {
        let j = st.jobs.iter_mut().find(|j| j.id == 1).unwrap();
        j.job.project_type = Some(radar_core::ProjectType::Recurring);
        st.open_prefill_preview(1);
    });
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    assert!(all_text(&rt).contains("Delivery: Blank (recurring contract)"));
}

#[test]
fn toolbar_estimate_persists_on_job_fills_inbox_cards_preview_prefill_and_propose() {
    let mut s = demo_state();
    // Use Kafiil job (verified baseline 1..=90) with unlisted budget and missing duration.
    let kafiil_id = s
        .jobs
        .iter_mut()
        .find(|j| j.job.platform == Platform::Kafiil)
        .map(|j| {
            j.job.duration_days = None;
            j.job.duration_raw = None;
            j.job.budget_min = None;
            j.job.budget_max = None;
            j.job.currency = None;
            j.job.project_type = Some(radar_core::ProjectType::Fixed);
            j.id
        })
        .unwrap();
    s.selected_job_id = Some(kafiil_id);
    s.sync_prefill_settings_from_store(
        radar_core::PrefillPricingConfig {
            price_position_pct: 50,
            extra_days: 0,
        },
        true,
    );

    let bridge = Arc::new(FakeBridgeDispatch::new(
        radar_desktop::BridgeDispatchResult::Completed {
            request_id: "est-1".into(),
            output: "```json\n{\"delivery_days\": 120, \"bid_min_usd\": 40, \"bid_max_usd\": 80, \"rationale\": \"Large Kafiil platform build.\", \"confidence\": \"high\"}\n```".into(),
            tab_url: None,
        },
    ));
    let transport = Arc::new(FakePrefillTransport::new(
        AutofillDispatchOutcome::Prefilled {
            request_id: String::new(),
            tab_url: Some("https://kafiil.com/project/26920".into()),
            form_limits: None,
        },
    ));
    // Independent AI estimation mode setting uses WebBridge even if drafting mode differs.
    s.ai_settings.drafting.mode = ExecutionMode::DirectApi;
    s.ai_settings.estimates.mode = radar_core::EstimateExecutionMode::WebBridge;
    s.ai_settings.bridge_enabled = true;
    s.bridge_dispatch = Some(bridge.clone());
    s.prefill_transport = Some(transport.clone());

    let mut rt = Runtime::new(s, view, (1280.0, 800.0), Env::default());
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(bridge.call_count(), 0);
    assert!(rt.find("detail-estimate-btn").is_some());

    // Click toolbar Estimate icon -> clamps 120 to 90 days on Kafiil, persists ~$40-$80 & 90d on job,
    // and fills Inbox Budget/Duration cards + rationale banner!
    tap(&mut rt, "detail-estimate-btn");
    assert_eq!(bridge.call_count(), 1);
    let inbox_text = all_text(&rt);
    assert!(inbox_text.contains("~$40–$80"), "got: {inbox_text}");
    assert!(inbox_text.contains("~90d"), "got: {inbox_text}");
    assert!(
        inbox_text.contains("Large Kafiil platform build."),
        "got: {inbox_text}"
    );
    assert!(rt.find("inbox-ai-estimate-banner").is_some());

    // Opening and closing Prefill Preview preserves the estimate and shows read-only provenance.
    rt.update(|st, _| st.open_prefill_preview(kafiil_id));
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    let preview_text = all_text(&rt);
    assert!(preview_text.contains("Bid: $60"), "got: {preview_text}");
    assert!(
        preview_text.contains("Delivery: 90 days"),
        "got: {preview_text}"
    );
    assert!(preview_text.contains("AI estimate"), "got: {preview_text}");
    assert!(rt.find("prefill-preview-ai-estimate-btn").is_none());

    // Clicking Prefill dispatches persisted AI bid ($60 at 50% of $40-$80) and clamped 90 days!
    tap(&mut rt, "prefill-preview-apply-btn");
    let calls = transport.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].amount, Some(60.0));
    assert_eq!(calls[0].delivery_days, Some(90));

    // Estimate stays persisted on the job after closing preview; Clear removes it cleanly.
    assert!(rt.state.job_estimates.contains_key(&kafiil_id));
    tap(&mut rt, "detail-clear-estimate-btn");
    assert!(!rt.state.job_estimates.contains_key(&kafiil_id));
    assert!(rt.find("inbox-ai-estimate-banner").is_none());

    // Offline bridge fallback keeps deterministic estimate intact.
    rt.update(|st, _| {
        st.bridge_dispatch = Some(Arc::new(FakeBridgeDispatch::new(
            radar_desktop::BridgeDispatchResult::Offline,
        )));
        let j = st.jobs.iter_mut().find(|j| j.id == kafiil_id).unwrap();
        j.job.duration_days = Some(7);
        st.sync_prefill_settings_from_store(
            radar_core::PrefillPricingConfig {
                price_position_pct: 0,
                extra_days: 3,
            },
            true,
        );
    });
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    tap(&mut rt, "detail-estimate-btn");
    assert!(!rt.state.job_estimates.contains_key(&kafiil_id));
    rt.update(|st, _| st.open_prefill_preview(kafiil_id));
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    assert!(all_text(&rt).contains("Delivery: 10 days"));
}

#[test]
fn toolbar_direct_gemini_estimate_respects_privacy_confirmation_and_makes_zero_silent_calls() {
    let rt_tokio = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();

    let mut s = demo_state();
    {
        let j = s.jobs.iter_mut().find(|j| j.id == 1).unwrap();
        j.job.duration_days = None;
        j.job.project_type = Some(radar_core::ProjectType::Fixed);
    }
    s.selected_job_id = Some(1);
    let http = Arc::new(FakeGeminiHttp::new(
        r#"{"candidates":[{"finishReason":"STOP","content":{"parts":[{"text":"{\"delivery_days\": 12, \"bid_min_usd\": 80, \"bid_max_usd\": 160, \"confidence_score\": 74, \"rationale\": \"Moderate backend and UI scope.\", \"confidence\": \"medium\"}"}]}}]}"#,
    ));
    s.ai_settings.estimates.mode = radar_core::EstimateExecutionMode::DirectApi;
    s.ai_settings.gemini_privacy_confirmed = false;
    s.secrets.store_gemini_api_key("test-key").unwrap();
    s.ai_http_transport = Some(http.clone());
    s.tokio_handle = Some(rt_tokio.handle().clone());

    let mut rt = Runtime::new(s, view, (1280.0, 800.0), Env::default());
    rt.poll = Some(radar_desktop::ui::poll);
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    // Zero silent API calls on load.
    assert_eq!(http.call_count(), 0);

    // First click on toolbar Estimate icon opens privacy dialog with ZERO HTTP calls.
    tap(&mut rt, "detail-estimate-btn");
    assert!(rt.state.gemini_privacy_dialog_open);
    assert_eq!(http.call_count(), 0);

    // Cancelling privacy dialog aborts with ZERO HTTP calls.
    tap(&mut rt, "gemini-privacy-cancel");
    assert!(!rt.state.gemini_privacy_dialog_open);
    assert!(!rt.state.ai_settings.gemini_privacy_confirmed);
    assert_eq!(http.call_count(), 0);

    // Clicking toolbar Estimate again and confirming triggers exactly 1 Direct Gemini call.
    tap(&mut rt, "detail-estimate-btn");
    assert!(rt.state.gemini_privacy_dialog_open);
    tap(&mut rt, "gemini-privacy-confirm");
    assert!(!rt.state.gemini_privacy_dialog_open);
    assert!(rt.state.ai_settings.gemini_privacy_confirmed);

    for _ in 0..40 {
        rt.frame(1.0 / 60.0);
        if rt.state.job_estimates.contains_key(&1) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(http.call_count(), 1);
    let est = rt.state.job_estimates.get(&1).unwrap();
    assert_eq!(est.delivery_days, Some(12));
    assert_eq!(est.bid_min_usd, Some(80));
    assert_eq!(est.bid_max_usd, Some(160));
    assert_eq!(est.confidence_score, Some(74));
    let rendered = all_text(&rt);
    assert!(rendered.contains("~12d"), "got: {rendered}");
    assert!(rendered.contains("Medium · 74%"), "got: {rendered}");
    assert!(
        rendered.contains("Moderate backend and UI scope."),
        "got: {rendered}"
    );
}

#[test]
fn toolbar_gemini_decisions_mode_calls_decisions_api_and_persists_calibrated_score() {
    let rt_tokio = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();

    let mut s = demo_state();
    {
        let j = s.jobs.iter_mut().find(|j| j.id == 1).unwrap();
        j.job.budget_min = None;
        j.job.budget_max = None;
        j.job.budget_raw = None;
        j.job.duration_days = None;
        j.job.project_type = Some(radar_core::ProjectType::Fixed);
    }
    s.selected_job_id = Some(1);
    let http = Arc::new(FakeGeminiHttp::new(
        r#"{
            "answers": {
                "budget_band_usd": {
                    "type": "choice",
                    "choice": "usd_50_100",
                    "confidence": 0.68,
                    "probabilities": { "usd_50_100": 0.68, "usd_100_250": 0.24 }
                },
                "delivery_bucket": {
                    "type": "choice",
                    "choice": "d6_10",
                    "confidence": 0.80,
                    "probabilities": { "d3_5": 0.12, "d6_10": 0.80, "d11_15": 0.08 }
                }
            },
            "usage": { "total_input_tokens": 510, "total_output_tokens": 0 }
        }"#,
    ));
    s.ai_settings.estimates.mode = radar_core::EstimateExecutionMode::GeminiDecisions;
    s.ai_settings.gemini_privacy_confirmed = true;
    s.secrets.store_gemini_api_key("test-key").unwrap();
    s.ai_http_transport = Some(http.clone());
    s.tokio_handle = Some(rt_tokio.handle().clone());

    let mut rt = Runtime::new(s, view, (1280.0, 800.0), Env::default());
    rt.poll = Some(radar_desktop::ui::poll);
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }

    tap(&mut rt, "detail-estimate-btn");
    for _ in 0..40 {
        rt.frame(1.0 / 60.0);
        if rt.state.job_estimates.contains_key(&1) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(http.call_count(), 1);
    let est = rt.state.job_estimates.get(&1).unwrap();
    assert_eq!(est.bid_min_usd, Some(50));
    assert_eq!(est.bid_max_usd, Some(100));
    assert_eq!(est.delivery_days, Some(8));
    assert_eq!(est.confidence_score, Some(74));
    let rendered = all_text(&rt);
    assert!(rendered.contains("~$50–$100"), "got: {rendered}");
    assert!(rendered.contains("High · 74%"), "got: {rendered}");
    assert!(rendered.contains("Gemini Decisions:"), "got: {rendered}");
}

#[test]
fn toolbar_direct_gemini_falls_back_cleanly_when_search_grounding_hits_429() {
    struct SearchFallbackHttp {
        requests: Mutex<Vec<String>>,
    }

    impl radar_core::HttpTransport for SearchFallbackHttp {
        fn get(
            &self,
            _: radar_core::HttpRequest,
        ) -> radar_core::BoxFuture<'_, Result<radar_core::HttpResponse, radar_core::TransportError>>
        {
            unreachable!()
        }

        fn post(
            &self,
            req: radar_core::HttpRequest,
        ) -> radar_core::BoxFuture<'_, Result<radar_core::HttpResponse, radar_core::TransportError>>
        {
            let body = req.body.unwrap_or_default();
            let has_search = body.contains("google_search");
            self.requests.lock().unwrap().push(body);
            Box::pin(async move {
                if has_search {
                    Ok(radar_core::HttpResponse {
                        status: 429,
                        url: req.url,
                        headers: std::collections::BTreeMap::new(),
                        body: r#"{"error":{"code":429,"message":"Search grounding quota exceeded","status":"RESOURCE_EXHAUSTED"}}"#.into(),
                    })
                } else {
                    Ok(radar_core::HttpResponse {
                        status: 200,
                        url: req.url,
                        headers: std::collections::BTreeMap::new(),
                        body: r#"{"candidates":[{"finishReason":"STOP","content":{"parts":[{"text":"{\"delivery_days\": 6, \"bid_min_usd\": 45, \"bid_max_usd\": 90, \"confidence_score\": 79, \"rationale\": \"Fallback archive-grounded estimate.\", \"confidence\": \"high\"}"}]}}]}"#.into(),
                    })
                }
            })
        }
    }

    let rt_tokio = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();

    let mut s = demo_state();
    s.selected_job_id = Some(1);
    let http = Arc::new(SearchFallbackHttp {
        requests: Mutex::new(Vec::new()),
    });
    s.ai_settings.estimates.mode = radar_core::EstimateExecutionMode::DirectApi;
    s.ai_settings.gemini_privacy_confirmed = true;
    s.secrets.store_gemini_api_key("test-key").unwrap();
    s.ai_http_transport = Some(http.clone());
    s.tokio_handle = Some(rt_tokio.handle().clone());

    let mut rt = Runtime::new(s, view, (1280.0, 800.0), Env::default());
    rt.poll = Some(radar_desktop::ui::poll);
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }

    tap(&mut rt, "detail-estimate-btn");
    for _ in 0..40 {
        rt.frame(1.0 / 60.0);
        if rt.state.job_estimates.contains_key(&1) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }

    let reqs = http.requests.lock().unwrap();
    assert_eq!(reqs.len(), 2, "expected 1 search attempt + 1 fallback");
    assert!(reqs[0].contains("google_search"));
    assert!(!reqs[1].contains("google_search"));

    let est = rt.state.job_estimates.get(&1).unwrap();
    assert_eq!(est.delivery_days, Some(6));
    assert_eq!(est.bid_min_usd, Some(45));
    assert_eq!(est.bid_max_usd, Some(90));
    assert_eq!(est.confidence_score, Some(79));
}

struct MockAuthFetchPort {
    connected: bool,
    html: String,
    calls: Mutex<Vec<String>>,
}

impl radar_desktop::AuthFetchPort for MockAuthFetchPort {
    fn is_connected(&self) -> bool {
        self.connected
    }

    fn auth_fetch<'a>(
        &'a self,
        request_id: &'a str,
        _platform: Platform,
        url: &'a str,
    ) -> radar_desktop::AuthFetchFuture<'a> {
        self.calls.lock().unwrap().push(url.to_string());
        let req_id = request_id.to_string();
        let body = self.html.clone();
        let final_url = url.to_string();
        Box::pin(async move {
            radar_desktop::AuthFetchDispatchResult::Response {
                request_id: req_id,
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
fn already_bid_marks_applied_triggers_immediate_sync_preserves_draft_and_shows_info_toast() {
    let mut s = demo_state();
    let (sync_tx, mut sync_rx) = tokio::sync::mpsc::unbounded_channel();
    s.proposal_sync_trigger = Some(sync_tx);
    s.ai_settings.bridge_enabled = true;

    let transport = Arc::new(FakePrefillTransport::new(
        AutofillDispatchOutcome::AlreadyBid {
            request_id: String::new(),
            reason: "You have already submitted a proposal on this project.".into(),
            tab_url: Some("https://mostaql.com/project/1293010-design".into()),
        },
    ));
    s.prefill_transport = Some(transport);

    let job = s
        .jobs
        .iter_mut()
        .find(|j| j.job.platform == Platform::Mostaql)
        .unwrap();
    job.is_applied = false;
    let job_id = job.id;

    s.trigger_prefill_template(job_id);

    // 1. jobs.is_applied becomes true immediately.
    let updated = s.jobs.iter().find(|j| j.id == job_id).unwrap();
    assert!(updated.is_applied);

    // 2. Immediate proposal sync triggered (Duration::ZERO).
    let trigger = sync_rx
        .try_recv()
        .expect("expected immediate proposal sync trigger");
    assert!(matches!(
        trigger,
        radar_desktop::ProposalSyncTrigger::DelayedPlatform {
            platform: Platform::Mostaql,
            delay,
        } if delay.is_zero()
    ));

    // 3. Draft is preserved in non-failed Draft state (never Failed).
    let draft = s
        .all_drafts
        .iter()
        .find(|d| d.job_id == Some(job_id) && d.execution_mode == Some(ExecutionMode::Prefill))
        .unwrap();
    assert_eq!(draft.status, DraftStatus::Draft);
    assert!(draft.error_reason.is_none());

    // 4. Informational toast without Copy & Open fallback.
    let toasts = s.pending_toasts_snapshot();
    assert_eq!(toasts.len(), 1);
    assert!(!toasts[0].persistent);
    assert!(toasts[0].copy_and_open.is_none());
    assert!(toasts[0].message.contains("already submitted"));

    // 5. Mapping AutofillStatus::AlreadyBid produces AutofillDispatchOutcome::AlreadyBid.
    let mapped = map_autofill_dispatch_result(
        "r-ab",
        AutofillDispatchResult::Result {
            request_id: "r-ab".into(),
            status: AutofillStatus::AlreadyBid,
            fields: Vec::new(),
            form_limits: None,
            tab_url: Some("https://mostaql.com/project/1".into()),
            submit_block_reason: None,
            error: None,
        },
    );
    assert!(matches!(
        mapped,
        AutofillDispatchOutcome::AlreadyBid { request_id, .. } if request_id == "r-ab"
    ));
}

#[test]
fn live_form_limits_cache_and_optional_auth_fetch_precheck_flow() {
    let mut s = demo_state();
    s.ai_settings.bridge_enabled = true;
    let (sync_tx, mut sync_rx) = tokio::sync::mpsc::unbounded_channel();
    s.proposal_sync_trigger = Some(sync_tx);

    // 1. Live form limits returned by an autofill response populate desktop cache and clamp future calls.
    let nafezly_job = s
        .jobs
        .iter_mut()
        .find(|j| j.job.platform == Platform::Nafezly)
        .unwrap();
    nafezly_job.job.budget_min = Some(50.0);
    nafezly_job.job.budget_max = Some(200.0);
    nafezly_job.job.currency = Some("USD".into());
    nafezly_job.job.duration_days = Some(40);
    nafezly_job.job.project_type = Some(radar_core::ProjectType::Fixed);
    nafezly_job.is_applied = false;
    let nafezly_id = nafezly_job.id;

    let transport_limits = Arc::new(FakePrefillTransport::new(
        AutofillDispatchOutcome::Prefilled {
            request_id: String::new(),
            tab_url: None,
            form_limits: Some(radar_core::PrefillFormLimits {
                bid_min: Some(80.0),
                bid_max: Some(120.0),
                bid_step: Some(5.0),
                days_min: Some(1),
                days_max: Some(30),
                days_step: Some(1),
                body_max_length: Some(5000),
            }),
        },
    ));
    s.prefill_transport = Some(transport_limits);
    s.trigger_prefill_template(nafezly_id);

    let cached_job = s
        .jobs
        .iter()
        .find(|j| j.id == nafezly_id)
        .unwrap()
        .job
        .clone();
    let est = s.compute_prefill_estimate_for_job(&cached_job, nafezly_id);
    // 0% of $50-$200 = $50 -> clamped up to live job bid_min $80; 40d -> clamped to live days_max 30.
    assert_eq!(est.numbers.bid_usd, Some(80));
    assert_eq!(est.numbers.delivery_days, Some(30));

    // 2. Optional auth_fetch pre-check detects already_bid BEFORE invoking Autofill transport!
    let mostaql_job = s
        .jobs
        .iter_mut()
        .find(|j| j.job.platform == Platform::Mostaql)
        .unwrap();
    mostaql_job.is_applied = false;
    let mostaql_id = mostaql_job.id;

    let precheck_already_bid = Arc::new(MockAuthFetchPort {
        connected: true,
        html: r#"<html><body><div id="my-bid">لقد قدمت عرضاً على هذا المشروع</div></body></html>"#
            .into(),
        calls: Mutex::new(Vec::new()),
    });
    let should_not_dispatch = Arc::new(FakePrefillTransport::new(
        AutofillDispatchOutcome::Prefilled {
            request_id: String::new(),
            tab_url: None,
            form_limits: None,
        },
    ));
    s.auth_fetch_port = Some(precheck_already_bid.clone());
    s.prefill_transport = Some(should_not_dispatch.clone());

    s.trigger_prefill_template(mostaql_id);

    assert_eq!(precheck_already_bid.calls.lock().unwrap().len(), 1);
    assert!(
        should_not_dispatch.calls().is_empty(),
        "auth_fetch pre-check should short-circuit before launching browser autofill"
    );
    assert!(
        s.jobs
            .iter()
            .find(|j| j.id == mostaql_id)
            .unwrap()
            .is_applied
    );
    let mut saw_mostaql_immediate = false;
    while let Ok(t) = sync_rx.try_recv() {
        if matches!(
            t,
            radar_desktop::ProposalSyncTrigger::DelayedPlatform {
                platform: Platform::Mostaql,
                delay,
            } if delay.is_zero()
        ) {
            saw_mostaql_immediate = true;
        }
    }
    assert!(saw_mostaql_immediate);
}

#[test]
fn composer_prefill_already_bid_keeps_saved_draft_non_failed_marks_applied_and_syncs() {
    let mut s = demo_state();
    let (sync_tx, mut sync_rx) = tokio::sync::mpsc::unbounded_channel();
    s.proposal_sync_trigger = Some(sync_tx);
    s.ai_settings.bridge_enabled = true;
    s.prefill_transport = Some(Arc::new(FakePrefillTransport::new(
        AutofillDispatchOutcome::AlreadyBid {
            request_id: String::new(),
            reason: "You have already submitted a proposal on this project.".into(),
            tab_url: Some("https://nafezly.com/project/60652".into()),
        },
    )));

    let job = s
        .jobs
        .iter_mut()
        .find(|j| j.job.platform == Platform::Nafezly)
        .unwrap();
    job.is_applied = false;
    let job_id = job.id;

    s.open_composer_for_job(job_id);
    if let Some(comp) = s.composer.as_mut() {
        comp.body = rune::TextEdit::new("My custom composer proposal text.");
    }
    s.prefill_from_composer();

    assert!(s.jobs.iter().find(|j| j.id == job_id).unwrap().is_applied);
    let saved = s
        .all_drafts
        .iter()
        .find(|d| d.job_id == Some(job_id) && d.draft_text == "My custom composer proposal text.")
        .expect("saved composer draft should exist");
    assert_eq!(saved.status, DraftStatus::Draft);
    assert!(saved.error_reason.is_none());

    let trig = sync_rx
        .try_recv()
        .expect("expected immediate proposal sync trigger");
    assert!(matches!(
        trig,
        radar_desktop::ProposalSyncTrigger::DelayedPlatform {
            platform: Platform::Nafezly,
            delay,
        } if delay.is_zero()
    ));

    let toasts = s.pending_toasts_snapshot();
    assert_eq!(toasts.len(), 1);
    assert!(!toasts[0].persistent);
    assert!(toasts[0].copy_and_open.is_none());
}

#[test]
fn composer_prefill_persists_request_id_across_reload_and_schedules_delayed_sync() {
    use chrono::Utc;
    use radar_storage::DesktopStore;

    let dir = tempfile::tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("composer_prefill.db")).unwrap();
    let mut ai = store.get_ai_settings().unwrap();
    ai.bridge_enabled = true;
    ai.proposal_auto_sync_enabled = true;
    ai.proposal_post_prefill_delay_secs = 45;
    store.update_ai_settings(&ai).unwrap();

    let job = radar_core::ScrapedJob {
        platform: Platform::Nafezly,
        external_id: "60699".into(),
        title: "Build Rust desktop tool".into(),
        description: "Need a Rust engineer for a desktop app.".into(),
        url: "https://nafezly.com/project/60699".into(),
        budget_min: Some(100.0),
        budget_max: Some(250.0),
        currency: Some("USD".into()),
        budget_raw: Some("$100 - $250".into()),
        category: Some("برمجة وتطوير".into()),
        skills: vec!["Rust".into()],
        offers_count: Some(2),
        offers_count_is_lower_bound: false,
        project_type: Some(radar_core::ProjectType::Fixed),
        renew_every: None,
        renew_raw: None,
        duration_raw: Some("5 أيام".into()),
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
        posted_at: Some(Utc::now()),
        posted_raw: None,
        scraped_at: Utc::now(),
    };
    let saved_job = store
        .insert_incoming_job(
            &job,
            radar_core::JobSource::Server,
            Some(1),
            &[],
            radar_core::NotificationState::NotMatched,
        )
        .unwrap()
        .unwrap();

    struct NoopTransport;
    impl radar_core::HttpTransport for NoopTransport {
        fn get(
            &self,
            _req: radar_core::HttpRequest,
        ) -> radar_core::BoxFuture<'_, Result<radar_core::HttpResponse, radar_core::TransportError>>
        {
            Box::pin(async { Err(radar_core::TransportError::Network("unused".into())) })
        }
    }
    struct NoopClock;
    impl radar_core::Clock for NoopClock {
        fn now_utc(&self) -> chrono::DateTime<Utc> {
            Utc::now()
        }
    }
    struct NoopSink;
    impl radar_core::NotificationTraySink for NoopSink {
        fn notify_job(&self, _: &radar_core::ScrapedJob, _: &[String]) -> Result<(), String> {
            Ok(())
        }
        fn notify_job_summary(&self, _: Platform, _: usize) -> Result<(), String> {
            Ok(())
        }
        fn notify_health_warning(&self, _: &radar_core::HealthWarning) -> Result<(), String> {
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

    let tokio_rt = tokio::runtime::Runtime::new().unwrap();
    let engine = radar_desktop::DesktopEngine::new(
        store.clone(),
        Arc::new(NoopTransport),
        Arc::new(NoopClock),
        Arc::new(NoopSink),
    );
    let mut s = AppState::from_engine(engine, tokio_rt.handle().clone(), true);
    // Use synchronous dispatch in this test (handle_prefill_outcome runs inline).
    s.tokio_handle = None;

    let (sync_tx, mut sync_rx) = tokio::sync::mpsc::unbounded_channel();
    s.proposal_sync_trigger = Some(sync_tx);

    let transport = Arc::new(FakePrefillTransport::new(
        AutofillDispatchOutcome::Prefilled {
            request_id: String::new(),
            tab_url: Some("https://nafezly.com/project/60699".into()),
            form_limits: None,
        },
    ));
    s.prefill_transport = Some(transport.clone());

    s.open_composer_for_job(saved_job.id);
    if let Some(comp) = s.composer.as_mut() {
        comp.body = rune::TextEdit::new("Custom Composer proposal for issue 102.");
    }
    s.prefill_from_composer();

    let dispatched_req_id = transport.calls()[0].request_id.clone();
    assert!(!dispatched_req_id.is_empty());

    // Reloaded in-memory drafts AND SQLite store both preserve request_id and Prefilled status.
    let in_mem = s
        .all_drafts
        .iter()
        .find(|d| {
            d.job_id == Some(saved_job.id)
                && d.draft_text == "Custom Composer proposal for issue 102."
        })
        .expect("reloaded draft present in AppState");
    assert_eq!(in_mem.status, DraftStatus::Prefilled);
    assert_eq!(
        in_mem.request_id.as_deref(),
        Some(dispatched_req_id.as_str())
    );

    let persisted = store
        .list_drafts_for_job(saved_job.id)
        .unwrap()
        .into_iter()
        .find(|d| d.id == in_mem.id)
        .expect("draft persisted in SQLite");
    assert_eq!(persisted.status, DraftStatus::Prefilled);
    assert_eq!(
        persisted.request_id.as_deref(),
        Some(dispatched_req_id.as_str())
    );

    // Delayed platform sync scheduled with configured post-prefill delay.
    let trig = sync_rx
        .try_recv()
        .expect("expected delayed proposal sync trigger after Composer Prefilled");
    assert!(matches!(
        trig,
        radar_desktop::ProposalSyncTrigger::DelayedPlatform {
            platform: Platform::Nafezly,
            delay,
        } if delay == std::time::Duration::from_secs(45)
    ));
}

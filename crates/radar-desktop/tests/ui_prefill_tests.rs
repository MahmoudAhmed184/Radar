use radar_core::{
    AutofillFieldOutcome, AutofillFieldResult, AutofillStatus, DraftStatus, ExecutionMode,
    Platform, PrefillRequest,
};
use radar_desktop::bridge::{AutofillDispatchResult, map_autofill_dispatch_result};
use radar_desktop::ui::state::{AppState, InboxTab, SettingsTab};
use radar_desktop::ui::view;
use radar_desktop::{
    AutofillDispatchOutcome, MemoryClipboard, PrefillTransportPort, RecordingUrlLauncher,
};
use rune::{Env, Key, KeyEvent, Mods, Runtime};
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
    assert!(rt.find("prefill-split").is_some());
    assert!(rt.find("prefill-btn").is_some());
    assert!(rt.find("prefill-menu-btn").is_some());

    // Switch to Kafiil via a fresh Runtime on All tab with Kafiil selected.
    let mut kafiil_s = demo_state();
    kafiil_s.set_inbox_tab(InboxTab::All);
    kafiil_s.selected_job_id = Some(kafiil_id);
    let mut kafiil_rt = Runtime::new(kafiil_s, view, (960.0, 620.0), Env::default());
    for _ in 0..3 {
        kafiil_rt.frame(1.0 / 60.0);
    }
    assert!(kafiil_rt.find("prefill-btn").is_some());
    assert!(
        kafiil_rt
            .elements()
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some("prefill-btn") && !e.disabled)
    );

    // Kafiil Prefill dispatches cleanly over the bridge and leaves is_applied unchanged.
    let mut dispatch_s = demo_state();
    let transport = Arc::new(FakePrefillTransport::new(
        AutofillDispatchOutcome::Prefilled {
            request_id: String::new(),
            tab_url: Some("https://kafiil.com/project/26920".into()),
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

    dispatch_s.trigger_prefill(kafiil_job_id);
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

    s.trigger_prefill(job_id);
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

    s.trigger_prefill(job_id);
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
    s.trigger_prefill(job_id);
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
    s.trigger_prefill(job_id);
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
fn templates_tab_copy_does_not_leak_internal_table_names() {
    let mut s = demo_state();
    s.open_settings(SettingsTab::Prefill);
    let mut rt = Runtime::new(s, view, (1280.0, 800.0), Env::default());
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    let rendered = all_text(&rt);
    for forbidden in [
        "default_templates",
        "prefill_settings",
        "past_proposals",
        "system_prompts",
        "prompt_templates",
    ] {
        assert!(
            !rendered.contains(forbidden),
            "Templates tab leaked internal table name {forbidden}"
        );
    }
    // Opening preview modal via split button menu works end-to-end.
    tap(&mut rt, "settings-close-btn");
    tap(&mut rt, "prefill-menu-btn");
    tap(&mut rt, "prefill-menu-preview");
    assert!(rt.state.prefill_preview.is_some());
    assert!(rt.find("prefill-preview-apply-btn").is_some());
}

#[test]
fn command_palette_and_shortcut_key_event_shapes() {
    let mut s = demo_state();
    s.cmd_palette_open = true;
    let mut rt = Runtime::new(s, view, (1280.0, 800.0), Env::default());
    for _ in 0..2 {
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.find("cmd-prefill").is_some());

    // Sanity check KeyEvent modifiers compile and map_autofill_dispatch_result handles Partial.
    let _ = KeyEvent {
        key: Key::Text("a".into()),
        mods: Mods::default(),
    };
    let mapped = map_autofill_dispatch_result(
        "r-1",
        AutofillDispatchResult::Result {
            request_id: "r-1".into(),
            status: AutofillStatus::Partial,
            fields: vec![AutofillFieldResult {
                field: "bid_usd".into(),
                outcome: AutofillFieldOutcome::Missing,
            }],
            tab_url: None,
            error: None,
        },
    );
    assert!(matches!(
        mapped,
        AutofillDispatchOutcome::Partial { summary, .. } if summary.contains("bid_usd")
    ));
}

#[test]
fn preview_shows_computed_bid_delivery_and_skip_reasons() {
    let mut s = demo_state();
    let transport = Arc::new(FakePrefillTransport::new(
        AutofillDispatchOutcome::Prefilled {
            request_id: String::new(),
            tab_url: Some("https://mostaql.com/project/1293010-design".into()),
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

    // Job 1 in demo data: $500-$1000 USD, Fixed, 15 days => $750 and 17 days.
    s.open_prefill_preview(1);
    let mut rt = Runtime::new(s, view, (1280.0, 800.0), Env::default());
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    let rendered = all_text(&rt);
    assert!(rendered.contains("Bid: $750"), "got: {rendered}");
    assert!(rendered.contains("Delivery: 17 days"), "got: {rendered}");

    // Dispatch carries computed amount & delivery_days and stores suggested_days on draft.
    rt.state.trigger_prefill(1);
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

    // Recurring non-USD job shows clear skip reasons in preview.
    let mut skip_s = demo_state();
    let j = skip_s.jobs.iter_mut().find(|j| j.id == 1).unwrap();
    j.job.currency = Some("EUR".into());
    j.job.project_type = Some(radar_core::ProjectType::Recurring);
    skip_s.open_prefill_preview(1);
    let mut skip_rt = Runtime::new(skip_s, view, (1280.0, 800.0), Env::default());
    for _ in 0..3 {
        skip_rt.frame(1.0 / 60.0);
    }
    let skip_text = all_text(&skip_rt);
    assert!(
        skip_text.contains("Bid: Blank (non-USD budget)"),
        "got: {skip_text}"
    );
    assert!(
        skip_text.contains("Delivery: Blank (recurring contract)"),
        "got: {skip_text}"
    );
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

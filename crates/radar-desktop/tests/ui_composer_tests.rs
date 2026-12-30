use chrono::Utc;
use radar_core::{DEFAULT_GEMINI_MODEL_ID, DraftStatus, ExecutionMode, Platform, ProposalDraft};
use radar_desktop::ui::state::{AppState, ApplicationsTab, SettingsTab, SidebarView};
use radar_desktop::ui::{poll, view};
use rune::{Env, Runtime, TextEdit};

fn init_demo() -> AppState {
    let mut s = AppState::empty();
    s.seed_demo_data();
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

fn has_elem(rt: &Runtime<AppState>, key: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| !e.exiting && e.key.as_deref() == Some(key))
}

fn is_within(all: &[rune::ElementInfo], parent_idx: usize, mut idx: usize) -> bool {
    if idx == parent_idx {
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
        .unwrap_or_else(|| panic!("missing parent '{parent_key}'"));
    all.iter()
        .enumerate()
        .filter(|(i, e)| !e.exiting && is_within(&all, p, *i))
        .flat_map(|(_, e)| {
            [e.text.as_deref(), e.label.as_deref()]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn inbox_draft_button_composer_switcher_examples_and_save_to_submitted_dialog() {
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut state = init_demo();
    let now = Utc::now();
    // Add a second draft on job 1 to verify Propose opens the latest draft without showing a draft switcher.
    state.all_drafts.push(ProposalDraft {
        id: 2,
        job_id: Some(1),
        platform: Platform::Mostaql,
        external_job_id: Some("1293010".into()),
        system_prompt_id: Some(1),
        template_id: None,
        prompt_template_id: Some(2),
        draft_text: "Second draft body.".into(),
        model_name: Some(DEFAULT_GEMINI_MODEL_ID.into()),
        execution_mode: Some(ExecutionMode::WebBridge),
        provider: Some("claude".into()),
        prompt_snapshot: None,
        suggested_bid: None,
        suggested_days: None,
        currency: Some("USD".into()),
        request_id: None,
        error_reason: None,
        expires_at: None,
        user_edited: false,
        style_example_ids: vec![],
        linter_flags: vec![],
        persona_id: None,
        persona_name: None,
        status: DraftStatus::Final,
        created_at: now,
        updated_at: now,
    });

    let mut rt = Runtime::new(state, view, (1220.0, 760.0), env);
    rt.poll = Some(poll);
    rt.frame(0.0);

    // Subtle draft indicator and unified Apply split button appear in Inbox detail bar;
    // separate Propose and Prompt buttons are gone (#63).
    assert!(has_elem(&rt, "detail-draft-indicator"));
    assert!(has_elem(&rt, "apply-split"));
    assert!(has_elem(&rt, "apply-btn"));
    assert!(has_elem(&rt, "apply-menu-btn"));
    assert!(!has_elem(&rt, "propose-btn"));
    assert!(!has_elem(&rt, "prompt-split-btn"));
    assert!(!has_elem(&rt, "prompt-menu-btn"));

    // Opening Composer via the Apply ▾ menu opens the unified modal with the latest draft first (#2, #63).
    tap(&mut rt, "apply-menu-btn");
    tap(&mut rt, "apply-menu-open-composer");
    assert!(rt.state.composer.is_some());
    assert_eq!(rt.state.composer.as_ref().unwrap().draft_id, Some(2));
    assert!(has_elem(&rt, "composer-rule-summary"));
    assert!(!has_elem(&rt, "composer-draft-switcher"));
    assert!(!has_elem(&rt, "composer-draft-tab-1"));
    assert!(!has_elem(&rt, "composer-draft-tab-2"));
    assert!(!has_elem(&rt, "composer-new-draft-btn"));
    assert!(has_elem(&rt, "composer-bid-input"));
    assert!(has_elem(&rt, "composer-days-input"));
    assert!(has_elem(&rt, "composer-estimate-btn"));
    assert!(has_elem(&rt, "composer-calculate-btn"));
    assert!(has_elem(&rt, "composer-target-select-trigger"));
    assert!(has_elem(&rt, "composer-generate-btn"));
    assert!(has_elem(&rt, "composer-prefill-btn"));

    // Estimate runs on-demand AI estimation (saved on job) and fills Bid & Days cleanly.
    struct ComposerEstimateBridge;
    impl radar_desktop::BridgeDispatchPort for ComposerEstimateBridge {
        fn is_connected(&self) -> bool {
            true
        }
        fn dispatch_ai_generate(
            &self,
            request_id: &str,
            _provider: radar_core::BridgeTarget,
            _prompt: &str,
            _auto_click: bool,
        ) -> radar_desktop::BridgeDispatchResult {
            radar_desktop::BridgeDispatchResult::Completed {
                request_id: request_id.to_string(),
                output: r#"{"delivery_days": 9, "bid_min_usd": 120, "bid_max_usd": 240, "confidence_score": 85, "rationale": "Scoped extension MVP.", "confidence": "high"}"#.into(),
                tab_url: None,
            }
        }
    }
    rt.update(|st, _| {
        st.ai_settings.estimates.mode = radar_core::EstimateExecutionMode::WebBridge;
        st.ai_settings.bridge_enabled = true;
        st.bridge_dispatch = Some(std::sync::Arc::new(ComposerEstimateBridge));
    });
    tap(&mut rt, "composer-estimate-btn");
    assert_eq!(rt.state.composer.as_ref().unwrap().days_input.text, "9");
    assert_eq!(
        rt.state.job_estimates.get(&1).and_then(|e| e.delivery_days),
        Some(9)
    );

    // Calculate uses Settings -> Prefill formula strictly (deterministic, ignores AI estimate).
    let job_snapshot = rt
        .state
        .jobs
        .iter()
        .find(|j| j.id == 1)
        .unwrap()
        .job
        .clone();
    rt.state.prefill_settings.price_position_pct = 100;
    rt.state.prefill_settings.extra_days = 5;
    let expected = radar_core::compute_prefill_numbers(
        &job_snapshot,
        rt.state.prefill_settings,
        radar_core::PrefillFormLimits::default(),
    );
    tap(&mut rt, "composer-calculate-btn");
    assert_eq!(
        rt.state.composer.as_ref().unwrap().bid_input.text,
        expected.bid_usd.unwrap().to_string()
    );
    assert_eq!(
        rt.state.composer.as_ref().unwrap().days_input.text,
        expected.delivery_days.unwrap().to_string()
    );

    // Switching mode to Direct Gemini API updates the composer mode cleanly.
    tap(&mut rt, "composer-mode-direct");
    assert_eq!(
        rt.state.composer.as_ref().unwrap().mode,
        ExecutionMode::DirectApi
    );

    // Include past proposals toggle defaults to OFF; enabling uses `select_scoring_style_examples`,
    // preferring pinned/won (#1) then same-language (#3, English) ahead of Arabic (#2).
    assert!(!rt.state.composer.as_ref().unwrap().include_style_examples);
    tap(&mut rt, "composer-include-examples");
    assert!(rt.state.composer.as_ref().unwrap().include_style_examples);
    assert_eq!(
        rt.state.composer.as_ref().unwrap().selected_example_ids,
        vec![1, 3, 2]
    );

    // Starting generation with an empty textbox must not toast "Draft saved"
    // or create an empty draft row before a reply arrives.
    let draft_count_before = rt.state.all_drafts.len();
    let saved_toasts_before = rt
        .state
        .toasts
        .entries()
        .iter()
        .filter(|e| e.options.message == "Draft saved")
        .count();
    rt.state.composer.as_mut().unwrap().draft_id = None;
    rt.state.composer.as_mut().unwrap().body = rune::TextEdit::new("");
    rt.state.run_composer_generate();
    assert!(rt.state.gemini_privacy_dialog_open);
    rt.state.cancel_gemini_privacy_dialog();
    let saved_toasts_after = rt
        .state
        .toasts
        .entries()
        .iter()
        .filter(|e| e.options.message == "Draft saved")
        .count();
    assert_eq!(
        saved_toasts_after, saved_toasts_before,
        "must not emit 'Draft saved' toast before text exists in the textbox"
    );
    assert_eq!(rt.state.all_drafts.len(), draft_count_before);

    // Save draft button is removed: closing with non-empty text auto-saves the draft.
    assert!(!has_elem(&rt, "composer-save-draft-btn"));
    assert!(!has_elem(&rt, "composer-save-submitted-btn"));
    rt.state.composer.as_mut().unwrap().body = rune::TextEdit::new("Auto-saved proposal body");
    tap(&mut rt, "composer-close-btn");
    assert!(rt.state.composer.is_none());
    assert!(
        rt.state
            .all_drafts
            .iter()
            .any(|d| d.draft_text == "Auto-saved proposal body")
    );

    // Applications view defaults to Sent tab (no manual CRUD modal) and switches smoothly to Drafts.
    tap(&mut rt, "nav-applications");
    assert_eq!(rt.state.sidebar_view, SidebarView::Applications);
    assert_eq!(rt.state.applications_tab, ApplicationsTab::Sent);
    assert!(has_elem(&rt, "applications-list-pane"));
    assert!(has_elem(&rt, "applications-detail"));
    assert!(has_elem(&rt, "submitted-row-1"));
    assert!(!has_elem(&rt, "submitted-new-btn"));
    tap(&mut rt, "applications-tab-drafts");
    assert_eq!(rt.state.applications_tab, ApplicationsTab::Drafts);
    assert!(has_elem(&rt, "applications-list-pane"));
    assert!(has_elem(&rt, "applications-detail"));
    assert!(has_elem(&rt, "draft-row-1"));
}

#[test]
fn settings_drafting_privacy_dialog_key_controls_and_storage_tab_clean() {
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut state = init_demo();
    state.open_settings(SettingsTab::Providers);
    let mut rt = Runtime::new(state, view, (1220.0, 760.0), env);
    rt.poll = Some(poll);
    rt.frame(0.0);

    assert!(has_elem(&rt, "gemini-key-input"));
    assert!(has_elem(&rt, "gemini-key-save-btn"));
    assert!(has_elem(&rt, "gemini-base-url-input"));
    assert!(has_elem(&rt, "providers-privacy-status"));
    assert!(has_elem(&rt, "providers-privacy-btn"));
    assert!(has_elem(&rt, "gemini-test-btn"));

    // First Gemini key save triggers one-time privacy confirmation dialog.
    rt.state.gemini_key_input = TextEdit::new("AIza-fake-test-key");
    tap(&mut rt, "gemini-key-save-btn");
    assert!(rt.state.gemini_privacy_dialog_open);
    assert!(!rt.state.gemini_key_configured);

    tap(&mut rt, "gemini-privacy-confirm");
    assert!(!rt.state.gemini_privacy_dialog_open);
    assert!(rt.state.ai_settings.gemini_privacy_confirmed);
    assert!(rt.state.gemini_key_configured);
    assert!(has_elem(&rt, "gemini-key-delete-btn"));

    // Bridge tab owns bridge enable/port/auto-click/pairing/extension controls.
    tap(&mut rt, "settings-tab-bridge");
    assert!(has_elem(&rt, "bridge-enabled-toggle"));
    assert!(has_elem(&rt, "bridge-port-input"));
    assert!(has_elem(&rt, "bridge-autoclick-toggle"));
    assert!(has_elem(&rt, "bridge-copy-token-btn"));
    assert!(has_elem(&rt, "bridge-rotate-token-btn"));
    assert!(has_elem(&rt, "bridge-reset-origin-btn"));
    assert!(has_elem(&rt, "bridge-install-chrome-btn"));
    assert!(has_elem(&rt, "bridge-install-firefox-btn"));
    assert!(has_elem(&rt, "bridge-install-releases-btn"));

    // Editable system prompts & prompt templates live in Drafting and open focused editor modals.
    tap(&mut rt, "settings-tab-drafting");
    assert!(has_elem(&rt, "drafting-mode-select-trigger"));
    assert!(has_elem(&rt, "sp-edit-1"));
    assert!(has_elem(&rt, "tpl-edit-1"));

    rt.update(|st, _| st.open_edit_system_prompt_editor(1));
    rt.frame(0.0);
    assert!(has_elem(&rt, "sp-editor-name"));
    assert!(has_elem(&rt, "sp-editor-save"));
    rt.state.sys_prompt_editor.as_mut().unwrap().name = TextEdit::new("Updated Writer");
    tap(&mut rt, "sp-editor-save");
    assert!(rt.state.sys_prompt_editor.is_none());
    assert_eq!(rt.state.system_prompts[0].name, "Updated Writer");

    rt.update(|st, _| st.open_edit_template_editor(1));
    rt.frame(0.0);
    assert!(has_elem(&rt, "tpl-editor-name"));
    assert!(has_elem(&rt, "tpl-chip-budget"));
    tap(&mut rt, "tpl-chip-budget");
    assert!(
        rt.state
            .tpl_editor
            .as_ref()
            .unwrap()
            .body
            .text
            .contains("{budget}")
    );
    tap(&mut rt, "tpl-editor-save");
    assert!(rt.state.tpl_editor.is_none());

    // Maintenance tab keeps human-friendly labels and omits raw SQLite table names.
    rt.update(|_, tx| tx.scroll_to_y("settings-nav-scroll", 400.0));
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }
    tap(&mut rt, "settings-tab-maintenance");
    let storage_txt = text_inside(&rt, "settings-modal-body");
    for forbidden in [
        "past_proposals",
        "system_prompts",
        "prompt_templates",
        "ai_settings",
        "proposal_sync_state",
    ] {
        assert!(
            !storage_txt.contains(forbidden),
            "raw table name '{forbidden}' leaked into Maintenance tab"
        );
    }
}

#[test]
fn propose_after_prefill_draft_dispatches_via_browser_bridge_without_requiring_gemini_api_key() {
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut state = init_demo();
    let now = Utc::now();
    // Simulate a job whose latest draft was created by Prefill (`execution_mode: Prefill`),
    // with Browser bridge as the default execution mode and NO Gemini API key configured.
    state.ai_settings.drafting.mode = ExecutionMode::WebBridge;
    state.all_drafts.push(ProposalDraft {
        id: 99,
        job_id: Some(1),
        platform: Platform::Nafezly,
        external_job_id: Some("60736".into()),
        system_prompt_id: None,
        template_id: Some(1),
        prompt_template_id: None,
        draft_text: String::new(),
        model_name: None,
        execution_mode: Some(ExecutionMode::Prefill),
        provider: Some("extension".into()),
        prompt_snapshot: None,
        suggested_bid: Some(10.0),
        suggested_days: Some(2),
        currency: Some("USD".into()),
        request_id: Some("prefill-99".into()),
        error_reason: None,
        expires_at: None,
        user_edited: false,
        style_example_ids: vec![],
        linter_flags: vec![],
        persona_id: None,
        persona_name: None,
        status: DraftStatus::Prefilled,
        created_at: now,
        updated_at: now,
    });

    let mut rt = Runtime::new(state, view, (1220.0, 760.0), env);
    rt.poll = Some(poll);
    rt.frame(0.0);

    tap(&mut rt, "apply-menu-btn");
    tap(&mut rt, "apply-menu-open-composer");
    assert!(rt.state.composer.is_some());
    assert_eq!(
        rt.state.composer.as_ref().unwrap().mode,
        ExecutionMode::WebBridge,
        "opening Propose on a Prefill draft must normalize composer mode to WebBridge"
    );

    // Click the ↑ Generate arrow button with no Gemini API key configured.
    tap(&mut rt, "composer-generate-btn");
    let toasts: Vec<String> = rt
        .state
        .toasts
        .entries()
        .iter()
        .map(|e| e.options.message.clone())
        .collect();
    assert!(
        !toasts
            .iter()
            .any(|m| m.contains("Gemini API key is missing")),
        "Browser bridge generate must never fall through to Gemini API key check; toasts: {toasts:?}"
    );

    // Defense-in-depth: even if mode is explicitly ExecutionMode::Prefill, run_composer_generate
    // must still route through Browser bridge instead of Direct Gemini API.
    rt.state.dismiss_all_toasts();
    rt.state.composer.as_mut().unwrap().mode = ExecutionMode::Prefill;
    rt.state.run_composer_generate();
    let toasts_after: Vec<String> = rt
        .state
        .toasts
        .entries()
        .iter()
        .map(|e| e.options.message.clone())
        .collect();
    assert!(
        !toasts_after
            .iter()
            .any(|m| m.contains("Gemini API key is missing")),
        "ExecutionMode::Prefill must never fall through to Gemini API; toasts: {toasts_after:?}"
    );
}

#[test]
fn composer_body_textarea_never_overflows_behind_editor_footer() {
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let state = init_demo();
    let long_arabic = [
        "يمكنني مساعدتك في زيادة التفاعل على حسابك في تيك توك من خلال خطة تنفيذ تدريجية تشمل زيادة اللايكات على الفيديوهات والتعليقات، ورفع المشاهدات وعدد المتابعين خلال يومين.",
        "سأعمل على توزيع الزيادة بشكل متوازن لتجنب الارتفاع المفاجئ في الأرقام، مع مراعاة الميزانية المتاحة من 10 إلى 25 دولارًا، وتحديد أفضل توزيع ممكن للخدمة لتحقيق أكبر استفادة.",
        "قبل البدء سأراجع الحساب والفيديوهات لتحديد الكميات المناسبة التي يمكن توفيرها ضمن الميزانية، مع متابعة التنفيذ وإطلاعك على النتائج.",
        "هدفي هو تقديم خدمة منظمة وتحقيق أفضل نتيجة ممكنة مقابل ميزانيتك.",
        "السطر الأخير للتأكد من إمكانية التمرير الكامل بدون أي قص خلف الشريط السفلي.",
    ]
    .join("\n\n");

    let mut rt = Runtime::new(state, view, (1220.0, 760.0), env);
    rt.poll = Some(poll);
    rt.frame(0.0);

    tap(&mut rt, "apply-menu-btn");
    tap(&mut rt, "apply-menu-open-composer");
    rt.state.composer.as_mut().unwrap().body = TextEdit::new(&long_arabic);
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }

    let assert_no_overlap = |rt: &Runtime<AppState>, label: &str| {
        let elems = rt.elements();
        let body = elems
            .iter()
            .find(|e| !e.exiting && e.key.as_deref() == Some("composer-body-input"))
            .expect("composer-body-input present");
        let divider = elems
            .iter()
            .find(|e| !e.exiting && e.key.as_deref() == Some("composer-editor-divider"))
            .expect("composer-editor-divider present");
        let body_idx = elems
            .iter()
            .position(|e| !e.exiting && e.key.as_deref() == Some("composer-body-input"))
            .unwrap();
        let scroll = elems
            .iter()
            .enumerate()
            .find(|(i, e)| {
                !e.exiting && e.key.as_deref() == Some("scroll") && is_within(&elems, body_idx, *i)
            })
            .map(|(_, e)| e)
            .expect("scroll viewport inside composer-body-input");

        let body_bottom = body.rect[1] + body.rect[3];
        let scroll_bottom = scroll.rect[1] + scroll.rect[3];
        let divider_top = divider.rect[1];
        assert!(
            body_bottom <= divider_top + 0.5,
            "[{label}] composer-body-input bottom ({body_bottom}) overflows behind editor divider ({divider_top})"
        );
        assert!(
            scroll_bottom < divider_top,
            "[{label}] TextArea scroll viewport bottom ({scroll_bottom}) overlaps editor divider ({divider_top})"
        );
    };

    assert_no_overlap(&rt, "examples collapsed");

    // Also verify when Style bids examples list is expanded.
    tap(&mut rt, "composer-include-examples");
    assert_no_overlap(&rt, "examples expanded");
}

#[test]
fn settings_connections_companion_extension_install_links_work() {
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut state = init_demo();
    let url_rec = radar_desktop::actions::RecordingUrlLauncher::default();
    state.url_launcher = std::sync::Arc::new(url_rec.clone());
    state.open_settings(SettingsTab::Bridge);
    let mut rt = Runtime::new(state, view, (1280.0, 800.0), env);
    rt.poll = Some(poll);
    rt.frame(0.0);

    // Scroll Connections pane down so the Companion extension row is inside the visible modal viewport.
    let initial_scroll = rt
        .elements()
        .into_iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some("settings-pane-scroll"))
        .expect("missing settings-pane-scroll");
    let initial_btn = rt
        .elements()
        .into_iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some("bridge-install-releases-btn"))
        .expect("missing bridge-install-releases-btn");
    let scroll_y = (initial_btn.rect[1] - initial_scroll.rect[1] - 120.0).max(0.0);
    rt.update(|_, tx| tx.scroll_to_y("settings-pane-scroll", scroll_y));
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }

    let scroll_el = rt
        .elements()
        .into_iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some("settings-pane-scroll"))
        .expect("missing settings-pane-scroll");

    for key in [
        "bridge-install-chrome-btn",
        "bridge-install-firefox-btn",
        "bridge-install-releases-btn",
    ] {
        let el = rt
            .elements()
            .into_iter()
            .find(|e| !e.exiting && e.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("missing element {key}"));
        assert!(
            el.rect[2] > 0.0 && el.rect[3] > 0.0,
            "{key} must have positive dimensions, got {:?}",
            el.rect
        );
        assert!(
            el.rect[0] >= scroll_el.rect[0]
                && el.rect[0] + el.rect[2] <= scroll_el.rect[0] + scroll_el.rect[2] + 1.0,
            "{key} must stay within settings pane width, got {:?} vs scroll {:?}",
            el.rect,
            scroll_el.rect
        );
    }

    // Chrome Web Store button is disabled when not configured; Firefox Add-ons & Release ZIPs open their URLs.
    tap(&mut rt, "bridge-install-chrome-btn");
    assert!(url_rec.opened().is_empty());

    tap(&mut rt, "bridge-install-firefox-btn");
    tap(&mut rt, "bridge-install-releases-btn");
    assert_eq!(
        url_rec.opened(),
        vec![
            radar_desktop::ui::settings_ai::FIREFOX_ADDONS_URL
                .expect("Firefox Add-ons URL should be configured")
                .to_string(),
            radar_desktop::ui::settings_ai::EXTENSION_RELEASES_URL.to_string(),
        ]
    );
}

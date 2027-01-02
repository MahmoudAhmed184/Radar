use radar_core::{
    ApplyAction, ApplyRule, DefaultTemplate, JobCategory, KeywordMode, PersonaLanguage, Platform,
    PrefillRequest, ProjectType, ProposalDraft,
};
use radar_desktop::ui::handle_shortcut_key;
use radar_desktop::ui::state::{AppState, SettingsTab};
use radar_desktop::ui::{poll, view};
use radar_desktop::{AutofillDispatchOutcome, PrefillTransportPort};
use radar_storage::DesktopStore;
use rune::{Env, Key, KeyEvent, Mods, Runtime, TextEdit};
use std::sync::{Arc, Mutex};
use tempfile::tempdir;

struct RecordingPrefillTransport {
    calls: Mutex<Vec<PrefillRequest>>,
}

impl RecordingPrefillTransport {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
        })
    }

    fn calls(&self) -> Vec<PrefillRequest> {
        self.calls.lock().unwrap().clone()
    }
}

impl PrefillTransportPort for RecordingPrefillTransport {
    fn is_connected(&self) -> bool {
        true
    }

    fn dispatch_autofill(&self, req: &PrefillRequest, _submit: bool) -> AutofillDispatchOutcome {
        self.calls.lock().unwrap().push(req.clone());
        AutofillDispatchOutcome::Prefilled {
            request_id: req.request_id.clone(),
            tab_url: Some(req.job_url.clone()),
            form_limits: None,
        }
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

fn text_inside(rt: &Runtime<AppState>, key: &str) -> String {
    let elems = rt.elements();
    let Some(container) = elems
        .iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some(key))
    else {
        return String::new();
    };
    let [cx, cy, cw, ch] = container.rect;
    let mut out = Vec::new();
    for e in &elems {
        if e.exiting {
            continue;
        }
        let [x, y, w, h] = e.rect;
        if x >= cx - 1.0
            && y >= cy - 1.0
            && x + w <= cx + cw + 1.0
            && y + h <= cy + ch + 1.0
            && let Some(t) = &e.text
        {
            out.push(t.as_str().to_string());
        }
    }
    out.join(" ")
}

fn tap(rt: &mut Runtime<AppState>, key: &str) {
    rt.click(key);
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }
}

fn text_key(ch: &str) -> KeyEvent {
    KeyEvent {
        key: Key::Text(ch.to_string()),
        mods: Mods::default(),
    }
}

#[test]
fn unified_apply_split_button_menu_items_shortcuts_and_draft_reuse() {
    let mut s = demo_state();
    let transport = RecordingPrefillTransport::new();
    s.prefill_transport = Some(transport.clone());

    // Job 1 in demo data HAS a saved draft (id=1). Job 2 has NO saved draft.
    // Set app apply action to OpenPropose to verify saved draft reuse wins over open_propose!
    s.default_apply_action = ApplyAction::OpenPropose;
    s.app_apply_action = ApplyAction::OpenPropose;
    s.selected_job_id = Some(1);

    let mut rt = Runtime::new(s, view, (1280.0, 800.0), Env::default());
    rt.poll = Some(poll);
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }

    // 1. Single Apply split button only; old Prefill / Propose buttons are gone.
    assert!(has_elem(&rt, "apply-split"));
    assert!(has_elem(&rt, "apply-btn"));
    assert!(has_elem(&rt, "apply-menu-btn"));
    assert!(!has_elem(&rt, "propose-btn"));
    assert!(!has_elem(&rt, "prefill-btn"));
    assert!(!has_elem(&rt, "prefill-split"));

    // 2. Opening ▾ menu on Job 1 (has saved draft) shows all 6 items including Prefill saved draft and AI Prefill.
    tap(&mut rt, "apply-menu-btn");
    assert!(rt.state.apply_menu_open);
    assert!(has_elem(&rt, "apply-menu-prefill-draft"));
    assert!(has_elem(&rt, "apply-menu-ai-prefill"));
    assert!(has_elem(&rt, "apply-menu-prefill-template"));
    assert!(has_elem(&rt, "apply-menu-preview-template"));
    assert!(has_elem(&rt, "apply-menu-open-composer"));
    assert!(has_elem(&rt, "apply-menu-edit-rules"));

    // Dismiss menu and click main Apply on Job 1 -> reuses saved draft instead of opening Composer.
    tap(&mut rt, "apply-menu-btn");
    assert!(!rt.state.apply_menu_open);
    tap(&mut rt, "apply-btn");
    assert!(
        rt.state.composer.is_none(),
        "saved draft must be reused even when apply_action resolves to OpenPropose"
    );
    let calls = transport.calls();
    assert_eq!(calls.len(), 1);
    assert!(
        calls[0].proposal_text.contains("RTL-safe Rust"),
        "expected saved draft text, got: {}",
        calls[0].proposal_text
    );

    // 3. Switch to Job 2 (no saved draft). Menu MUST omit "Prefill saved draft".
    rt.update(|st, _| st.selected_job_id = Some(2));
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    tap(&mut rt, "apply-menu-btn");
    assert!(!has_elem(&rt, "apply-menu-prefill-draft"));
    assert!(has_elem(&rt, "apply-menu-ai-prefill"));
    assert!(has_elem(&rt, "apply-menu-prefill-template"));
    assert!(has_elem(&rt, "apply-menu-preview-template"));
    assert!(has_elem(&rt, "apply-menu-open-composer"));
    assert!(has_elem(&rt, "apply-menu-edit-rules"));

    // Clicking "Edit Apply Rules…" navigates straight to Settings -> Apply Rules.
    tap(&mut rt, "apply-menu-edit-rules");
    assert!(rt.state.settings_open);
    assert_eq!(rt.state.settings_tab, SettingsTab::ApplyRules);
    rt.update(|st, _| st.settings_open = false);
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }

    // 4. Main Apply on Job 2 with app_apply_action == OpenPropose opens Composer directly.
    tap(&mut rt, "apply-btn");
    assert!(rt.state.composer.is_some());
    assert_eq!(rt.state.composer.as_ref().unwrap().job_id, 2);
    assert_eq!(transport.calls().len(), 1);
    rt.update(|st, _| st.composer = None);

    // 5. Switch app_apply_action to PrefillTemplate; `P` shortcut still opens Composer directly!
    rt.update(|st, _| {
        st.default_apply_action = ApplyAction::PrefillTemplate;
        st.app_apply_action = ApplyAction::PrefillTemplate;
    });
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    assert!(handle_shortcut_key(&mut rt.state, &text_key("p")));
    assert!(rt.state.composer.is_some());
    assert_eq!(rt.state.composer.as_ref().unwrap().job_id, 2);
    rt.update(|st, _| st.composer = None);

    // `A` shortcut runs unified Apply (which now prefills with template on Job 2).
    assert!(handle_shortcut_key(&mut rt.state, &text_key("a")));
    assert!(rt.state.composer.is_none());
    assert_eq!(transport.calls().len(), 2);
}

#[test]
fn preview_edit_in_composer_rule_summary_and_scoped_one_time_overrides() {
    let mut s = demo_state();
    s.all_drafts.clear();
    let now = chrono::Utc::now();
    s.default_templates = vec![
        DefaultTemplate {
            id: 10,
            name: "Global Default".into(),
            category: None,
            normalized_category: None,
            body: "Global fallback static text.".into(),
            is_default: true,
            updated_at: now,
        },
        DefaultTemplate {
            id: 20,
            name: "Rust Static Pitch".into(),
            category: None,
            normalized_category: None,
            body: "Specialized Rust systems pitch text.".into(),
            is_default: false,
            updated_at: now,
        },
    ];
    let en_persona_id = s
        .personas
        .iter()
        .find(|p| p.language == PersonaLanguage::En)
        .unwrap()
        .id
        .clone();
    s.apply_rules = vec![ApplyRule {
        id: 1,
        name: "Rust High-Value".into(),
        enabled: true,
        sort_order: 0,
        platforms: vec![Platform::Mostaql],
        categories: vec![JobCategory::ProgrammingDevelopment],
        project_type_filter: Some(ProjectType::Fixed),
        include_keywords: vec!["rust".into()],
        include_mode: KeywordMode::Any,
        exclude_keywords: Vec::new(),
        language: None,
        min_budget: Some(400.0),
        max_budget: None,
        max_offers: None,
        min_score: None,
        filter_profile_id: None,
        apply_action: Some(ApplyAction::PrefillTemplate),
        app_apply_action: None,
        notification_apply_action: None,
        auto_submit: None,
        app_apply_auto_submit: None,
        notification_apply_auto_submit: None,
        auto_apply_on_arrival: None,
        default_template_id: Some(20),
        persona_id: Some(en_persona_id.clone()),
        system_prompt_id: Some(1),
        prompt_template_id: Some(2),
        include_style_examples: Some(true),
        price_position_pct: Some(60),
        extra_days: Some(3),
    }];
    s.selected_job_id = Some(1);

    let mut rt = Runtime::new(s, view, (1280.0, 800.0), Env::default());
    rt.poll = Some(poll);
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }

    // 1. Open Prefill Preview via ▾ menu.
    tap(&mut rt, "apply-menu-btn");
    tap(&mut rt, "apply-menu-preview-template");
    assert!(rt.state.prefill_preview.is_some());
    assert!(has_elem(&rt, "prefill-preview-rule-summary"));
    assert!(has_elem(&rt, "prefill-preview-edit-composer-btn"));
    assert_eq!(
        rt.state
            .prefill_preview
            .as_ref()
            .unwrap()
            .selected_template
            .id,
        20
    );
    let summary_txt = text_inside(&rt, "prefill-preview-rule-summary");
    assert!(
        summary_txt.contains("Rule: Rust High-Value"),
        "expected winning rule summary in preview, got: {summary_txt}"
    );

    // 2. Switch template one-time inside Preview to Global Default (id=10).
    rt.update(|st, _| st.set_prefill_preview_template(10));
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(
        rt.state
            .prefill_preview
            .as_ref()
            .unwrap()
            .selected_template
            .id,
        10
    );
    // Rule itself is NOT mutated.
    assert_eq!(rt.state.apply_rules[0].default_template_id, Some(20));

    // 3. Click "Edit in Composer" -> closes preview, opens Composer seeded with previewed template body,
    // winning rule's persona/prompt/system prompt, and winning rule summary!
    tap(&mut rt, "prefill-preview-edit-composer-btn");
    assert!(rt.state.prefill_preview.is_none());
    assert!(rt.state.composer.is_some());
    {
        let comp = rt.state.composer.as_ref().unwrap();
        assert_eq!(comp.body.text, "Global fallback static text.");
        assert_eq!(comp.persona_id.as_deref(), Some(en_persona_id.as_str()));
        assert_eq!(comp.template_id, Some(2));
        assert_eq!(comp.bid_input.text, "800"); // 60% of $500-$1000
        assert_eq!(comp.days_input.text, "18"); // 15 + 3 extra days
        assert!(comp.rule_summary.contains("Rust High-Value"));
    }
    assert!(has_elem(&rt, "composer-rule-summary"));
    let comp_summary = text_inside(&rt, "composer-rule-summary");
    assert!(
        comp_summary.contains("Rule: Rust High-Value"),
        "expected winning rule summary in Composer, got: {comp_summary}"
    );

    // 4. Tweaking template inside Composer stays scoped to this single draft — does NOT overwrite
    // global `last_used_template_id` or the Apply Rule!
    assert_eq!(rt.state.last_used_template_id, None);
    rt.update(|st, _| st.set_composer_template(3));
    assert_eq!(rt.state.composer.as_ref().unwrap().template_id, Some(3));
    assert_eq!(rt.state.last_used_template_id, None);
    assert_eq!(rt.state.apply_rules[0].prompt_template_id, Some(2));

    // Reopening Prefill Preview on the same job still resolves the original rule template (id=20).
    rt.update(|st, _| {
        st.composer = None;
        st.open_prefill_preview(1);
    });
    assert_eq!(
        rt.state
            .prefill_preview
            .as_ref()
            .unwrap()
            .selected_template
            .id,
        20
    );
}

#[test]
fn settings_apply_rules_crud_reordering_preview_and_inbox_isolation() {
    let mut s = demo_state();
    s.seed_demo_apply_rules();
    // Snapshot Inbox matching & Filter Profiles before touching Apply Rules.
    let profiles_before = s.profiles.clone();
    let job_matches_before: Vec<(i64, bool, Vec<i64>)> = s
        .jobs
        .iter()
        .map(|j| (j.id, j.is_matched, j.matched_profile_ids.clone()))
        .collect();
    let existing_drafts_before: Vec<ProposalDraft> = s.all_drafts.clone();

    s.open_settings(SettingsTab::ApplyRules);
    let mut rt = Runtime::new(s, view, (1280.0, 800.0), Env::default());
    rt.poll = Some(poll);
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }

    assert!(has_elem(&rt, "settings-default-apply-action-seg"));
    assert!(has_elem(&rt, "new-apply-rule-btn"));
    assert!(has_elem(&rt, "apply-rule-row-1"));
    assert!(has_elem(&rt, "apply-rule-row-2"));
    assert!(has_elem(&rt, "apply-rule-row-3"));
    assert!(has_elem(&rt, "apply-rule-preview-summary"));

    // Top rule's Up button is disabled; bottom rule's Down button is disabled.
    assert!(elem_of(&rt, "apply-rule-up-1").disabled);
    assert!(!elem_of(&rt, "apply-rule-down-1").disabled);
    assert!(!elem_of(&rt, "apply-rule-up-3").disabled);
    assert!(elem_of(&rt, "apply-rule-down-3").disabled);

    // 1. Toggle global default apply action to Open Composer.
    tap(&mut rt, "default-apply-composer");
    assert_eq!(rt.state.default_apply_action, ApplyAction::OpenPropose);

    // 2. Move rule #1 down -> order becomes [2, 1, 3].
    tap(&mut rt, "apply-rule-down-1");
    let order_after_down: Vec<i64> = rt.state.apply_rules.iter().map(|r| r.id).collect();
    assert_eq!(order_after_down, vec![2, 1, 3]);
    assert!(elem_of(&rt, "apply-rule-up-2").disabled);
    assert!(!elem_of(&rt, "apply-rule-up-1").disabled);

    // Move rule #1 back up -> order becomes [1, 2, 3].
    tap(&mut rt, "apply-rule-up-1");
    let order_after_up: Vec<i64> = rt.state.apply_rules.iter().map(|r| r.id).collect();
    assert_eq!(order_after_up, vec![1, 2, 3]);

    // 3. Create a brand new Apply Rule via the 4-step wizard dialog.
    tap(&mut rt, "new-apply-rule-btn");
    assert!(rt.state.apply_rule_editor.is_some());
    assert!(has_elem(&rt, "ar-name"));
    assert!(has_elem(&rt, "ar-next-btn"));
    assert!(!has_elem(&rt, "ar-save-btn"));
    rt.update(|st, _| {
        let ed = st.apply_rule_editor.as_mut().unwrap();
        ed.name = TextEdit::new("Catch-all Pricing Rule");
    });
    tap(&mut rt, "ar-next-btn"); // Match
    assert!(has_elem(&rt, "ar-wizard-step-match"));
    tap(&mut rt, "ar-next-btn"); // Overrides
    assert!(has_elem(&rt, "ar-wizard-step-overrides"));
    rt.update(|st, _| {
        let ed = st.apply_rule_editor.as_mut().unwrap();
        ed.price_position_pct = TextEdit::new("45");
        ed.extra_days = TextEdit::new("4");
    });
    tap(&mut rt, "ar-next-btn"); // Review
    assert!(has_elem(&rt, "ar-wizard-step-review"));
    assert!(has_elem(&rt, "ar-save-btn"));
    tap(&mut rt, "ar-save-btn");
    assert!(rt.state.apply_rule_editor.is_none());
    assert_eq!(rt.state.apply_rules.len(), 4);
    let created_id = rt.state.apply_rules.last().unwrap().id;
    assert_eq!(
        rt.state.apply_rules.last().unwrap().name,
        "Catch-all Pricing Rule"
    );
    assert_eq!(
        rt.state.apply_rules.last().unwrap().price_position_pct,
        Some(45)
    );

    // 4. Scroll the Settings pane to reveal and edit the newly created rule.
    rt.update(|_, tx| tx.scroll_to_y("settings-pane-scroll", 160.0));
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    tap(&mut rt, &format!("apply-rule-edit-{created_id}"));
    assert!(rt.state.apply_rule_editor.is_some());
    rt.update(|st, _| {
        st.apply_rule_editor.as_mut().unwrap().name = TextEdit::new("Updated Pricing Rule");
    });
    tap(&mut rt, "ar-step-review");
    tap(&mut rt, "ar-save-btn");
    assert_eq!(
        rt.state
            .apply_rules
            .iter()
            .find(|r| r.id == created_id)
            .unwrap()
            .name,
        "Updated Pricing Rule"
    );

    // 5. Scroll back up, disable rule #1 via its switch -> Quick Preview for Job 1 updates immediately!
    rt.update(|_, tx| tx.scroll_to_y("settings-pane-scroll", 0.0));
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    let preview_before = text_inside(&rt, "apply-rule-preview-summary");
    assert!(
        preview_before.contains("High-budget Rust and Extensions"),
        "got: {preview_before}"
    );
    tap(&mut rt, "apply-rule-toggle-1");
    assert!(!rt.state.apply_rules[0].enabled);
    let preview_after = text_inside(&rt, "apply-rule-preview-summary");
    assert!(
        preview_after.contains("Updated Pricing Rule"),
        "after disabling rule #1, catch-all rule should win in Quick Preview; got: {preview_after}"
    );

    // 6. Scroll down and delete the created rule.
    rt.update(|_, tx| tx.scroll_to_y("settings-pane-scroll", 160.0));
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    tap(&mut rt, &format!("apply-rule-delete-{created_id}"));
    assert_eq!(rt.state.apply_rules.len(), 3);
    assert!(!rt.state.apply_rules.iter().any(|r| r.id == created_id));

    // 7. Inbox Filter Profiles, job match state, and saved drafts are completely untouched!
    assert_eq!(rt.state.profiles, profiles_before);
    let job_matches_after: Vec<(i64, bool, Vec<i64>)> = rt
        .state
        .jobs
        .iter()
        .map(|j| (j.id, j.is_matched, j.matched_profile_ids.clone()))
        .collect();
    assert_eq!(job_matches_after, job_matches_before);
    assert_eq!(rt.state.all_drafts, existing_drafts_before);
}

#[test]
fn open_from_notification_to_composer_loads_job_and_resolves_rules_without_ai_calls() {
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();

    // Seed a job in SQLite and an open_propose Apply Rule with pricing overrides.
    let job = radar_core::ScrapedJob {
        platform: Platform::Mostaql,
        external_id: "77701".into(),
        title: "Build Rust Desktop Tool".into(),
        description: "Need Rust developer for desktop tooling".into(),
        url: "https://mostaql.com/project/77701".into(),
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
    };
    let sj = radar_core::ServerJob {
        seq_id: 1,
        job,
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
            name: "Mostaql Rust Composer".into(),
            enabled: true,
            platforms: vec![Platform::Mostaql],
            include_keywords: vec!["rust".into()],
            apply_action: Some(ApplyAction::OpenPropose),
            price_position_pct: Some(50),
            extra_days: Some(2),
            ..ApplyRule::default()
        })
        .unwrap();

    // Verify in-memory AppState hydration + open_from_notification_to_composer.
    let mut s = AppState::empty();
    s.jobs = vec![saved_job.clone()];
    s.apply_rules = store.list_apply_rules().unwrap();
    s.open_from_notification_to_composer("mostaql:77701");

    assert_eq!(s.selected_job_id, Some(saved_job.id));
    let comp = s.composer.as_ref().expect("expected Composer to open");
    assert_eq!(comp.job_id, saved_job.id);
    assert!(!comp.generating, "must not start any background AI call");
    assert!(s.in_flight_ai.is_none());
    assert!(s.in_flight_bridge.is_none());
    assert_eq!(comp.bid_input.text, "600"); // 50% of $400-$800
    assert_eq!(comp.days_input.text, "12"); // 10 + 2
    assert!(comp.rule_summary.contains("Mostaql Rust Composer"));
}

#[test]
fn automation_log_switches_summary_windows_without_filtering_recent_rows() {
    let mut s = demo_state();
    s.seed_demo_auto_submit_audit_log();
    let skipped = s.auto_submit_audit_log.last_mut().unwrap();
    skipped.occurred_at = chrono::Utc::now() - chrono::Duration::days(10);
    s.open_settings(SettingsTab::Activity);

    let mut rt = Runtime::new(s, view, (1280.0, 900.0), Env::default());
    rt.poll = Some(poll);
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }
    assert!(!has_elem(&rt, "auto-submit-audit-summary"));
    tap(&mut rt, "activity-tab-automation");
    assert!(has_elem(&rt, "auto-submit-audit-log-list"));
    assert!(text_inside(&rt, "automation-summary-skipped").contains('0'));
    assert!(text_inside(&rt, "automation-summary-blocked").contains('1'));
    assert!(!text_inside(&rt, "auto-submit-audit-summary").contains("Quiet hours active"));

    tap(&mut rt, "automation-audit-range-30-days");
    assert!(text_inside(&rt, "automation-summary-skipped").contains('1'));
    assert!(text_inside(&rt, "auto-submit-audit-summary").contains("Quiet hours active"));
    assert_eq!(rt.state.auto_submit_audit_log.len(), 3);
    tap(&mut rt, "automation-audit-range-7-days");
    assert!(text_inside(&rt, "automation-summary-skipped").contains('0'));
    assert!(has_elem(&rt, "auto-submit-audit-log-list"));

    tap(&mut rt, "activity-tab-scoring");
    assert!(!has_elem(&rt, "auto-submit-audit-summary"));
}

#[test]
fn automation_log_refreshes_from_the_store_while_open_and_on_return() {
    use radar_core::{SystemClock, WreqTransport};
    use radar_desktop::ui::state::ActivityLogTab;
    use radar_desktop::{DesktopEngine, RuneNotificationTraySink};

    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("audit.db")).unwrap();
    let mut s = AppState::empty();
    s.seed_demo_auto_submit_audit_log();
    let skipped = s.auto_submit_audit_log.pop().unwrap();
    s.auto_submit_audit_log.clear();
    for _ in 0..16 {
        store.append_apply_audit_log(&skipped).unwrap();
    }
    s.engine = Some(DesktopEngine::new(
        store.clone(),
        Arc::new(WreqTransport::chrome_default().unwrap()),
        Arc::new(SystemClock),
        Arc::new(RuneNotificationTraySink::new(Arc::new(Mutex::new(None)))),
    ));
    s.activity_log_tab = ActivityLogTab::AutomationLog;
    s.open_settings(SettingsTab::Activity);
    let count = |s: &AppState| {
        s.automation_audit_summary
            .as_ref()
            .unwrap()
            .last_7_days
            .skipped
    };
    assert_eq!(count(&s), 16);
    assert_eq!(s.auto_submit_audit_log.len(), 15);

    store.append_apply_audit_log(&skipped).unwrap();
    s.on_engine_wake();
    assert_eq!(count(&s), 17);
    s.request_switch_settings_tab(SettingsTab::AutoSubmit);
    store.append_apply_audit_log(&skipped).unwrap();
    s.on_engine_wake();
    assert_eq!(count(&s), 17);
    s.request_switch_settings_tab(SettingsTab::Activity);
    assert_eq!(count(&s), 18);
    assert_eq!(s.auto_submit_audit_log.len(), 15);
}

#[test]
fn auto_submit_settings_confirm_dialog_kill_switch_khamsat_lock_indicator_and_audit_log() {
    use radar_core::AutoSubmitMode;

    let mut s = demo_state();
    s.all_drafts.clear();
    s.apply_policy.set_all_workflow_paused(false, None);
    s.apply_policy.auto_submit_mode = AutoSubmitMode::Off;
    s.seed_demo_auto_submit_audit_log();
    for p in &mut s.platform_preferences {
        p.auto_submit_enabled = false;
    }
    let mostaql_job_id = s
        .jobs
        .iter()
        .find(|j| j.job.platform == Platform::Mostaql && !j.is_applied)
        .unwrap()
        .id;
    s.selected_job_id = Some(mostaql_job_id);
    s.default_apply_action = ApplyAction::PrefillTemplate;
    s.app_apply_action = ApplyAction::PrefillTemplate;
    s.app_apply_auto_submit = false;

    let mut rt = Runtime::new(s, view, (1280.0, 900.0), Env::default());
    rt.poll = Some(poll);
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }

    // 1. Off by default -> no armed indicator on Apply button.
    assert!(!has_elem(&rt, "apply-auto-submit-indicator"));

    // 2. Open Settings -> Auto-submit for card & risk warning, and Activity for automation log.
    rt.update(|st, _| st.open_settings(SettingsTab::AutoSubmit));
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }
    assert!(has_elem(&rt, "settings-auto-submit-card"));
    assert!(has_elem(&rt, "auto-submit-risk-warning"));

    rt.update(|st, _| st.open_settings(SettingsTab::Activity));
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }
    tap(&mut rt, "activity-tab-automation");
    assert!(has_elem(&rt, "auto-submit-audit-log-list"));

    rt.update(|st, _| st.open_settings(SettingsTab::AutoSubmit));
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }

    // Leaving Off requires confirmation dialog.
    rt.update(|st, _| st.request_auto_submit_mode(AutoSubmitMode::DefaultOn));
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    assert!(has_elem(&rt, "auto-submit-confirm-cancel"));
    assert!(has_elem(&rt, "auto-submit-confirm-accept"));
    assert_eq!(rt.state.apply_policy.auto_submit_mode, AutoSubmitMode::Off);

    // Cancel keeps it Off.
    tap(&mut rt, "auto-submit-confirm-cancel");
    assert_eq!(rt.state.apply_policy.auto_submit_mode, AutoSubmitMode::Off);

    // Confirm enables DefaultOn.
    rt.update(|st, _| st.request_auto_submit_mode(AutoSubmitMode::DefaultOn));
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    tap(&mut rt, "auto-submit-confirm-accept");
    assert_eq!(
        rt.state.apply_policy.auto_submit_mode,
        AutoSubmitMode::DefaultOn
    );

    // Khamsat toggle refuses enabling; Mostaql toggle enables.
    rt.update(|st, _| {
        st.toggle_platform_auto_submit_enabled(Platform::Khamsat);
        st.toggle_platform_auto_submit_enabled(Platform::Mostaql);
    });
    assert!(!rt.state.is_platform_auto_submit_enabled(Platform::Khamsat));
    assert!(rt.state.is_platform_auto_submit_enabled(Platform::Mostaql));

    // Return to main view: indicator stays off until App Apply button's own auto-submit toggle is on.
    rt.update(|st, _| st.settings_open = false);
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    assert!(!has_elem(&rt, "apply-auto-submit-indicator"));

    // Turning on App Apply auto-submit in Scoring arms the indicator directly even if Global mode is Off.
    rt.update(|st, _| {
        st.set_auto_submit_mode_now(AutoSubmitMode::Off);
        st.set_app_apply_auto_submit_now(true);
    });
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    assert!(has_elem(&rt, "apply-auto-submit-indicator"));

    // Turning App Apply auto-submit back off hides the indicator immediately.
    rt.update(|st, _| st.set_app_apply_auto_submit_now(false));
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.state.pending_auto_submit_mode_confirm.is_none());
    assert_eq!(rt.state.apply_policy.auto_submit_mode, AutoSubmitMode::Off);
    assert!(!has_elem(&rt, "apply-auto-submit-indicator"));

    // Auto-apply on arrival settings card, confirm dialog, Khamsat lock, kill switch, and rule editor.
    rt.update(|st, _| st.open_settings(SettingsTab::AutoApply));
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }
    assert!(has_elem(&rt, "settings-auto-apply-card"));
    assert!(has_elem(&rt, "auto-apply-risk-warning"));
    assert!(has_elem(&rt, "auto-apply-global-toggle"));
    assert!(has_elem(&rt, "auto-apply-respect-quiet-hours"));
    assert!(!rt.state.apply_policy.auto_apply_on_arrival_enabled);

    // Turning on requires confirmation dialog; Cancel keeps it off.
    rt.update(|st, _| st.request_auto_apply_on_arrival(true));
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    assert!(has_elem(&rt, "auto-apply-confirm-cancel"));
    assert!(has_elem(&rt, "auto-apply-confirm-accept"));
    tap(&mut rt, "auto-apply-confirm-cancel");
    assert!(!rt.state.apply_policy.auto_apply_on_arrival_enabled);

    // Accept enables it; Khamsat stays locked off; Mostaql turns on.
    rt.update(|st, _| st.request_auto_apply_on_arrival(true));
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    tap(&mut rt, "auto-apply-confirm-accept");
    assert!(rt.state.apply_policy.auto_apply_on_arrival_enabled);
    rt.update(|st, _| {
        st.toggle_platform_auto_apply_on_arrival_enabled(Platform::Khamsat);
        st.toggle_platform_auto_apply_on_arrival_enabled(Platform::Mostaql);
        st.toggle_auto_apply_respect_quiet_hours();
    });
    assert!(
        !rt.state
            .is_platform_auto_apply_on_arrival_enabled(Platform::Khamsat)
    );
    assert!(
        rt.state
            .is_platform_auto_apply_on_arrival_enabled(Platform::Mostaql)
    );
    assert!(!rt.state.apply_policy.auto_apply_respect_quiet_hours);

    // Turning off is an instant 1-click kill switch (no dialog).
    rt.update(|st, _| st.request_auto_apply_on_arrival(false));
    assert!(!rt.state.apply_policy.auto_apply_on_arrival_enabled);
    assert!(!rt.state.pending_auto_apply_enable_confirm);

    // Rule editor exposes Auto-submit & Auto-apply on arrival selects on Step 3 (Overrides),
    // and Apply Rules Quick Preview renders ar-prev-auto-apply.
    rt.update(|st, _| {
        st.open_settings(SettingsTab::ApplyRules);
        st.open_new_apply_rule_editor();
    });
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    tap(&mut rt, "ar-step-overrides");
    assert!(has_elem(&rt, "ar-auto-submit-trigger"));
    assert!(has_elem(&rt, "ar-auto-apply-arrival-trigger"));
    rt.update(|st, _| st.close_apply_rule_editor());
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    assert!(has_elem(&rt, "ar-prev-auto-apply"));
}

#[test]
fn scoring_and_notifications_button_defaults_and_rule_overrides_are_independent() {
    let mut s = demo_state();
    s.all_drafts.clear();
    let transport = RecordingPrefillTransport::new();
    s.prefill_transport = Some(transport.clone());

    // Keep global default_apply_action & rule.apply_action set to AI — they must NOT shadow
    // app_apply_action or notification_apply_action!
    s.default_apply_action = ApplyAction::AiGenerateAndPrefill;
    s.app_apply_action = ApplyAction::OpenPropose;
    s.notification_apply_action = ApplyAction::PrefillTemplate;
    s.app_apply_auto_submit = false;
    s.notification_apply_auto_submit = true;
    s.apply_policy.set_all_workflow_paused(false, None);
    s.apply_policy.auto_submit_mode = radar_core::AutoSubmitMode::Off;
    if let Some(p) = s
        .platform_preferences
        .iter_mut()
        .find(|p| p.platform == Platform::Mostaql)
    {
        p.auto_submit_enabled = true;
    }
    let job_id = s
        .jobs
        .iter()
        .find(|j| j.job.platform == Platform::Mostaql && !j.is_applied)
        .unwrap()
        .id;
    s.selected_job_id = Some(job_id);
    s.apply_rules = vec![ApplyRule {
        id: 50,
        name: "AI Arrival Only".into(),
        enabled: true,
        sort_order: 0,
        apply_action: Some(ApplyAction::AiGenerateAndPrefill),
        ..ApplyRule::default()
    }];

    let mut rt = Runtime::new(s, view, (1280.0, 900.0), Env::default());
    rt.poll = Some(poll);
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }

    // Main Apply follows app_apply_action (OpenPropose), ignoring rule.apply_action (AI).
    assert!(!has_elem(&rt, "apply-auto-submit-indicator"));
    tap(&mut rt, "apply-btn");
    assert_eq!(rt.state.composer.as_ref().map(|c| c.job_id), Some(job_id));
    assert!(transport.calls().is_empty());

    // A rule overriding app_apply_action + app_apply_auto_submit overrides Scoring defaults for matching jobs.
    rt.update(|st, _| {
        st.composer = None;
        st.apply_rules[0].app_apply_action = Some(ApplyAction::PrefillTemplate);
        st.apply_rules[0].app_apply_auto_submit = Some(true);
    });
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    assert!(has_elem(&rt, "apply-auto-submit-indicator"));
    tap(&mut rt, "apply-btn");
    assert!(rt.state.composer.is_none());
    assert_eq!(transport.calls().len(), 1);

    // Turning on Override Apply Rules ignores matching rules for the App Apply button.
    rt.update(|st, _| {
        st.composer = None;
        st.app_apply_override_rules = true;
    });
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    assert!(!has_elem(&rt, "apply-auto-submit-indicator"));
    tap(&mut rt, "apply-btn");
    assert_eq!(rt.state.composer.as_ref().map(|c| c.job_id), Some(job_id));
    assert_eq!(transport.calls().len(), 1);
    rt.update(|st, _| {
        st.composer = None;
        st.app_apply_override_rules = false;
    });

    // Settings -> Scoring exposes the App Apply button dropdown + toggles.
    rt.update(|st, _| st.open_settings(SettingsTab::Scoring));
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    assert!(has_elem(&rt, "scoring-app-apply-action-select-trigger"));
    assert!(has_elem(&rt, "scoring-app-apply-auto-submit-toggle"));
    assert!(has_elem(&rt, "scoring-app-apply-override-rules-toggle"));

    // Settings -> Notifications exposes the Apply button dropdown + toggles.
    rt.update(|st, _| st.open_settings(SettingsTab::Notifications));
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    rt.update(|_, tx| tx.scroll_to_y("settings-pane-scroll", 900.0));
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    assert!(has_elem(&rt, "notif-apply-action-select-trigger"));
    assert!(has_elem(&rt, "notif-apply-auto-submit-toggle"));
    assert!(has_elem(&rt, "notif-apply-override-rules-toggle"));

    // Apply Rules Quick Preview shows all 5 action/auto-submit rows.
    rt.update(|st, _| st.open_settings(SettingsTab::ApplyRules));
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    assert!(has_elem(&rt, "ar-prev-action"));
    assert!(has_elem(&rt, "ar-prev-app-action"));
    assert!(has_elem(&rt, "ar-prev-app-auto-submit"));
    assert!(has_elem(&rt, "ar-prev-notif-action"));
    assert!(has_elem(&rt, "ar-prev-notif-auto-submit"));
}

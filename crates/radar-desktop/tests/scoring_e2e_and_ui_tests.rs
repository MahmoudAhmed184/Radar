use chrono::{Duration, TimeZone, Utc};
use radar_core::{
    AccountReadback, ApplyDecisionKind, AutofillStatus, BoxFuture, Clock, DraftLlmRequest,
    DraftStatus, HealthWarning, HttpRequest, HttpResponse, HttpTransport, JobSource, LlmClient,
    LlmError, NotificationState, NotificationTraySink, Platform, PrefillPricingConfig,
    PrefillRequest, ScoreLlmRequest, ScrapedJob, TransportError, parser_for,
};
use radar_desktop::ui::state::{AppState, ApplicationsTab, SettingsTab, SidebarView};
use radar_desktop::{
    AutofillDispatchOutcome, SubmissionBridge, evaluate_and_draft_job, handoff_draft_to_prefill,
};
use radar_storage::DesktopStore;
use rune::{Env, Runtime};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use tempfile::tempdir;

const MOSTAQL_CLIENT_CARD_FIXTURE: &str =
    include_str!("../../../fixtures/mostaql/detail_client_card.html");

struct FixedClock(chrono::DateTime<Utc>);
impl Clock for FixedClock {
    fn now_utc(&self) -> chrono::DateTime<Utc> {
        self.0
    }
}

struct NoopHttp;
impl HttpTransport for NoopHttp {
    fn get(&self, _req: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
        Box::pin(async { Err(TransportError::Network("unused".into())) })
    }
}

struct RecordingSink {
    prefill_failures: Mutex<Vec<(String, String, String)>>,
}
impl RecordingSink {
    fn new() -> Self {
        Self {
            prefill_failures: Mutex::new(Vec::new()),
        }
    }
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
        _: Option<&str>,
    ) -> Result<(), String> {
        self.prefill_failures.lock().unwrap().push((
            job_key.to_string(),
            title.to_string(),
            body.to_string(),
        ));
        Ok(())
    }
    fn notify_test(&self) -> Result<(), String> {
        Ok(())
    }
    fn set_unread_badge(&self, _: u32) {}
}

struct MockLlm {
    score_calls: AtomicUsize,
    draft_calls: AtomicUsize,
    score_json: String,
    draft_text: String,
}
impl LlmClient for MockLlm {
    fn score_job(&self, _req: &ScoreLlmRequest) -> BoxFuture<'_, Result<String, LlmError>> {
        self.score_calls.fetch_add(1, Ordering::SeqCst);
        let out = self.score_json.clone();
        Box::pin(async move { Ok(out) })
    }
    fn draft_proposal(&self, _req: &DraftLlmRequest) -> BoxFuture<'_, Result<String, LlmError>> {
        self.draft_calls.fetch_add(1, Ordering::SeqCst);
        let out = self.draft_text.clone();
        Box::pin(async move { Ok(out) })
    }
}

struct MockBridge {
    outcome: Mutex<AutofillDispatchOutcome>,
    readback: Option<AccountReadback>,
    captured_reqs: Mutex<Vec<PrefillRequest>>,
}
impl SubmissionBridge for MockBridge {
    fn is_connected(&self) -> bool {
        true
    }
    fn prefill_draft(&self, req: &PrefillRequest) -> AutofillDispatchOutcome {
        self.captured_reqs.lock().unwrap().push(req.clone());
        self.outcome.lock().unwrap().clone()
    }
    fn read_account_quota(&self, _platform: Platform) -> Option<AccountReadback> {
        self.readback.clone()
    }
}

#[tokio::test]
async fn e2e_scrape_score_cache_draft_prefill_and_fail_fast_pause_on_auth_error() {
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let now = Utc.with_ymd_and_hms(2026, 12, 25, 14, 0, 0).unwrap();
    let clock = FixedClock(now);
    let sink = RecordingSink::new();

    // Seed quota state so account guardrails pass.
    store
        .update_account_quota_readback(
            Platform::Mostaql,
            Some(10),
            Some(1),
            now - Duration::hours(1),
        )
        .unwrap();

    // Scrape Mostaql client-card fixture & insert into DesktopStore.
    let detail = parser_for(Platform::Mostaql).parse_detail(MOSTAQL_CLIENT_CARD_FIXTURE);
    let job = ScrapedJob {
        platform: Platform::Mostaql,
        external_id: "77701".into(),
        title: "Build Rust + SQLite Desktop Monitoring Service".into(),
        description: detail.description.clone().unwrap_or_default(),
        url: "https://mostaql.com/project/77701".into(),
        budget_min: detail.budget_min,
        budget_max: detail.budget_max,
        currency: detail.currency,
        budget_raw: detail.budget_raw,
        category: Some("برمجة، تطوير المواقع والتطبيقات".into()),
        skills: vec!["Rust".into(), "SQLite".into()],
        offers_count: detail.offers_count,
        project_type: detail.project_type,
        renew_every: detail.renew_every,
        renew_raw: detail.renew_raw,
        duration_raw: detail.duration_raw,
        duration_days: detail.duration_days,
        project_status: detail.project_status,
        client_metrics_json: detail.client_metrics_json,
        posted_at: Some(now - Duration::minutes(15)),
        posted_raw: None,
        scraped_at: now,
    };
    let dj = store
        .insert_incoming_job(
            &job,
            JobSource::Server,
            Some(1),
            &[],
            NotificationState::NotMatched,
        )
        .unwrap()
        .unwrap();

    let llm = MockLlm {
        score_calls: AtomicUsize::new(0),
        draft_calls: AtomicUsize::new(0),
        score_json: r#"{
            "score": 88,
            "client_trust_score": 84,
            "fit_score": 92,
            "budget_score": 86,
            "decision": "apply",
            "rationale": "Strong Rust + SQLite match and 75% hiring rate.",
            "risk_flags": [],
            "suggested_bid": 340,
            "suggested_days": 10
        }"#
        .into(),
        draft_text: "I reviewed your Rust and SQLite requirements carefully and can deliver the service with automated tests within 10 days.".into(),
    };

    // First run calls Stage 2a + Stage 2b and queues a clean draft.
    let out1 = evaluate_and_draft_job(
        &store, &clock, &NoopHttp, None, &llm, &sink, &dj, true, true, false,
    )
    .await
    .unwrap();
    assert!(!out1.from_cache);
    assert_eq!(out1.decision.decision, ApplyDecisionKind::Apply);
    assert_eq!(out1.decision.score, Some(88));
    assert_eq!(llm.score_calls.load(Ordering::SeqCst), 1);
    assert_eq!(llm.draft_calls.load(Ordering::SeqCst), 1);
    let draft = out1.draft.expect("queued draft produced");
    assert_eq!(draft.status, DraftStatus::Queued);
    assert!(draft.linter_flags.is_empty());

    // Second run hits Stage 2a cache (zero extra score_job calls!).
    let out2 = evaluate_and_draft_job(
        &store, &clock, &NoopHttp, None, &llm, &sink, &dj, true, false, false,
    )
    .await
    .unwrap();
    assert!(out2.from_cache);
    assert_eq!(llm.score_calls.load(Ordering::SeqCst), 1);

    // Pre-fill in Browser handoff via SubmissionBridge syncs DOM readback & marks prefilled.
    let bridge_ok = MockBridge {
        outcome: Mutex::new(AutofillDispatchOutcome::Prefilled {
            request_id: "r1".into(),
            tab_url: Some(job.url.clone()),
        }),
        readback: Some(AccountReadback {
            platform: Platform::Mostaql,
            available_bids: Some(9),
            active_projects_count: Some(1),
            observed_at: now,
        }),
        captured_reqs: Mutex::new(Vec::new()),
    };
    let handoff = handoff_draft_to_prefill(
        &store,
        &clock,
        &bridge_ok,
        &sink,
        &dj,
        &draft,
        PrefillPricingConfig::default(),
    )
    .unwrap();
    assert!(matches!(handoff, AutofillDispatchOutcome::Prefilled { .. }));
    assert_eq!(
        store
            .get_proposal_sync_state(Platform::Mostaql)
            .unwrap()
            .available_bids,
        Some(9)
    );
    assert_eq!(
        bridge_ok.captured_reqs.lock().unwrap()[0].amount,
        Some(340.0)
    );

    // Auth failure (LoginRequired) immediately pauses global policy and sends notification.
    let bridge_auth_fail = MockBridge {
        outcome: Mutex::new(AutofillDispatchOutcome::Rejected {
            request_id: "r2".into(),
            status: AutofillStatus::LoginRequired,
            reason: "Logged out on mostaql.com".into(),
            tab_url: None,
        }),
        readback: None,
        captured_reqs: Mutex::new(Vec::new()),
    };
    let _ = handoff_draft_to_prefill(
        &store,
        &clock,
        &bridge_auth_fail,
        &sink,
        &dj,
        &draft,
        PrefillPricingConfig::default(),
    )
    .unwrap();
    let pol = store.get_apply_policy().unwrap();
    assert!(pol.global_paused);
    assert!(pol.pause_reason.as_deref().unwrap().contains("Auth"));
    assert_eq!(sink.prefill_failures.lock().unwrap().len(), 1);
}

#[test]
fn headless_ui_settings_prefill_instant_save_and_applications_drafts_review_queue() {
    // 1. Settings -> Prefill: scoring policy instant-save + revert on invalid leave.
    let mut state = AppState::empty();
    state.seed_demo_data();
    state.open_settings(SettingsTab::Prefill);
    assert!(state.any_explicit_editor_dirty().is_none());

    // Valid edit persists immediately on instant-save.
    state.pol_min_score_input = rune::TextEdit::new("85");
    state.save_scoring_policy_instant(false);
    assert_eq!(state.apply_policy.min_llm_score, 85);

    // Invalid transient edit leaves saved policy untouched; switching tabs reverts and proceeds.
    state.pol_min_score_input = rune::TextEdit::new("abc");
    state.save_scoring_policy_instant(false);
    assert_eq!(state.apply_policy.min_llm_score, 85);
    assert_eq!(state.pol_min_score_input.text, "abc");

    state.request_switch_settings_tab(SettingsTab::Appearance);
    assert!(state.unsaved_dialog.is_none());
    assert_eq!(state.settings_tab, SettingsTab::Appearance);
    assert_eq!(state.apply_policy.min_llm_score, 85);
    assert_eq!(state.pol_min_score_input.text, "85");
    assert!(
        state
            .pending_toasts_snapshot()
            .iter()
            .any(|t| t.message.contains("Minimum score to apply"))
    );

    // Single unified active projects limit updates both policy and profile caps.
    state.apply_policy.active_project_limit = 5;
    state.freelancer_profile.active_project_cap = 2;
    state.pol_active_limit_input = rune::TextEdit::new("4");
    state.save_scoring_policy_instant(true);
    assert_eq!(state.apply_policy.active_project_limit, 4);
    assert_eq!(state.freelancer_profile.active_project_cap, 4);

    // Render Settings -> Prefill headless and verify key controls exist with clean copy.
    state.open_settings(SettingsTab::Prefill);
    let mut rt = Runtime::new(
        state,
        radar_desktop::ui::view,
        (1220.0, 760.0),
        Env::default(),
    );
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.find("settings-scoring-policy-section").is_some());
    assert!(rt.find("settings-client-screening-section").is_some());
    assert!(rt.find("settings-client-workload-section").is_some());
    assert!(rt.find("settings-safety-limits-section").is_some());
    assert!(rt.find("settings-freelancer-profile-section").is_some());
    assert!(rt.find("settings-quota-readout-section").is_some());
    assert!(rt.find("scoring-audit-log-list").is_some());
    assert!(rt.find("pol-allow-new-client-toggle").is_some());
    assert!(rt.find("pol-allow-missing-client-toggle").is_some());
    assert!(rt.find("fp-active-cap-input").is_none());
    assert!(rt.find("default-tpl-empty-new-btn").is_none());
    let rendered = rt
        .elements()
        .iter()
        .filter(|e| !e.exiting)
        .filter_map(|e| e.text.as_deref().or(e.label.as_deref()))
        .collect::<Vec<_>>()
        .join("\n");
    let settings_body = rendered
        .split_once("\nBid defaults\n")
        .map(|(_, rest)| rest)
        .expect("Bid defaults section should render in Settings -> Prefill");
    assert!(
        !settings_body.contains(" & "),
        "Settings -> Prefill copy should not contain ' & ': {settings_body}"
    );

    // Verify empty-state cards (Templates, Decision history, Personas) never overflow vertically.
    let mut empty_state = AppState::empty();
    empty_state.seed_demo_data();
    empty_state.default_templates.clear();
    empty_state.apply_audit_log.clear();
    empty_state.personas.clear();
    empty_state.open_settings(SettingsTab::Prefill);
    let mut rte = Runtime::new(
        empty_state,
        radar_desktop::ui::view,
        (960.0, 620.0),
        Env::default(),
    );
    for _ in 0..3 {
        rte.frame(1.0 / 60.0);
    }
    for card_key in ["default-tpl-empty-state", "audit-log-empty-state"] {
        let card_rect = rte
            .elements()
            .iter()
            .find(|e| !e.exiting && e.key.as_deref() == Some(card_key))
            .unwrap_or_else(|| panic!("{card_key} should render"))
            .rect;
        assert!(
            card_rect[3] >= 90.0,
            "{card_key} height too small to contain wrapped text: {card_rect:?}"
        );
        for el in rte.elements() {
            if el.exiting || el.text.is_none() {
                continue;
            }
            let t = el.text.as_deref().unwrap_or("");
            let matches_card = match card_key {
                "default-tpl-empty-state" => {
                    t.contains("No saved templates yet") || t.contains("Create a plain-text")
                }
                "audit-log-empty-state" => {
                    t.contains("No decisions yet") || t.contains("Scored jobs, skipped checks")
                }
                _ => false,
            };
            if matches_card {
                assert!(
                    el.rect[1] >= card_rect[1] + 16.0
                        && el.rect[1] + el.rect[3] <= card_rect[1] + card_rect[3] - 16.0,
                    "{card_key} text '{t}' overflows card bounds {card_rect:?}: {:?}",
                    el.rect
                );
            }
        }
    }

    // 2. Applications -> Drafts: ranked queue, linter flags, inline edit blocks shortcuts, regenerate confirm.
    let mut drafts_state = AppState::empty();
    drafts_state.seed_demo_data();
    drafts_state.sidebar_view = SidebarView::Applications;
    drafts_state.applications_tab = ApplicationsTab::Drafts;
    drafts_state.select_draft_in_applications(2); // user_edited=true draft with linter flags
    assert!(!drafts_state.should_block_single_key_shortcuts());
    drafts_state.inline_editor_focused = true;
    assert!(drafts_state.should_block_single_key_shortcuts());
    drafts_state.inline_editor_focused = false;

    // Requesting regenerate on user_edited=true opens overwrite confirmation modal.
    drafts_state.request_regenerate_draft(2);
    assert_eq!(drafts_state.draft_regenerate_confirm, Some(2));
    assert!(drafts_state.should_block_single_key_shortcuts());

    let mut rtd = Runtime::new(
        drafts_state,
        radar_desktop::ui::view,
        (1220.0, 760.0),
        Env::default(),
    );
    for _ in 0..3 {
        rtd.frame(1.0 / 60.0);
    }
    assert!(rtd.find("draft-score-breakdown").is_some());
    assert!(rtd.find("draft-linter-flags").is_some());
    assert!(rtd.find("draft-inline-editor").is_some());
    assert!(rtd.find("draft-prefill-2").is_some());
    assert!(rtd.find("draft-regenerate-confirm").is_some());
}

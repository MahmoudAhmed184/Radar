use chrono::{Duration, TimeZone, Utc};
use radar_core::{
    AccountReadback, ApplyDecisionKind, AutofillStatus, BoxFuture, BridgeTarget, Clock,
    DraftLlmRequest, DraftStatus, EstimateExecutionMode, ExecutionMode, HealthWarning, HttpRequest,
    HttpResponse, HttpTransport, JobSource, LlmClient, LlmError, NotificationState,
    NotificationTraySink, Platform, PrefillPricingConfig, PrefillRequest, ScoreLlmRequest,
    ScoreProvenance, ScoreTier, ScrapedJob, ThinkingLevel, TransportError, parser_for,
};
use radar_desktop::actions::{BridgeDispatchPort, BridgeDispatchResult};
use radar_desktop::ui::state::{AppState, ApplicationsTab, SettingsTab, SidebarView};
use radar_desktop::{
    AutofillDispatchOutcome, DesktopEngine, ScoringRefinementProviders, SubmissionBridge,
    evaluate_and_draft_job, handoff_draft_to_prefill,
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
        offers_count_is_lower_bound: false,
        project_type: detail.project_type,
        renew_every: detail.renew_every,
        renew_raw: detail.renew_raw,
        duration_raw: detail.duration_raw,
        duration_days: detail.duration_days,
        project_status: detail.project_status,
        client_metrics_json: detail.client_metrics_json,
        attachments_json: None,
        last_activity_at: None,
        agreed_price: None,
        agreed_duration_days: None,
        views_count: None,
        work_started_at: None,
        completed_at: None,
        category_id: None,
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
            "semantic_fit_delta": 8,
            "budget_realism_delta": 4,
            "hidden_risk_flags": ["Requires WAL snapshot tests"],
            "estimated_days": 14,
            "rationale": "Strong implicit Rust + SQLite desktop fit with realistic budget."
        }"#
        .into(),
        draft_text: "I reviewed your Rust and SQLite requirements carefully and can deliver the service with automated tests within 10 days.".into(),
    };

    // Offline / toggle-off default static run succeeds with zero API calls and StaticOnly provenance.
    let static_run = evaluate_and_draft_job(
        &store,
        &clock,
        &NoopHttp,
        None,
        None,
        ScoringRefinementProviders::default(),
        &sink,
        &dj,
        true,
        true,
        false,
    )
    .await
    .unwrap();
    assert!(!static_run.from_cache);
    assert!(!static_run.decision.llm_refined);
    assert_eq!(
        static_run.decision.provenance(),
        ScoreProvenance::StaticOnly
    );
    assert!(static_run.decision.score.is_some());
    assert!(static_run.decision.score_tier.is_some());
    assert!(static_run.decision.baseline_score.is_none());
    assert!(!static_run.decision.top_reasons.is_empty());
    assert!(static_run.draft.is_none());
    assert!(static_run.fallback_reason.is_none());
    assert_eq!(llm.score_calls.load(Ordering::SeqCst), 0);

    // Even when an LLM provider is supplied, toggle-off (default) makes zero score or draft calls.
    let disabled_run = evaluate_and_draft_job(
        &store,
        &clock,
        &NoopHttp,
        None,
        None,
        ScoringRefinementProviders {
            llm: Some(&llm),
            gemini_api_key: Some("sk-test"),
            ..ScoringRefinementProviders::default()
        },
        &sink,
        &dj,
        true,
        true,
        false,
    )
    .await
    .unwrap();
    assert!(disabled_run.from_cache);
    assert!(!disabled_run.decision.llm_refined);
    assert!(disabled_run.draft.is_none());
    assert_eq!(llm.score_calls.load(Ordering::SeqCst), 0);
    assert_eq!(llm.draft_calls.load(Ordering::SeqCst), 0);

    // Enable Scoring (DirectApi) + Drafting (DirectApi) + privacy confirmation.
    let mut ai_cfg = store.get_ai_settings().unwrap();
    ai_cfg.gemini_privacy_confirmed = true;
    ai_cfg.scoring.enabled = true;
    ai_cfg.scoring.mode = EstimateExecutionMode::DirectApi;
    ai_cfg.drafting.mode = ExecutionMode::DirectApi;
    store.update_ai_settings(&ai_cfg).unwrap();

    // Next run upgrades StaticOnly to LlmRefined (preserving deterministic baseline alongside
    // refined fields and keeping Rust-owned client_trust & suggested_bid) and queues a clean draft.
    let out1 = evaluate_and_draft_job(
        &store,
        &clock,
        &NoopHttp,
        None,
        None,
        ScoringRefinementProviders {
            llm: Some(&llm),
            gemini_api_key: Some("sk-test"),
            ..ScoringRefinementProviders::default()
        },
        &sink,
        &dj,
        true,
        true,
        false,
    )
    .await
    .unwrap();
    assert!(!out1.from_cache);
    assert!(out1.decision.llm_refined);
    assert_eq!(out1.decision.provenance(), ScoreProvenance::LlmRefined);
    assert_eq!(out1.decision.decision, ApplyDecisionKind::Apply);
    assert_eq!(out1.decision.score_tier, Some(ScoreTier::High));
    assert_eq!(out1.decision.baseline_score, static_run.decision.score);
    assert_eq!(
        out1.decision.baseline_sub_scores,
        static_run.decision.sub_scores
    );
    assert_eq!(
        out1.decision.baseline_score_tier,
        static_run.decision.score_tier
    );
    assert_eq!(
        out1.decision.baseline_decision,
        Some(static_run.decision.decision)
    );
    assert_eq!(
        out1.decision.refinement_mode,
        Some(EstimateExecutionMode::DirectApi)
    );
    assert_eq!(
        out1.decision.sub_scores.as_ref().unwrap().client_trust,
        static_run
            .decision
            .sub_scores
            .as_ref()
            .unwrap()
            .client_trust
    );
    assert!(
        out1.decision
            .risk_flags
            .iter()
            .any(|f| f == "Requires WAL snapshot tests")
    );
    assert_eq!(llm.score_calls.load(Ordering::SeqCst), 1);
    assert_eq!(llm.draft_calls.load(Ordering::SeqCst), 1);
    let draft = out1.draft.expect("queued draft produced");
    assert_eq!(draft.status, DraftStatus::Queued);
    assert!(draft.linter_flags.is_empty());

    // Second run hits Stage 2a cache AND skips Stage 2b auto-drafting because a draft already exists
    // — even with no providers (offline) and `allow_drafting = true`!
    let out2 = evaluate_and_draft_job(
        &store,
        &clock,
        &NoopHttp,
        None,
        None,
        ScoringRefinementProviders::default(),
        &sink,
        &dj,
        true,
        true,
        false,
    )
    .await
    .unwrap();
    assert!(out2.from_cache);
    assert!(out2.decision.llm_refined);
    assert!(out2.draft.is_none());
    assert_eq!(llm.score_calls.load(Ordering::SeqCst), 1);
    assert_eq!(llm.draft_calls.load(Ordering::SeqCst), 1);

    // Changing `scoring.thinking_level` invalidates LLM cache, so `llm = Some` calls again.
    ai_cfg.scoring.thinking_level = ThinkingLevel::Minimal;
    store.update_ai_settings(&ai_cfg).unwrap();
    let out_min = evaluate_and_draft_job(
        &store,
        &clock,
        &NoopHttp,
        None,
        None,
        ScoringRefinementProviders {
            llm: Some(&llm),
            gemini_api_key: Some("sk-test"),
            ..ScoringRefinementProviders::default()
        },
        &sink,
        &dj,
        true,
        false,
        false,
    )
    .await
    .unwrap();
    assert!(!out_min.from_cache);
    assert_eq!(llm.score_calls.load(Ordering::SeqCst), 2);

    // Restore `Low` thinking level; changing `detail_status` also invalidates cache.
    ai_cfg.scoring.thinking_level = ThinkingLevel::Low;
    store.update_ai_settings(&ai_cfg).unwrap();
    let mut dj_enriched = dj.clone();
    dj_enriched.detail_status = if dj.detail_status == radar_core::DetailFetchStatus::Ready {
        radar_core::DetailFetchStatus::Deferred
    } else {
        radar_core::DetailFetchStatus::Ready
    };
    let out3 = evaluate_and_draft_job(
        &store,
        &clock,
        &NoopHttp,
        None,
        None,
        ScoringRefinementProviders {
            llm: Some(&llm),
            gemini_api_key: Some("sk-test"),
            ..ScoringRefinementProviders::default()
        },
        &sink,
        &dj_enriched,
        true,
        false,
        false,
    )
    .await
    .unwrap();
    assert!(!out3.from_cache);
    assert_eq!(llm.score_calls.load(Ordering::SeqCst), 3);

    // Pre-fill in Browser handoff via SubmissionBridge syncs DOM readback & marks prefilled.
    let bridge_ok = MockBridge {
        outcome: Mutex::new(AutofillDispatchOutcome::Prefilled {
            request_id: "r1".into(),
            tab_url: Some(job.url.clone()),
            form_limits: None,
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
        static_run.decision.suggested_bid
    );

    // Auth failure (LoginRequired) immediately pauses global policy and sends notification.
    let bridge_auth_fail = MockBridge {
        outcome: Mutex::new(AutofillDispatchOutcome::Rejected {
            request_id: "r2".into(),
            status: AutofillStatus::LoginRequired,
            reason: "Logged out on mostaql.com".into(),
            tab_url: None,
            form_limits: None,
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
    assert!(pol.all_workflow_paused());
    assert!(pol.pause_reason.as_deref().unwrap().contains("Auth"));
    assert_eq!(sink.prefill_failures.lock().unwrap().len(), 1);
}

#[test]
fn headless_ui_settings_prefill_instant_save_and_applications_drafts_review_queue() {
    // 1. Settings -> Prefill: scoring policy instant-save + revert on invalid leave.
    let mut state = AppState::empty();
    state.seed_demo_data();
    state.open_settings(SettingsTab::Scoring);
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

    // Active projects limit updates `ApplyPolicy.active_project_limit` solely without silently
    // overwriting `FreelancerProfile.active_project_cap` (#93).
    state.apply_policy.active_project_limit = 5;
    state.freelancer_profile.active_project_cap = 2;
    state.pol_active_limit_input = rune::TextEdit::new("4");
    state.save_scoring_policy_instant(true);
    assert_eq!(state.apply_policy.active_project_limit, 4);
    assert_eq!(state.freelancer_profile.active_project_cap, 2);

    // Editable High / Mid / Low band thresholds and sub-score weights persist & sync lockstep.
    state.pol_high_threshold_input = rune::TextEdit::new("78");
    state.save_scoring_policy_instant(false);
    assert_eq!(state.apply_policy.high_score_threshold, 78);

    state.pol_mid_threshold_input = rune::TextEdit::new("55");
    state.save_scoring_policy_instant(false);
    assert_eq!(state.apply_policy.mid_score_threshold, 55);
    assert_eq!(state.pol_mid_threshold_input.text, "55");
    assert_eq!(state.apply_policy.low_score_max(), 54);

    state.pol_weight_client_trust_input = rune::TextEdit::new("20");
    state.pol_weight_fit_input = rune::TextEdit::new("55");
    state.pol_weight_budget_input = rune::TextEdit::new("25");
    state.save_scoring_policy_instant(false);
    assert_eq!(state.apply_policy.weight_client_trust, 20);
    assert_eq!(state.apply_policy.weight_fit, 55);
    assert_eq!(state.apply_policy.weight_budget, 25);

    // Render Settings -> Scoring, Score check, Profile, Guardrails, Platforms, and Activity headless.
    state.open_settings(SettingsTab::Scoring);
    let mut rt = Runtime::new(
        state,
        radar_desktop::ui::view,
        (1220.0, 760.0),
        Env::default(),
    );
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.find("scoring-status-row").is_some());
    assert!(rt.find("scoring-open-guardrails-btn").is_some());
    assert!(rt.find("settings-scoring-policy-section").is_some());
    assert!(rt.find("settings-score-bands-section").is_some());
    assert!(rt.find("pol-high-threshold-input").is_some());
    assert!(rt.find("pol-mid-threshold-input").is_some());
    assert!(rt.find("pol-band-preview").is_some());
    assert!(rt.find("pol-weight-client-trust-input").is_some());
    assert!(rt.find("pol-weight-fit-input").is_some());
    assert!(rt.find("pol-weight-budget-input").is_some());
    assert!(rt.find("pol-weights-preview").is_some());
    assert!(rt.find("settings-client-screening-section").is_some());
    assert!(rt.find("settings-client-workload-section").is_some());
    assert!(rt.find("pol-allow-new-client-toggle").is_some());
    assert!(rt.find("pol-allow-missing-client-toggle").is_some());
    assert!(rt.find("scoring-global-pause-toggle").is_none());

    rt.update(|s, _| s.open_settings(SettingsTab::ScoreCheck));
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.find("settings-scoring-model-section").is_some());
    assert!(rt.find("scoring-model-enabled-toggle").is_some());
    assert!(rt.find("scoring-model-status-badge").is_some());
    assert!(rt.find("scoring-model-issue-link").is_none());

    rt.update(|s, _| s.open_settings(SettingsTab::Profile));
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.find("settings-freelancer-profile-section").is_some());
    assert!(rt.find("profile-open-khamsat-btn").is_some());
    assert!(rt.find("fp-active-cap-input").is_none());

    rt.update(|s, _| s.open_settings(SettingsTab::Guardrails));
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.find("guardrails-pause-job-scoring-toggle").is_some());
    assert!(rt.find("guardrails-pause-draft-regen-toggle").is_some());
    assert!(rt.find("guardrails-pause-prefill-handoff-toggle").is_some());
    assert!(rt.find("guardrails-pause-auto-apply-toggle").is_some());
    assert!(rt.find("settings-guardrails-account-section").is_some());
    assert!(rt.find("settings-guardrails-pacing-section").is_some());
    assert!(rt.find("pol-enforce-account-guardrails-toggle").is_some());

    rt.update(|s, _| s.open_platform_settings(Some(Platform::Kafiil)));
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.find("settings-kafiil-quota-row").is_some());

    rt.update(|s, _| s.open_platform_settings(Some(Platform::Nafezly)));
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.find("settings-nafezly-quota-row").is_some());

    rt.update(|s, _| s.open_settings(SettingsTab::Activity));
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.find("scoring-audit-log-list").is_some());
    assert!(rt.find("default-tpl-empty-new-btn").is_none());

    // 2. Applications -> Drafts: ranked queue, linter flags, inline edit blocks shortcuts, regenerate confirm (same Runtime).
    rt.update(|st, _| {
        st.request_close_settings();
        st.sidebar_view = SidebarView::Applications;
        st.applications_tab = ApplicationsTab::Drafts;
        st.select_draft_in_applications(2); // user_edited=true draft with linter flags
        assert!(!st.should_block_single_key_shortcuts());
        st.inline_editor_focused = true;
        assert!(st.should_block_single_key_shortcuts());
        st.inline_editor_focused = false;
        st.request_regenerate_draft(2);
        assert_eq!(st.draft_regenerate_confirm, Some(2));
        assert!(st.should_block_single_key_shortcuts());
    });
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.find("draft-score-breakdown").is_some());
    assert!(rt.find("draft-detail-tier-badge").is_some());
    assert!(rt.find("draft-detail-provenance-badge").is_some());
    assert!(rt.find("draft-linter-flags").is_some());
    assert!(rt.find("draft-inline-editor").is_some());
    assert!(rt.find("draft-prefill-2").is_some());
    assert!(rt.find("draft-regenerate-confirm").is_some());

    // 3. Inbox inspector displays tier + static/LLM provenance badges cleanly.
    rt.update(|st, _| {
        st.draft_regenerate_confirm = None;
        st.sidebar_view = SidebarView::Inbox;
        st.select_job(1);
    });
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.find("detail-decision-card").is_some());
    assert!(rt.find("detail-tier-badge").is_some());
    assert!(rt.find("detail-score-provenance-badge").is_some());
    assert!(rt.find("detail-baseline-score").is_some());
}

#[test]
fn desktop_engine_scores_scraped_jobs_statically_on_arrival_offline() {
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("arrival.db")).unwrap();
    let now = Utc.with_ymd_and_hms(2026, 12, 28, 12, 0, 0).unwrap();
    let engine = DesktopEngine::new(
        store.clone(),
        std::sync::Arc::new(NoopHttp),
        std::sync::Arc::new(FixedClock(now)),
        std::sync::Arc::new(RecordingSink::new()),
    );

    // Arrival of a Nafezly job with no inline client metrics must score offline as Mid/High (never Low).
    let nafezly_job = ScrapedJob {
        platform: Platform::Nafezly,
        external_id: "naf-92".into(),
        title: "Build Rust CLI Data Processor".into(),
        description: "Need a clean Rust command line utility with unit tests.".into(),
        url: "https://nafezly.com/project/naf-92".into(),
        budget_min: Some(250.0),
        budget_max: Some(500.0),
        currency: Some("USD".into()),
        budget_raw: Some("$250 - $500".into()),
        category: Some("برمجة وتطوير".into()),
        skills: vec!["Rust".into()],
        offers_count: Some(2),
        offers_count_is_lower_bound: false,
        project_type: Some(radar_core::ProjectType::Fixed),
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
        posted_at: Some(now - Duration::minutes(5)),
        posted_raw: None,
        scraped_at: now,
    };

    let inserted = engine
        .ingest_job_with_mode(
            &nafezly_job,
            JobSource::LocalFallback,
            None,
            radar_core::NotificationDispatchMode::CatchUp,
        )
        .unwrap()
        .expect("job inserted");

    let decisions = store.list_latest_apply_decisions().unwrap();
    let dec = decisions
        .get(&inserted.id)
        .expect("static decision persisted synchronously on arrival");
    assert!(!dec.llm_refined);
    assert_eq!(dec.provenance(), ScoreProvenance::StaticOnly);
    assert!(dec.score.is_some());
    assert_ne!(dec.score_tier, Some(ScoreTier::Low));
    assert!(dec.suggested_bid.is_some());
    assert_eq!(dec.suggested_days, Some(7));
    assert!((2..=3).contains(&dec.top_reasons.len()));
}

#[test]
fn composer_lints_drafts_keeps_inflight_offer_and_selects_scoring_examples() {
    let mut s = AppState::empty();
    s.seed_demo_data();
    s.all_drafts.clear();

    // Opening Composer on English job #1 auto-selects English persona instead of Arabic default.
    s.open_composer_for_job(1);
    let en_persona_id = s
        .personas
        .iter()
        .find(|p| p.language == radar_core::PersonaLanguage::En)
        .unwrap()
        .id
        .clone();
    assert_eq!(
        s.composer.as_ref().and_then(|c| c.persona_id.as_deref()),
        Some(en_persona_id.as_str())
    );

    // Toggling style examples uses `select_scoring_style_examples` (prefers matching language/skills).
    s.toggle_composer_include_examples();
    assert!(s.composer.as_ref().unwrap().include_style_examples);
    assert!(!s.composer.as_ref().unwrap().selected_example_ids.is_empty());

    // Saving Composer draft populates `linter_flags`.
    s.composer.as_mut().unwrap().body =
        rune::TextEdit::new("Hi [insert timeline], contact me on whatsapp please.");
    s.close_composer();
    assert_eq!(s.all_drafts.len(), 1);
    assert!(
        s.all_drafts[0]
            .linter_flags
            .iter()
            .any(|f| f == "unfilled_placeholder")
    );
    assert!(
        s.all_drafts[0]
            .linter_flags
            .iter()
            .any(|f| f == "off_platform_whatsapp")
    );
}

#[test]
fn headless_inbox_displays_quality_badges_tooltips_filter_and_sort() {
    use radar_desktop::ui::state::{InboxSortOrder, QualityTierFilter};

    let mut s = AppState::empty();
    s.seed_demo_data();
    // Ensure demo jobs span High (AI refined), Mid (static), and Low (static).
    let tiers: Vec<ScoreTier> = s
        .jobs
        .iter()
        .filter_map(|j| s.effective_quality_tier_for_job(j))
        .collect();
    assert!(
        tiers.contains(&ScoreTier::High),
        "expected High tier in {tiers:?}"
    );
    assert!(
        tiers.contains(&ScoreTier::Mid),
        "expected Mid tier in {tiers:?}"
    );
    assert!(
        tiers.contains(&ScoreTier::Low),
        "expected Low tier in {tiers:?}"
    );
    // Khamsat job #2 has missing client metrics & budget: both sub-scores must stay strictly neutral (70).
    let j2_dec = s
        .apply_decisions
        .get(&2)
        .expect("decision for Khamsat job 2");
    assert_eq!(j2_dec.sub_scores.as_ref().unwrap().client_trust, 70);
    assert_eq!(j2_dec.sub_scores.as_ref().unwrap().budget, 70);
    // Its Low tier comes solely from 0 skill overlap against target_skills (Rust/TypeScript/SQLite).
    assert!(
        j2_dec
            .top_reasons
            .iter()
            .any(|r| r.contains("No overlap with target skills")),
        "expected skill-overlap reason on job 2: {:?}",
        j2_dec.top_reasons
    );

    // Verify quality filter narrows Inbox cleanly.
    s.set_inbox_quality_filter(QualityTierFilter::High);
    assert!(
        s.visible_jobs()
            .iter()
            .all(|j| s.effective_quality_tier_for_job(j) == Some(ScoreTier::High))
    );
    assert_eq!(s.list_active_filter_count(), 1);

    s.set_inbox_quality_filter(QualityTierFilter::Low);
    assert!(!s.visible_jobs().is_empty());
    assert!(
        s.visible_jobs()
            .iter()
            .all(|j| s.effective_quality_tier_for_job(j) == Some(ScoreTier::Low))
    );

    // Verify sorting High -> Low and Low -> High.
    s.set_inbox_quality_filter(QualityTierFilter::All);
    s.set_inbox_sort_order(InboxSortOrder::QualityHighFirst);
    let high_first_ranks: Vec<u8> = s
        .visible_jobs()
        .iter()
        .filter_map(|j| {
            s.effective_quality_tier_for_job(j)
                .map(ScoreTier::sort_rank)
        })
        .collect();
    assert!(
        high_first_ranks.windows(2).all(|w| w[0] >= w[1]),
        "{high_first_ranks:?}"
    );

    s.set_inbox_sort_order(InboxSortOrder::QualityLowFirst);
    let low_first_ranks: Vec<u8> = s
        .visible_jobs()
        .iter()
        .filter_map(|j| {
            s.effective_quality_tier_for_job(j)
                .map(ScoreTier::sort_rank)
        })
        .collect();
    assert!(
        low_first_ranks.windows(2).all(|w| w[0] <= w[1]),
        "{low_first_ranks:?}"
    );

    // Render Inbox headless and verify row badge, header badge, tooltip reasons, and filter popover.
    s.clear_list_filters_for_current_view();
    assert_eq!(s.list_active_filter_count(), 0);
    s.sidebar_view = SidebarView::Inbox;
    s.selected_job_id = Some(1);
    s.list_filter_menu_open = true;
    let mut rt = Runtime::new(s, radar_desktop::ui::view, (1220.0, 760.0), Env::default());
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }
    let els = rt.elements();
    let row_badge = els
        .iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some("job-quality-badge-1"))
        .expect("row badge for job 1");
    assert!(
        row_badge
            .help
            .as_deref()
            .unwrap_or("")
            .contains("AI refined"),
        "expected AI refined tooltip on job 1 badge: {:?}",
        row_badge.help
    );
    assert!(
        row_badge.help.as_deref().unwrap_or("").contains("78%"),
        "expected top reason in tooltip on job 1 badge: {:?}",
        row_badge.help
    );
    assert!(rt.find("detail-header-score-badge").is_some());
    assert!(rt.find("job-quality-badge-2").is_some());
    assert!(rt.find("job-quality-badge-3").is_some());
    assert!(rt.find("job-quality-badge-4").is_some());
    for key in [
        "inbox-tier-seg",
        "inbox-tier-all",
        "inbox-tier-high",
        "inbox-tier-mid",
        "inbox-tier-low",
        "inbox-sort-seg",
        "inbox-sort-newest",
        "inbox-sort-high",
        "inbox-sort-low",
    ] {
        assert!(
            rt.find(key).is_some(),
            "missing Inbox filter/sort key: {key}"
        );
    }

    // Close filter popover and verify hovering both row and header quality badges actually opens
    // Rune's tooltip with the top contributing signals (not occluded by the card press handler).
    rt.update(|st, _| st.list_filter_menu_open = false);
    rt.frame(0.01);
    rt.frame(0.01);
    for (badge_key, expected_substr) in [
        ("job-quality-badge-1", "Good hiring rate (78%)"),
        ("job-quality-badge-2", "No overlap with target skills"),
        (
            "detail-header-score-badge",
            "Budget $500–$1,000 fits target range",
        ),
    ] {
        let rect = rt
            .elements()
            .into_iter()
            .find(|e| !e.exiting && e.key.as_deref() == Some(badge_key))
            .map(|e| e.rect)
            .unwrap_or_else(|| panic!("missing rect for {badge_key}"));
        rt.pointer_move(rect[0] + rect[2] * 0.5, rect[1] + rect[3] * 0.5);
        rt.frame(0.01);
        rt.frame(0.6);
        let tip = rt
            .help_tooltip()
            .map(|(t, _)| t.to_string())
            .unwrap_or_else(|| {
                panic!("tooltip did not open when hovering {badge_key} at {rect:?}")
            });
        assert!(
            tip.contains(expected_substr),
            "expected {expected_substr:?} in tooltip for {badge_key}, got {tip:?}"
        );
        rt.pointer_move(10.0, 10.0);
        rt.frame(0.01);
    }
}

type HttpResponder = Box<dyn Fn(&str) -> Result<HttpResponse, TransportError> + Send + Sync>;
type AuthFetchResponder =
    Box<dyn Fn(Platform, &str) -> radar_desktop::bridge::AuthFetchDispatchResult + Send + Sync>;

struct ScriptedHttp {
    calls: Mutex<Vec<String>>,
    responder: HttpResponder,
}
impl HttpTransport for ScriptedHttp {
    fn get(&self, req: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
        self.calls.lock().unwrap().push(req.url.clone());
        let res = (self.responder)(&req.url);
        Box::pin(async move { res })
    }

    fn post(&self, req: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
        self.calls.lock().unwrap().push(req.url.clone());
        let res = (self.responder)(&req.url);
        Box::pin(async move { res })
    }
}

struct ScriptedAuthFetch {
    connected: bool,
    calls: Mutex<Vec<(Platform, String)>>,
    responder: AuthFetchResponder,
}
impl radar_desktop::proposal_sync::AuthFetchPort for ScriptedAuthFetch {
    fn is_connected(&self) -> bool {
        self.connected
    }
    fn auth_fetch<'a>(
        &'a self,
        _request_id: &'a str,
        platform: Platform,
        url: &'a str,
    ) -> radar_desktop::proposal_sync::AuthFetchFuture<'a> {
        self.calls.lock().unwrap().push((platform, url.to_string()));
        let res = (self.responder)(platform, url);
        Box::pin(async move { res })
    }
}

fn make_job(
    platform: Platform,
    external_id: &str,
    metrics: radar_core::ClientMetrics,
    now: chrono::DateTime<Utc>,
) -> ScrapedJob {
    ScrapedJob {
        platform,
        external_id: external_id.into(),
        title: "Build Rust API Service".into(),
        description: "Need a clean Rust + SQLite REST service.".into(),
        url: format!("https://{}/project/{external_id}", platform.host()),
        budget_min: Some(250.0),
        budget_max: Some(600.0),
        currency: Some("USD".into()),
        budget_raw: Some("$250 - $600".into()),
        category: Some("برمجة وتطوير".into()),
        skills: vec!["Rust".into(), "SQLite".into()],
        offers_count: Some(2),
        offers_count_is_lower_bound: false,
        project_type: None,
        renew_every: None,
        renew_raw: None,
        duration_raw: Some("10 أيام".into()),
        duration_days: Some(10),
        project_status: None,
        client_metrics_json: metrics.to_json_if_non_empty(),
        attachments_json: None,
        last_activity_at: None,
        agreed_price: None,
        agreed_duration_days: None,
        views_count: None,
        work_started_at: None,
        completed_at: None,
        category_id: None,
        posted_at: Some(now - Duration::minutes(10)),
        posted_raw: None,
        scraped_at: now,
    }
}

#[tokio::test]
async fn lazy_client_profile_routing_auth_fetch_caching_and_non_destructive_merge() {
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let now = Utc.with_ymd_and_hms(2026, 12, 29, 12, 0, 0).unwrap();
    let clock = FixedClock(now);
    let sink = RecordingSink::new();

    // 1. Kafiil uses public HTTP, populates client_profiles_cache, preserves inline fields,
    //    and serves subsequent evaluations from cache with zero repeat HTTP calls.
    let kafiil_inline = radar_core::ClientMetrics {
        client_id: Some("example-client".into()),
        client_name: Some("Inline Kafiil Name".into()),
        client_profile_url: Some("https://kafiil.com/u/example-client".into()),
        project_status_raw: Some("مفتوح".into()),
        avg_offer_amount: radar_core::MetricValue::Value(310.0),
        ..radar_core::ClientMetrics::default()
    };
    let kafiil_dj = store
        .insert_incoming_job(
            &make_job(Platform::Kafiil, "88001", kafiil_inline, now),
            JobSource::Server,
            Some(1),
            &[],
            NotificationState::NotMatched,
        )
        .unwrap()
        .unwrap();
    let kf_http = ScriptedHttp {
        calls: Mutex::new(Vec::new()),
        responder: Box::new(|url| {
            Ok(HttpResponse {
                status: 200,
                url: url.to_string(),
                headers: std::collections::BTreeMap::new(),
                body: include_str!("../../../fixtures/kafiil/profile.html").into(),
            })
        }),
    };
    let _ = evaluate_and_draft_job(
        &store,
        &clock,
        &kf_http,
        None,
        radar_core::client_profile_parser_for(Platform::Kafiil),
        ScoringRefinementProviders::default(),
        &sink,
        &kafiil_dj,
        false,
        false,
        false,
    )
    .await
    .unwrap();
    assert_eq!(kf_http.calls.lock().unwrap().len(), 1);
    let kf_audit = store.list_apply_audit_log(1).unwrap().pop().unwrap();
    let kf_merged = radar_core::ClientMetrics::from_json_str(
        kf_audit.client_metrics_snapshot_json.as_deref().unwrap(),
    )
    .unwrap();
    assert_eq!(kf_merged.client_name.as_deref(), Some("Inline Kafiil Name"));
    assert_eq!(kf_merged.project_status_raw.as_deref(), Some("مفتوح"));
    assert_eq!(
        kf_merged.avg_offer_amount,
        radar_core::MetricValue::Value(310.0)
    );
    assert_eq!(
        kf_merged.client_profile_url.as_deref(),
        Some("https://kafiil.com/u/example-client")
    );
    assert_eq!(
        kf_merged.client_country.as_deref(),
        Some("المملكة العربية السعودية")
    );
    assert_eq!(kf_merged.buyer_level.as_deref(), Some("1"));
    assert_eq!(kf_merged.identity_verified, Some(true));
    assert_eq!(kf_merged.phone_verified, Some(true));
    assert_eq!(kf_merged.rating, radar_core::MetricValue::Value(5.0));
    assert!(
        store
            .get_fresh_client_profile(Platform::Kafiil, "example-client", now + Duration::hours(1))
            .unwrap()
            .is_some()
    );
    let _ = evaluate_and_draft_job(
        &store,
        &clock,
        &kf_http,
        None,
        radar_core::client_profile_parser_for(Platform::Kafiil),
        ScoringRefinementProviders::default(),
        &sink,
        &kafiil_dj,
        false,
        false,
        false,
    )
    .await
    .unwrap();
    assert_eq!(kf_http.calls.lock().unwrap().len(), 1, "expected cache hit");

    // 2. Khamsat WAF HTTP 202 falls back to connected auth_fetch and caches Ok.
    let kh_inline = radar_core::ClientMetrics {
        client_id: Some("example_client".into()),
        client_name: Some("Inline Khamsat Name".into()),
        client_profile_url: Some("https://khamsat.com/user/example_client".into()),
        project_status_raw: Some("مفتوح".into()),
        ..radar_core::ClientMetrics::default()
    };
    let kh_dj = store
        .insert_incoming_job(
            &make_job(Platform::Khamsat, "88002", kh_inline, now),
            JobSource::Server,
            Some(1),
            &[],
            NotificationState::NotMatched,
        )
        .unwrap()
        .unwrap();
    let waf_http = ScriptedHttp {
        calls: Mutex::new(Vec::new()),
        responder: Box::new(|url| {
            Ok(HttpResponse {
                status: 202,
                url: url.to_string(),
                headers: std::collections::BTreeMap::new(),
                body: String::new(),
            })
        }),
    };
    let kh_auth = ScriptedAuthFetch {
        connected: true,
        calls: Mutex::new(Vec::new()),
        responder: Box::new(
            |_, url| radar_desktop::bridge::AuthFetchDispatchResult::Response {
                request_id: "r-kh".into(),
                status: radar_core::AuthFetchStatus::Ok,
                http_status: Some(200),
                content_type: Some("text/html".into()),
                final_url: Some(url.to_string()),
                body: Some(include_str!("../../../fixtures/khamsat/profile.html").into()),
                login_detected: false,
                challenge_detected: false,
                retry_after_ms: None,
                error: None,
            },
        ),
    };
    let _ = evaluate_and_draft_job(
        &store,
        &clock,
        &waf_http,
        Some(&kh_auth),
        radar_core::client_profile_parser_for(Platform::Khamsat),
        ScoringRefinementProviders::default(),
        &sink,
        &kh_dj,
        false,
        false,
        false,
    )
    .await
    .unwrap();
    assert_eq!(waf_http.calls.lock().unwrap().len(), 1);
    assert_eq!(kh_auth.calls.lock().unwrap().len(), 1);
    let kh_cached = store
        .get_fresh_client_profile(Platform::Khamsat, "example_client", now)
        .unwrap()
        .unwrap();
    assert_eq!(kh_cached.status, radar_core::ClientProfileCacheStatus::Ok);
    assert_eq!(kh_cached.profile.unwrap().phone_verified, Some(false));

    // 3. Mostaql skips public HTTP when auth_fetch is disconnected (no 401 cache pollution),
    //    then routes through auth_fetch once connected and preserves inline fields.
    let ms_inline = radar_core::ClientMetrics {
        client_id: Some("example_client".into()),
        client_name: Some("Inline Mostaql Name".into()),
        client_profile_url: Some("https://mostaql.com/u/example_client".into()),
        project_status_raw: Some("مفتوح".into()),
        avg_offer_amount: radar_core::MetricValue::Value(420.0),
        open_projects: radar_core::MetricValue::Value(3),
        ongoing_communications: radar_core::MetricValue::Value(4),
        hiring_rate: radar_core::MetricValue::Value(80.0),
        ..radar_core::ClientMetrics::default()
    };
    let ms_dj = store
        .insert_incoming_job(
            &make_job(Platform::Mostaql, "88003", ms_inline, now),
            JobSource::Server,
            Some(1),
            &[],
            NotificationState::NotMatched,
        )
        .unwrap()
        .unwrap();
    let forbid_http = ScriptedHttp {
        calls: Mutex::new(Vec::new()),
        responder: Box::new(|_| panic!("Mostaql /u/ must not call unauthenticated public HTTP")),
    };
    let disconnected_auth = ScriptedAuthFetch {
        connected: false,
        calls: Mutex::new(Vec::new()),
        responder: Box::new(|_, _| panic!("disconnected auth_fetch must not be called")),
    };
    let _ = evaluate_and_draft_job(
        &store,
        &clock,
        &forbid_http,
        Some(&disconnected_auth),
        radar_core::client_profile_parser_for(Platform::Mostaql),
        ScoringRefinementProviders::default(),
        &sink,
        &ms_dj,
        false,
        false,
        false,
    )
    .await
    .unwrap();
    assert!(
        store
            .get_fresh_client_profile(Platform::Mostaql, "example_client", now)
            .unwrap()
            .is_none()
    );

    let ms_auth = ScriptedAuthFetch {
        connected: true,
        calls: Mutex::new(Vec::new()),
        responder: Box::new(
            |_, url| radar_desktop::bridge::AuthFetchDispatchResult::Response {
                request_id: "r-ms".into(),
                status: radar_core::AuthFetchStatus::Ok,
                http_status: Some(200),
                content_type: Some("text/html".into()),
                final_url: Some(url.to_string()),
                body: Some(include_str!("../../../fixtures/mostaql/profile.html").into()),
                login_detected: false,
                challenge_detected: false,
                retry_after_ms: None,
                error: None,
            },
        ),
    };
    let _ = evaluate_and_draft_job(
        &store,
        &clock,
        &forbid_http,
        Some(&ms_auth),
        radar_core::client_profile_parser_for(Platform::Mostaql),
        ScoringRefinementProviders::default(),
        &sink,
        &ms_dj,
        false,
        false,
        false,
    )
    .await
    .unwrap();
    assert_eq!(ms_auth.calls.lock().unwrap().len(), 1);
    assert_eq!(
        ms_auth.calls.lock().unwrap()[0],
        (
            Platform::Mostaql,
            "https://mostaql.com/u/example_client".to_string()
        )
    );
    let ms_audit = store.list_apply_audit_log(1).unwrap().pop().unwrap();
    let ms_merged = radar_core::ClientMetrics::from_json_str(
        ms_audit.client_metrics_snapshot_json.as_deref().unwrap(),
    )
    .unwrap();
    assert_eq!(
        ms_merged.client_name.as_deref(),
        Some("Inline Mostaql Name")
    );
    assert_eq!(ms_merged.project_status_raw.as_deref(), Some("مفتوح"));
    assert_eq!(
        ms_merged.avg_offer_amount,
        radar_core::MetricValue::Value(420.0)
    );
    assert_eq!(ms_merged.hiring_rate, radar_core::MetricValue::Value(80.0));
    assert_eq!(ms_merged.open_projects, radar_core::MetricValue::Value(3));
    assert_eq!(
        ms_merged.ongoing_communications,
        radar_core::MetricValue::Value(4)
    );
    assert_eq!(ms_merged.client_country.as_deref(), Some("السعودية"));
    assert_eq!(
        ms_merged.completed_projects,
        radar_core::MetricValue::Value(6)
    );
    assert_eq!(ms_merged.email_verified, Some(true));
    assert_eq!(ms_merged.identity_verified, Some(false));
    assert_eq!(ms_merged.payment_verified, Some(true));

    // 4. Mostaql skips auth_fetch completely when inline metrics already have all profile fields.
    let ms_complete_dj = store
        .insert_incoming_job(
            &make_job(Platform::Mostaql, "88004", ms_merged.clone(), now),
            JobSource::Server,
            Some(1),
            &[],
            NotificationState::NotMatched,
        )
        .unwrap()
        .unwrap();
    let never_auth = ScriptedAuthFetch {
        connected: true,
        calls: Mutex::new(Vec::new()),
        responder: Box::new(|_, _| panic!("complete inline Mostaql card must skip fetch")),
    };
    let _ = evaluate_and_draft_job(
        &store,
        &clock,
        &forbid_http,
        Some(&never_auth),
        radar_core::client_profile_parser_for(Platform::Mostaql),
        ScoringRefinementProviders::default(),
        &sink,
        &ms_complete_dj,
        false,
        false,
        false,
    )
    .await
    .unwrap();
    assert!(never_auth.calls.lock().unwrap().is_empty());

    // 5. AppState::score_job_now wires client_profile_parser_for and state.auth_fetch_port.
    let engine = DesktopEngine::new(
        store,
        std::sync::Arc::new(NoopHttp),
        std::sync::Arc::new(FixedClock(now)),
        std::sync::Arc::new(RecordingSink::new()),
    );
    let mut state = AppState::empty();
    state.engine = Some(engine.clone());
    state.tokio_handle = Some(tokio::runtime::Handle::current());
    state.ai_http_transport = Some(std::sync::Arc::new(ScriptedHttp {
        calls: Mutex::new(Vec::new()),
        responder: Box::new(|_| panic!("Mostaql score_job_now must use auth_fetch")),
    }));
    let score_auth = std::sync::Arc::new(ScriptedAuthFetch {
        connected: true,
        calls: Mutex::new(Vec::new()),
        responder: Box::new(
            |_, url| radar_desktop::bridge::AuthFetchDispatchResult::Response {
                request_id: "r-ui".into(),
                status: radar_core::AuthFetchStatus::Ok,
                http_status: Some(200),
                content_type: Some("text/html".into()),
                final_url: Some(url.to_string()),
                body: Some(include_str!("../../../fixtures/mostaql/profile.html").into()),
                login_detected: false,
                challenge_detected: false,
                retry_after_ms: None,
                error: None,
            },
        ),
    });
    state.auth_fetch_port = Some(score_auth.clone());
    let ui_inline = radar_core::ClientMetrics {
        client_id: Some("ui_client".into()),
        client_name: Some("UI Inline Client".into()),
        client_profile_url: Some("https://mostaql.com/u/ui_client".into()),
        ..radar_core::ClientMetrics::default()
    };
    let ui_dj = engine
        .store
        .insert_incoming_job(
            &make_job(Platform::Mostaql, "88005", ui_inline, now),
            JobSource::Server,
            Some(1),
            &[],
            NotificationState::NotMatched,
        )
        .unwrap()
        .unwrap();
    state.jobs = vec![ui_dj.clone()];
    state.score_job_now(ui_dj.id);
    for _ in 0..50 {
        if state.drain_scoring_async_results() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(score_auth.calls.lock().unwrap().len(), 1);
    let ui_cached = engine
        .store
        .get_fresh_client_profile(Platform::Mostaql, "ui_client", now)
        .unwrap()
        .expect("score_job_now populated client_profiles_cache");
    assert_eq!(
        ui_cached.profile.unwrap().completed_projects,
        radar_core::MetricValue::Value(6)
    );
}

#[test]
fn handoff_draft_to_prefill_handles_already_bid_without_marking_failed_or_pausing() {
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let now = Utc.with_ymd_and_hms(2026, 12, 26, 12, 0, 0).unwrap();
    let clock = FixedClock(now);
    let sink = RecordingSink::new();

    let job = make_job(
        Platform::Mostaql,
        "88099",
        radar_core::ClientMetrics::default(),
        now,
    );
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
    assert!(!dj.is_applied);

    let draft = store
        .save_or_regenerate_draft(
            &radar_core::ProposalDraft {
                id: 0,
                job_id: Some(dj.id),
                platform: Platform::Mostaql,
                external_job_id: Some(job.external_id.clone()),
                system_prompt_id: None,
                template_id: None,
                prompt_template_id: None,
                draft_text: "Experienced Rust developer ready to deliver.".into(),
                model_name: None,
                execution_mode: Some(radar_core::ExecutionMode::DirectApi),
                provider: Some("gemini".into()),
                prompt_snapshot: None,
                suggested_bid: Some(200.0),
                suggested_days: Some(5),
                currency: Some("USD".into()),
                request_id: None,
                error_reason: None,
                expires_at: None,
                user_edited: false,
                style_example_ids: Vec::new(),
                linter_flags: Vec::new(),
                persona_id: None,
                persona_name: None,
                status: DraftStatus::Queued,
                created_at: now,
                updated_at: now,
            },
            true,
            now,
        )
        .unwrap();
    let draft = match draft {
        radar_storage::DraftSaveOutcome::Saved(d) => *d,
        _ => panic!("expected saved draft"),
    };

    let (sync_tx, mut sync_rx) = tokio::sync::mpsc::unbounded_channel();
    let cache = radar_desktop::PrefillFormLimitsCache::new();
    let bridge = MockBridge {
        outcome: Mutex::new(AutofillDispatchOutcome::AlreadyBid {
            request_id: "ab-score-1".into(),
            reason: "You have already submitted a proposal on this project.".into(),
            tab_url: Some(job.url.clone()),
        }),
        readback: None,
        captured_reqs: Mutex::new(Vec::new()),
    };

    let res = radar_desktop::handoff_draft_to_prefill_with_context(
        &store,
        &clock,
        &bridge,
        &sink,
        &dj,
        &draft,
        PrefillPricingConfig::default(),
        Some(&cache),
        Some(&sync_tx),
    )
    .unwrap();
    assert!(matches!(res, AutofillDispatchOutcome::AlreadyBid { .. }));

    // 1. jobs.is_applied set to true immediately.
    assert!(store.get_job_by_id(dj.id).unwrap().unwrap().is_applied);

    // 2. Immediate proposal sync triggered.
    let trig = sync_rx
        .try_recv()
        .expect("expected immediate proposal sync");
    assert!(matches!(
        trig,
        radar_desktop::ProposalSyncTrigger::DelayedPlatform {
            platform: Platform::Mostaql,
            delay,
        } if delay.is_zero()
    ));

    // 3. Draft is preserved in non-failed Draft state (not Failed).
    let updated = store
        .list_drafts_for_job(dj.id)
        .unwrap()
        .into_iter()
        .find(|d| d.id == draft.id)
        .unwrap();
    assert_eq!(updated.status, DraftStatus::Draft);
    assert!(updated.error_reason.is_none());

    // 4. Global policy is NOT paused and no failure notification sent.
    assert!(!store.get_apply_policy().unwrap().any_workflow_paused());
    assert!(sink.prefill_failures.lock().unwrap().is_empty());
}

struct RecordingScoringBridge {
    connected: bool,
    calls: Mutex<Vec<(BridgeTarget, String)>>,
    result: Mutex<BridgeDispatchResult>,
}

impl BridgeDispatchPort for RecordingScoringBridge {
    fn is_connected(&self) -> bool {
        self.connected
    }

    fn dispatch_ai_generate(
        &self,
        request_id: &str,
        target: BridgeTarget,
        prompt: &str,
        _auto_click: bool,
    ) -> BridgeDispatchResult {
        self.calls
            .lock()
            .unwrap()
            .push((target, prompt.to_string()));
        match self.result.lock().unwrap().clone() {
            BridgeDispatchResult::Completed {
                output, tab_url, ..
            } => BridgeDispatchResult::Completed {
                request_id: request_id.to_string(),
                output,
                tab_url,
            },
            other => other,
        }
    }
}

#[tokio::test]
async fn scoring_refinement_respects_toggle_privacy_gates_all_three_modes_and_clean_fallbacks() {
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let now = Utc.with_ymd_and_hms(2026, 12, 30, 10, 0, 0).unwrap();
    let clock = FixedClock(now);
    let sink = RecordingSink::new();
    store
        .update_account_quota_readback(Platform::Mostaql, Some(12), Some(0), now)
        .unwrap();

    let dj = store
        .insert_incoming_job(
            &make_job(
                Platform::Mostaql,
                "145001",
                radar_core::ClientMetrics::default(),
                now,
            ),
            JobSource::Server,
            Some(1),
            &[],
            NotificationState::NotMatched,
        )
        .unwrap()
        .unwrap();

    // Configure Drafting & Estimates differently from Scoring to prove strict independence.
    let mut ai = store.get_ai_settings().unwrap();
    ai.drafting.mode = ExecutionMode::WebBridge;
    ai.drafting.bridge_target = BridgeTarget::Claude;
    ai.drafting.gemini_model_id = "gemini-draft-never".into();
    ai.estimates.mode = EstimateExecutionMode::DirectApi;
    ai.estimates.decisions_model_id = "gemini-est-dec-never".into();
    ai.estimates.gemini_model_id = "gemini-est-never".into();

    ai.scoring.enabled = true;
    ai.scoring.mode = EstimateExecutionMode::GeminiDecisions;
    ai.scoring.decisions_model_id = "gemini-decision-scoring".into();
    ai.scoring.gemini_model_id = "gemini-score-fallback".into();
    ai.scoring.thinking_level = ThinkingLevel::High;
    ai.scoring.temperature = Some(0.15);
    ai.scoring.max_output_tokens = Some(4096);
    ai.gemini_privacy_confirmed = false;
    store.update_ai_settings(&ai).unwrap();

    // 1. Privacy not confirmed -> zero HTTP calls, deterministic score persisted, fallback logged.
    let forbid_http = ScriptedHttp {
        calls: Mutex::new(Vec::new()),
        responder: Box::new(|_| panic!("privacy-unconfirmed must make zero Gemini calls")),
    };
    let priv_out = evaluate_and_draft_job(
        &store,
        &clock,
        &forbid_http,
        None,
        None,
        ScoringRefinementProviders {
            gemini_api_key: Some("sk-key"),
            ..ScoringRefinementProviders::default()
        },
        &sink,
        &dj,
        true,
        false,
        false,
    )
    .await
    .unwrap();
    assert!(!priv_out.decision.llm_refined);
    assert!(priv_out.fallback_reason.is_some());
    assert!(forbid_http.calls.lock().unwrap().is_empty());
    let priv_audit = store.list_apply_audit_log(1).unwrap().pop().unwrap();
    assert_eq!(priv_audit.stage_reached, "stage2a_fallback");
    assert_eq!(priv_audit.action_taken, "fallback_static");
    assert_eq!(
        priv_audit.error_code.as_deref(),
        Some("privacy_not_confirmed")
    );
    assert!(!store.get_apply_policy().unwrap().any_workflow_paused());

    // 2. Global pause & daily cap stop Stage 2a refinement with zero calls.
    ai.gemini_privacy_confirmed = true;
    store.update_ai_settings(&ai).unwrap();
    store
        .set_apply_policy_paused(true, Some("Manual pause"), now)
        .unwrap();
    let paused_out = evaluate_and_draft_job(
        &store,
        &clock,
        &forbid_http,
        None,
        None,
        ScoringRefinementProviders {
            gemini_api_key: Some("sk-key"),
            ..ScoringRefinementProviders::default()
        },
        &sink,
        &dj,
        true,
        false,
        false,
    )
    .await
    .unwrap();
    assert!(!paused_out.decision.stage1_passed);
    assert!(!paused_out.decision.llm_refined);
    assert!(forbid_http.calls.lock().unwrap().is_empty());
    store.set_apply_policy_paused(false, None, now).unwrap();

    // Daily Cairo action cap also stops Stage 2a refinement with zero calls.
    {
        let mut cap_pol = store.get_apply_policy().unwrap();
        cap_pol.daily_cap_cairo = 1;
        store.save_apply_policy(&cap_pol, now).unwrap();
        let cap_draft = store
            .create_draft(&radar_core::ProposalDraft {
                id: 0,
                job_id: Some(dj.id),
                platform: Platform::Mostaql,
                external_job_id: Some("145001".into()),
                system_prompt_id: None,
                template_id: None,
                prompt_template_id: None,
                draft_text: "Prefilled draft for cap check.".into(),
                model_name: None,
                execution_mode: Some(ExecutionMode::Prefill),
                provider: Some("extension".into()),
                prompt_snapshot: None,
                suggested_bid: Some(500.0),
                suggested_days: Some(7),
                currency: Some("USD".into()),
                request_id: Some("cap-req-1".into()),
                error_reason: None,
                expires_at: None,
                user_edited: false,
                style_example_ids: Vec::new(),
                linter_flags: Vec::new(),
                persona_id: None,
                persona_name: None,
                status: DraftStatus::Prefilled,
                created_at: now - Duration::minutes(10),
                updated_at: now - Duration::minutes(10),
            })
            .unwrap();
        // `create_draft` stamps wall-clock UTC now; align with `now - 10m` so the daily Cairo cap
        // (not cooldown against a future wall-clock timestamp) is what blocks Stage 2a.
        {
            let conn = rusqlite::Connection::open(dir.path().join("desktop.db")).unwrap();
            let ts = radar_core::format_utc_secs(now - Duration::minutes(10));
            conn.execute(
                "UPDATE drafts SET created_at = ?1, updated_at = ?1 WHERE id = ?2",
                rusqlite::params![ts, cap_draft.id],
            )
            .unwrap();
        }
        let cap_out = evaluate_and_draft_job(
            &store,
            &clock,
            &forbid_http,
            None,
            None,
            ScoringRefinementProviders {
                gemini_api_key: Some("sk-key"),
                ..ScoringRefinementProviders::default()
            },
            &sink,
            &dj,
            true,
            false,
            false,
        )
        .await
        .unwrap();
        assert!(!cap_out.decision.stage1_passed);
        assert!(
            cap_out.decision.gate_failures.iter().any(|f| matches!(
                f,
                radar_core::Stage1GateFailure::DailyCapReachedCairo { used: 1, cap: 1 }
            )),
            "expected DailyCapReachedCairo, got {:?}",
            cap_out.decision.gate_failures
        );
        assert!(!cap_out.decision.llm_refined);
        assert!(forbid_http.calls.lock().unwrap().is_empty());
        store.delete_draft(cap_draft.id).unwrap();
        cap_pol.daily_cap_cairo = 5;
        store.save_apply_policy(&cap_pol, now).unwrap();
    }

    // 3. Gemini Decisions API mode succeeds with custom model ID, stores baseline, caches with NULL thinking_level.
    let dec_http = ScriptedHttp {
        calls: Mutex::new(Vec::new()),
        responder: Box::new(|url| {
            assert!(url.ends_with("/v1beta/decisions"));
            Ok(HttpResponse {
                status: 200,
                url: url.to_string(),
                headers: std::collections::BTreeMap::new(),
                body: r#"{
                    "answers": {
                        "semantic_fit_delta": {
                            "type": "choice", "choice": "strong_fit", "confidence": 0.85,
                            "probabilities": { "strong_fit": 0.85, "good_fit": 0.15 }
                        },
                        "budget_realism_delta": {
                            "type": "choice", "choice": "fair_plus", "confidence": 0.80,
                            "probabilities": { "fair_plus": 0.80, "realistic": 0.20 }
                        },
                        "scope_risk": {
                            "type": "choice", "choice": "clear_scope", "confidence": 0.90,
                            "probabilities": { "clear_scope": 0.90 }
                        }
                    }
                }"#
                .into(),
            })
        }),
    };
    let dec_out = evaluate_and_draft_job(
        &store,
        &clock,
        &dec_http,
        None,
        None,
        ScoringRefinementProviders {
            gemini_api_key: Some("sk-key"),
            ..ScoringRefinementProviders::default()
        },
        &sink,
        &dj,
        true,
        false,
        false,
    )
    .await
    .unwrap();
    assert!(!dec_out.from_cache);
    assert!(dec_out.decision.llm_refined);
    assert!(dec_out.fallback_reason.is_none());
    assert_eq!(
        dec_out.decision.refinement_mode,
        Some(EstimateExecutionMode::GeminiDecisions)
    );
    assert_eq!(
        dec_out.decision.model_name.as_deref(),
        Some("gemini-decision-scoring")
    );
    assert_eq!(dec_out.decision.thinking_level, None);
    assert_eq!(dec_out.decision.baseline_score, priv_out.decision.score);
    assert!(dec_out.decision.score.unwrap() >= dec_out.decision.baseline_score.unwrap());
    assert_eq!(dec_http.calls.lock().unwrap().len(), 1);

    // Second Decisions call hits cache offline (0 HTTP calls).
    let dec_cached = evaluate_and_draft_job(
        &store,
        &clock,
        &forbid_http,
        None,
        None,
        ScoringRefinementProviders::default(),
        &sink,
        &dj,
        true,
        false,
        false,
    )
    .await
    .unwrap();
    assert!(dec_cached.from_cache);
    assert!(dec_cached.decision.llm_refined);

    // 4. Decisions 429 falls back to Scoring's fallback Gemini model ID with exact thinking/temp/maxOutputTokens.
    let dj_fb = store
        .insert_incoming_job(
            &make_job(
                Platform::Mostaql,
                "145002",
                radar_core::ClientMetrics::default(),
                now,
            ),
            JobSource::Server,
            Some(2),
            &[],
            NotificationState::NotMatched,
        )
        .unwrap()
        .unwrap();
    let captured_posts: std::sync::Arc<Mutex<Vec<(String, String)>>> =
        std::sync::Arc::new(Mutex::new(Vec::new()));
    struct PostRecorder {
        posts: std::sync::Arc<Mutex<Vec<(String, String)>>>,
        mode: &'static str,
    }
    impl HttpTransport for PostRecorder {
        fn get(&self, _: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
            unreachable!()
        }
        fn post(&self, req: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
            self.posts
                .lock()
                .unwrap()
                .push((req.url.clone(), req.body.clone().unwrap_or_default()));
            let resp = match self.mode {
                "decisions_429_then_gemini_ok" => {
                    if req.url.ends_with("/v1beta/decisions") {
                        Ok(HttpResponse {
                            status: 429,
                            url: req.url,
                            headers: std::collections::BTreeMap::new(),
                            body: r#"{"error":{"message":"rate limited"}}"#.into(),
                        })
                    } else {
                        Ok(HttpResponse {
                            status: 200,
                            url: req.url,
                            headers: std::collections::BTreeMap::new(),
                            body: r#"{"candidates":[{"finishReason":"STOP","content":{"parts":[{"text":"{\"semantic_fit_delta\":10,\"budget_realism_delta\":5,\"hidden_risk_flags\":[],\"estimated_days\":null,\"rationale\":\"Fallback Gemini refined.\"}"}]}}]}"#.into(),
                        })
                    }
                }
                "malformed_json" => Ok(HttpResponse {
                    status: 200,
                    url: req.url,
                    headers: std::collections::BTreeMap::new(),
                    body: r#"{"candidates":[{"finishReason":"STOP","content":{"parts":[{"text":"{not valid json"}]}}]}"#.into(),
                }),
                _ => Err(TransportError::Network("offline".into())),
            };
            Box::pin(async move { resp })
        }
    }
    let fb_http = PostRecorder {
        posts: captured_posts.clone(),
        mode: "decisions_429_then_gemini_ok",
    };
    let fb_out = evaluate_and_draft_job(
        &store,
        &clock,
        &fb_http,
        None,
        None,
        ScoringRefinementProviders {
            gemini_api_key: Some("sk-key"),
            ..ScoringRefinementProviders::default()
        },
        &sink,
        &dj_fb,
        true,
        false,
        false,
    )
    .await
    .unwrap();
    assert!(fb_out.decision.llm_refined);
    assert_eq!(
        fb_out.decision.refinement_mode,
        Some(EstimateExecutionMode::DirectApi)
    );
    assert_eq!(
        fb_out.decision.model_name.as_deref(),
        Some("gemini-score-fallback")
    );
    assert_eq!(fb_out.decision.thinking_level, Some(ThinkingLevel::High));
    assert!(fb_out.decision.baseline_score.is_some());
    {
        let posts = captured_posts.lock().unwrap();
        assert_eq!(posts.len(), 2);
        let dec_body: serde_json::Value = serde_json::from_str(&posts[0].1).unwrap();
        assert_eq!(dec_body["model"], "gemini-decision-scoring");
        assert!(
            posts[1]
                .0
                .contains("models/gemini-score-fallback:generateContent")
        );
        let g_body: serde_json::Value = serde_json::from_str(&posts[1].1).unwrap();
        assert_eq!(
            g_body["generationConfig"]["thinkingConfig"]["thinkingLevel"],
            "high"
        );
        assert!((g_body["generationConfig"]["temperature"].as_f64().unwrap() - 0.15).abs() < 1e-6);
        assert_eq!(g_body["generationConfig"]["maxOutputTokens"], 4096);
    }
    let recent_logs = store.list_apply_audit_log(3).unwrap();
    assert!(recent_logs.iter().any(|l| {
        l.stage_reached == "stage2a_decisions_fallback"
            && l.action_taken == "fallback_gemini_api"
            && l.error_code.as_deref() == Some("rate_limit")
    }));

    // 5. Malformed JSON in DirectApi falls back cleanly to static score without global pause.
    ai.scoring.mode = EstimateExecutionMode::DirectApi;
    store.update_ai_settings(&ai).unwrap();
    let dj_bad = store
        .insert_incoming_job(
            &make_job(
                Platform::Mostaql,
                "145003",
                radar_core::ClientMetrics::default(),
                now,
            ),
            JobSource::Server,
            Some(3),
            &[],
            NotificationState::NotMatched,
        )
        .unwrap()
        .unwrap();
    let bad_http = PostRecorder {
        posts: std::sync::Arc::new(Mutex::new(Vec::new())),
        mode: "malformed_json",
    };
    let bad_out = evaluate_and_draft_job(
        &store,
        &clock,
        &bad_http,
        None,
        None,
        ScoringRefinementProviders {
            gemini_api_key: Some("sk-key"),
            ..ScoringRefinementProviders::default()
        },
        &sink,
        &dj_bad,
        true,
        false,
        false,
    )
    .await
    .unwrap();
    assert!(!bad_out.decision.llm_refined);
    assert!(bad_out.fallback_reason.is_some());
    assert!(!store.get_apply_policy().unwrap().any_workflow_paused());
    let bad_audit = store.list_apply_audit_log(1).unwrap().pop().unwrap();
    assert_eq!(bad_audit.stage_reached, "stage2a_fallback");
    assert_eq!(bad_audit.error_code.as_deref(), Some("schema_mismatch"));

    // 6. Browser bridge mode works without Gemini privacy confirmation or API key,
    //    uses scoring.bridge_target independently of drafting, caches, and falls back offline.
    ai.gemini_privacy_confirmed = false;
    ai.scoring.mode = EstimateExecutionMode::WebBridge;
    ai.scoring.bridge_target = BridgeTarget::Chatgpt;
    store.update_ai_settings(&ai).unwrap();
    let bridge_ok = RecordingScoringBridge {
        connected: true,
        calls: Mutex::new(Vec::new()),
        result: Mutex::new(BridgeDispatchResult::Completed {
            request_id: "r".into(),
            output: "```json\n{\"semantic_fit_delta\": 9, \"budget_realism_delta\": 3, \"hidden_risk_flags\": [\"Needs QA\"], \"estimated_days\": null, \"rationale\": \"Refined via ChatGPT bridge.\"}\n```".into(),
            tab_url: None,
        }),
    };
    let br_out = evaluate_and_draft_job(
        &store,
        &clock,
        &forbid_http,
        None,
        None,
        ScoringRefinementProviders {
            bridge_dispatch: Some(&bridge_ok),
            ..ScoringRefinementProviders::default()
        },
        &sink,
        &dj_bad,
        true,
        false,
        false,
    )
    .await
    .unwrap();
    assert!(br_out.decision.llm_refined);
    assert_eq!(
        br_out.decision.refinement_mode,
        Some(EstimateExecutionMode::WebBridge)
    );
    assert_eq!(
        br_out.decision.model_name.as_deref(),
        Some("bridge:chatgpt")
    );
    assert_eq!(br_out.decision.baseline_score, bad_out.decision.score);
    assert_eq!(bridge_ok.calls.lock().unwrap()[0].0, BridgeTarget::Chatgpt);

    // Offline bridge falls back cleanly without failing or pausing.
    let dj_off = store
        .insert_incoming_job(
            &make_job(
                Platform::Mostaql,
                "145004",
                radar_core::ClientMetrics::default(),
                now,
            ),
            JobSource::Server,
            Some(4),
            &[],
            NotificationState::NotMatched,
        )
        .unwrap()
        .unwrap();
    let bridge_off = RecordingScoringBridge {
        connected: false,
        calls: Mutex::new(Vec::new()),
        result: Mutex::new(BridgeDispatchResult::Offline),
    };
    let off_out = evaluate_and_draft_job(
        &store,
        &clock,
        &forbid_http,
        None,
        None,
        ScoringRefinementProviders {
            bridge_dispatch: Some(&bridge_off),
            ..ScoringRefinementProviders::default()
        },
        &sink,
        &dj_off,
        true,
        false,
        false,
    )
    .await
    .unwrap();
    assert!(!off_out.decision.llm_refined);
    assert!(off_out.fallback_reason.is_some());
    assert!(bridge_off.calls.lock().unwrap().is_empty());
    let off_audit = store.list_apply_audit_log(1).unwrap().pop().unwrap();
    assert_eq!(off_audit.stage_reached, "stage2a_fallback");
    assert_eq!(off_audit.error_code.as_deref(), Some("bridge_offline"));

    // 7. score_job_now opens privacy dialog when enabled + Gemini mode + unconfirmed,
    //    and runs Decisions refinement after confirmation (and stays quiet on cancel).
    ai.scoring.mode = EstimateExecutionMode::GeminiDecisions;
    ai.gemini_privacy_confirmed = false;
    store.update_ai_settings(&ai).unwrap();
    let engine = DesktopEngine::new(
        store,
        std::sync::Arc::new(NoopHttp),
        std::sync::Arc::new(FixedClock(now)),
        std::sync::Arc::new(RecordingSink::new()),
    );
    let mut ui_state = AppState::empty();
    ui_state.engine = Some(engine.clone());
    ui_state.tokio_handle = Some(tokio::runtime::Handle::current());
    ui_state.ai_http_transport = Some(std::sync::Arc::new(PostRecorder {
        posts: std::sync::Arc::new(Mutex::new(Vec::new())),
        mode: "offline",
    }));
    ui_state.ai_settings = ai.clone();
    ui_state.jobs = vec![dj_off.clone()];
    ui_state.secrets.store_gemini_api_key("sk-ui").unwrap();

    ui_state.score_job_now(dj_off.id);
    assert!(ui_state.gemini_privacy_dialog_open);
    assert_eq!(
        ui_state.pending_gemini_privacy_action,
        Some(radar_desktop::ui::state::PendingGeminiPrivacyAction::ScoreJob(dj_off.id))
    );
    ui_state.cancel_gemini_privacy_dialog();
    assert!(!ui_state.gemini_privacy_dialog_open);
    assert!(ui_state.pending_gemini_privacy_action.is_none());

    ui_state.score_job_now(dj_off.id);
    assert!(ui_state.gemini_privacy_dialog_open);
    ui_state.confirm_gemini_privacy_dialog();
    assert!(!ui_state.gemini_privacy_dialog_open);
    assert!(ui_state.ai_settings.gemini_privacy_confirmed);
    for _ in 0..50 {
        if ui_state.drain_scoring_async_results() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(
        ui_state
            .pending_toasts_snapshot()
            .iter()
            .any(|t| t.message.contains("fallback"))
    );
}

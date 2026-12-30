use radar_core::{
    BoxFuture, BridgeTarget, EstimateExecutionMode, ExecutionMode, HttpRequest, HttpResponse,
    HttpTransport, ThinkingLevel, TransportError,
};
use radar_desktop::BridgeDispatchResult;
use radar_desktop::actions::BridgeDispatchPort;
use radar_desktop::ui::state::{AppState, SettingsTab};
use radar_desktop::ui::{poll, view};
use rune::{Env, Runtime, TextEdit};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

fn init_demo() -> AppState {
    let mut s = AppState::empty();
    s.seed_demo_data();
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
        .unwrap_or_else(|| panic!("missing element {key}"))
}

fn tap(rt: &mut Runtime<AppState>, key: &str) {
    rt.click(key);
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
}

type HttpHandler = Box<dyn Fn(&HttpRequest) -> (u16, String) + Send + Sync>;

#[derive(Default)]
struct RecordingHttp {
    calls: Mutex<Vec<(String, String)>>,
    handler: Mutex<Option<HttpHandler>>,
}

impl RecordingHttp {
    fn with_handler(
        f: impl Fn(&HttpRequest) -> (u16, String) + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
            handler: Mutex::new(Some(Box::new(f))),
        })
    }

    fn calls(&self) -> Vec<(String, String)> {
        self.calls.lock().unwrap().clone()
    }
}

impl HttpTransport for RecordingHttp {
    fn get(&self, _: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
        unreachable!("unexpected GET")
    }

    fn post(&self, req: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
        let body = req.body.clone().unwrap_or_default();
        self.calls.lock().unwrap().push((req.url.clone(), body));
        let (status, resp_body) = self
            .handler
            .lock()
            .unwrap()
            .as_ref()
            .map(|f| f(&req))
            .unwrap_or((200, "{}".into()));
        Box::pin(async move {
            Ok(HttpResponse {
                status,
                url: req.url,
                headers: BTreeMap::new(),
                body: resp_body,
            })
        })
    }
}

#[derive(Default)]
struct RecordingBridge {
    targets: Mutex<Vec<BridgeTarget>>,
    output: String,
}

impl RecordingBridge {
    fn new(output: impl Into<String>) -> Arc<Self> {
        Arc::new(Self {
            targets: Mutex::new(Vec::new()),
            output: output.into(),
        })
    }

    fn targets(&self) -> Vec<BridgeTarget> {
        self.targets.lock().unwrap().clone()
    }
}

impl BridgeDispatchPort for RecordingBridge {
    fn is_connected(&self) -> bool {
        true
    }

    fn dispatch_ai_generate(
        &self,
        request_id: &str,
        target: BridgeTarget,
        _prompt: &str,
        _auto_click: bool,
    ) -> BridgeDispatchResult {
        self.targets.lock().unwrap().push(target);
        BridgeDispatchResult::Completed {
            request_id: request_id.to_string(),
            output: self.output.clone(),
            tab_url: None,
        }
    }
}

#[test]
fn all_25_settings_tabs_have_no_ampersand_render_expected_controls_and_route_search() {
    assert_eq!(SettingsTab::ALL.len(), 25);
    let expected_labels = [
        "General",
        "Appearance",
        "Inbox",
        "Tracked",
        "Analytics",
        "Notifications",
        "Platforms",
        "Providers",
        "Bridge",
        "Drafting",
        "Estimates",
        "Score check",
        "Profile",
        "Scoring",
        "Guardrails",
        "Apply Rules",
        "Auto-submit",
        "Auto-apply",
        "Prefill",
        "Applications",
        "Server",
        "Network",
        "Activity",
        "Maintenance",
        "About",
    ];
    for (tab, label) in SettingsTab::ALL.iter().zip(expected_labels) {
        assert_eq!(tab.label(), label);
        assert!(
            !tab.label().contains('&'),
            "tab label must not contain '&': {}",
            tab.label()
        );
    }

    // Search routing checks for every moved setting.
    let expected_routes: &[(&str, SettingsTab)] = &[
        ("moli", SettingsTab::Network),
        ("proxy", SettingsTab::Network),
        ("auto-sync", SettingsTab::Applications),
        ("auto-read", SettingsTab::Inbox),
        ("search result limit", SettingsTab::Inbox),
        ("note autosave", SettingsTab::General),
        ("tracked", SettingsTab::Tracked),
        ("manual check cooldown", SettingsTab::Tracked),
        ("timezone", SettingsTab::Analytics),
        ("mostaql", SettingsTab::Platforms),
        ("khamsat", SettingsTab::Platforms),
        ("score check", SettingsTab::ScoreCheck),
        ("target skills", SettingsTab::Profile),
        ("scoring", SettingsTab::Scoring),
        ("pause job scoring", SettingsTab::Guardrails),
        ("quota outdated", SettingsTab::Guardrails),
        ("apply rules", SettingsTab::ApplyRules),
        ("default action", SettingsTab::ApplyRules),
        ("auto-submit", SettingsTab::AutoSubmit),
        ("auto-apply", SettingsTab::AutoApply),
        ("templates", SettingsTab::Prefill),
        ("scoring decisions", SettingsTab::Activity),
        ("automation log", SettingsTab::Activity),
        ("cleanup", SettingsTab::Maintenance),
        ("backup", SettingsTab::Maintenance),
        ("updates", SettingsTab::About),
        ("license", SettingsTab::About),
        ("zoom", SettingsTab::Appearance),
        ("browser", SettingsTab::General),
        ("minimized", SettingsTab::General),
    ];
    for (query, expected) in expected_routes {
        assert!(
            expected.matches_search(query),
            "expected {expected:?} to match search query '{query}'"
        );
    }
    // Moved keywords should no longer point to their old homes.
    assert!(!SettingsTab::Server.matches_search("moli"));
    assert!(!SettingsTab::Server.matches_search("proxy"));
    assert!(!SettingsTab::Server.matches_search("updates"));
    assert!(!SettingsTab::Appearance.matches_search("auto-read"));
    assert!(!SettingsTab::Appearance.matches_search("timezone"));
    assert!(!SettingsTab::Appearance.matches_search("browser"));
    assert!(!SettingsTab::Appearance.matches_search("minimized"));
    assert!(!SettingsTab::Appearance.matches_search("search result limit"));
    assert!(!SettingsTab::Appearance.matches_search("note autosave"));
    assert!(!SettingsTab::Scoring.matches_search("khamsat"));
    assert!(!SettingsTab::Scoring.matches_search("target skills"));
    assert!(!SettingsTab::Scoring.matches_search("pause job scoring"));
    assert!(!SettingsTab::Prefill.matches_search("quota_stale_hours"));

    // Render all 25 tabs headless at both 1280x800 and 960x620.
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let expected_controls: &[(SettingsTab, &[&str])] = &[
        (
            SettingsTab::General,
            &[
                "settings-autostart-toggle",
                "settings-start-minimized-toggle",
                "settings-preferred-browser-select-trigger",
            ],
        ),
        (
            SettingsTab::Appearance,
            &["settings-theme-seg", "settings-ui-zoom-seg"],
        ),
        (
            SettingsTab::Inbox,
            &[
                "settings-inbox-auto-read-toggle",
                "settings-inbox-deferred-banner-toggle",
            ],
        ),
        (
            SettingsTab::Tracked,
            &[
                "tracked-warn-cap",
                "tracked-active-cap",
                "tracked-cooldown-secs",
            ],
        ),
        (
            SettingsTab::Analytics,
            &[
                "settings-analytics-tz-seg",
                "settings-analytics-range-badge",
                "settings-analytics-range-reset-btn",
            ],
        ),
        (
            SettingsTab::Notifications,
            &[
                "quiet-toggle",
                "notif-batch-threshold-input",
                "notif-click-action-seg",
                "notif-apply-action-select-trigger",
                "notif-apply-auto-submit-toggle",
                "notif-apply-override-rules-toggle",
            ],
        ),
        (
            SettingsTab::Platforms,
            &[
                "platforms-scope-all",
                "platforms-scope-mostaql",
                "platforms-scope-khamsat",
                "sources-copy-health-report",
            ],
        ),
        (
            SettingsTab::Providers,
            &[
                "gemini-key-input",
                "gemini-base-url-input",
                "providers-privacy-status",
                "gemini-test-btn",
            ],
        ),
        (
            SettingsTab::Bridge,
            &[
                "bridge-enabled-toggle",
                "bridge-port-input",
                "bridge-autoclick-toggle",
                "bridge-close-launched-tab-toggle",
                "bridge-copy-token-btn",
            ],
        ),
        (
            SettingsTab::Drafting,
            &[
                "drafting-mode-select-trigger",
                "drafting-bridge-target-seg",
                "prompts-default-include-examples-toggle",
                "pol-style-limit-input",
                "pol-max-example-chars-input",
            ],
        ),
        (
            SettingsTab::Estimates,
            &[
                "estimate-mode-select-trigger",
                "estimate-decisions-model-input",
                "estimate-model-input",
                "prefill-price-pct-input",
                "prefill-extra-days-input",
            ],
        ),
        (
            SettingsTab::ScoreCheck,
            &[
                "scoring-model-enabled-toggle",
                "scoring-model-status-badge",
                "scoring-privacy-status-badge",
            ],
        ),
        (
            SettingsTab::Profile,
            &[
                "fp-available-toggle",
                "fp-min-budget-input",
                "fp-target-skills-input",
                "profile-open-khamsat-btn",
            ],
        ),
        (
            SettingsTab::Scoring,
            &[
                "scoring-app-apply-action-select-trigger",
                "scoring-app-apply-auto-submit-toggle",
                "scoring-app-apply-override-rules-toggle",
                "scoring-status-row",
                "scoring-open-guardrails-btn",
                "pol-min-score-input",
                "pol-draft-threshold-input",
                "pol-high-threshold-input",
                "pol-mid-threshold-input",
            ],
        ),
        (
            SettingsTab::Guardrails,
            &[
                "guardrails-pause-job-scoring-toggle",
                "guardrails-pause-draft-regen-toggle",
                "guardrails-pause-prefill-handoff-toggle",
                "guardrails-pause-auto-apply-toggle",
                "pol-enforce-account-guardrails-toggle",
                "pol-credit-floor-input",
                "pol-active-limit-input",
                "pol-daily-cap-input",
                "pol-cooldown-secs-input",
                "pol-quota-stale-hours-input",
            ],
        ),
        (
            SettingsTab::ApplyRules,
            &[
                "settings-default-apply-action-seg",
                "new-apply-rule-btn",
                "apply-rule-preview-job-select-trigger",
            ],
        ),
        (
            SettingsTab::AutoSubmit,
            &[
                "settings-auto-submit-mode-seg",
                "auto-submit-min-score-input",
                "auto-submit-open-platforms-btn",
            ],
        ),
        (
            SettingsTab::AutoApply,
            &[
                "auto-apply-global-toggle",
                "auto-apply-respect-quiet-hours",
                "auto-apply-open-platforms-btn",
                "auto-apply-open-guardrails-btn",
            ],
        ),
        (SettingsTab::Prefill, &["new-default-tpl-open-btn"]),
        (
            SettingsTab::Applications,
            &[
                "proposal-auto-sync-toggle",
                "proposal-auto-sync-interval-input",
                "proposal-post-prefill-delay-input",
                "apps-open-platforms-btn",
            ],
        ),
        (SettingsTab::Server, &["monitoring-mode-seg", "server-url"]),
        (
            SettingsTab::Network,
            &["browser-fallback-card", "proxy-settings-card"],
        ),
        (
            SettingsTab::Activity,
            &[
                "activity-log-switcher",
                "activity-tab-scoring",
                "activity-tab-automation",
            ],
        ),
        (
            SettingsTab::Maintenance,
            &[
                "storage-health-badge",
                "storage-export-settings-btn",
                "storage-cleanup-cutoff-input",
                "storage-tracked-retention-input",
            ],
        ),
        (
            SettingsTab::About,
            &[
                "updates-current-version-badge",
                "updates-check-btn",
                "updates-channel-seg",
                "updates-autocheck-toggle",
                "about-privacy-badge",
                "about-view-license-btn",
            ],
        ),
    ];

    for (w, h) in [(1280.0, 800.0), (960.0, 620.0)] {
        let mut s = init_demo();
        s.open_settings(SettingsTab::General);
        let mut rt = Runtime::new(s, view, (w, h), env);
        rt.poll = Some(poll);
        rt.frame(0.0);

        for (tab, keys) in expected_controls {
            rt.update(|st, _| st.request_switch_settings_tab(*tab));
            for _ in 0..3 {
                rt.frame(1.0 / 60.0);
            }
            for key in *keys {
                assert!(has_elem(&rt, key), "missing {key} in {tab:?} at {w}x{h}");
            }
            // No concept-mockup migration badges appear in production Settings headers.
            for forbidden in ["Moved from Scoring", "Moved from Sources", "6 tabs to 1"] {
                assert!(
                    !rt.elements()
                        .iter()
                        .any(|e| !e.exiting && e.text.as_deref() == Some(forbidden)),
                    "unexpected mockup badge '{forbidden}' on {tab:?}"
                );
            }
            if *tab == SettingsTab::Scoring {
                assert!(
                    !rt.elements()
                        .iter()
                        .any(|e| !e.exiting && e.text.as_deref() == Some("Rules only")),
                    "unexpected mockup badge 'Rules only' on Scoring"
                );
            }
            // Account detection lives solely on Profile, never crammed into Drafting or Prefill.
            if *tab == SettingsTab::Profile {
                assert!(has_elem(&rt, "detect-profile-btn"));
            } else {
                assert!(!has_elem(&rt, "detect-profile-btn"));
                assert!(!has_elem(&rt, "detect-profile-drafting-btn"));
                assert!(!has_elem(&rt, "detect-profile-prefill-btn"));
            }
            // Score check is enabled to toggle, off by default, and hides model controls until enabled.
            if *tab == SettingsTab::ScoreCheck {
                assert!(!elem_of(&rt, "scoring-model-enabled-toggle").disabled);
                assert!(!has_elem(&rt, "scoring-model-mode-select-trigger"));
                assert!(!has_elem(&rt, "scoring-gemini-params-card"));
                assert!(!has_elem(&rt, "scoring-model-issue-link"));
            }
            // Scoring tab holds rules only — no duplicate pause toggle.
            if *tab == SettingsTab::Scoring {
                assert!(!has_elem(&rt, "scoring-global-pause-toggle"));
            }
        }

        // Scoped Mostaql & Khamsat views in Platforms show their consolidated per-site controls.
        rt.update(|st, _| st.open_platform_settings(Some(radar_core::Platform::Mostaql)));
        for _ in 0..3 {
            rt.frame(1.0 / 60.0);
        }
        for key in [
            "src-enabled-mostaql",
            "fb-mostaql",
            "src-alerts-mostaql",
            "auto-submit-plat-mostaql",
            "auto-apply-plat-mostaql",
            "quota-available-bids-input",
            "quota-active-projects-input",
        ] {
            assert!(
                has_elem(&rt, key),
                "missing {key} in Mostaql scope at {w}x{h}"
            );
        }
        rt.update(|st, _| st.open_platform_settings(Some(radar_core::Platform::Khamsat)));
        for _ in 0..3 {
            rt.frame(1.0 / 60.0);
        }
        assert!(has_elem(&rt, "fp-khamsat-cats-input"));
    }
}

#[test]
fn drafting_and_estimates_hide_irrelevant_controls_and_stay_independent() {
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut s = init_demo();
    s.ai_settings.drafting.mode = ExecutionMode::WebBridge;
    s.ai_settings.estimates.mode = EstimateExecutionMode::GeminiDecisions;
    s.open_settings(SettingsTab::Drafting);
    let mut rt = Runtime::new(s, view, (1280.0, 800.0), env);
    rt.poll = Some(poll);
    rt.frame(0.0);

    // Drafting in Bridge mode hides Gemini controls.
    assert!(has_elem(&rt, "drafting-bridge-target-seg"));
    assert!(!has_elem(&rt, "drafting-model-input"));
    assert!(!has_elem(&rt, "drafting-gemini-params-card"));

    // Switch Drafting to Gemini API mode: hides bridge target, shows model + params.
    rt.update(|st, _| {
        st.ai_settings.drafting.mode = ExecutionMode::DirectApi;
        st.drafting_model_input = TextEdit::new("gemini-draft-only");
        st.save_drafting_model_settings();
    });
    rt.frame(1.0 / 60.0);
    assert!(!has_elem(&rt, "drafting-bridge-target-seg"));
    assert!(has_elem(&rt, "drafting-model-input"));
    assert!(has_elem(&rt, "drafting-gemini-params-card"));
    // Estimates remained completely untouched.
    assert_eq!(
        rt.state.ai_settings.estimates.mode,
        EstimateExecutionMode::GeminiDecisions
    );
    assert_eq!(
        rt.state.ai_settings.estimates.gemini_model_id,
        radar_core::DEFAULT_GEMINI_MODEL_ID
    );

    // Estimates in Decisions mode shows both Decisions model ID and fallback Gemini model ID, hides bridge.
    tap(&mut rt, "settings-tab-estimates");
    assert!(has_elem(&rt, "estimate-decisions-model-input"));
    assert!(has_elem(&rt, "estimate-model-input"));
    assert!(has_elem(&rt, "estimate-gemini-params-card"));
    assert!(!has_elem(&rt, "estimate-bridge-target-seg"));

    // Switch Estimates to DirectApi: hides Decisions model ID and bridge target.
    rt.update(|st, _| {
        st.ai_settings.estimates.mode = EstimateExecutionMode::DirectApi;
    });
    rt.frame(1.0 / 60.0);
    assert!(!has_elem(&rt, "estimate-decisions-model-input"));
    assert!(has_elem(&rt, "estimate-model-input"));
    assert!(!has_elem(&rt, "estimate-bridge-target-seg"));

    // Switch Estimates to WebBridge: hides Decisions & Gemini controls, shows bridge target.
    rt.update(|st, _| {
        st.ai_settings.estimates.mode = EstimateExecutionMode::WebBridge;
        st.ai_settings.estimates.bridge_target = BridgeTarget::Chatgpt;
        st.save_estimate_model_settings();
    });
    rt.frame(1.0 / 60.0);
    assert!(!has_elem(&rt, "estimate-decisions-model-input"));
    assert!(!has_elem(&rt, "estimate-model-input"));
    assert!(!has_elem(&rt, "estimate-gemini-params-card"));
    assert!(has_elem(&rt, "estimate-bridge-target-seg"));
    // Drafting remained untouched in DirectApi mode with its own model ID.
    assert_eq!(rt.state.ai_settings.drafting.mode, ExecutionMode::DirectApi);
    assert_eq!(
        rt.state.ai_settings.drafting.gemini_model_id,
        "gemini-draft-only"
    );

    // Score check tab is independent of Drafting and Estimates across all three modes.
    tap(&mut rt, "settings-tab-score-check");
    assert!(!rt.state.ai_settings.scoring.enabled);
    assert!(!has_elem(&rt, "scoring-model-mode-select-trigger"));
    rt.update(|st, _| st.toggle_scoring_model_enabled());
    rt.frame(1.0 / 60.0);
    assert!(rt.state.ai_settings.scoring.enabled);
    assert!(has_elem(&rt, "scoring-model-mode-select-trigger"));
    assert!(has_elem(&rt, "scoring-model-decisions-input"));
    assert!(has_elem(&rt, "scoring-model-gemini-input"));
    assert!(has_elem(&rt, "scoring-gemini-params-card"));
    assert!(!has_elem(&rt, "scoring-bridge-target-seg"));
    // Unconfirmed privacy shows Pending status badge and Review notice button.
    assert!(has_elem(&rt, "scoring-privacy-status-badge"));
    assert!(has_elem(&rt, "scoring-privacy-review-btn"));

    rt.update(|st, _| {
        st.ai_settings.scoring.mode = EstimateExecutionMode::DirectApi;
        st.scoring_model_input = TextEdit::new("gemini-scoring-only");
        st.scoring_temp_enabled = true;
        st.scoring_temp_input = TextEdit::new("0.2");
        st.scoring_max_tokens_input = TextEdit::new("2048");
        st.save_scoring_model_settings();
    });
    rt.frame(1.0 / 60.0);
    assert!(!has_elem(&rt, "scoring-model-decisions-input"));
    assert!(has_elem(&rt, "scoring-model-gemini-input"));
    assert!(has_elem(&rt, "scoring-gemini-params-card"));
    assert!(!has_elem(&rt, "scoring-bridge-target-seg"));
    assert_eq!(
        rt.state.ai_settings.drafting.gemini_model_id,
        "gemini-draft-only"
    );
    assert_eq!(
        rt.state.ai_settings.estimates.mode,
        EstimateExecutionMode::WebBridge
    );
    assert_eq!(
        rt.state.ai_settings.scoring.gemini_model_id,
        "gemini-scoring-only"
    );
    assert!((rt.state.ai_settings.scoring.temperature.unwrap() - 0.2).abs() < 1e-6);
    assert_eq!(rt.state.ai_settings.scoring.max_output_tokens, Some(2048));

    rt.update(|st, _| {
        st.ai_settings.scoring.mode = EstimateExecutionMode::WebBridge;
        st.ai_settings.scoring.bridge_target = BridgeTarget::Gemini;
        st.save_scoring_model_settings();
    });
    rt.frame(1.0 / 60.0);
    assert!(!has_elem(&rt, "scoring-model-decisions-input"));
    assert!(!has_elem(&rt, "scoring-model-gemini-input"));
    assert!(!has_elem(&rt, "scoring-gemini-params-card"));
    assert!(has_elem(&rt, "scoring-privacy-status-badge"));
    assert!(has_elem(&rt, "scoring-bridge-target-seg"));
    assert_eq!(
        rt.state.ai_settings.estimates.bridge_target,
        BridgeTarget::Chatgpt
    );
}

#[test]
fn ai_actions_and_prefill_dispatch_exact_per_feature_models_params_and_bridge_targets() {
    let rt_tokio = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();

    // 1. Drafting DirectApi uses Drafting's exact model ID, thinking level, temperature, maxOutputTokens.
    let draft_http = RecordingHttp::with_handler(|_req| {
        (
            200,
            r#"{"candidates":[{"finishReason":"STOP","content":{"parts":[{"text":"Custom drafted proposal."}]}}]}"#.into(),
        )
    });
    let mut s = init_demo();
    s.ai_settings.gemini_privacy_confirmed = true;
    s.secrets.store_gemini_api_key("test-key").unwrap();
    s.ai_settings.drafting.mode = ExecutionMode::DirectApi;
    s.ai_settings.drafting.gemini_model_id = "gemini-draft-special".into();
    s.ai_settings.drafting.thinking_level = ThinkingLevel::High;
    s.ai_settings.drafting.temperature = Some(0.35);
    s.ai_settings.drafting.max_output_tokens = Some(4096);
    // Estimates configured completely differently!
    s.ai_settings.estimates.mode = EstimateExecutionMode::GeminiDecisions;
    s.ai_settings.estimates.decisions_model_id = "gemini-decision-custom-v9".into();
    s.ai_settings.estimates.gemini_model_id = "gemini-est-fallback-special".into();
    s.ai_settings.estimates.thinking_level = ThinkingLevel::Medium;
    s.ai_settings.estimates.temperature = Some(0.15);
    s.ai_settings.estimates.max_output_tokens = Some(1536);
    s.ai_http_transport = Some(draft_http.clone());
    s.tokio_handle = Some(rt_tokio.handle().clone());

    let mut rt = Runtime::new(s, view, (1280.0, 800.0), Env::default());
    rt.poll = Some(poll);
    rt.update(|st, _| {
        st.open_composer_for_job(1);
        st.run_composer_generate();
    });
    for _ in 0..40 {
        rt.frame(1.0 / 60.0);
        if rt.state.in_flight_ai.is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let draft_calls = draft_http.calls();
    assert_eq!(draft_calls.len(), 1);
    assert!(
        draft_calls[0]
            .0
            .contains("models/gemini-draft-special:generateContent"),
        "unexpected URL: {}",
        draft_calls[0].0
    );
    let draft_body: serde_json::Value = serde_json::from_str(&draft_calls[0].1).unwrap();
    assert_eq!(
        draft_body["generationConfig"]["thinkingConfig"]["thinkingLevel"],
        "high"
    );
    assert!(
        (draft_body["generationConfig"]["temperature"]
            .as_f64()
            .unwrap()
            - 0.35)
            .abs()
            < 1e-6
    );
    assert_eq!(draft_body["generationConfig"]["maxOutputTokens"], 4096);

    // 2. Estimates Decisions mode uses exact custom Decisions model ID, and on 404 Provider error
    //    falls back to Estimates' fallback Gemini model ID + thinking + temp + maxOutputTokens.
    let est_http = RecordingHttp::with_handler(|req| {
        if req.url.contains(":decide") || req.url.contains("/decisions") {
            (
                404,
                r#"{"error":{"code":404,"message":"decisions model not found","status":"NOT_FOUND"}}"#.into(),
            )
        } else {
            (
                200,
                r#"{"candidates":[{"finishReason":"STOP","content":{"parts":[{"text":"{\"delivery_days\": 7, \"bid_min_usd\": 60, \"bid_max_usd\": 120, \"confidence_score\": 80, \"rationale\": \"Fallback chat model estimate.\", \"confidence\": \"high\"}"}]}}]}"#.into(),
            )
        }
    });
    rt.update(|st, _| {
        st.close_composer();
        st.ai_http_transport = Some(est_http.clone());
        st.request_job_offer_ai_estimate(1);
    });
    for _ in 0..40 {
        rt.frame(1.0 / 60.0);
        if rt.state.job_estimates.contains_key(&1) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let est_calls = est_http.calls();
    assert_eq!(
        est_calls.len(),
        2,
        "expected decisions + fallback chat call"
    );
    let dec_body: serde_json::Value = serde_json::from_str(&est_calls[0].1).unwrap();
    assert_eq!(dec_body["model"], "gemini-decision-custom-v9");
    assert!(
        est_calls[1]
            .0
            .contains("models/gemini-est-fallback-special:generateContent"),
        "unexpected fallback URL: {}",
        est_calls[1].0
    );
    let fb_body: serde_json::Value = serde_json::from_str(&est_calls[1].1).unwrap();
    assert_eq!(
        fb_body["generationConfig"]["thinkingConfig"]["thinkingLevel"],
        "medium"
    );
    assert!((fb_body["generationConfig"]["temperature"].as_f64().unwrap() - 0.15).abs() < 1e-6);
    assert_eq!(fb_body["generationConfig"]["maxOutputTokens"], 1536);

    // 3. Bridge targets are dispatched independently for Drafting vs Estimates.
    let draft_bridge = RecordingBridge::new("Draft via bridge.");
    let est_bridge = RecordingBridge::new(
        r#"{"delivery_days": 5, "bid_min_usd": 50, "bid_max_usd": 90, "rationale": "Bridge est.", "confidence": "medium"}"#,
    );
    rt.update(|st, _| {
        st.all_drafts.clear();
        st.ai_settings.drafting.mode = ExecutionMode::WebBridge;
        st.ai_settings.drafting.bridge_target = BridgeTarget::Gemini;
        st.ai_settings.estimates.mode = EstimateExecutionMode::WebBridge;
        st.ai_settings.estimates.bridge_target = BridgeTarget::Chatgpt;
        st.ai_settings.bridge_enabled = true;
        st.bridge_dispatch = Some(draft_bridge.clone());
        st.open_composer_for_job(1);
        st.run_composer_generate();
    });
    assert_eq!(draft_bridge.targets(), vec![BridgeTarget::Gemini]);

    rt.update(|st, _| {
        st.close_composer();
        st.bridge_dispatch = Some(est_bridge.clone());
        st.request_job_offer_ai_estimate(1);
    });
    assert_eq!(est_bridge.targets(), vec![BridgeTarget::Chatgpt]);

    // 4. Scoring refinement toggle-off emits zero model calls even with HTTP and bridge configured.
    let scoring_http = RecordingHttp::with_handler(|_| {
        panic!("scoring must make zero HTTP model calls when disabled");
    });
    let scoring_bridge = RecordingBridge::new("never used");
    rt.update(|st, _| {
        st.ai_settings.scoring.enabled = false;
        st.ai_http_transport = Some(scoring_http.clone());
        st.bridge_dispatch = Some(scoring_bridge.clone());
        st.score_job_now(1);
    });
    assert_eq!(scoring_http.calls().len(), 0);
    assert_eq!(scoring_bridge.targets().len(), 0);
}

#[test]
fn settings_search_is_not_autofocused_or_sticky_on_tab_or_advanced_clicks() {
    let mut s = init_demo();
    s.open_settings(SettingsTab::General);
    let mut rt = Runtime::new(s, view, (1280.0, 820.0), Env::new(true, 1.0));
    rt.poll = Some(poll);
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(1.0 / 60.0);

    // 1. Opening Settings must NOT autofocus the Search input.
    assert!(
        !rt.state.settings_search_input.focused,
        "settings search box must not be autofocused on modal open"
    );

    // 2. Clicking another tab and expanding Advanced must NOT focus Search.
    tap(&mut rt, "settings-tab-inbox");
    assert!(!rt.state.settings_search_input.focused);
    tap(&mut rt, "adv-inbox-toggle");
    assert!(has_elem(&rt, "adv-inbox-search-limit"));
    assert!(!rt.state.settings_search_input.focused);

    // 3. Clicking the Search input explicitly focuses it; clicking a tab or Advanced leaves it cleanly.
    tap(&mut rt, "settings-search-input");
    assert!(
        rt.state.settings_search_input.focused,
        "explicitly clicking Search must still focus it"
    );
    tap(&mut rt, "settings-tab-general");
    assert!(
        !rt.state.settings_search_input.focused,
        "switching tabs must release focus from Search"
    );
    tap(&mut rt, "settings-search-input");
    assert!(rt.state.settings_search_input.focused);
    tap(&mut rt, "adv-general-toggle");
    assert!(
        !rt.state.settings_search_input.focused,
        "clicking Advanced must release focus from Search"
    );

    // 4. Unmounting a focused pane input when switching tabs must NOT rescue focus to Search.
    tap(&mut rt, "settings-tab-inbox");
    assert!(has_elem(&rt, "adv-inbox-search-limit"));
    tap(&mut rt, "adv-inbox-search-limit");
    assert!(rt.state.tuning_inputs.search_result_limit.focused);
    tap(&mut rt, "settings-tab-general");
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    assert!(
        !rt.state.settings_search_input.focused,
        "modal focus rescue must not snap focus onto Search"
    );
}

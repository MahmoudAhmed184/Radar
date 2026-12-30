use crate::actions::BridgeDispatchResult;
use crate::ui::prefill::{execute_direct_offer_estimate, map_offer_estimate_bridge_outcome};
use crate::ui::state::{AppState, ToastItem};
use chrono::{Duration, Utc};
use radar_core::{
    BridgeTarget, DeliveryEstimateInput, DraftStatus, ExecutionMode, GeminiRequest,
    JobOfferEstimate, PREFILL_TTL_SECS, Platform, PrefillPricingConfig, PrefillRequest,
    ProposalDraft, build_offer_estimate_prompt, generate_uuid_v4, generate_with_gemini,
    lint_proposal_draft_with_min_chars, normalize_custom_base_url, select_scoring_style_examples,
    truncate_utc_secs,
};
use std::sync::Arc;

/// Non-blocking inline progress stage for 1-click **AI Generate & Prefill** (`#165`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AiPrefillStage {
    Generating { seq: u64 },
    Prefilling { request_id: String },
}

impl AiPrefillStage {
    pub fn label(&self) -> &'static str {
        match self {
            AiPrefillStage::Generating { .. } => "Generating…",
            AiPrefillStage::Prefilling { .. } => "Prefilling…",
        }
    }

    pub fn detail_label(&self) -> &'static str {
        match self {
            AiPrefillStage::Generating { .. } => "Generating AI proposal…",
            AiPrefillStage::Prefilling { .. } => "Prefilling browser form…",
        }
    }
}

/// Snapshot of the winning Apply Rules stack captured when **AI Generate & Prefill** starts so
/// the saved draft and browser prefill always reflect the exact rule settings that triggered it.
#[derive(Debug, Clone)]
pub(crate) struct AiPrefillDraftMeta {
    pub seq: u64,
    pub job_id: i64,
    pub platform: Platform,
    pub external_job_id: String,
    pub mode: ExecutionMode,
    pub provider: Option<String>,
    pub model_name: Option<String>,
    pub system_prompt_id: Option<i64>,
    pub prompt_template_id: Option<i64>,
    pub prompt_snapshot: String,
    pub style_example_ids: Vec<i64>,
    pub persona_id: Option<String>,
    pub persona_name: Option<String>,
    pub pricing: PrefillPricingConfig,
    pub auto_submit_trigger: Option<radar_core::AutoSubmitTrigger>,
    pub resolved: radar_core::ResolvedApplySettings,
}

/// Completed background result for 1-click **AI Generate & Prefill** (`#165`).
pub(crate) struct AiPrefillAsyncResult {
    pub meta: AiPrefillDraftMeta,
    pub text_result: Result<String, String>,
    pub estimate_result: Option<Result<JobOfferEstimate, String>>,
}

/// Maps a Web Bridge drafting outcome to generated text without stealing clipboard or launching
/// fallback tabs; failures return a user-friendly reason for the **Open in Composer** toast.
pub(crate) fn map_bridge_draft_outcome(
    outcome: BridgeDispatchResult,
    target: BridgeTarget,
) -> Result<String, String> {
    match outcome {
        BridgeDispatchResult::Completed { output, .. } => {
            if output.trim().is_empty() {
                Err(format!(
                    "{} returned an empty proposal.",
                    target.display_name()
                ))
            } else {
                Ok(output)
            }
        }
        BridgeDispatchResult::Offline => Err(
            "Radar Companion is offline — connect the extension or open in Composer.".to_string(),
        ),
        BridgeDispatchResult::Expired => Err(format!(
            "{} timed out (tab may have closed or stopped responding).",
            target.display_name()
        )),
        BridgeDispatchResult::PermissionRequired { provider } => Err(format!(
            "Grant {} permission in the Radar Companion popup.",
            provider.display_name()
        )),
        BridgeDispatchResult::SelectorFailed { reason, .. }
        | BridgeDispatchResult::Failed { reason, .. } => Err(reason),
        BridgeDispatchResult::Injected { .. } | BridgeDispatchResult::Clicked { .. } => {
            Err(format!(
                "{} did not finish generating a reply.",
                target.display_name()
            ))
        }
    }
}

fn push_open_composer_failure_toast(
    state: &mut AppState,
    message: String,
    job_id: i64,
    draft_id: Option<i64>,
) {
    state.push_toast_item(ToastItem {
        message,
        undo_job_id: None,
        undo_proposal_id: None,
        persistent: true,
        copy_and_open: None,
        open_templates_tab: false,
        coverage_warning_platform: None,
        open_composer_for_job: Some((job_id, draft_id)),
    });
}

struct DirectGeminiEstimatePlan {
    transport: Arc<dyn radar_core::HttpTransport>,
    api_key: String,
    base_url: Option<String>,
    est_cfg: radar_core::EstimateModelConfig,
    scraped: radar_core::ScrapedJob,
    historical_stats: Option<radar_core::HistoricalDurationStats>,
    observed_prices: Option<radar_core::ObservedPlatformPriceStats>,
    form_limits: radar_core::PrefillFormLimits,
    now: chrono::DateTime<Utc>,
    timeout: std::time::Duration,
}

struct WebBridgeEstimatePlan {
    target: BridgeTarget,
    bridge_prompt: String,
    auto_click: bool,
    close_tab_fallback: bool,
    scraped: radar_core::ScrapedJob,
    form_limits: radar_core::PrefillFormLimits,
    now: chrono::DateTime<Utc>,
}

enum EstimateTaskPlan {
    None,
    DirectGemini(Box<DirectGeminiEstimatePlan>),
    WebBridge(Box<WebBridgeEstimatePlan>),
}

impl AppState {
    /// Manual `▾ -> AI Prefill` entry point (`#165`). Always generates a fresh AI proposal using
    /// the job's winning Apply Rules stack and saves it as a **new** draft without silently
    /// overwriting any pre-existing or user-edited draft.
    pub fn trigger_ai_prefill(&mut self, job_id: i64) {
        self.start_ai_generate_and_prefill(job_id, false, None);
    }

    /// Launches non-blocking background AI generation + pricing/delivery estimation for `job_id`,
    /// saves the generated draft, and prefills (or guardedly auto-submits when
    /// `auto_submit_trigger` is `Some` and every `#166` check passes) the marketplace form.
    pub fn start_ai_generate_and_prefill(
        &mut self,
        job_id: i64,
        skip_already_applied_confirm: bool,
        auto_submit_trigger: Option<radar_core::AutoSubmitTrigger>,
    ) {
        if self.ai_prefill_in_flight.contains_key(&job_id) {
            return;
        }
        let Some(job) = self.resolve_full_job(job_id) else {
            return;
        };
        if job.is_applied && !skip_already_applied_confirm {
            self.prefill_already_applied = Some(crate::ui::prefill::PrefillAlreadyAppliedDialog {
                job_id: job.id,
                job_title: job.job.title,
                mode: crate::ui::prefill::ApplyAlreadyAppliedMode::AiGenerateAndPrefill,
            });
            return;
        }

        let resolved = self.resolve_apply_settings_for_job(&job);
        let persona = resolved.persona.as_ref().map(|r| &r.value);
        let persona_id = persona.map(|p| p.id.clone());
        let persona_name = persona.map(|p| p.name.clone());
        let system_prompt_id = resolved.system_prompt.as_ref().map(|r| r.value.id);
        let prompt_template_id = resolved.prompt_template.as_ref().map(|r| r.value.id);
        let pricing = resolved.pricing_config();

        let style_limit = self.apply_policy.effective_style_example_limit();
        let style_example_ids: Vec<i64> = if resolved.include_style_examples.value {
            select_scoring_style_examples(
                &job.job,
                &self.sent_applications,
                &self.default_templates,
                style_limit,
                self.apply_policy.max_example_chars,
            )
            .into_iter()
            .filter_map(|e| e.proposal_id())
            .take(style_limit)
            .collect()
        } else {
            Vec::new()
        };

        let rendered = self.render_job_prompt(
            &job,
            system_prompt_id,
            prompt_template_id,
            persona,
            &style_example_ids,
        );

        let drafting_cfg = self.ai_settings.drafting.clone();
        let mode = drafting_cfg.normalized_mode();
        let target = drafting_cfg.bridge_target;
        let base_url = normalize_custom_base_url(self.ai_settings.gemini_base_url.as_deref());
        let gemini_timeout = std::time::Duration::from_secs(self.tuning.gemini_http_timeout_secs);
        let gemini_key = self
            .secrets
            .read_gemini_api_key()
            .ok()
            .flatten()
            .filter(|k| !k.trim().is_empty());

        if mode == ExecutionMode::DirectApi {
            if !self.ai_settings.gemini_privacy_confirmed {
                self.pending_ai_prefill = Some(job_id);
                self.gemini_privacy_dialog_open = true;
                return;
            }
            if gemini_key.is_none() {
                push_open_composer_failure_toast(
                    self,
                    "Gemini API key is missing. Add it in Settings → Providers.".to_string(),
                    job_id,
                    None,
                );
                return;
            }
            if self.ai_http_transport.is_none() {
                push_open_composer_failure_toast(
                    self,
                    "Direct Gemini transport unavailable.".to_string(),
                    job_id,
                    None,
                );
                return;
            }
        } else if self.bridge_server.is_some() && !self.ai_settings.bridge_enabled {
            push_open_composer_failure_toast(
                self,
                "Browser bridge is disabled in Settings → Bridge.".to_string(),
                job_id,
                None,
            );
            return;
        } else if self.bridge_server.is_none() && self.bridge_dispatch.is_none() {
            push_open_composer_failure_toast(
                self,
                "Radar Companion is offline — connect the extension or open in Composer."
                    .to_string(),
                job_id,
                None,
            );
            return;
        }

        let seq = self.next_in_flight_seq;
        self.next_in_flight_seq = self.next_in_flight_seq.wrapping_add(1);
        let model_name = (mode == ExecutionMode::DirectApi)
            .then(|| drafting_cfg.effective_model_id().to_string());
        let provider = match mode {
            ExecutionMode::DirectApi => Some("gemini".to_string()),
            ExecutionMode::WebBridge => Some(target.as_str().to_string()),
            ExecutionMode::Prefill => None,
        };
        let meta = AiPrefillDraftMeta {
            seq,
            job_id: job.id,
            platform: job.job.platform,
            external_job_id: job.job.external_id.clone(),
            mode,
            provider,
            model_name,
            system_prompt_id,
            prompt_template_id,
            prompt_snapshot: rendered.bridge_text.clone(),
            style_example_ids,
            persona_id,
            persona_name,
            pricing,
            auto_submit_trigger,
            resolved,
        };

        // Plan optional AI offer estimation only when no saved AI estimate exists and deterministic
        // pricing/duration is missing at least one field.
        let det_est = self.compute_prefill_estimate_for_desktop_job(&job, pricing);
        let needs_estimate = !self.job_estimates.contains_key(&job_id)
            && (det_est.numbers.bid_usd.is_none() || det_est.numbers.delivery_days.is_none());
        let now = self
            .engine
            .as_ref()
            .map(|e| e.now_utc())
            .unwrap_or_else(Utc::now);
        let estimate_plan = if needs_estimate {
            let est_cfg = self.ai_settings.estimates.clone();
            if est_cfg.mode.uses_gemini_api() {
                if self.ai_settings.gemini_privacy_confirmed
                    && let (Some(api_key), Some(transport)) =
                        (gemini_key.clone(), self.ai_http_transport.clone())
                {
                    EstimateTaskPlan::DirectGemini(Box::new(DirectGeminiEstimatePlan {
                        transport,
                        api_key,
                        base_url: base_url.clone(),
                        est_cfg,
                        scraped: job.job.clone(),
                        historical_stats: self.historical_duration_stats_for_job(&job.job),
                        observed_prices: self.observed_platform_price_stats_for_job(&job.job),
                        form_limits: self.form_limits_for_job(&job.job),
                        now,
                        timeout: gemini_timeout,
                    }))
                } else {
                    EstimateTaskPlan::None
                }
            } else if self.ai_settings.bridge_enabled
                && (self.bridge_server.is_some() || self.bridge_dispatch.is_some())
            {
                let historical_stats = self.historical_duration_stats_for_job(&job.job);
                let observed_prices = self.observed_platform_price_stats_for_job(&job.job);
                let form_limits = self.form_limits_for_job(&job.job);
                let prompt = build_offer_estimate_prompt(
                    &job.job,
                    historical_stats.as_ref(),
                    observed_prices.as_ref(),
                    form_limits,
                );
                EstimateTaskPlan::WebBridge(Box::new(WebBridgeEstimatePlan {
                    target: est_cfg.bridge_target,
                    bridge_prompt: prompt.bridge_text,
                    auto_click: self.ai_settings.auto_click_generate,
                    close_tab_fallback: self.ai_settings.close_cold_launched_tab,
                    scraped: job.job.clone(),
                    form_limits,
                    now,
                }))
            } else {
                EstimateTaskPlan::None
            }
        } else {
            EstimateTaskPlan::None
        };

        self.ai_prefill_in_flight
            .insert(job_id, AiPrefillStage::Generating { seq });

        let Some(rt) = self.tokio_handle.clone() else {
            // Synchronous fallback for headless/in-memory unit tests without a Tokio handle.
            let text_result = match mode {
                ExecutionMode::DirectApi => {
                    Err("Async runtime unavailable for Direct Gemini API.".to_string())
                }
                ExecutionMode::WebBridge | ExecutionMode::Prefill => {
                    let req_id = format!("ai-prefill-{}-{}", job_id, Utc::now().timestamp_millis());
                    if let Some(port) = self.bridge_dispatch.clone() {
                        let outcome = port.dispatch_ai_generate(
                            &req_id,
                            target,
                            &rendered.bridge_text,
                            self.ai_settings.auto_click_generate,
                        );
                        map_bridge_draft_outcome(outcome, target)
                    } else {
                        Err("Radar Companion is offline — connect the extension or open in Composer."
                            .to_string())
                    }
                }
            };
            let estimate_result = if text_result.is_ok()
                && let EstimateTaskPlan::WebBridge(est) = estimate_plan
                && let Some(port) = self.bridge_dispatch.clone()
            {
                let est_req_id = format!(
                    "ai-prefill-est-{}-{}",
                    job_id,
                    Utc::now().timestamp_millis()
                );
                let outcome = port.dispatch_ai_generate(
                    &est_req_id,
                    est.target,
                    &est.bridge_prompt,
                    est.auto_click,
                );
                Some(map_offer_estimate_bridge_outcome(
                    outcome,
                    est.target,
                    job_id,
                    &est.scraped,
                    est.form_limits,
                    est.now,
                ))
            } else {
                None
            };
            self.handle_ai_prefill_result(AiPrefillAsyncResult {
                meta,
                text_result,
                estimate_result,
            });
            return;
        };

        let slot = Arc::clone(&self.ai_prefill_async_results);
        let engine_opt = self.engine.clone();
        let bridge_srv = self.bridge_server.clone();
        let bridge_dispatch = self.bridge_dispatch.clone();
        let ai_transport = self.ai_http_transport.clone();
        let auto_click = self.ai_settings.auto_click_generate;
        let close_tab_fallback = self.ai_settings.close_cold_launched_tab;
        let draft_req_id = format!("ai-prefill-{}-{}", job_id, Utc::now().timestamp_millis());
        let est_req_id = format!(
            "ai-prefill-est-{}-{}",
            job_id,
            Utc::now().timestamp_millis()
        );

        let run_estimate =
            move |plan: EstimateTaskPlan,
                  srv_opt: Option<crate::bridge::BridgeServer>,
                  dispatch_opt: Option<Arc<dyn crate::actions::BridgeDispatchPort>>,
                  eng_opt: Option<crate::engine::DesktopEngine>,
                  est_id: String| async move {
                match plan {
                    EstimateTaskPlan::None => None,
                    EstimateTaskPlan::DirectGemini(est) => Some(
                        execute_direct_offer_estimate(
                            est.transport.as_ref(),
                            est.api_key,
                            est.base_url,
                            &est.est_cfg,
                            job_id,
                            &est.scraped,
                            est.historical_stats.as_ref(),
                            est.observed_prices.as_ref(),
                            est.form_limits,
                            est.now,
                            est.timeout,
                        )
                        .await,
                    ),
                    EstimateTaskPlan::WebBridge(est) => {
                        let est_target = est.target;
                        let bridge_prompt = est.bridge_prompt;
                        let auto_click = est.auto_click;
                        let close_tab_fallback = est.close_tab_fallback;
                        let outcome = if let Some(srv) = srv_opt {
                            let (res, launched) = srv
                                .dispatch_ai_generate_with_launch_info(
                                    &est_id,
                                    est_target,
                                    &bridge_prompt,
                                    auto_click,
                                )
                                .await;
                            let should_close = eng_opt
                                .as_ref()
                                .and_then(|e| e.store.get_ai_settings().ok())
                                .map(|s| s.close_cold_launched_tab)
                                .unwrap_or(close_tab_fallback);
                            if launched
                                && should_close
                                && let BridgeDispatchResult::Completed { ref tab_url, .. } = res
                            {
                                srv.close_launched_tab(
                                    tab_url
                                        .as_deref()
                                        .unwrap_or_else(|| est_target.fresh_chat_url()),
                                );
                            }
                            res
                        } else if let Some(port) = dispatch_opt {
                            tokio::task::spawn_blocking(move || {
                                port.dispatch_ai_generate(
                                    &est_id,
                                    est_target,
                                    &bridge_prompt,
                                    auto_click,
                                )
                            })
                            .await
                            .unwrap_or(BridgeDispatchResult::Offline)
                        } else {
                            BridgeDispatchResult::Offline
                        };
                        Some(map_offer_estimate_bridge_outcome(
                            outcome,
                            est_target,
                            job_id,
                            &est.scraped,
                            est.form_limits,
                            est.now,
                        ))
                    }
                }
            };

        rt.spawn(async move {
            let (text_result, estimate_result) = match mode {
                ExecutionMode::DirectApi => {
                    let transport = ai_transport.expect("checked DirectApi transport");
                    let api_key = gemini_key.expect("checked Gemini API key");
                    let mut req = GeminiRequest::new(
                        api_key,
                        drafting_cfg.effective_model_id(),
                        rendered.system,
                        rendered.user,
                    );
                    req.base_url = base_url;
                    req.thinking_level = Some(drafting_cfg.thinking_level);
                    req.temperature = drafting_cfg.temperature;
                    req.max_output_tokens = drafting_cfg.max_output_tokens;
                    req.timeout = gemini_timeout;

                    let draft_fut = async {
                        generate_with_gemini(transport.as_ref(), &req)
                            .await
                            .map(|r| r.output)
                            .map_err(|e| e.to_string())
                            .and_then(|out| {
                                if out.trim().is_empty() {
                                    Err("Gemini returned an empty proposal.".to_string())
                                } else {
                                    Ok(out)
                                }
                            })
                    };
                    let est_fut = run_estimate(
                        estimate_plan,
                        bridge_srv.clone(),
                        bridge_dispatch.clone(),
                        engine_opt.clone(),
                        est_req_id,
                    );
                    // Run Direct Gemini drafting and offer estimation concurrently to cut latency.
                    tokio::join!(draft_fut, est_fut)
                }
                ExecutionMode::WebBridge | ExecutionMode::Prefill => {
                    let prompt_owned = rendered.bridge_text;
                    let draft_fut = async {
                        let outcome = if let Some(srv) = bridge_srv.clone() {
                            let (res, launched) = srv
                                .dispatch_ai_generate_with_launch_info(
                                    &draft_req_id,
                                    target,
                                    &prompt_owned,
                                    auto_click,
                                )
                                .await;
                            let should_close = engine_opt
                                .as_ref()
                                .and_then(|e| e.store.get_ai_settings().ok())
                                .map(|s| s.close_cold_launched_tab)
                                .unwrap_or(close_tab_fallback);
                            if launched
                                && should_close
                                && let BridgeDispatchResult::Completed { ref tab_url, .. } = res
                            {
                                srv.close_launched_tab(
                                    tab_url
                                        .as_deref()
                                        .unwrap_or_else(|| target.fresh_chat_url()),
                                );
                            }
                            res
                        } else if let Some(port) = bridge_dispatch.clone() {
                            tokio::task::spawn_blocking(move || {
                                port.dispatch_ai_generate(
                                    &draft_req_id,
                                    target,
                                    &prompt_owned,
                                    auto_click,
                                )
                            })
                            .await
                            .unwrap_or(BridgeDispatchResult::Offline)
                        } else {
                            BridgeDispatchResult::Offline
                        };
                        map_bridge_draft_outcome(outcome, target)
                    };

                    // Serialize two Web Bridge requests so they don't collide on one chat tab;
                    // overlap Direct Gemini estimation with Web Bridge drafting.
                    if matches!(estimate_plan, EstimateTaskPlan::DirectGemini(_)) {
                        let est_fut = run_estimate(
                            estimate_plan,
                            bridge_srv.clone(),
                            bridge_dispatch.clone(),
                            engine_opt.clone(),
                            est_req_id,
                        );
                        tokio::join!(draft_fut, est_fut)
                    } else {
                        let txt = draft_fut.await;
                        let est = if txt.is_ok() {
                            run_estimate(
                                estimate_plan,
                                bridge_srv.clone(),
                                bridge_dispatch.clone(),
                                engine_opt.clone(),
                                est_req_id,
                            )
                            .await
                        } else {
                            None
                        };
                        (txt, est)
                    }
                }
            };

            if let Ok(mut q) = slot.lock() {
                q.push(AiPrefillAsyncResult {
                    meta,
                    text_result,
                    estimate_result,
                });
            }
            if let Some(eng) = engine_opt {
                eng.notify_ui();
            }
        });
    }

    /// Invoked from OS notification **Prefill** when the resolved Apply Rule is
    /// `ai_generate_and_prefill`. Returns `true` when the Gemini privacy dialog needs the main
    /// window raised; otherwise runs silently in the background.
    pub fn open_from_notification_to_ai_prefill(
        &mut self,
        job_key: &str,
        auto_submit_requested: bool,
    ) -> bool {
        self.reload_from_store_immediate();
        let job_id = if let Some(job) = self.jobs.iter().find(|j| j.job.composite_key() == job_key)
        {
            Some(job.id)
        } else if let Some((plat_raw, ext_raw)) = job_key.split_once(':')
            && let Ok(plat) = plat_raw.trim().parse::<Platform>()
            && let Some(engine) = &self.engine
        {
            engine
                .store
                .get_job_by_composite_key(plat, ext_raw.trim())
                .ok()
                .flatten()
                .map(|j| j.id)
        } else {
            None
        };
        let Some(job_id) = job_id else {
            return false;
        };
        let trigger = auto_submit_requested.then_some(radar_core::AutoSubmitTrigger::Notification);
        self.start_ai_generate_and_prefill(job_id, false, trigger);
        self.gemini_privacy_dialog_open
    }

    pub fn drain_ai_prefill_async_results(&mut self) -> bool {
        let batch: Vec<AiPrefillAsyncResult> = self
            .ai_prefill_async_results
            .lock()
            .ok()
            .map(|mut q| std::mem::take(&mut *q))
            .unwrap_or_default();
        if batch.is_empty() {
            return false;
        }
        for item in batch {
            self.handle_ai_prefill_result(item);
        }
        true
    }

    pub(crate) fn handle_ai_prefill_result(&mut self, item: AiPrefillAsyncResult) {
        let AiPrefillAsyncResult {
            meta,
            text_result,
            estimate_result,
        } = item;
        let job_id = meta.job_id;

        if let Some(est_res) = estimate_result {
            match est_res {
                Ok(est) => {
                    if let Some(engine) = &self.engine {
                        let _ = engine.store.upsert_job_estimate(&est);
                    }
                    self.job_estimates.insert(job_id, est);
                }
                Err(err) => {
                    tracing::warn!(
                        job_id,
                        error = %err,
                        "AI offer estimation failed during AI Generate & Prefill; keeping deterministic numbers"
                    );
                }
            }
        }

        let matches_active = matches!(
            self.ai_prefill_in_flight.get(&job_id),
            Some(AiPrefillStage::Generating { seq }) if *seq == meta.seq
        );

        let proposal_text = match text_result {
            Ok(txt) if !txt.trim().is_empty() => txt,
            Ok(_) => {
                if matches_active {
                    self.ai_prefill_in_flight.remove(&job_id);
                }
                if let Some(trigger) = meta.auto_submit_trigger
                    && self.apply_policy.auto_submit_mode != radar_core::AutoSubmitMode::Off
                    && meta.resolved.auto_submit.value
                {
                    let audit_meta = crate::ui::prefill::AutoSubmitDispatchMeta {
                        resolved_summary: radar_core::format_auto_submit_audit_rationale(
                            trigger,
                            radar_core::AutoSubmitSource::AiGenerated,
                            &meta.resolved,
                        ),
                        score: self.apply_decisions.get(&job_id).and_then(|d| d.score),
                        llm_model: meta.model_name.clone(),
                        profile_version: self.freelancer_profile.profile_version,
                        rules_version: self.apply_policy.rules_version,
                        credit_balance_before: self
                            .proposal_sync_states
                            .get(&meta.platform)
                            .and_then(|s| s.available_bids),
                        linter_flags: vec!["empty_body".to_string()],
                        failure_reasons: vec!["Generated proposal was empty".to_string()],
                        error_code: Some("empty_body".to_string()),
                        submit_sent: false,
                    };
                    self.record_auto_submit_audit_entry(crate::ui::prefill::AutoSubmitAuditInput {
                        job_key: &format!("{}:{}", meta.platform.as_str(), meta.external_job_id),
                        action_taken: radar_core::AUTO_SUBMIT_ACTION_BLOCKED_ABORTED,
                        meta: &audit_meta,
                        gate_failure_reasons: audit_meta.failure_reasons.clone(),
                        error_code: audit_meta.error_code.clone(),
                        response_excerpt: None,
                        now: Utc::now(),
                    });
                }
                push_open_composer_failure_toast(
                    self,
                    "AI Generate & Prefill failed: generated proposal was empty.".to_string(),
                    job_id,
                    None,
                );
                return;
            }
            Err(err) => {
                if matches_active {
                    self.ai_prefill_in_flight.remove(&job_id);
                }
                if let Some(trigger) = meta.auto_submit_trigger
                    && self.apply_policy.auto_submit_mode != radar_core::AutoSubmitMode::Off
                    && meta.resolved.auto_submit.value
                {
                    let audit_meta = crate::ui::prefill::AutoSubmitDispatchMeta {
                        resolved_summary: radar_core::format_auto_submit_audit_rationale(
                            trigger,
                            radar_core::AutoSubmitSource::AiGenerated,
                            &meta.resolved,
                        ),
                        score: self.apply_decisions.get(&job_id).and_then(|d| d.score),
                        llm_model: meta.model_name.clone(),
                        profile_version: self.freelancer_profile.profile_version,
                        rules_version: self.apply_policy.rules_version,
                        credit_balance_before: self
                            .proposal_sync_states
                            .get(&meta.platform)
                            .and_then(|s| s.available_bids),
                        linter_flags: Vec::new(),
                        failure_reasons: vec![format!("AI generation failed: {err}")],
                        error_code: Some("generation_failed".to_string()),
                        submit_sent: false,
                    };
                    self.record_auto_submit_audit_entry(crate::ui::prefill::AutoSubmitAuditInput {
                        job_key: &format!("{}:{}", meta.platform.as_str(), meta.external_job_id),
                        action_taken: radar_core::AUTO_SUBMIT_ACTION_BLOCKED_ABORTED,
                        meta: &audit_meta,
                        gate_failure_reasons: audit_meta.failure_reasons.clone(),
                        error_code: audit_meta.error_code.clone(),
                        response_excerpt: None,
                        now: Utc::now(),
                    });
                }
                push_open_composer_failure_toast(
                    self,
                    format!("AI Generate & Prefill failed: {err}"),
                    job_id,
                    None,
                );
                return;
            }
        };

        let Some(job) = self.resolve_full_job(job_id) else {
            if matches_active {
                self.ai_prefill_in_flight.remove(&job_id);
            }
            push_open_composer_failure_toast(
                self,
                "Job is no longer in local archive.".to_string(),
                job_id,
                None,
            );
            return;
        };

        let now = self
            .engine
            .as_ref()
            .map(|e| e.now_utc())
            .unwrap_or_else(Utc::now);
        let now_trunc = truncate_utc_secs(now);
        let historical_stats = self.historical_duration_stats_for_job(&job.job);
        let saved_ai_estimate = self.job_estimates.get(&job.id);
        let estimate_input = DeliveryEstimateInput {
            pricing: meta.pricing,
            form_limits: self.form_limits_for_job(&job.job),
            historical_stats: historical_stats.as_ref(),
            saved_ai_estimate,
        };
        let request_id = generate_uuid_v4();
        let req_res = PrefillRequest::build_with_estimate(
            &job.job,
            &proposal_text,
            &estimate_input,
            now,
            request_id.clone(),
        );
        let (suggested_bid, suggested_days) = match &req_res {
            Ok(req) => (req.amount, req.delivery_days),
            Err(_) => {
                let est =
                    radar_core::compute_prefill_numbers_with_estimate(&job.job, &estimate_input);
                (
                    est.numbers.bid_usd.map(|v| v as f64),
                    est.numbers.delivery_days,
                )
            }
        };

        let linter_min = self.tuning.proposal_linter_min_chars as usize;
        let linter_flags: Vec<String> =
            lint_proposal_draft_with_min_chars(&proposal_text, linter_min)
                .into_iter()
                .map(|f| f.as_str().to_string())
                .collect();
        let expires_at = now_trunc + Duration::seconds(PREFILL_TTL_SECS);
        let draft = ProposalDraft {
            id: 0,
            job_id: Some(job.id),
            platform: meta.platform,
            external_job_id: Some(meta.external_job_id),
            system_prompt_id: meta.system_prompt_id,
            template_id: None,
            prompt_template_id: meta.prompt_template_id,
            draft_text: proposal_text.clone(),
            model_name: meta.model_name.clone(),
            execution_mode: Some(meta.mode),
            provider: meta.provider,
            prompt_snapshot: Some(meta.prompt_snapshot),
            suggested_bid,
            suggested_days,
            currency: Some("USD".into()),
            request_id: Some(request_id.clone()),
            error_reason: None,
            expires_at: Some(expires_at),
            user_edited: false,
            style_example_ids: meta.style_example_ids,
            linter_flags,
            persona_id: meta.persona_id,
            persona_name: meta.persona_name,
            status: DraftStatus::Draft,
            created_at: now_trunc,
            updated_at: now_trunc,
        };

        let Some(saved) = self.save_draft_record(draft) else {
            if matches_active {
                self.ai_prefill_in_flight.remove(&job_id);
            }
            push_open_composer_failure_toast(
                self,
                "Failed to save generated proposal draft.".to_string(),
                job_id,
                None,
            );
            return;
        };

        let req = match req_res {
            Ok(r) => r,
            Err(err) => {
                if matches_active {
                    self.ai_prefill_in_flight.remove(&job_id);
                }
                push_open_composer_failure_toast(
                    self,
                    format!("Draft saved, but prefill failed: {err}"),
                    job_id,
                    Some(saved.id),
                );
                return;
            }
        };

        if let Some(engine) = &self.engine {
            let _ = engine.store.set_job_read(job.id, true);
        }
        self.sync_local_job_read(job.id, true);
        self.refresh_unread_count();

        let auto_submit_meta = meta.auto_submit_trigger.and_then(|trigger| {
            self.evaluate_auto_submit_for_app(crate::ui::prefill::AutoSubmitAppEvalInput {
                job: &job,
                resolved: &meta.resolved,
                trigger,
                source: radar_core::AutoSubmitSource::AiGenerated,
                proposal_text: &proposal_text,
                bid_usd: req.amount,
                delivery_days: req.delivery_days,
                llm_model: meta.model_name.clone(),
                now,
            })
        });
        let pending_toast = if auto_submit_meta.as_ref().is_some_and(|m| m.submit_sent) {
            "Draft saved — auto-submitting proposal…"
        } else {
            "Draft saved — prefilling browser…"
        };

        self.ai_prefill_in_flight
            .insert(job_id, AiPrefillStage::Prefilling { request_id });
        self.dispatch_prefill_request(
            req,
            Some(job.id),
            Some(saved.id),
            true,
            pending_toast,
            auto_submit_meta,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn map_bridge_draft_outcome_handles_empty_offline_expired_and_errors() {
        assert_eq!(
            map_bridge_draft_outcome(
                BridgeDispatchResult::Completed {
                    request_id: "r1".into(),
                    output: "Proposal text".into(),
                    tab_url: None,
                },
                BridgeTarget::Claude
            ),
            Ok("Proposal text".into())
        );
        assert!(
            map_bridge_draft_outcome(
                BridgeDispatchResult::Completed {
                    request_id: "r2".into(),
                    output: "   \n ".into(),
                    tab_url: None,
                },
                BridgeTarget::Claude
            )
            .unwrap_err()
            .contains("empty")
        );
        assert!(
            map_bridge_draft_outcome(BridgeDispatchResult::Offline, BridgeTarget::Chatgpt)
                .unwrap_err()
                .contains("offline")
        );
        assert!(
            map_bridge_draft_outcome(BridgeDispatchResult::Expired, BridgeTarget::Chatgpt)
                .unwrap_err()
                .contains("timed out")
        );
        assert!(
            map_bridge_draft_outcome(
                BridgeDispatchResult::PermissionRequired {
                    provider: BridgeTarget::Claude,
                },
                BridgeTarget::Claude
            )
            .unwrap_err()
            .contains("Claude")
        );
    }
}

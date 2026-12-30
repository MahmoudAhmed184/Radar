use crate::actions::{
    AutofillDispatchOutcome, BridgeDispatchPort, BridgeDispatchResult, PrefillTransportPort,
    classify_autofill_audit_outcome,
};
use crate::bridge::BridgeServer;
use crate::engine::DesktopEngine;
use crate::form_limits::{
    PrefillFormLimitsCache, apply_precheck_to_prefill_request, run_precheck_blocking,
};
use crate::proposal_sync::{AuthFetchPort, ProposalSyncTrigger};
use chrono::{Duration, Utc};
use radar_core::{
    AUTO_APPLY_ARRIVAL_AUDIT_STAGE, AUTO_SUBMIT_ACTION_BLOCKED_ABORTED,
    AUTO_SUBMIT_ACTION_BLOCKED_PREFILLED, AUTO_SUBMIT_AUDIT_STAGE, ApplyAuditEntry, ApplyPolicy,
    AutoSubmitGuardrailInput, AutoSubmitMode, AutoSubmitSource, AutoSubmitTrigger, BidSkipReason,
    BridgeTarget, DeliveryEstimateInput, DesktopJob, DraftStatus, DurationSkipReason,
    EstimateExecutionMode, EstimateModelConfig, ExecutionMode, FreelancerPersona,
    FreelancerProfile, GeminiErrorCategory, GeminiRequest, HistoricalDurationStats, HttpTransport,
    JobOfferEstimate, ObservedPlatformPriceStats, PREFILL_TTL_SECS, Platform, PrefillEstimate,
    PrefillFormLimits, PrefillPagePrecheck, PrefillPricingConfig, PrefillRequest, ProposalDraft,
    ProposalRecord, ProposalSyncState, ResolvedApplySettings, ScrapedJob,
    build_bridge_prompt_with_limit, build_offer_estimate_decision_request,
    build_offer_estimate_prompt, clamp_proposal_post_prefill_delay_secs,
    compute_prefill_numbers_with_estimate, create_gemini_decision, evaluate_auto_submit_guardrails,
    format_auto_submit_audit_rationale, generate_uuid_v4, generate_with_gemini,
    lint_proposal_draft_with_min_chars, normalize_custom_base_url, offer_estimate_response_schema,
    parse_ai_offer_estimate, parse_decision_offer_estimate,
    render_prompt_with_examples_and_persona, select_scoring_style_examples, truncate_utc_secs,
};
use radar_storage::DesktopStore;
use std::sync::Arc;
use tokio::sync::mpsc::UnboundedSender;

/// Non-blocking inline progress stage for 1-click **AI Generate & Prefill** (`#165`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AiPrefillStage {
    Queued { seq: u64 },
    Generating { seq: u64 },
    Prefilling { request_id: String },
}

impl AiPrefillStage {
    pub fn seq(&self) -> Option<u64> {
        match self {
            AiPrefillStage::Queued { seq } | AiPrefillStage::Generating { seq } => Some(*seq),
            AiPrefillStage::Prefilling { .. } => None,
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            AiPrefillStage::Queued { .. } => "Queued…",
            AiPrefillStage::Generating { .. } => "Generating…",
            AiPrefillStage::Prefilling { .. } => "Prefilling…",
        }
    }

    pub fn detail_label(&self) -> &'static str {
        match self {
            AiPrefillStage::Queued { .. } => "Waiting for browser AI tab…",
            AiPrefillStage::Generating { .. } => "Generating AI proposal…",
            AiPrefillStage::Prefilling { .. } => "Prefilling browser form…",
        }
    }
}

/// Rendered prompt bundle shared by Composer, UI AI Prefill, and tray Notification AI Prefill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedJobPromptParts {
    pub system: String,
    pub user: String,
    pub bridge_text: String,
}

/// Pure prompt rendering helper with no `AppState` dependency.
pub fn render_job_prompt_parts(
    system_prompt_text: &str,
    prompt_template_body: &str,
    job: &ScrapedJob,
    examples: &[&ProposalRecord],
    persona: Option<&FreelancerPersona>,
    bridge_prompt_max_chars: usize,
) -> RenderedJobPromptParts {
    let rendered = render_prompt_with_examples_and_persona(
        system_prompt_text,
        prompt_template_body,
        job,
        examples,
        persona,
    );
    let bridge = build_bridge_prompt_with_limit(&rendered, bridge_prompt_max_chars);
    RenderedJobPromptParts {
        system: rendered.system,
        user: rendered.user,
        bridge_text: bridge.text,
    }
}

/// Returns `true` only when no saved AI offer estimate exists and at least one *fillable* field
/// is missing (`MissingBudget` / `NonUsd` or `MissingDuration`). Recurring contracts and jobs with
/// deterministic pricing/duration skip AI estimation to save quota and preserve rule `extra_days`.
pub fn needs_ai_offer_estimate(has_saved_estimate: bool, baseline: &PrefillEstimate) -> bool {
    if has_saved_estimate {
        return false;
    }
    let needs_bid = baseline.numbers.bid_usd.is_none()
        && matches!(
            baseline.numbers.bid_skip_reason,
            Some(BidSkipReason::MissingBudget | BidSkipReason::NonUsd)
        );
    let needs_days = baseline.numbers.delivery_days.is_none()
        && baseline.delivery.skip_reason == Some(DurationSkipReason::MissingDuration);
    needs_bid || needs_days
}

/// Maps a Web Bridge drafting outcome to generated text without stealing clipboard or launching
/// fallback tabs; failures return a user-friendly reason for recovery toasts/notifications.
pub fn map_bridge_draft_outcome(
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

pub fn map_offer_estimate_bridge_outcome(
    outcome: BridgeDispatchResult,
    target: BridgeTarget,
    job_id: i64,
    scraped: &ScrapedJob,
    form_limits: PrefillFormLimits,
    now: chrono::DateTime<Utc>,
) -> Result<JobOfferEstimate, String> {
    match outcome {
        BridgeDispatchResult::Completed { output, .. } => {
            let parsed = parse_ai_offer_estimate(&output, job_id, scraped, form_limits, now);
            if let Err(ref err) = parsed {
                let preview_raw: String = output.chars().take(240).collect();
                tracing::warn!(
                    target = %target.as_str(),
                    error = %err,
                    raw_preview = %preview_raw,
                    "failed to parse Web Bridge AI offer estimate"
                );
            }
            parsed
        }
        BridgeDispatchResult::Offline => {
            Err("Radar Companion is offline — keeping deterministic estimate.".into())
        }
        BridgeDispatchResult::Expired => {
            Err("Browser bridge request timed out — keeping deterministic estimate.".into())
        }
        BridgeDispatchResult::PermissionRequired { provider } => Err(format!(
            "Grant {} permission in Radar Companion.",
            provider.display_name()
        )),
        BridgeDispatchResult::SelectorFailed { reason, .. }
        | BridgeDispatchResult::Failed { reason, .. } => Err(reason),
        BridgeDispatchResult::Injected { .. } | BridgeDispatchResult::Clicked { .. } => {
            Err("Bridge did not return a completed estimate.".into())
        }
    }
}

/// Shared Direct Gemini API offer estimation helper (Decisions API + Search Grounding fallback).
#[allow(clippy::too_many_arguments)]
pub async fn execute_direct_offer_estimate(
    transport: &dyn HttpTransport,
    api_key: String,
    base_url: Option<String>,
    est_cfg: &EstimateModelConfig,
    job_id: i64,
    scraped: &ScrapedJob,
    historical_stats: Option<&HistoricalDurationStats>,
    observed_prices: Option<&ObservedPlatformPriceStats>,
    form_limits: PrefillFormLimits,
    now: chrono::DateTime<Utc>,
    gemini_timeout: std::time::Duration,
) -> Result<JobOfferEstimate, String> {
    if est_cfg.mode == EstimateExecutionMode::GeminiDecisions {
        let mut dreq = build_offer_estimate_decision_request(
            api_key.clone(),
            est_cfg.effective_decisions_model_id(),
            base_url.clone(),
            scraped,
            historical_stats,
            observed_prices,
            form_limits,
        );
        dreq.timeout = gemini_timeout;
        return match create_gemini_decision(transport, &dreq).await {
            Ok(resp) => parse_decision_offer_estimate(&resp, job_id, scraped, form_limits, now),
            Err(err)
                if matches!(
                    err.category,
                    GeminiErrorCategory::RateLimit | GeminiErrorCategory::Provider
                ) =>
            {
                run_direct_gemini_offer_estimate(
                    transport,
                    api_key,
                    base_url,
                    est_cfg,
                    job_id,
                    scraped,
                    historical_stats,
                    observed_prices,
                    form_limits,
                    now,
                    gemini_timeout,
                )
                .await
            }
            Err(err) => Err(err.to_string()),
        };
    }

    run_direct_gemini_offer_estimate(
        transport,
        api_key,
        base_url,
        est_cfg,
        job_id,
        scraped,
        historical_stats,
        observed_prices,
        form_limits,
        now,
        gemini_timeout,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn run_direct_gemini_offer_estimate(
    transport: &dyn HttpTransport,
    api_key: String,
    base_url: Option<String>,
    est_cfg: &EstimateModelConfig,
    job_id: i64,
    scraped: &ScrapedJob,
    historical_stats: Option<&HistoricalDurationStats>,
    observed_prices: Option<&ObservedPlatformPriceStats>,
    form_limits: PrefillFormLimits,
    now: chrono::DateTime<Utc>,
    gemini_timeout: std::time::Duration,
) -> Result<JobOfferEstimate, String> {
    let prompt =
        build_offer_estimate_prompt(scraped, historical_stats, observed_prices, form_limits);
    let mut req = GeminiRequest::new(
        api_key,
        est_cfg.effective_gemini_model_id(),
        prompt.system,
        prompt.user,
    );
    req.base_url = base_url;
    req.thinking_level = Some(est_cfg.thinking_level);
    req.temperature = est_cfg.temperature;
    req.max_output_tokens = est_cfg.max_output_tokens;
    req.timeout = gemini_timeout;
    req.response_mime_type = Some("application/json".to_string());
    req.response_schema = Some(offer_estimate_response_schema());
    req.google_search_grounding = true;

    let first_resp = generate_with_gemini(transport, &req).await;
    let final_resp = match first_resp {
        Ok(resp) => Ok(resp),
        Err(err)
            if matches!(
                err.category,
                GeminiErrorCategory::RateLimit | GeminiErrorCategory::Provider
            ) =>
        {
            let mut fallback_req = req;
            fallback_req.google_search_grounding = false;
            generate_with_gemini(transport, &fallback_req).await
        }
        Err(err) => Err(err),
    };
    match final_resp {
        Ok(resp) => parse_ai_offer_estimate(&resp.output, job_id, scraped, form_limits, now),
        Err(err) => Err(err.to_string()),
    }
}

/// Snapshot of the winning Apply Rules stack captured when **AI Generate & Prefill** starts.
#[derive(Debug, Clone)]
pub struct AiPrefillDraftMeta {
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
}

/// Shared prompt rendering and draft metadata snapshot helper used by UI AI Prefill,
/// notification Prefill, and arrival auto-apply (`#165`, `#167`).
#[allow(clippy::too_many_arguments)]
pub fn snapshot_ai_prefill_prompt_and_meta(
    seq: u64,
    job: &DesktopJob,
    resolved: &ResolvedApplySettings,
    sent_applications: &[ProposalRecord],
    default_templates: &[radar_core::DefaultTemplate],
    fallback_persona: Option<&FreelancerPersona>,
    apply_policy: &ApplyPolicy,
    drafting_cfg: &radar_core::DraftingModelConfig,
    bridge_prompt_max_chars: usize,
) -> (RenderedJobPromptParts, AiPrefillDraftMeta) {
    let persona = resolved
        .persona
        .as_ref()
        .map(|r| &r.value)
        .or(fallback_persona);
    let persona_id = persona.map(|p| p.id.clone());
    let persona_name = persona.map(|p| p.name.clone());
    let system_prompt_id = resolved.system_prompt.as_ref().map(|r| r.value.id);
    let prompt_template_id = resolved.prompt_template.as_ref().map(|r| r.value.id);
    let sys_text = resolved
        .system_prompt
        .as_ref()
        .map(|r| r.value.prompt_text.as_str())
        .unwrap_or("");
    let tpl_body = resolved
        .prompt_template
        .as_ref()
        .map(|r| r.value.body.as_str())
        .unwrap_or("{title}\n\n{description}");
    let style_limit = apply_policy.effective_style_example_limit();
    let style_example_ids: Vec<i64> = if resolved.include_style_examples.value {
        select_scoring_style_examples(
            &job.job,
            sent_applications,
            default_templates,
            style_limit,
            apply_policy.max_example_chars,
        )
        .into_iter()
        .filter_map(|e| e.proposal_id())
        .take(style_limit)
        .collect()
    } else {
        Vec::new()
    };
    let examples: Vec<&ProposalRecord> = style_example_ids
        .iter()
        .filter_map(|id| sent_applications.iter().find(|p| p.id == *id))
        .take(style_limit)
        .collect();
    let parts = render_job_prompt_parts(
        sys_text,
        tpl_body,
        &job.job,
        &examples,
        persona,
        bridge_prompt_max_chars,
    );

    let mode = drafting_cfg.normalized_mode();
    let target = drafting_cfg.bridge_target;
    let model_name =
        (mode == ExecutionMode::DirectApi).then(|| drafting_cfg.effective_model_id().to_string());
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
        prompt_snapshot: parts.bridge_text.clone(),
        style_example_ids,
        persona_id,
        persona_name,
        pricing: resolved.pricing_config(),
    };
    (parts, meta)
}

/// Optional `#166` guarded auto-submit context captured when **AI Generate & Prefill** is armed.
#[derive(Debug, Clone)]
pub struct AiPrefillAutoSubmitContext {
    pub trigger: AutoSubmitTrigger,
    pub resolved: ResolvedApplySettings,
    pub is_applied: bool,
    pub policy: ApplyPolicy,
    pub profile: FreelancerProfile,
    pub platform_auto_submit_enabled: bool,
    pub cached_score: Option<u8>,
    pub sync_state: Option<ProposalSyncState>,
    pub cairo_day_actions_count: u32,
    /// When `true`, returns the audit entry without persisting a separate `apply_audit_log` row.
    pub suppress_audit_persist: bool,
}

/// Complete self-contained input for [`run_ai_prefill_pipeline`]. Runs strictly off the UI thread
/// so both UI clicks (even if the window closes to tray mid-flight) and OS notification Prefill
/// finish cleanly without depending on `ui::poll()`.
#[derive(Clone)]
pub struct AiPrefillPipelineInput {
    pub meta: AiPrefillDraftMeta,
    pub job: ScrapedJob,
    pub rendered: RenderedJobPromptParts,
    pub drafting_cfg: radar_core::DraftingModelConfig,
    pub estimate_cfg: EstimateModelConfig,
    pub gemini_privacy_confirmed: bool,
    pub gemini_api_key: Option<String>,
    pub gemini_base_url: Option<String>,
    pub gemini_timeout: std::time::Duration,
    pub bridge_enabled: bool,
    pub allow_cold_launch: bool,
    pub auto_click_generate: bool,
    pub close_cold_launched_tab: bool,
    pub proposal_auto_sync_enabled: bool,
    pub proposal_post_prefill_delay_secs: u32,
    pub proposal_linter_min_chars: usize,
    pub existing_saved_estimate: Option<JobOfferEstimate>,
    pub historical_stats: Option<HistoricalDurationStats>,
    pub observed_prices: Option<ObservedPlatformPriceStats>,
    pub form_limits_cache: PrefillFormLimitsCache,
    pub store: Option<DesktopStore>,
    pub engine: Option<DesktopEngine>,
    pub ai_http_transport: Option<Arc<dyn HttpTransport>>,
    pub bridge_server: Option<BridgeServer>,
    pub bridge_dispatch: Option<Arc<dyn BridgeDispatchPort>>,
    pub prefill_transport: Option<Arc<dyn PrefillTransportPort>>,
    pub auth_fetch_port: Option<Arc<dyn AuthFetchPort>>,
    pub proposal_sync_trigger: Option<UnboundedSender<ProposalSyncTrigger>>,
    pub auto_submit: Option<AiPrefillAutoSubmitContext>,
    pub now_override: Option<chrono::DateTime<Utc>>,
}

/// Progress and completion events emitted by [`run_ai_prefill_pipeline`].
#[derive(Debug, Clone)]
pub enum AiPrefillPipelineEvent {
    StageChanged {
        seq: u64,
        job_id: i64,
        stage: AiPrefillStage,
    },
    Completed {
        seq: u64,
        job_id: i64,
        saved_estimate: Option<JobOfferEstimate>,
        outcome: Box<AiPrefillPipelineOutcome>,
    },
}

/// Terminal outcome produced by [`run_ai_prefill_pipeline`] (boxed inside
/// `AiPrefillPipelineEvent::Completed`).
#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)]
pub enum AiPrefillPipelineOutcome {
    /// Pre-flight `auth_fetch` detected the user already bid on this project (0 LLM calls).
    AlreadyBid {
        reason: String,
        precheck_short_circuit: bool,
        auto_submit_audit: Option<Box<ApplyAuditEntry>>,
    },
    /// Draft generation failed or returned empty text; zero draft rows were written.
    GenerationFailed {
        reason: String,
        auto_submit_audit: Option<Box<ApplyAuditEntry>>,
    },
    /// Draft generation succeeded, but persisting the draft row failed.
    DraftSaveFailed { reason: String },
    /// Draft was saved safely (`DraftStatus::Draft`), but building `PrefillRequest` failed.
    PrefillBuildFailed {
        draft: Box<ProposalDraft>,
        proposal_text: String,
        job_url: String,
        reason: String,
    },
    /// Draft was saved and prefill/auto-submit dispatch finished. Failures keep `DraftStatus::Draft`.
    PrefillCompleted {
        draft: Box<ProposalDraft>,
        request_id: String,
        proposal_text: String,
        job_url: String,
        outcome: AutofillDispatchOutcome,
        submit_sent: bool,
        auto_submit_failure_reasons: Vec<String>,
        auto_submit_audit: Option<Box<ApplyAuditEntry>>,
    },
}

struct PipelineAuditBuild<'a> {
    store: Option<&'a DesktopStore>,
    ctx: &'a AiPrefillAutoSubmitContext,
    job_key: &'a str,
    model_name: Option<String>,
    score: Option<u8>,
    linter_flags: Vec<String>,
    action_taken: &'a str,
    gate_failure_reasons: Vec<String>,
    error_code: Option<String>,
    response_excerpt: Option<&'a str>,
    now: chrono::DateTime<Utc>,
}

fn record_pipeline_audit(input: PipelineAuditBuild<'_>) -> Box<ApplyAuditEntry> {
    let stage = if input.ctx.trigger == AutoSubmitTrigger::Arrival {
        AUTO_APPLY_ARRIVAL_AUDIT_STAGE
    } else {
        AUTO_SUBMIT_AUDIT_STAGE
    };
    let entry = ApplyAuditEntry {
        id: 0,
        job_key: input.job_key.to_string(),
        stage_reached: stage.to_string(),
        gate_failure_reasons: input.gate_failure_reasons,
        client_metrics_snapshot_json: None,
        profile_version: input.ctx.profile.profile_version,
        rules_version: input.ctx.policy.rules_version,
        llm_model: input.model_name,
        score: input.score,
        rationale: Some(format_auto_submit_audit_rationale(
            input.ctx.trigger,
            AutoSubmitSource::AiGenerated,
            &input.ctx.resolved,
        )),
        prompt_excerpt: None,
        response_excerpt: input.response_excerpt.map(ToOwned::to_owned),
        system_prompt_id: None,
        style_example_ids: Vec::new(),
        linter_flags: input.linter_flags,
        action_taken: input.action_taken.to_string(),
        credit_balance_before: input.ctx.sync_state.as_ref().and_then(|s| s.available_bids),
        credit_balance_after: None,
        error_code: input.error_code,
        occurred_at: input.now,
    };
    if !input.ctx.suppress_audit_persist
        && let Some(store) = input.store
    {
        let _ = store.append_apply_audit_log(&entry);
    }
    Box::new(entry)
}

/// Builds an [`AiPrefillPipelineInput`] directly from `DesktopStore` for tray notification clicks
/// without requiring the Radar window to be open.
#[allow(clippy::too_many_arguments)]
pub fn build_ai_prefill_input_from_store(
    seq: u64,
    job: &DesktopJob,
    resolved: &ResolvedApplySettings,
    store: &DesktopStore,
    engine: DesktopEngine,
    gemini_api_key: Option<String>,
    ai_http_transport: Option<Arc<dyn HttpTransport>>,
    bridge_server: BridgeServer,
    proposal_sync_trigger: Option<UnboundedSender<ProposalSyncTrigger>>,
    auto_submit_requested: bool,
) -> AiPrefillPipelineInput {
    let ai_settings = store.get_ai_settings().unwrap_or_default();
    let tuning = store.get_tuning().unwrap_or_default();
    let apply_policy = store.get_apply_policy().unwrap_or_default();
    let sent = store.list_proposals(false).unwrap_or_default();
    let default_templates = store.list_default_templates().unwrap_or_default();
    let drafting_cfg = ai_settings.drafting.clone();
    let (rendered, meta) = snapshot_ai_prefill_prompt_and_meta(
        seq,
        job,
        resolved,
        &sent,
        &default_templates,
        None,
        &apply_policy,
        &drafting_cfg,
        tuning.bridge_prompt_max_chars as usize,
    );

    let existing_saved_estimate = store.get_job_estimate(job.id).ok().flatten();
    let historical_stats = store
        .estimate_historical_duration_for_job(&job.job)
        .ok()
        .flatten();
    let observed_prices = store
        .observe_platform_price_stats_for_job(&job.job)
        .ok()
        .flatten();
    let form_limits_cache = bridge_server.form_limits_cache();
    let now_for_cap = engine.now_utc();
    let auto_submit = (auto_submit_requested && resolved.notification_apply_auto_submit.value)
        .then(|| {
            let profile = store.get_freelancer_profile().unwrap_or_default();
            let platform_auto_submit_enabled = store
                .is_platform_auto_submit_enabled(job.job.platform)
                .unwrap_or(false);
            let cached_score = store
                .list_latest_apply_decisions()
                .ok()
                .and_then(|map| map.get(&job.id).and_then(|d| d.score));
            let sync_state = store.get_proposal_sync_state(job.job.platform).ok();
            let cairo_day_actions_count = store
                .count_cairo_day_actions(job.job.platform, now_for_cap)
                .unwrap_or(0);
            AiPrefillAutoSubmitContext {
                trigger: AutoSubmitTrigger::Notification,
                resolved: resolved.clone(),
                is_applied: job.is_applied,
                policy: apply_policy,
                profile,
                platform_auto_submit_enabled,
                cached_score,
                sync_state,
                cairo_day_actions_count,
                suppress_audit_persist: false,
            }
        });

    AiPrefillPipelineInput {
        meta,
        job: job.job.clone(),
        rendered,
        drafting_cfg,
        estimate_cfg: ai_settings.estimates,
        gemini_privacy_confirmed: ai_settings.gemini_privacy_confirmed,
        gemini_api_key,
        gemini_base_url: normalize_custom_base_url(ai_settings.gemini_base_url.as_deref()),
        gemini_timeout: std::time::Duration::from_secs(tuning.gemini_http_timeout_secs),
        bridge_enabled: ai_settings.bridge_enabled,
        allow_cold_launch: true,
        auto_click_generate: ai_settings.auto_click_generate,
        close_cold_launched_tab: ai_settings.close_cold_launched_tab,
        proposal_auto_sync_enabled: ai_settings.proposal_auto_sync_enabled,
        proposal_post_prefill_delay_secs: ai_settings.proposal_post_prefill_delay_secs,
        proposal_linter_min_chars: tuning.proposal_linter_min_chars as usize,
        existing_saved_estimate,
        historical_stats,
        observed_prices,
        form_limits_cache,
        store: Some(store.clone()),
        engine: Some(engine),
        ai_http_transport,
        bridge_dispatch: Some(Arc::new(bridge_server.clone())),
        prefill_transport: Some(Arc::new(bridge_server.clone())),
        auth_fetch_port: Some(Arc::new(bridge_server.clone())),
        bridge_server: Some(bridge_server),
        proposal_sync_trigger,
        auto_submit,
        now_override: None,
    }
}

enum EstimateTaskPlan {
    None,
    DirectGemini,
    WebBridge(String),
}

struct BridgeGenerateCtx {
    bridge_server: Option<BridgeServer>,
    bridge_dispatch: Option<Arc<dyn BridgeDispatchPort>>,
    store: Option<DesktopStore>,
    close_tab_fallback: bool,
    auto_click: bool,
    allow_cold_launch: bool,
}

async fn run_bridge_ai_generate(
    ctx: BridgeGenerateCtx,
    req_id: String,
    target: BridgeTarget,
    prompt: String,
) -> BridgeDispatchResult {
    if let Some(srv) = ctx.bridge_server {
        if !ctx.allow_cold_launch {
            return srv
                .dispatch_ai_generate_no_launch(&req_id, target, &prompt, ctx.auto_click)
                .await;
        }
        let (res, launched) = srv
            .dispatch_ai_generate_with_launch_info(&req_id, target, &prompt, ctx.auto_click)
            .await;
        let should_close = ctx
            .store
            .as_ref()
            .and_then(|s| s.get_ai_settings().ok())
            .map(|s| s.close_cold_launched_tab)
            .unwrap_or(ctx.close_tab_fallback);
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
    } else if let Some(port) = ctx.bridge_dispatch {
        let allow_launch = ctx.allow_cold_launch;
        tokio::task::spawn_blocking(move || {
            if allow_launch {
                port.dispatch_ai_generate(&req_id, target, &prompt, ctx.auto_click)
            } else {
                port.dispatch_ai_generate_no_launch(&req_id, target, &prompt, ctx.auto_click)
            }
        })
        .await
        .unwrap_or(BridgeDispatchResult::Offline)
    } else {
        BridgeDispatchResult::Offline
    }
}

/// Executes the full **AI Generate & Prefill** pipeline off the UI thread:
/// precheck -> generate (+ conditional offer estimate) -> FK-safe draft save -> browser prefill.
fn auto_submit_ctx_armed(ctx: &AiPrefillAutoSubmitContext) -> bool {
    match ctx.trigger {
        AutoSubmitTrigger::App => ctx.resolved.app_apply_auto_submit.value,
        AutoSubmitTrigger::Notification => ctx.resolved.notification_apply_auto_submit.value,
        AutoSubmitTrigger::Arrival => {
            ctx.policy.auto_submit_mode != AutoSubmitMode::Off && ctx.resolved.auto_submit.value
        }
    }
}

pub async fn run_ai_prefill_pipeline(
    input: AiPrefillPipelineInput,
    mut on_event: impl FnMut(AiPrefillPipelineEvent) + Send,
) -> AiPrefillPipelineOutcome {
    let seq = input.meta.seq;
    let job_id = input.meta.job_id;
    let platform = input.meta.platform;
    let job_key = (!input.meta.external_job_id.trim().is_empty()).then(|| {
        format!(
            "{}:{}",
            platform.as_str(),
            input.meta.external_job_id.trim()
        )
    });
    let now = input
        .now_override
        .or_else(|| input.engine.as_ref().map(|e| e.now_utc()))
        .unwrap_or_else(Utc::now);

    // 1. Optional pre-generation auth_fetch precheck when connected: avoid spending LLM tokens
    //    on already-bid jobs and warm form_limits before offer estimation and draft saving.
    let mut precheck_opt: Option<PrefillPagePrecheck> = None;
    if input.bridge_enabled
        && let Some(port) = input.auth_fetch_port.clone()
        && port.is_connected()
    {
        let url_c = input.job.url.clone();
        let precheck = tokio::task::spawn_blocking(move || {
            run_precheck_blocking(port.as_ref(), platform, &url_c)
        })
        .await
        .ok()
        .flatten();
        if let Some(pc) = precheck {
            if !pc.form_limits.is_empty() {
                input
                    .form_limits_cache
                    .record(platform, job_key.as_deref(), pc.form_limits);
            }
            if pc.already_bid {
                if let Some(ref store) = input.store {
                    let _ = store.set_job_applied(job_id, true);
                }
                if let Some(tx) = &input.proposal_sync_trigger {
                    let _ = tx.send(ProposalSyncTrigger::DelayedPlatform {
                        platform,
                        delay: std::time::Duration::ZERO,
                    });
                }
                let audit_key = job_key
                    .clone()
                    .unwrap_or_else(|| format!("{}:{}", platform.as_str(), input.meta.job_id));
                let auto_submit_audit = input.auto_submit.as_ref().and_then(|ctx| {
                    auto_submit_ctx_armed(ctx).then(|| {
                        record_pipeline_audit(PipelineAuditBuild {
                            store: input.store.as_ref(),
                            ctx,
                            job_key: &audit_key,
                            model_name: input.meta.model_name.clone(),
                            score: ctx.cached_score,
                            linter_flags: Vec::new(),
                            action_taken: AUTO_SUBMIT_ACTION_BLOCKED_ABORTED,
                            gate_failure_reasons: vec![
                                "You have already submitted a proposal on this project."
                                    .to_string(),
                            ],
                            error_code: Some("already_bid".to_string()),
                            response_excerpt: None,
                            now,
                        })
                    })
                });
                let outcome = AiPrefillPipelineOutcome::AlreadyBid {
                    reason: "You have already submitted a proposal on this project.".to_string(),
                    precheck_short_circuit: true,
                    auto_submit_audit,
                };
                on_event(AiPrefillPipelineEvent::Completed {
                    seq,
                    job_id,
                    saved_estimate: None,
                    outcome: Box::new(outcome.clone()),
                });
                return outcome;
            }
            precheck_opt = Some(pc);
        }
    }

    // 2. Validate pre-flight provider availability before spending any call.
    let mode = input.meta.mode;
    let target = input.drafting_cfg.bridge_target;
    let abort_audit =
        |reason: &str, code: &str, flags: Vec<String>| -> Option<Box<ApplyAuditEntry>> {
            let audit_key = job_key
                .clone()
                .unwrap_or_else(|| format!("{}:{}", platform.as_str(), input.meta.job_id));
            input.auto_submit.as_ref().and_then(|ctx| {
                auto_submit_ctx_armed(ctx).then(|| {
                    record_pipeline_audit(PipelineAuditBuild {
                        store: input.store.as_ref(),
                        ctx,
                        job_key: &audit_key,
                        model_name: input.meta.model_name.clone(),
                        score: ctx.cached_score,
                        linter_flags: flags,
                        action_taken: AUTO_SUBMIT_ACTION_BLOCKED_ABORTED,
                        gate_failure_reasons: vec![reason.to_string()],
                        error_code: Some(code.to_string()),
                        response_excerpt: None,
                        now,
                    })
                })
            })
        };
    if mode == ExecutionMode::DirectApi {
        if input
            .gemini_api_key
            .as_deref()
            .is_none_or(|k| k.trim().is_empty())
        {
            let reason = "Gemini API key is missing. Add it in Settings → Providers.".to_string();
            let auto_submit_audit = abort_audit(&reason, "generation_failed", Vec::new());
            let outcome = AiPrefillPipelineOutcome::GenerationFailed {
                reason,
                auto_submit_audit,
            };
            on_event(AiPrefillPipelineEvent::Completed {
                seq,
                job_id,
                saved_estimate: None,
                outcome: Box::new(outcome.clone()),
            });
            return outcome;
        }
        if input.ai_http_transport.is_none() {
            let reason = "Direct Gemini transport unavailable.".to_string();
            let auto_submit_audit = abort_audit(&reason, "generation_failed", Vec::new());
            let outcome = AiPrefillPipelineOutcome::GenerationFailed {
                reason,
                auto_submit_audit,
            };
            on_event(AiPrefillPipelineEvent::Completed {
                seq,
                job_id,
                saved_estimate: None,
                outcome: Box::new(outcome.clone()),
            });
            return outcome;
        }
    } else if !input.bridge_enabled {
        let reason = "Browser bridge is disabled in Settings → Bridge.".to_string();
        let auto_submit_audit = abort_audit(&reason, "generation_failed", Vec::new());
        let outcome = AiPrefillPipelineOutcome::GenerationFailed {
            reason,
            auto_submit_audit,
        };
        on_event(AiPrefillPipelineEvent::Completed {
            seq,
            job_id,
            saved_estimate: None,
            outcome: Box::new(outcome.clone()),
        });
        return outcome;
    } else if input.bridge_server.is_none() && input.bridge_dispatch.is_none() {
        let reason =
            "Radar Companion is offline — connect the extension or open in Composer.".to_string();
        let auto_submit_audit = abort_audit(&reason, "generation_failed", Vec::new());
        let outcome = AiPrefillPipelineOutcome::GenerationFailed {
            reason,
            auto_submit_audit,
        };
        on_event(AiPrefillPipelineEvent::Completed {
            seq,
            job_id,
            saved_estimate: None,
            outcome: Box::new(outcome.clone()),
        });
        return outcome;
    }

    // 3. Recompute deterministic baseline with refreshed live form limits & plan optional AI estimate.
    let form_limits = input.form_limits_cache.resolve_for_job(&input.job);
    let baseline_input = DeliveryEstimateInput {
        pricing: input.meta.pricing,
        form_limits,
        historical_stats: input.historical_stats.as_ref(),
        saved_ai_estimate: input.existing_saved_estimate.as_ref(),
    };
    let baseline = compute_prefill_numbers_with_estimate(&input.job, &baseline_input);
    let should_estimate =
        needs_ai_offer_estimate(input.existing_saved_estimate.is_some(), &baseline);

    let est_plan = if should_estimate {
        if input.estimate_cfg.mode.uses_gemini_api() {
            if input.gemini_privacy_confirmed
                && input
                    .gemini_api_key
                    .as_deref()
                    .is_some_and(|k| !k.trim().is_empty())
                && input.ai_http_transport.is_some()
            {
                EstimateTaskPlan::DirectGemini
            } else {
                EstimateTaskPlan::None
            }
        } else if input.bridge_enabled
            && (input.bridge_server.is_some() || input.bridge_dispatch.is_some())
        {
            let prompt = build_offer_estimate_prompt(
                &input.job,
                input.historical_stats.as_ref(),
                input.observed_prices.as_ref(),
                form_limits,
            );
            EstimateTaskPlan::WebBridge(prompt.bridge_text)
        } else {
            EstimateTaskPlan::None
        }
    } else {
        EstimateTaskPlan::None
    };

    if matches!(mode, ExecutionMode::WebBridge | ExecutionMode::Prefill)
        && input
            .bridge_server
            .as_ref()
            .is_some_and(|s| s.ai_bridge_busy())
    {
        on_event(AiPrefillPipelineEvent::StageChanged {
            seq,
            job_id,
            stage: AiPrefillStage::Queued { seq },
        });
    }
    on_event(AiPrefillPipelineEvent::StageChanged {
        seq,
        job_id,
        stage: AiPrefillStage::Generating { seq },
    });

    let draft_req_id = format!("ai-prefill-{}-{}", job_id, Utc::now().timestamp_millis());
    let est_req_id = format!(
        "ai-prefill-est-{}-{}",
        job_id,
        Utc::now().timestamp_millis()
    );

    let run_estimate = |plan: EstimateTaskPlan| {
        let est_cfg = input.estimate_cfg.clone();
        let transport = input.ai_http_transport.clone();
        let api_key = input.gemini_api_key.clone();
        let base_url = input.gemini_base_url.clone();
        let scraped = input.job.clone();
        let hist = input.historical_stats.clone();
        let prices = input.observed_prices.clone();
        let timeout = input.gemini_timeout;
        let srv = input.bridge_server.clone();
        let dispatch = input.bridge_dispatch.clone();
        let store = input.store.clone();
        let close_tab = input.close_cold_launched_tab;
        let auto_click = input.auto_click_generate;
        let allow_cold_launch = input.allow_cold_launch;
        let req_id = est_req_id.clone();
        async move {
            match plan {
                EstimateTaskPlan::None => None,
                EstimateTaskPlan::DirectGemini => {
                    let tr = transport?;
                    let key = api_key?;
                    Some(
                        execute_direct_offer_estimate(
                            tr.as_ref(),
                            key,
                            base_url,
                            &est_cfg,
                            job_id,
                            &scraped,
                            hist.as_ref(),
                            prices.as_ref(),
                            form_limits,
                            now,
                            timeout,
                        )
                        .await,
                    )
                }
                EstimateTaskPlan::WebBridge(bridge_prompt) => {
                    let outcome = run_bridge_ai_generate(
                        BridgeGenerateCtx {
                            bridge_server: srv,
                            bridge_dispatch: dispatch,
                            store,
                            close_tab_fallback: close_tab,
                            auto_click,
                            allow_cold_launch,
                        },
                        req_id,
                        est_cfg.bridge_target,
                        bridge_prompt,
                    )
                    .await;
                    Some(map_offer_estimate_bridge_outcome(
                        outcome,
                        est_cfg.bridge_target,
                        job_id,
                        &scraped,
                        form_limits,
                        now,
                    ))
                }
            }
        }
    };

    // 4. Draft generation + optional offer estimation (concurrent unless both use Web Bridge).
    let (text_result, estimate_result) = match mode {
        ExecutionMode::DirectApi => {
            let tr = input.ai_http_transport.clone().expect("checked transport");
            let key = input.gemini_api_key.clone().expect("checked api key");
            let mut req = GeminiRequest::new(
                key,
                input.drafting_cfg.effective_model_id(),
                input.rendered.system.clone(),
                input.rendered.user.clone(),
            );
            req.base_url = input.gemini_base_url.clone();
            req.thinking_level = Some(input.drafting_cfg.thinking_level);
            req.temperature = input.drafting_cfg.temperature;
            req.max_output_tokens = input.drafting_cfg.max_output_tokens;
            req.timeout = input.gemini_timeout;

            let draft_fut = async {
                generate_with_gemini(tr.as_ref(), &req)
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
            let est_fut = run_estimate(est_plan);
            tokio::join!(draft_fut, est_fut)
        }
        ExecutionMode::WebBridge | ExecutionMode::Prefill => {
            let draft_fut = async {
                let res = run_bridge_ai_generate(
                    BridgeGenerateCtx {
                        bridge_server: input.bridge_server.clone(),
                        bridge_dispatch: input.bridge_dispatch.clone(),
                        store: input.store.clone(),
                        close_tab_fallback: input.close_cold_launched_tab,
                        auto_click: input.auto_click_generate,
                        allow_cold_launch: input.allow_cold_launch,
                    },
                    draft_req_id,
                    target,
                    input.rendered.bridge_text.clone(),
                )
                .await;
                map_bridge_draft_outcome(res, target)
            };
            if matches!(est_plan, EstimateTaskPlan::DirectGemini) {
                let est_fut = run_estimate(est_plan);
                tokio::join!(draft_fut, est_fut)
            } else {
                let txt = draft_fut.await;
                let est = if txt.is_ok() {
                    run_estimate(est_plan).await
                } else {
                    None
                };
                (txt, est)
            }
        }
    };

    let mut effective_estimate = input.existing_saved_estimate.clone();
    let mut newly_saved_estimate: Option<JobOfferEstimate> = None;
    if let Some(est_res) = estimate_result {
        match est_res {
            Ok(est) => {
                if let Some(ref store) = input.store {
                    let _ = store.upsert_job_estimate(&est);
                }
                effective_estimate = Some(est.clone());
                newly_saved_estimate = Some(est);
            }
            Err(err) => {
                tracing::warn!(
                    job_id,
                    error = %err,
                    "Offer estimation failed during Propose with AI; keeping formula numbers"
                );
            }
        }
    }

    let proposal_text = match text_result {
        Ok(txt) if !txt.trim().is_empty() => txt,
        Ok(_) => {
            let reason = "Propose with AI failed: generated proposal was empty.".to_string();
            let auto_submit_audit = abort_audit(
                "Generated proposal was empty",
                "empty_body",
                vec!["empty_body".to_string()],
            );
            let outcome = AiPrefillPipelineOutcome::GenerationFailed {
                reason,
                auto_submit_audit,
            };
            on_event(AiPrefillPipelineEvent::Completed {
                seq,
                job_id,
                saved_estimate: newly_saved_estimate,
                outcome: Box::new(outcome.clone()),
            });
            return outcome;
        }
        Err(err) => {
            let reason = format!("Propose with AI failed: {err}");
            let auto_submit_audit = abort_audit(&reason, "generation_failed", Vec::new());
            let outcome = AiPrefillPipelineOutcome::GenerationFailed {
                reason,
                auto_submit_audit,
            };
            on_event(AiPrefillPipelineEvent::Completed {
                seq,
                job_id,
                saved_estimate: newly_saved_estimate,
                outcome: Box::new(outcome.clone()),
            });
            return outcome;
        }
    };

    // 5. Build PrefillRequest & persist new DraftStatus::Draft row safely (FK-sanitized).
    let now_done = input
        .now_override
        .or_else(|| input.engine.as_ref().map(|e| e.now_utc()))
        .unwrap_or_else(Utc::now);
    let now_trunc = truncate_utc_secs(now_done);
    let request_id = generate_uuid_v4();
    let final_limits = input.form_limits_cache.resolve_for_job(&input.job);
    let estimate_input = DeliveryEstimateInput {
        pricing: input.meta.pricing,
        form_limits: final_limits,
        historical_stats: input.historical_stats.as_ref(),
        saved_ai_estimate: effective_estimate.as_ref(),
    };
    let mut req_res = PrefillRequest::build_with_estimate(
        &input.job,
        &proposal_text,
        &estimate_input,
        now_done,
        request_id.clone(),
    );
    if let (Ok(req), Some(pc)) = (req_res.as_mut(), precheck_opt.as_ref()) {
        apply_precheck_to_prefill_request(req, platform, pc);
    }

    let (suggested_bid, suggested_days) = match &req_res {
        Ok(req) => (req.amount, req.delivery_days),
        Err(_) => {
            let est = compute_prefill_numbers_with_estimate(&input.job, &estimate_input);
            (
                est.numbers.bid_usd.map(|v| v as f64),
                est.numbers.delivery_days,
            )
        }
    };

    let linter_flags: Vec<String> =
        lint_proposal_draft_with_min_chars(&proposal_text, input.proposal_linter_min_chars)
            .into_iter()
            .map(|f| f.as_str().to_string())
            .collect();
    let draft = ProposalDraft {
        id: 0,
        job_id: Some(job_id),
        platform,
        external_job_id: Some(input.meta.external_job_id.clone()),
        system_prompt_id: input.meta.system_prompt_id,
        template_id: None,
        prompt_template_id: input.meta.prompt_template_id,
        draft_text: proposal_text.clone(),
        model_name: input.meta.model_name.clone(),
        execution_mode: Some(input.meta.mode),
        provider: input.meta.provider.clone(),
        prompt_snapshot: Some(input.meta.prompt_snapshot.clone()),
        suggested_bid,
        suggested_days,
        currency: Some("USD".into()),
        request_id: Some(request_id.clone()),
        error_reason: None,
        expires_at: Some(now_trunc + Duration::seconds(PREFILL_TTL_SECS)),
        user_edited: false,
        style_example_ids: input.meta.style_example_ids.clone(),
        linter_flags,
        persona_id: input.meta.persona_id.clone(),
        persona_name: input.meta.persona_name.clone(),
        status: DraftStatus::Draft,
        created_at: now_trunc,
        updated_at: now_trunc,
    };

    let mut saved_draft = if let Some(ref store) = input.store {
        match store.create_draft_fk_safe(&draft) {
            Ok(d) => d,
            Err(err) => {
                let outcome = AiPrefillPipelineOutcome::DraftSaveFailed {
                    reason: format!("Failed to save draft: {err}"),
                };
                on_event(AiPrefillPipelineEvent::Completed {
                    seq,
                    job_id,
                    saved_estimate: newly_saved_estimate,
                    outcome: Box::new(outcome.clone()),
                });
                return outcome;
            }
        }
    } else {
        draft
    };

    let req = match req_res {
        Ok(r) => r,
        Err(err) => {
            let outcome = AiPrefillPipelineOutcome::PrefillBuildFailed {
                draft: Box::new(saved_draft),
                proposal_text,
                job_url: input.job.url.clone(),
                reason: format!("Draft saved, but prefill failed: {err}"),
            };
            on_event(AiPrefillPipelineEvent::Completed {
                seq,
                job_id,
                saved_estimate: newly_saved_estimate,
                outcome: Box::new(outcome.clone()),
            });
            return outcome;
        }
    };

    // 6. Evaluate optional `#166` auto-submit guardrails strictly before dispatch.
    let auto_submit_verdict = input.auto_submit.as_ref().and_then(|ctx| {
        auto_submit_ctx_armed(ctx).then(|| {
            let guardrail_input = AutoSubmitGuardrailInput {
                job: &input.job,
                is_applied: ctx.is_applied,
                policy: &ctx.policy,
                profile: &ctx.profile,
                resolved: &ctx.resolved,
                platform_auto_submit_enabled: ctx.platform_auto_submit_enabled,
                source: AutoSubmitSource::AiGenerated,
                proposal_text: &proposal_text,
                generation_error: None,
                bid_usd: req.amount,
                delivery_days: req.delivery_days,
                form_limits: final_limits,
                recurring_form: precheck_opt.as_ref().is_some_and(|p| p.recurring_form),
                cached_score: ctx.cached_score,
                sync_state: ctx.sync_state.as_ref(),
                cairo_day_actions_count: ctx.cairo_day_actions_count,
                linter_min_chars: input.proposal_linter_min_chars,
                pricing: input.meta.pricing,
                precheck_already_bid: precheck_opt.as_ref().is_some_and(|p| p.already_bid),
                precheck_login_required: precheck_opt.as_ref().is_some_and(|p| p.login_required),
                precheck_challenge_detected: false,
                now: now_done,
            };
            match ctx.trigger {
                AutoSubmitTrigger::App => radar_core::evaluate_auto_submit_guardrails_for_button(
                    &guardrail_input,
                    ctx.resolved.app_apply_action.value,
                    true,
                ),
                AutoSubmitTrigger::Notification => {
                    radar_core::evaluate_auto_submit_guardrails_for_button(
                        &guardrail_input,
                        ctx.resolved.notification_apply_action.value,
                        true,
                    )
                }
                AutoSubmitTrigger::Arrival => evaluate_auto_submit_guardrails(&guardrail_input),
            }
        })
    });
    let submit_sent = auto_submit_verdict.as_ref().is_some_and(|v| v.allow_submit);
    let auto_submit_failure_reasons = auto_submit_verdict
        .as_ref()
        .map(|v| v.failure_reasons())
        .unwrap_or_default();

    // 7. Emit Prefilling stage and dispatch autofill strictly off-UI.
    on_event(AiPrefillPipelineEvent::StageChanged {
        seq,
        job_id,
        stage: AiPrefillStage::Prefilling {
            request_id: request_id.clone(),
        },
    });

    let job_url = req.job_url.clone();
    let autofill_outcome = if input.bridge_server.is_some() && !input.bridge_enabled {
        AutofillDispatchOutcome::Disconnected {
            request_id: request_id.clone(),
            reason: "Browser bridge is disabled in Settings → Bridge.".to_string(),
        }
    } else if let Some(port) = input.prefill_transport.clone() {
        let limits_cache = input.form_limits_cache.clone();
        let job_key_c = job_key.clone();
        let allow_launch = input.allow_cold_launch;
        tokio::task::spawn_blocking(move || {
            let out = if allow_launch {
                port.dispatch_autofill(&req, submit_sent)
            } else {
                port.dispatch_autofill_no_launch(&req, submit_sent)
            };
            if let Some(limits) = out.form_limits() {
                limits_cache.record(platform, job_key_c.as_deref(), limits);
            }
            out
        })
        .await
        .unwrap_or_else(|_| AutofillDispatchOutcome::Disconnected {
            request_id: request_id.clone(),
            reason: "Prefill dispatch task failed unexpectedly.".to_string(),
        })
    } else {
        AutofillDispatchOutcome::Disconnected {
            request_id: request_id.clone(),
            reason: "Companion extension is not connected.".to_string(),
        }
    };

    // 8. Apply outcome to saved draft with preserve_draft_on_failure = true semantics.
    let is_submitted = matches!(autofill_outcome, AutofillDispatchOutcome::Submitted { .. });
    let is_ambiguous_submit = submit_sent
        && matches!(
            autofill_outcome,
            AutofillDispatchOutcome::Disconnected { .. } | AutofillDispatchOutcome::Expired { .. }
        );
    let is_already_bid = matches!(
        autofill_outcome,
        AutofillDispatchOutcome::AlreadyBid { .. }
            | AutofillDispatchOutcome::Rejected {
                status: radar_core::AutofillStatus::AlreadyBid,
                ..
            }
    );
    let (target_status, err_reason) = match &autofill_outcome {
        AutofillDispatchOutcome::Submitted { .. }
        | AutofillDispatchOutcome::SubmitBlocked { .. }
        | AutofillDispatchOutcome::Prefilled { .. }
        | AutofillDispatchOutcome::Partial { .. } => (DraftStatus::Prefilled, None),
        AutofillDispatchOutcome::AlreadyBid { .. } => (DraftStatus::Draft, None),
        AutofillDispatchOutcome::Rejected {
            status: radar_core::AutofillStatus::AlreadyBid,
            ..
        } => (DraftStatus::Draft, None),
        AutofillDispatchOutcome::Disconnected { .. } | AutofillDispatchOutcome::Expired { .. }
            if is_ambiguous_submit =>
        {
            (
                DraftStatus::Draft,
                Some(
                    "Auto-submit outcome unknown — check the open tab before retrying.".to_string(),
                ),
            )
        }
        AutofillDispatchOutcome::Disconnected { reason, .. }
        | AutofillDispatchOutcome::Expired { reason, .. }
        | AutofillDispatchOutcome::Rejected { reason, .. } => {
            (DraftStatus::Draft, Some(reason.clone()))
        }
    };

    let finish_now = input
        .now_override
        .or_else(|| input.engine.as_ref().map(|e| e.now_utc()))
        .unwrap_or_else(Utc::now);
    saved_draft.status = target_status;
    saved_draft.error_reason = err_reason;
    saved_draft.updated_at = truncate_utc_secs(finish_now);
    if let Some(ref store) = input.store {
        let _ = store.update_draft(&saved_draft);
    }

    let auto_submit_audit = match (input.auto_submit.as_ref(), auto_submit_verdict.as_ref()) {
        (Some(ctx), Some(v)) => {
            let audit_key = job_key
                .clone()
                .unwrap_or_else(|| format!("{}:{}", platform.as_str(), input.meta.job_id));
            let (action_taken, gate_reasons, error_code) = classify_autofill_audit_outcome(
                &autofill_outcome,
                submit_sent,
                &v.failure_reasons(),
                v.primary_error_code(),
                AUTO_SUBMIT_ACTION_BLOCKED_PREFILLED,
            );
            Some(record_pipeline_audit(PipelineAuditBuild {
                store: input.store.as_ref(),
                ctx,
                job_key: &audit_key,
                model_name: input.meta.model_name.clone(),
                score: v.effective_score,
                linter_flags: v.linter_flags.clone(),
                action_taken,
                gate_failure_reasons: gate_reasons,
                error_code,
                response_excerpt: Some(&proposal_text),
                now: finish_now,
            }))
        }
        _ => None,
    };

    if is_submitted || is_ambiguous_submit {
        if is_submitted && let Some(ref store) = input.store {
            let _ = store.set_job_applied(job_id, true);
        }
        if input.bridge_enabled
            && let Some(tx) = &input.proposal_sync_trigger
        {
            let _ = tx.send(ProposalSyncTrigger::DelayedPlatform {
                platform,
                delay: std::time::Duration::from_secs(5),
            });
        }
    } else if is_already_bid {
        if let Some(ref store) = input.store {
            let _ = store.set_job_applied(job_id, true);
        }
        if input.bridge_enabled
            && let Some(tx) = &input.proposal_sync_trigger
        {
            let _ = tx.send(ProposalSyncTrigger::DelayedPlatform {
                platform,
                delay: std::time::Duration::ZERO,
            });
        }
    } else if input.bridge_enabled
        && input.proposal_auto_sync_enabled
        && matches!(
            autofill_outcome,
            AutofillDispatchOutcome::Prefilled { .. }
                | AutofillDispatchOutcome::Partial { .. }
                | AutofillDispatchOutcome::SubmitBlocked { .. }
        )
        && let Some(tx) = &input.proposal_sync_trigger
    {
        let delay_secs =
            clamp_proposal_post_prefill_delay_secs(input.proposal_post_prefill_delay_secs);
        let _ = tx.send(ProposalSyncTrigger::DelayedPlatform {
            platform,
            delay: std::time::Duration::from_secs(u64::from(delay_secs)),
        });
    }

    let outcome = AiPrefillPipelineOutcome::PrefillCompleted {
        draft: Box::new(saved_draft),
        request_id,
        proposal_text,
        job_url,
        outcome: autofill_outcome,
        submit_sent,
        auto_submit_failure_reasons,
        auto_submit_audit,
    };
    on_event(AiPrefillPipelineEvent::Completed {
        seq,
        job_id,
        saved_estimate: newly_saved_estimate,
        outcome: Box::new(outcome.clone()),
    });
    outcome
}

use crate::actions::{AutofillDispatchOutcome, PrefillTransportPort};
use crate::bridge::BridgeServer;
use chrono::{DateTime, Duration, Utc};
use radar_core::{
    AccountReadback, ApplyAuditEntry, ApplyDecisionKind, ApplyDecisionRecord, ApplyPolicy,
    ClientMetrics, ClientProfileParser, Clock, DEFAULT_SYSTEM_PROMPT_TEXT, DesktopJob,
    DraftLlmRequest, DraftStatus, ExecutionMode, FreelancerProfile, HttpTransport, LlmClient,
    NotificationTraySink, PREFILL_TTL_SECS, PauseTrigger, Platform, PrefillFormLimits,
    PrefillPricingConfig, PrefillRequest, ProposalDraft, STAGE2A_MAX_OUTPUT_TOKENS,
    ScoreLlmRequest, Stage1Context, ThinkingLevel, build_stage2a_scoring_prompt,
    build_stage2b_draft_prompt, classify_http_or_bridge_pause, compute_job_content_hash,
    compute_prefill_numbers, evaluate_cheap_job_gates, evaluate_stage1_gates,
    fetch_lazy_client_profile, generate_uuid_v4, lazy_client_profile_url, lint_proposal_draft,
    parse_and_validate_score_response, resolve_final_decision, select_scoring_style_examples,
    should_auto_draft, truncate_utc_secs, validate_bid_and_duration,
};
use radar_storage::{DesktopStore, DraftSaveOutcome};

/// Seam 5 (`#23`): Prefill-only submission bridge wrapping `#14`'s WebSocket
/// `autofill_proposal` dispatch plus optional inbound DOM account readback.
/// Manual form submission stays strictly required on all platforms.
pub trait SubmissionBridge: Send + Sync {
    fn is_connected(&self) -> bool;
    fn prefill_draft(&self, req: &PrefillRequest) -> AutofillDispatchOutcome;
    fn read_account_quota(&self, _platform: Platform) -> Option<AccountReadback> {
        None
    }
}

impl SubmissionBridge for BridgeServer {
    fn is_connected(&self) -> bool {
        BridgeServer::is_connected(self)
    }

    fn prefill_draft(&self, req: &PrefillRequest) -> AutofillDispatchOutcome {
        <BridgeServer as PrefillTransportPort>::dispatch_autofill(self, req)
    }
}

/// Applies an inbound DOM account readback payload to `#13`'s `proposal_sync_state`.
pub fn apply_account_readback(
    store: &DesktopStore,
    readback: &AccountReadback,
) -> Result<radar_core::ProposalSyncState, String> {
    store
        .update_account_quota_readback(
            readback.platform,
            readback.available_bids,
            readback.active_projects_count,
            readback.observed_at,
        )
        .map_err(|e| e.to_string())
}

/// Triggers an immediate global policy pause and dispatches a desktop notification (`#23`).
pub fn trigger_fail_fast_pause(
    store: &DesktopStore,
    sink: &dyn NotificationTraySink,
    trigger: &PauseTrigger,
    job_key: &str,
    now: DateTime<Utc>,
) {
    let reason = trigger.summary();
    let _ = store.set_apply_policy_paused(true, Some(&reason), now);
    let _ = sink.notify_prefill_failure(job_key, "Radar scoring/prefill paused", &reason, None);
    if let (Ok(profile), Ok(policy)) = (store.get_freelancer_profile(), store.get_apply_policy()) {
        let _ = store.append_apply_audit_log(&ApplyAuditEntry {
            id: 0,
            job_key: job_key.to_string(),
            stage_reached: "fail_fast_pause".to_string(),
            gate_failure_reasons: vec![reason.clone()],
            client_metrics_snapshot_json: None,
            profile_version: profile.profile_version,
            rules_version: policy.rules_version,
            llm_model: None,
            score: None,
            rationale: Some(reason),
            prompt_excerpt: None,
            response_excerpt: None,
            system_prompt_id: policy.system_prompt_id,
            style_example_ids: Vec::new(),
            linter_flags: Vec::new(),
            action_taken: "global_pause".to_string(),
            credit_balance_before: None,
            credit_balance_after: None,
            error_code: Some(trigger.code().to_string()),
            occurred_at: now,
        });
    }
}

/// Result of running Stage 1 -> Stage 2a -> optional Stage 2b for one job.
#[derive(Debug, Clone)]
pub struct EvaluateJobOutcome {
    pub decision: ApplyDecisionRecord,
    pub from_cache: bool,
    pub draft: Option<ProposalDraft>,
    pub blocked_by_user_edit: Option<i64>,
}

/// Runs the full desktop-only Stage 1 -> optional lazy client-profile fetch -> Stage 2a
/// structured scoring -> optional Stage 2b style-matched drafting workflow (`#23`).
#[allow(clippy::too_many_arguments)]
pub async fn evaluate_and_draft_job(
    store: &DesktopStore,
    clock: &dyn Clock,
    http: &dyn HttpTransport,
    profile_parser: Option<&dyn ClientProfileParser>,
    llm: Option<&dyn LlmClient>,
    sink: &dyn NotificationTraySink,
    job: &DesktopJob,
    enforce_account_guardrails: bool,
    allow_drafting: bool,
    allow_overwrite_user_edited: bool,
) -> Result<EvaluateJobOutcome, String> {
    let now = truncate_utc_secs(clock.now_utc());
    let profile = store.get_freelancer_profile().map_err(|e| e.to_string())?;
    let policy = store.get_apply_policy().map_err(|e| e.to_string())?;
    let ai_cfg = store.get_ai_settings().unwrap_or_default();
    let prefs = store.list_platform_preferences().unwrap_or_default();
    let platform_enabled = prefs
        .iter()
        .find(|p| p.platform == job.job.platform)
        .map(|p| p.enabled)
        .unwrap_or(true);
    let sync_state = store.get_proposal_sync_state(job.job.platform).ok();
    let credit_before = sync_state.as_ref().and_then(|s| s.available_bids);
    let cairo_day_count = store
        .count_cairo_day_actions(job.job.platform, now)
        .unwrap_or(0);
    let last_action_at = store
        .latest_platform_action_at(job.job.platform)
        .ok()
        .flatten();

    // 1. Optional lazy public client-profile fetch ONLY after cheap job-level gates pass.
    let mut metrics = job
        .job
        .client_metrics_json
        .as_deref()
        .and_then(ClientMetrics::from_json_str);
    let cheap_failures = evaluate_cheap_job_gates(&job.job, &profile, &policy, platform_enabled);
    if cheap_failures.is_empty()
        && let Some(client_id) = metrics.as_ref().and_then(|m| m.client_id.clone())
        && lazy_client_profile_url(job.job.platform, &client_id).is_some()
    {
        if let Ok(Some(cached)) = store.get_fresh_client_profile(job.job.platform, &client_id, now)
        {
            if let Some(cp) = cached.profile {
                metrics = Some(cp);
            }
        } else if let Some(fetched) =
            fetch_lazy_client_profile(http, profile_parser, job.job.platform, &client_id, now).await
        {
            let _ = store.upsert_cached_client_profile(&fetched);
            if let Some(cp) = fetched.profile {
                metrics = Some(cp);
            }
        }
    }

    // 2. Stage 1 deterministic hard gates (runs before any LLM call).
    let stage1 = evaluate_stage1_gates(
        &job.job,
        metrics.as_ref(),
        &profile,
        &policy,
        &Stage1Context {
            now,
            platform_enabled,
            sync_state: sync_state.as_ref(),
            cairo_day_actions_count: cairo_day_count,
            last_action_at,
            enforce_account_guardrails,
        },
    );

    let job_content_hash = compute_job_content_hash(&job.job, metrics.as_ref(), job.detail_status);
    let stage2a_thinking_level = match ai_cfg.gemini_thinking_level {
        ThinkingLevel::Minimal => ThinkingLevel::Minimal,
        _ => ThinkingLevel::Low,
    };
    let stage2a_max_tokens = ai_cfg
        .gemini_max_output_tokens
        .map(|n| n.min(STAGE2A_MAX_OUTPUT_TOKENS))
        .unwrap_or(STAGE2A_MAX_OUTPUT_TOKENS);

    if !stage1.passed {
        let decision = store
            .upsert_apply_decision(&ApplyDecisionRecord {
                id: 0,
                job_id: job.id,
                rules_version: policy.rules_version,
                profile_version: profile.profile_version,
                stage1_passed: false,
                gate_failures: stage1.failures.clone(),
                score: None,
                sub_scores: None,
                decision: ApplyDecisionKind::Skip,
                rationale: Some(
                    stage1
                        .failures
                        .iter()
                        .map(|f| f.summary())
                        .collect::<Vec<_>>()
                        .join("; "),
                ),
                risk_flags: Vec::new(),
                suggested_bid: None,
                suggested_days: None,
                model_name: None,
                job_content_hash: Some(job_content_hash),
                thinking_level: None,
                evaluated_at: now,
            })
            .map_err(|e| e.to_string())?;
        let _ = store.append_apply_audit_log(&ApplyAuditEntry {
            id: 0,
            job_key: job.job.composite_key(),
            stage_reached: "stage1_rejected".to_string(),
            gate_failure_reasons: stage1.failures.iter().map(|f| f.summary()).collect(),
            client_metrics_snapshot_json: metrics
                .as_ref()
                .and_then(ClientMetrics::to_json_if_non_empty),
            profile_version: profile.profile_version,
            rules_version: policy.rules_version,
            llm_model: None,
            score: None,
            rationale: decision.rationale.clone(),
            prompt_excerpt: None,
            response_excerpt: None,
            system_prompt_id: policy.system_prompt_id,
            style_example_ids: Vec::new(),
            linter_flags: Vec::new(),
            action_taken: "skip_stage1".to_string(),
            credit_balance_before: credit_before,
            credit_balance_after: credit_before,
            error_code: None,
            occurred_at: now,
        });
        return Ok(EvaluateJobOutcome {
            decision,
            from_cache: false,
            draft: None,
            blocked_by_user_edit: None,
        });
    }

    // 3. Stage 2a cache lookup by `(job_id, rules_version, profile_version, job_content_hash, model_name, thinking_level)`.
    let (decision, from_cache) = if let Ok(Some(cached)) = store.get_cached_apply_decision(
        job.id,
        policy.rules_version,
        profile.profile_version,
        &job_content_hash,
        &ai_cfg.gemini_model_id,
        stage2a_thinking_level,
    ) && cached.stage1_passed
    {
        (cached, true)
    } else {
        let Some(llm) = llm else {
            return Err("Add a Gemini API key in Settings -> Connections to score jobs.".into());
        };
        let (sys_prompt, user_prompt) =
            build_stage2a_scoring_prompt(&job.job, metrics.as_ref(), &profile);
        let req = ScoreLlmRequest {
            model_id: ai_cfg.gemini_model_id.clone(),
            system_prompt: sys_prompt,
            user_prompt: user_prompt.clone(),
            thinking_level: stage2a_thinking_level,
            max_output_tokens: stage2a_max_tokens,
        };
        let raw_output = match llm.score_job(&req).await {
            Ok(out) => out,
            Err(err) => {
                let err_msg = err.to_string();
                let _ = store.append_apply_audit_log(&ApplyAuditEntry {
                    id: 0,
                    job_key: job.job.composite_key(),
                    stage_reached: "stage2a_error".to_string(),
                    gate_failure_reasons: Vec::new(),
                    client_metrics_snapshot_json: metrics
                        .as_ref()
                        .and_then(ClientMetrics::to_json_if_non_empty),
                    profile_version: profile.profile_version,
                    rules_version: policy.rules_version,
                    llm_model: Some(req.model_id.clone()),
                    score: None,
                    rationale: None,
                    prompt_excerpt: Some(user_prompt),
                    response_excerpt: Some(err_msg.clone()),
                    system_prompt_id: policy.system_prompt_id,
                    style_example_ids: Vec::new(),
                    linter_flags: Vec::new(),
                    action_taken: "llm_error".to_string(),
                    credit_balance_before: credit_before,
                    credit_balance_after: credit_before,
                    error_code: Some("llm_call_failed".to_string()),
                    occurred_at: now,
                });
                return Err(err_msg);
            }
        };

        let parsed = match parse_and_validate_score_response(&raw_output) {
            Ok(val) => val,
            Err(parse_err) => {
                let trigger = PauseTrigger::SchemaMismatch {
                    detail: parse_err.to_string(),
                };
                let _ = store.append_apply_audit_log(&ApplyAuditEntry {
                    id: 0,
                    job_key: job.job.composite_key(),
                    stage_reached: "stage2a_schema_error".to_string(),
                    gate_failure_reasons: Vec::new(),
                    client_metrics_snapshot_json: metrics
                        .as_ref()
                        .and_then(ClientMetrics::to_json_if_non_empty),
                    profile_version: profile.profile_version,
                    rules_version: policy.rules_version,
                    llm_model: Some(req.model_id.clone()),
                    score: None,
                    rationale: None,
                    prompt_excerpt: Some(user_prompt),
                    response_excerpt: Some(raw_output),
                    system_prompt_id: policy.system_prompt_id,
                    style_example_ids: Vec::new(),
                    linter_flags: Vec::new(),
                    action_taken: "reject_malformed_score".to_string(),
                    credit_balance_before: credit_before,
                    credit_balance_after: credit_before,
                    error_code: Some(trigger.code().to_string()),
                    occurred_at: now,
                });
                trigger_fail_fast_pause(store, sink, &trigger, &job.job.composite_key(), now);
                return Err(parse_err.to_string());
            }
        };

        let mut final_decision = resolve_final_decision(&stage1, &parsed, &policy);
        let mut risk_flags = parsed.risk_flags.clone();
        // Validate numeric bid & duration bounds without distorting estimates.
        if parsed.suggested_bid.is_some() || parsed.suggested_days.is_some() {
            let bid_check = validate_bid_and_duration(
                &job.job,
                &profile,
                parsed.suggested_bid,
                parsed.suggested_days,
            );
            if !bid_check.valid {
                for r in bid_check.reasons {
                    if !risk_flags.contains(&r) {
                        risk_flags.push(r);
                    }
                }
                if final_decision == ApplyDecisionKind::Apply {
                    final_decision = ApplyDecisionKind::Review;
                }
            }
        }

        let saved = store
            .upsert_apply_decision(&ApplyDecisionRecord {
                id: 0,
                job_id: job.id,
                rules_version: policy.rules_version,
                profile_version: profile.profile_version,
                stage1_passed: true,
                gate_failures: Vec::new(),
                score: Some(parsed.score),
                sub_scores: Some(parsed.sub_scores),
                decision: final_decision,
                rationale: Some(parsed.rationale.clone()),
                risk_flags,
                suggested_bid: parsed.suggested_bid,
                suggested_days: parsed.suggested_days,
                model_name: Some(req.model_id.clone()),
                job_content_hash: Some(job_content_hash.clone()),
                thinking_level: Some(stage2a_thinking_level),
                evaluated_at: now,
            })
            .map_err(|e| e.to_string())?;

        let _ = store.append_apply_audit_log(&ApplyAuditEntry {
            id: 0,
            job_key: job.job.composite_key(),
            stage_reached: "stage2a_scored".to_string(),
            gate_failure_reasons: Vec::new(),
            client_metrics_snapshot_json: metrics
                .as_ref()
                .and_then(ClientMetrics::to_json_if_non_empty),
            profile_version: profile.profile_version,
            rules_version: policy.rules_version,
            llm_model: Some(req.model_id),
            score: saved.score,
            rationale: saved.rationale.clone(),
            prompt_excerpt: Some(user_prompt),
            response_excerpt: Some(raw_output),
            system_prompt_id: policy.system_prompt_id,
            style_example_ids: Vec::new(),
            linter_flags: Vec::new(),
            action_taken: format!("decision_{}", saved.decision.as_str()),
            credit_balance_before: credit_before,
            credit_balance_after: credit_before,
            error_code: None,
            occurred_at: now,
        });

        (saved, false)
    };

    // 4. Optional Stage 2b style-matched drafting (reuses already-loaded profile/policy/ai_cfg/credit).
    //    Skip auto-drafting on cache hits when a draft already exists so repeated Score clicks
    //    never waste an LLM call or overwrite an existing auto-generated draft.
    let skip_auto_draft_existing = from_cache
        && store
            .list_drafts_for_job(job.id)
            .map(|drafts| !drafts.is_empty())
            .unwrap_or(false);
    if allow_drafting
        && !skip_auto_draft_existing
        && should_auto_draft(decision.decision, decision.score, &policy)
    {
        let Some(llm) = llm else {
            return Err(
                "Add a Gemini API key in Settings -> Connections to generate a proposal draft."
                    .into(),
            );
        };
        let draft_outcome = draft_proposal_for_job_inner(
            store,
            llm,
            job,
            metrics.as_ref(),
            Some(&decision),
            None,
            allow_overwrite_user_edited,
            now,
            &profile,
            &policy,
            &ai_cfg,
            credit_before,
        )
        .await?;
        match draft_outcome {
            DraftSaveOutcome::Saved(d) => {
                return Ok(EvaluateJobOutcome {
                    decision,
                    from_cache,
                    draft: Some(*d),
                    blocked_by_user_edit: None,
                });
            }
            DraftSaveOutcome::BlockedByUserEdit { existing_draft_id } => {
                return Ok(EvaluateJobOutcome {
                    decision,
                    from_cache,
                    draft: None,
                    blocked_by_user_edit: Some(existing_draft_id),
                });
            }
        }
    }

    Ok(EvaluateJobOutcome {
        decision,
        from_cache,
        draft: None,
        blocked_by_user_edit: None,
    })
}

/// Executes Stage 2b style-matched proposal drafting (or explicit user regeneration) for a job.
///
/// Uses:
/// - Selected `system_prompts` row (`apply_policies.system_prompt_id` -> default)
/// - Up to `K` style examples from `#13` `proposals` (+ `#19` `default_templates` fallback when `< K`, never `prompt_templates`)
/// - Active `#31` `freelancer_personas` (4 fields only — NEVER `freelancer_profile.bio`)
/// - Deterministic `lint_proposal_draft` + `user_edited` protection
#[allow(clippy::too_many_arguments)]
pub async fn draft_proposal_for_job(
    store: &DesktopStore,
    clock: &dyn Clock,
    llm: &dyn LlmClient,
    job: &DesktopJob,
    metrics: Option<&ClientMetrics>,
    decision: Option<&ApplyDecisionRecord>,
    target_draft_id: Option<i64>,
    allow_overwrite_user_edited: bool,
) -> Result<DraftSaveOutcome, String> {
    let now = truncate_utc_secs(clock.now_utc());
    let profile = store.get_freelancer_profile().map_err(|e| e.to_string())?;
    let policy = store.get_apply_policy().map_err(|e| e.to_string())?;
    let ai_cfg = store.get_ai_settings().unwrap_or_default();
    let credit_before = store
        .get_proposal_sync_state(job.job.platform)
        .ok()
        .and_then(|s| s.available_bids);
    draft_proposal_for_job_inner(
        store,
        llm,
        job,
        metrics,
        decision,
        target_draft_id,
        allow_overwrite_user_edited,
        now,
        &profile,
        &policy,
        &ai_cfg,
        credit_before,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn draft_proposal_for_job_inner(
    store: &DesktopStore,
    llm: &dyn LlmClient,
    job: &DesktopJob,
    metrics: Option<&ClientMetrics>,
    decision: Option<&ApplyDecisionRecord>,
    target_draft_id: Option<i64>,
    allow_overwrite_user_edited: bool,
    now: DateTime<Utc>,
    profile: &FreelancerProfile,
    policy: &ApplyPolicy,
    ai_cfg: &radar_core::AiSettings,
    credit_before: Option<u32>,
) -> Result<DraftSaveOutcome, String> {
    let prefill_cfg = store.get_prefill_settings().unwrap_or_default();

    // Check `user_edited` BEFORE spending an LLM call!
    if !allow_overwrite_user_edited {
        let existing_edited = if let Some(did) = target_draft_id {
            store
                .list_drafts_for_job(job.id)
                .unwrap_or_default()
                .into_iter()
                .find(|d| d.id == did && d.user_edited)
                .map(|d| d.id)
        } else {
            store
                .list_drafts_for_job(job.id)
                .unwrap_or_default()
                .into_iter()
                .find(|d| {
                    d.user_edited
                        && matches!(
                            d.status,
                            DraftStatus::Draft | DraftStatus::Final | DraftStatus::Queued
                        )
                })
                .map(|d| d.id)
        };
        if let Some(existing_draft_id) = existing_edited {
            return Ok(DraftSaveOutcome::BlockedByUserEdit { existing_draft_id });
        }
    }

    let system_prompts = store.list_system_prompts().unwrap_or_default();
    let active_sys = policy
        .system_prompt_id
        .and_then(|sid| system_prompts.iter().find(|p| p.id == sid))
        .or_else(|| system_prompts.iter().find(|p| p.is_default))
        .or_else(|| system_prompts.first());
    let sys_prompt_id = active_sys.map(|p| p.id);
    let sys_prompt_text = active_sys
        .map(|p| p.prompt_text.as_str())
        .unwrap_or(DEFAULT_SYSTEM_PROMPT_TEXT);

    let active_persona = store.get_default_persona().ok();
    let active_persona_ref = active_persona.as_ref();

    let proposals = store.list_proposals(false).unwrap_or_default();
    let default_templates = store.list_default_templates().unwrap_or_default();
    let examples = select_scoring_style_examples(
        &job.job,
        &proposals,
        &default_templates,
        policy.style_example_limit as usize,
        policy.max_example_chars,
    );
    let style_example_ids: Vec<i64> = examples.iter().filter_map(|e| e.proposal_id()).collect();

    let (sys_instr, user_prompt) = build_stage2b_draft_prompt(
        sys_prompt_text,
        &job.job,
        metrics,
        profile,
        active_persona_ref,
        &examples,
    );

    let req = DraftLlmRequest {
        model_id: ai_cfg.gemini_model_id.clone(),
        system_prompt: sys_instr,
        user_prompt: user_prompt.clone(),
        thinking_level: ai_cfg.gemini_thinking_level,
        temperature: ai_cfg.gemini_temperature,
        max_output_tokens: ai_cfg.gemini_max_output_tokens,
    };

    let draft_text = llm.draft_proposal(&req).await.map_err(|e| e.to_string())?;
    let lint_flags = lint_proposal_draft(&draft_text);
    let linter_flag_strings: Vec<String> =
        lint_flags.iter().map(|f| f.as_str().to_string()).collect();

    let computed = compute_prefill_numbers(&job.job, prefill_cfg, PrefillFormLimits::default());
    let suggested_bid = decision
        .and_then(|d| d.suggested_bid)
        .or_else(|| computed.bid_usd.map(|v| v as f64));
    let suggested_days = decision
        .and_then(|d| d.suggested_days)
        .or(computed.delivery_days);

    // Flagged drafts downgrade to `draft` (review); clean high-score drafts queue for prefill review.
    let status = if linter_flag_strings.is_empty()
        && decision.is_some_and(|d| d.decision == ApplyDecisionKind::Apply)
    {
        DraftStatus::Queued
    } else {
        DraftStatus::Draft
    };

    let candidate = ProposalDraft {
        id: target_draft_id.unwrap_or(0),
        job_id: Some(job.id),
        platform: job.job.platform,
        external_job_id: Some(job.job.external_id.clone()),
        system_prompt_id: sys_prompt_id,
        template_id: None,
        prompt_template_id: None,
        draft_text: draft_text.clone(),
        model_name: Some(req.model_id.clone()),
        execution_mode: Some(ExecutionMode::DirectApi),
        provider: Some("gemini".to_string()),
        prompt_snapshot: Some(user_prompt.clone()),
        suggested_bid,
        suggested_days,
        currency: job.job.currency.clone().or_else(|| Some("USD".into())),
        request_id: None,
        error_reason: None,
        expires_at: None,
        user_edited: false,
        style_example_ids: style_example_ids.clone(),
        linter_flags: linter_flag_strings.clone(),
        persona_id: active_persona_ref.map(|p| p.id.clone()),
        persona_name: active_persona_ref.map(|p| p.name.clone()),
        status,
        created_at: now,
        updated_at: now,
    };

    let outcome = store
        .save_or_regenerate_draft(&candidate, allow_overwrite_user_edited, now)
        .map_err(|e| e.to_string())?;

    let _ = store.append_apply_audit_log(&ApplyAuditEntry {
        id: 0,
        job_key: job.job.composite_key(),
        stage_reached: "stage2b_drafted".to_string(),
        gate_failure_reasons: Vec::new(),
        client_metrics_snapshot_json: metrics.and_then(ClientMetrics::to_json_if_non_empty),
        profile_version: profile.profile_version,
        rules_version: policy.rules_version,
        llm_model: Some(req.model_id),
        score: decision.and_then(|d| d.score),
        rationale: decision.and_then(|d| d.rationale.clone()),
        prompt_excerpt: Some(user_prompt),
        response_excerpt: Some(draft_text),
        system_prompt_id: sys_prompt_id,
        style_example_ids,
        linter_flags: linter_flag_strings,
        action_taken: match &outcome {
            DraftSaveOutcome::Saved(_) => "draft_saved".to_string(),
            DraftSaveOutcome::BlockedByUserEdit { .. } => "blocked_user_edited".to_string(),
        },
        credit_balance_before: credit_before,
        credit_balance_after: credit_before,
        error_code: None,
        occurred_at: now,
    });

    Ok(outcome)
}

/// Dispatches an existing draft to `#14`'s companion browser extension for prefill-only handoff
/// (`#19`/`#32`/`#23`). Never submits automatically.
///
/// Triggers immediate fail-fast global pause + desktop notification on the first auth error,
/// anti-bot challenge, credit-floor hit, active-project cap hit, or bridge timeout.
#[allow(clippy::too_many_arguments)]
pub fn handoff_draft_to_prefill(
    store: &DesktopStore,
    clock: &dyn Clock,
    bridge: &dyn SubmissionBridge,
    sink: &dyn NotificationTraySink,
    job: &DesktopJob,
    draft: &ProposalDraft,
    pricing: PrefillPricingConfig,
) -> Result<AutofillDispatchOutcome, String> {
    let now = truncate_utc_secs(clock.now_utc());
    let profile = store.get_freelancer_profile().map_err(|e| e.to_string())?;
    let policy = store.get_apply_policy().map_err(|e| e.to_string())?;

    // Optional inbound DOM readback sync before prefill dispatch.
    if let Some(readback) = bridge.read_account_quota(job.job.platform) {
        let _ = apply_account_readback(store, &readback);
    }

    let sync_state = store.get_proposal_sync_state(job.job.platform).ok();
    let credit_before = sync_state.as_ref().and_then(|s| s.available_bids);

    // Check fail-fast credit-floor and active-project cap guardrails when quota is known.
    if let Some(ref st) = sync_state {
        if let Some(avail) = st.available_bids
            && avail <= policy.credit_floor
        {
            let trigger = PauseTrigger::CreditFloorHit {
                available: avail,
                floor: policy.credit_floor,
            };
            trigger_fail_fast_pause(store, sink, &trigger, &job.job.composite_key(), now);
            return Err(trigger.summary());
        }
        let eff_limit = policy.active_project_limit.min(profile.active_project_cap);
        if let Some(active) = st.active_projects_count
            && active >= eff_limit
        {
            let trigger = PauseTrigger::ActiveProjectCapHit {
                active,
                limit: eff_limit,
            };
            trigger_fail_fast_pause(store, sink, &trigger, &job.job.composite_key(), now);
            return Err(trigger.summary());
        }
    }

    let request_id = generate_uuid_v4();
    let mut req = PrefillRequest::build(
        &job.job,
        &draft.draft_text,
        pricing,
        PrefillFormLimits::default(),
        now,
        request_id.clone(),
    )
    .map_err(|e| e.to_string())?;

    // Preserve explicit validated draft bid/days if present.
    if let Some(bid) = draft.suggested_bid.filter(|v| v.is_finite() && *v > 0.0) {
        req.amount = Some(bid);
    }
    if let Some(days) = draft.suggested_days.filter(|d| *d > 0) {
        req.delivery_days = Some(days);
    }

    let outcome = bridge.prefill_draft(&req);

    // Inspect outcome for fail-fast pause triggers (auth/WAF/timeout).
    let pause_trigger = match &outcome {
        AutofillDispatchOutcome::Expired { reason, .. } => Some(PauseTrigger::BridgeTimeout {
            detail: reason.clone(),
        }),
        AutofillDispatchOutcome::Rejected { status, reason, .. } => {
            classify_http_or_bridge_pause(None, None, Some(*status), Some(reason))
        }
        _ => None,
    };

    let mut updated_draft = draft.clone();
    updated_draft.request_id = Some(request_id);
    updated_draft.expires_at = Some(now + Duration::seconds(PREFILL_TTL_SECS));
    updated_draft.updated_at = now;
    match &outcome {
        AutofillDispatchOutcome::Prefilled { .. } | AutofillDispatchOutcome::Partial { .. } => {
            updated_draft.status = DraftStatus::Prefilled;
            updated_draft.error_reason = None;
        }
        AutofillDispatchOutcome::Expired { reason, .. } => {
            updated_draft.status = DraftStatus::Expired;
            updated_draft.error_reason = Some(reason.clone());
        }
        AutofillDispatchOutcome::Disconnected { reason, .. }
        | AutofillDispatchOutcome::Rejected { reason, .. } => {
            updated_draft.status = DraftStatus::Failed;
            updated_draft.error_reason = Some(reason.clone());
        }
    }
    let _ = store.update_draft(&updated_draft);

    let _ = store.append_apply_audit_log(&ApplyAuditEntry {
        id: 0,
        job_key: job.job.composite_key(),
        stage_reached: "prefill_handoff".to_string(),
        gate_failure_reasons: Vec::new(),
        client_metrics_snapshot_json: job.job.client_metrics_json.clone(),
        profile_version: profile.profile_version,
        rules_version: policy.rules_version,
        llm_model: draft.model_name.clone(),
        score: None,
        rationale: None,
        prompt_excerpt: None,
        response_excerpt: updated_draft.error_reason.clone(),
        system_prompt_id: draft.system_prompt_id,
        style_example_ids: draft.style_example_ids.clone(),
        linter_flags: draft.linter_flags.clone(),
        action_taken: updated_draft.status.as_str().to_string(),
        credit_balance_before: credit_before,
        credit_balance_after: credit_before,
        error_code: pause_trigger.as_ref().map(|t| t.code().to_string()),
        occurred_at: now,
    });

    if let Some(trigger) = pause_trigger {
        trigger_fail_fast_pause(store, sink, &trigger, &job.job.composite_key(), now);
    }

    Ok(outcome)
}

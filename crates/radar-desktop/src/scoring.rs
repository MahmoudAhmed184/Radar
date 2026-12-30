use crate::actions::{
    AutofillDispatchOutcome, BridgeDispatchPort, BridgeDispatchResult, PrefillTransportPort,
};
use crate::bridge::{AuthFetchDispatchResult, BridgeServer};
use crate::form_limits::PrefillFormLimitsCache;
use crate::proposal_sync::{AuthFetchPort, ProposalSyncTrigger};
use chrono::{DateTime, Duration, Utc};
use radar_core::{
    AccountReadback, ApplyAuditEntry, ApplyDecisionKind, ApplyDecisionRecord, ApplyPolicy,
    AuthFetchStatus, CachedClientProfile, ClientMetrics, ClientProfileParser, Clock,
    DEFAULT_SYSTEM_PROMPT_TEXT, DesktopJob, DraftLlmRequest, DraftStatus, EstimateExecutionMode,
    ExecutionMode, FreelancerProfile, GEMINI_TIMEOUT_SECS, GeminiErrorCategory, GeminiLlmClient,
    HttpTransport, LlmClient, LlmError, NotificationTraySink, PREFILL_TTL_SECS, PauseTrigger,
    Platform, PrefillFormLimits, PrefillPricingConfig, PrefillRequest, ProposalDraft,
    ScoreLlmRequest, Stage1Context, Stage1Result, StaticScoreOutput, build_stage2a_bridge_prompt,
    build_stage2a_decision_request, build_stage2a_scoring_prompt, build_stage2b_draft_prompt,
    classify_http_or_bridge_pause, client_profile_requires_auth, compute_job_content_hash,
    compute_prefill_numbers, create_gemini_decision, evaluate_cheap_job_gates,
    evaluate_stage1_gates, fetch_lazy_client_profile, generate_uuid_v4, lazy_client_profile_url,
    lint_proposal_draft_with_min_chars, merge_static_and_llm_refinement,
    needs_lazy_client_profile_fetch, normalize_custom_base_url, parse_and_validate_score_response,
    parse_client_profile_response, parse_decision_stage2a_response, parse_stage2a_bridge_response,
    score_job_static, select_scoring_style_examples, should_auto_draft, truncate_utc_secs,
    validate_bid_and_duration,
};
use radar_storage::{DesktopStore, DraftSaveOutcome};
use std::time::Duration as StdDuration;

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
        <BridgeServer as PrefillTransportPort>::dispatch_autofill(self, req, false)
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

/// Optional provider handles passed to [`evaluate_and_draft_job`] for Stage 2a refinement
/// across Gemini Decisions API, Gemini API, and Browser bridge (`#145`).
#[derive(Default)]
pub struct ScoringRefinementProviders<'a> {
    /// Gemini API key from system keyring (used by `GeminiDecisions`, `DirectApi`, and fallback).
    pub gemini_api_key: Option<&'a str>,
    /// Optional pre-built `LlmClient` override (used for `DirectApi` calls and Stage 2b drafting).
    pub llm: Option<&'a dyn LlmClient>,
    /// Live async companion extension bridge server (used for `WebBridge` mode).
    pub bridge_server: Option<&'a BridgeServer>,
    /// Optional synchronous bridge port (used in headless tests / alternate adapters).
    pub bridge_dispatch: Option<&'a dyn BridgeDispatchPort>,
    /// Optional live-observed form limits cache for Decisions delivery-bucket clamping.
    pub form_limits_cache: Option<&'a PrefillFormLimitsCache>,
    /// Optional timeout for Gemini Decisions / `generateContent` requests.
    pub gemini_timeout: Option<StdDuration>,
}

/// Result of running Stage 1 -> static scoring -> optional Stage 2a refinement -> optional Stage 2b.
#[derive(Debug, Clone)]
pub struct EvaluateJobOutcome {
    pub decision: ApplyDecisionRecord,
    pub from_cache: bool,
    pub draft: Option<ProposalDraft>,
    pub blocked_by_user_edit: Option<i64>,
    pub fallback_reason: Option<String>,
}

/// Runs Stage 1 gates and deterministic offline static scoring purely in memory with zero DB
/// writes, network requests, or LLM calls (`#64`, `#92`).
#[allow(clippy::too_many_arguments)]
pub fn compute_static_score_for_job(
    job: &radar_core::ScrapedJob,
    profile: &FreelancerProfile,
    policy: &ApplyPolicy,
    pricing: PrefillPricingConfig,
    platform_enabled: bool,
    enforce_account_guardrails: bool,
    now: DateTime<Utc>,
) -> (Stage1Result, StaticScoreOutput) {
    let now = truncate_utc_secs(now);
    let metrics = job
        .client_metrics_json
        .as_deref()
        .and_then(ClientMetrics::from_json_str);
    let stage1 = evaluate_stage1_gates(
        job,
        metrics.as_ref(),
        profile,
        policy,
        &Stage1Context {
            now,
            platform_enabled,
            sync_state: None,
            cairo_day_actions_count: 0,
            last_action_at: None,
            enforce_account_guardrails,
        },
    );
    let static_out = score_job_static(
        job,
        metrics.as_ref(),
        profile,
        policy,
        pricing,
        Some(&stage1),
        now,
    );
    (stage1, static_out)
}

/// Persists a precomputed deterministic static score for an ingested job while preserving any
/// existing `llm_refined = true` decision for matching `(rules_version, profile_version, hash)`.
#[allow(clippy::too_many_arguments)]
pub fn persist_static_decision_for_job(
    store: &DesktopStore,
    job: &DesktopJob,
    profile: &FreelancerProfile,
    policy: &ApplyPolicy,
    stage1: Stage1Result,
    static_out: StaticScoreOutput,
    now: DateTime<Utc>,
) -> Result<ApplyDecisionRecord, String> {
    let now = truncate_utc_secs(now);
    let metrics = job
        .job
        .client_metrics_json
        .as_deref()
        .and_then(ClientMetrics::from_json_str);
    let job_content_hash = compute_job_content_hash(&job.job, metrics.as_ref(), job.detail_status);
    if let Ok(Some(existing)) = store.get_cached_static_apply_decision(
        job.id,
        policy.rules_version,
        profile.profile_version,
        &job_content_hash,
    ) && existing.llm_refined
    {
        return Ok(existing);
    }
    store
        .upsert_apply_decision(&ApplyDecisionRecord {
            id: 0,
            job_id: job.id,
            rules_version: policy.rules_version,
            profile_version: profile.profile_version,
            stage1_passed: stage1.passed,
            gate_failures: stage1.failures,
            score: Some(static_out.score),
            sub_scores: Some(static_out.sub_scores),
            score_tier: Some(static_out.tier),
            decision: static_out.decision,
            rationale: Some(static_out.rationale),
            top_reasons: static_out.top_reasons,
            risk_flags: static_out.risk_flags,
            suggested_bid: static_out.suggested_bid,
            suggested_days: static_out.suggested_days,
            model_name: None,
            job_content_hash: Some(job_content_hash),
            thinking_level: None,
            llm_refined: false,
            baseline_score: None,
            baseline_sub_scores: None,
            baseline_score_tier: None,
            baseline_decision: None,
            refinement_mode: None,
            evaluated_at: now,
        })
        .map_err(|e| e.to_string())
}

/// Evaluates and persists a deterministic offline static score for a job with pre-loaded
/// profile/policy/pricing context (used synchronously on job arrival with zero API calls, `#92`).
///
/// Preserves an existing `llm_refined = true` decision when `(rules_version, profile_version,
/// job_content_hash)` already matches.
#[allow(clippy::too_many_arguments)]
pub fn evaluate_job_static_with_context(
    store: &DesktopStore,
    job: &DesktopJob,
    profile: &FreelancerProfile,
    policy: &ApplyPolicy,
    pricing: PrefillPricingConfig,
    platform_enabled: bool,
    enforce_account_guardrails: bool,
    now: DateTime<Utc>,
) -> Result<ApplyDecisionRecord, String> {
    let now = truncate_utc_secs(now);
    let metrics = job
        .job
        .client_metrics_json
        .as_deref()
        .and_then(ClientMetrics::from_json_str);
    let job_content_hash = compute_job_content_hash(&job.job, metrics.as_ref(), job.detail_status);

    if let Ok(Some(existing)) = store.get_cached_static_apply_decision(
        job.id,
        policy.rules_version,
        profile.profile_version,
        &job_content_hash,
    ) && existing.llm_refined
    {
        return Ok(existing);
    }

    let sync_state = if enforce_account_guardrails {
        store.get_proposal_sync_state(job.job.platform).ok()
    } else {
        None
    };
    let cairo_day_count = if policy.daily_cap_cairo > 0 && enforce_account_guardrails {
        store
            .count_cairo_day_actions(job.job.platform, now)
            .unwrap_or(0)
    } else {
        0
    };
    let last_action_at = if policy.cooldown_base_secs > 0 && enforce_account_guardrails {
        store
            .latest_platform_action_at(job.job.platform)
            .ok()
            .flatten()
    } else {
        None
    };

    let stage1 = evaluate_stage1_gates(
        &job.job,
        metrics.as_ref(),
        profile,
        policy,
        &Stage1Context {
            now,
            platform_enabled,
            sync_state: sync_state.as_ref(),
            cairo_day_actions_count: cairo_day_count,
            last_action_at,
            enforce_account_guardrails,
        },
    );
    let static_out = score_job_static(
        &job.job,
        metrics.as_ref(),
        profile,
        policy,
        pricing,
        Some(&stage1),
        now,
    );

    persist_static_decision_for_job(store, job, profile, policy, stage1, static_out, now)
}

/// Evaluates and persists a deterministic offline static score for one job with zero API calls (`#92`).
pub fn evaluate_job_static(
    store: &DesktopStore,
    job: &DesktopJob,
    enforce_account_guardrails: bool,
    now: DateTime<Utc>,
) -> Result<ApplyDecisionRecord, String> {
    let profile = store.get_freelancer_profile().map_err(|e| e.to_string())?;
    let policy = store.get_apply_policy().map_err(|e| e.to_string())?;
    let pricing = store.get_prefill_settings().unwrap_or_default();
    let platform_enabled = store
        .list_platform_preferences()
        .unwrap_or_default()
        .into_iter()
        .find(|p| p.platform == job.job.platform)
        .map(|p| p.enabled)
        .unwrap_or(true);
    evaluate_job_static_with_context(
        store,
        job,
        &profile,
        &policy,
        pricing,
        platform_enabled,
        enforce_account_guardrails,
        now,
    )
}

/// Merges a cached or fetched client profile into inline `metrics` without clearing or
/// overwriting fields already extracted from the listing/detail page (`client_name`,
/// `project_status_raw`, `avg_offer_amount`, `client_profile_url`, inline counts, etc.).
pub(crate) fn merge_profile_into_metrics(
    metrics: &mut Option<ClientMetrics>,
    profile: ClientMetrics,
) {
    match metrics {
        Some(existing) => {
            let mut merged = profile;
            merged.merge(existing);
            *existing = merged;
        }
        None => *metrics = Some(profile),
    }
}

async fn fetch_client_profile_via_auth_fetch(
    auth_fetch: &dyn AuthFetchPort,
    parser: &dyn ClientProfileParser,
    platform: Platform,
    client_id: &str,
    url: &str,
    now: DateTime<Utc>,
) -> Option<CachedClientProfile> {
    let req_id = format!("profile-{}-{}", platform.as_str(), generate_uuid_v4());
    match auth_fetch.auth_fetch(&req_id, platform, url).await {
        AuthFetchDispatchResult::Offline => None,
        AuthFetchDispatchResult::Expired => Some(CachedClientProfile::error(
            platform,
            client_id,
            None,
            "auth_fetch timed out while fetching client profile",
            now,
        )),
        AuthFetchDispatchResult::Response {
            status,
            http_status,
            body,
            login_detected,
            challenge_detected,
            error,
            ..
        } => {
            if status == AuthFetchStatus::Ok && !login_detected && !challenge_detected {
                let code = http_status.unwrap_or(200);
                let text = body.as_deref().unwrap_or_default();
                Some(parse_client_profile_response(
                    platform, client_id, parser, code, text, now,
                ))
            } else {
                let msg = error.unwrap_or_else(|| {
                    if login_detected {
                        "Login required while fetching client profile".to_string()
                    } else if challenge_detected {
                        "Challenge required while fetching client profile".to_string()
                    } else {
                        format!("auth_fetch failed ({status:?})")
                    }
                });
                Some(CachedClientProfile::error(
                    platform,
                    client_id,
                    http_status,
                    msg,
                    now,
                ))
            }
        }
    }
}

fn gemini_error_code(cat: GeminiErrorCategory) -> &'static str {
    match cat {
        GeminiErrorCategory::Authentication => "auth_error",
        GeminiErrorCategory::RateLimit => "rate_limit",
        GeminiErrorCategory::Timeout => "timeout",
        GeminiErrorCategory::Network => "network_error",
        GeminiErrorCategory::Server => "server_error",
        GeminiErrorCategory::Safety => "safety_block",
        GeminiErrorCategory::MaxTokens => "max_tokens",
        GeminiErrorCategory::EmptyOutput => "empty_output",
        GeminiErrorCategory::Provider => "provider_error",
    }
}

fn llm_error_code(err: &LlmError) -> &'static str {
    match err {
        LlmError::Auth(_) => "auth_error",
        LlmError::RateLimit(_) => "rate_limit",
        LlmError::Timeout(_) => "timeout",
        LlmError::Provider(_) => "provider_error",
    }
}

enum Stage2aExecResult {
    Refined {
        parsed: radar_core::Stage2aScoreOutput,
        used_mode: EstimateExecutionMode,
        used_model: String,
        used_thinking: Option<radar_core::ThinkingLevel>,
        prompt_excerpt: String,
        response_excerpt: String,
    },
    Fallback {
        attempted_model: Option<String>,
        error_code: &'static str,
        detail: String,
        prompt_excerpt: Option<String>,
        response_excerpt: Option<String>,
    },
}

#[allow(clippy::too_many_arguments)]
async fn run_stage2a_direct_api(
    http: &dyn HttpTransport,
    scoring_cfg: &radar_core::ScoringModelConfig,
    base_url: Option<String>,
    timeout: StdDuration,
    api_key: Option<&str>,
    llm_override: Option<&dyn LlmClient>,
    job: &radar_core::ScrapedJob,
    metrics: Option<&ClientMetrics>,
    profile: &FreelancerProfile,
) -> Stage2aExecResult {
    let model_id = scoring_cfg.effective_gemini_model_id().to_string();
    let (sys_prompt, user_prompt) = build_stage2a_scoring_prompt(job, metrics, profile);
    let req = ScoreLlmRequest {
        model_id: model_id.clone(),
        system_prompt: sys_prompt,
        user_prompt: user_prompt.clone(),
        thinking_level: scoring_cfg.thinking_level,
        temperature: scoring_cfg.temperature,
        max_output_tokens: scoring_cfg.max_output_tokens,
    };
    let raw_res = if let Some(llm) = llm_override {
        llm.score_job(&req).await
    } else if let Some(key) = api_key.map(str::trim).filter(|k| !k.is_empty()) {
        let client = GeminiLlmClient::new(http, key)
            .with_base_url(base_url)
            .with_timeout(timeout);
        client.score_job(&req).await
    } else {
        return Stage2aExecResult::Fallback {
            attempted_model: Some(model_id),
            error_code: "missing_api_key",
            detail: "Gemini API key is missing.".to_string(),
            prompt_excerpt: Some(user_prompt),
            response_excerpt: None,
        };
    };

    let raw_output = match raw_res {
        Ok(out) => out,
        Err(err) => {
            let err_msg = err.to_string();
            return Stage2aExecResult::Fallback {
                attempted_model: Some(model_id),
                error_code: llm_error_code(&err),
                detail: err_msg.clone(),
                prompt_excerpt: Some(user_prompt),
                response_excerpt: Some(err_msg),
            };
        }
    };

    match parse_and_validate_score_response(&raw_output) {
        Ok(parsed) => Stage2aExecResult::Refined {
            parsed,
            used_mode: EstimateExecutionMode::DirectApi,
            used_model: model_id,
            used_thinking: Some(scoring_cfg.thinking_level),
            prompt_excerpt: user_prompt,
            response_excerpt: raw_output,
        },
        Err(parse_err) => Stage2aExecResult::Fallback {
            attempted_model: Some(model_id),
            error_code: "schema_mismatch",
            detail: parse_err.to_string(),
            prompt_excerpt: Some(user_prompt),
            response_excerpt: Some(raw_output),
        },
    }
}

/// Runs the full desktop-only Stage 1 -> optional lazy client-profile fetch -> deterministic
/// static scoring -> optional Stage 2a semantic refinement (gated on `ai_settings.scoring.enabled`
/// and `gemini_privacy_confirmed`, across Decisions API / Gemini API / Browser bridge) ->
/// optional Stage 2b drafting workflow (`#23`, `#89`, `#92`, `#145`).
///
/// Offline, missing-key, privacy-unconfirmed, rate-limit, API, bridge, and malformed-JSON errors
/// fall back cleanly to saving the deterministic score and logging in `apply_audit_log` without
/// returning `Err` or triggering a global pause.
#[allow(clippy::too_many_arguments)]
pub async fn evaluate_and_draft_job(
    store: &DesktopStore,
    clock: &dyn Clock,
    http: &dyn HttpTransport,
    auth_fetch: Option<&dyn AuthFetchPort>,
    profile_parser: Option<&dyn ClientProfileParser>,
    providers: ScoringRefinementProviders<'_>,
    sink: &dyn NotificationTraySink,
    job: &DesktopJob,
    enforce_account_guardrails: bool,
    allow_drafting: bool,
    allow_overwrite_user_edited: bool,
) -> Result<EvaluateJobOutcome, String> {
    let _ = sink;
    let now = truncate_utc_secs(clock.now_utc());
    let profile = store.get_freelancer_profile().map_err(|e| e.to_string())?;
    let policy = store.get_apply_policy().map_err(|e| e.to_string())?;
    let pricing = store.get_prefill_settings().unwrap_or_default();
    let ai_cfg = store.get_ai_settings().unwrap_or_default();
    let scoring_cfg = ai_cfg.scoring.normalized();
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

    // 1. Optional lazy client-profile fetch ONLY after cheap job-level gates pass and inline
    //    metrics still lack profile-level signals (`#89`). Route login-gated platforms (Mostaql)
    //    through `auth_fetch` when connected; use public HTTP when public access suffices.
    let mut metrics = job
        .job
        .client_metrics_json
        .as_deref()
        .and_then(ClientMetrics::from_json_str);
    let cheap_failures = evaluate_cheap_job_gates(&job.job, &profile, &policy, platform_enabled);
    let lazy_target = if cheap_failures.is_empty() {
        metrics.as_ref().and_then(|current_metrics| {
            let client_id = current_metrics.client_id.clone()?;
            let profile_url = lazy_client_profile_url(job.job.platform, &client_id)?;
            needs_lazy_client_profile_fetch(job.job.platform, current_metrics)
                .then_some((client_id, profile_url))
        })
    } else {
        None
    };
    if let Some((client_id, profile_url)) = lazy_target {
        if let Ok(Some(cached)) = store.get_fresh_client_profile(job.job.platform, &client_id, now)
        {
            if let Some(cp) = cached.profile {
                merge_profile_into_metrics(&mut metrics, cp);
            }
        } else if let Some(parser) = profile_parser.filter(|p| p.platform() == job.job.platform) {
            let auth_connected = auth_fetch.filter(|p| p.is_connected());
            let fetched = if client_profile_requires_auth(job.job.platform) {
                match auth_connected {
                    Some(port) => {
                        fetch_client_profile_via_auth_fetch(
                            port,
                            parser,
                            job.job.platform,
                            &client_id,
                            &profile_url,
                            now,
                        )
                        .await
                    }
                    None => None,
                }
            } else {
                let public_res = fetch_lazy_client_profile(
                    http,
                    Some(parser),
                    job.job.platform,
                    &client_id,
                    now,
                )
                .await;
                let waf_blocked = public_res.as_ref().is_some_and(|e| {
                    e.status == radar_core::ClientProfileCacheStatus::Error
                        && matches!(e.last_http_status, Some(202 | 403 | 429))
                });
                if waf_blocked && let Some(port) = auth_connected {
                    match fetch_client_profile_via_auth_fetch(
                        port,
                        parser,
                        job.job.platform,
                        &client_id,
                        &profile_url,
                        now,
                    )
                    .await
                    {
                        Some(auth_entry) => Some(auth_entry),
                        None => public_res,
                    }
                } else {
                    public_res
                }
            };
            if let Some(entry) = fetched {
                let _ = store.upsert_cached_client_profile(&entry);
                if let Some(cp) = entry.profile {
                    merge_profile_into_metrics(&mut metrics, cp);
                }
            }
        }
    }

    // 2. Stage 1 deterministic hard gates + static scoring (zero API calls).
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
    let static_out = score_job_static(
        &job.job,
        metrics.as_ref(),
        &profile,
        &policy,
        pricing,
        Some(&stage1),
        now,
    );

    let save_static = || -> Result<ApplyDecisionRecord, String> {
        store
            .upsert_apply_decision(&ApplyDecisionRecord {
                id: 0,
                job_id: job.id,
                rules_version: policy.rules_version,
                profile_version: profile.profile_version,
                stage1_passed: true,
                gate_failures: Vec::new(),
                score: Some(static_out.score),
                sub_scores: Some(static_out.sub_scores.clone()),
                score_tier: Some(static_out.tier),
                decision: static_out.decision,
                rationale: Some(static_out.rationale.clone()),
                top_reasons: static_out.top_reasons.clone(),
                risk_flags: static_out.risk_flags.clone(),
                suggested_bid: static_out.suggested_bid,
                suggested_days: static_out.suggested_days,
                model_name: None,
                job_content_hash: Some(job_content_hash.clone()),
                thinking_level: None,
                llm_refined: false,
                baseline_score: None,
                baseline_sub_scores: None,
                baseline_score_tier: None,
                baseline_decision: None,
                refinement_mode: None,
                evaluated_at: now,
            })
            .map_err(|e| e.to_string())
    };

    if !stage1.passed {
        let decision = store
            .upsert_apply_decision(&ApplyDecisionRecord {
                id: 0,
                job_id: job.id,
                rules_version: policy.rules_version,
                profile_version: profile.profile_version,
                stage1_passed: false,
                gate_failures: stage1.failures.clone(),
                score: Some(static_out.score),
                sub_scores: Some(static_out.sub_scores),
                score_tier: Some(static_out.tier),
                decision: ApplyDecisionKind::Skip,
                rationale: Some(static_out.rationale.clone()),
                top_reasons: static_out.top_reasons,
                risk_flags: static_out.risk_flags,
                suggested_bid: static_out.suggested_bid,
                suggested_days: static_out.suggested_days,
                model_name: None,
                job_content_hash: Some(job_content_hash),
                thinking_level: None,
                llm_refined: false,
                baseline_score: None,
                baseline_sub_scores: None,
                baseline_score_tier: None,
                baseline_decision: None,
                refinement_mode: None,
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
            score: decision.score,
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
            fallback_reason: None,
        });
    }

    // 3. Optional Stage 2a semantic refinement — strictly gated on `ai_settings.scoring.enabled`.
    if !scoring_cfg.enabled {
        let (decision, from_cache) =
            if let Ok(Some(cached)) = store.get_cached_static_apply_decision(
                job.id,
                policy.rules_version,
                profile.profile_version,
                &job_content_hash,
            ) && cached.stage1_passed
            {
                (cached, true)
            } else {
                let saved = save_static()?;
                let _ = store.append_apply_audit_log(&ApplyAuditEntry {
                    id: 0,
                    job_key: job.job.composite_key(),
                    stage_reached: "stage1_static_scored".to_string(),
                    gate_failure_reasons: Vec::new(),
                    client_metrics_snapshot_json: metrics
                        .as_ref()
                        .and_then(ClientMetrics::to_json_if_non_empty),
                    profile_version: profile.profile_version,
                    rules_version: policy.rules_version,
                    llm_model: None,
                    score: saved.score,
                    rationale: saved.rationale.clone(),
                    prompt_excerpt: None,
                    response_excerpt: None,
                    system_prompt_id: policy.system_prompt_id,
                    style_example_ids: Vec::new(),
                    linter_flags: Vec::new(),
                    action_taken: format!("static_{}", saved.decision.as_str()),
                    credit_balance_before: credit_before,
                    credit_balance_after: credit_before,
                    error_code: None,
                    occurred_at: now,
                });
                (saved, false)
            };
        return Ok(EvaluateJobOutcome {
            decision,
            from_cache,
            draft: None,
            blocked_by_user_edit: None,
            fallback_reason: None,
        });
    }

    let expected_model_label = ApplyDecisionRecord::model_label_for_config(&scoring_cfg);
    let expected_thinking = match scoring_cfg.mode {
        EstimateExecutionMode::DirectApi => Some(scoring_cfg.thinking_level),
        EstimateExecutionMode::GeminiDecisions | EstimateExecutionMode::WebBridge => None,
    };

    let (decision, from_cache, fallback_reason) = if let Ok(Some(cached)) = store
        .get_cached_apply_decision(
            job.id,
            policy.rules_version,
            profile.profile_version,
            &job_content_hash,
            &expected_model_label,
            expected_thinking,
            scoring_cfg.mode,
        )
        && cached.stage1_passed
        && cached.llm_refined
    {
        (cached, true, None)
    } else {
        let base_url = normalize_custom_base_url(ai_cfg.gemini_base_url.as_deref());
        let timeout = providers
            .gemini_timeout
            .filter(|d| !d.is_zero())
            .unwrap_or_else(|| StdDuration::from_secs(GEMINI_TIMEOUT_SECS));
        let form_limits = providers
            .form_limits_cache
            .map(|c| c.resolve_for_job(&job.job))
            .unwrap_or_else(|| PrefillFormLimits::baseline_for_platform(job.job.platform));

        let exec_result = match scoring_cfg.mode {
            EstimateExecutionMode::GeminiDecisions => {
                if !ai_cfg.gemini_privacy_confirmed {
                    Stage2aExecResult::Fallback {
                        attempted_model: Some(expected_model_label.clone()),
                        error_code: "privacy_not_confirmed",
                        detail:
                            "Gemini privacy confirmation is required before scoring refinement."
                                .to_string(),
                        prompt_excerpt: None,
                        response_excerpt: None,
                    }
                } else if let Some(api_key) = providers
                    .gemini_api_key
                    .map(str::trim)
                    .filter(|k| !k.is_empty())
                {
                    let mut dreq = build_stage2a_decision_request(
                        api_key,
                        scoring_cfg.effective_decisions_model_id(),
                        base_url.clone(),
                        &job.job,
                        metrics.as_ref(),
                        &profile,
                        form_limits,
                    );
                    dreq.timeout = timeout;
                    let prompt_excerpt = dreq.input.clone();
                    match create_gemini_decision(http, &dreq).await {
                        Ok(resp) => {
                            let resp_excerpt = serde_json::to_string(&resp.answers)
                                .unwrap_or_else(|_| "decisions_response".to_string());
                            match parse_decision_stage2a_response(&resp, &job.job, form_limits) {
                                Ok(parsed) => Stage2aExecResult::Refined {
                                    parsed,
                                    used_mode: EstimateExecutionMode::GeminiDecisions,
                                    used_model: scoring_cfg
                                        .effective_decisions_model_id()
                                        .to_string(),
                                    used_thinking: None,
                                    prompt_excerpt,
                                    response_excerpt: resp_excerpt,
                                },
                                Err(parse_err) => Stage2aExecResult::Fallback {
                                    attempted_model: Some(
                                        scoring_cfg.effective_decisions_model_id().to_string(),
                                    ),
                                    error_code: "schema_mismatch",
                                    detail: parse_err.to_string(),
                                    prompt_excerpt: Some(prompt_excerpt),
                                    response_excerpt: Some(resp_excerpt),
                                },
                            }
                        }
                        Err(err)
                            if matches!(
                                err.category,
                                GeminiErrorCategory::RateLimit
                                    | GeminiErrorCategory::Provider
                                    | GeminiErrorCategory::Server
                                    | GeminiErrorCategory::Timeout
                                    | GeminiErrorCategory::Network
                            ) =>
                        {
                            let err_code = gemini_error_code(err.category);
                            let err_msg = err.to_string();
                            let _ = store.append_apply_audit_log(&ApplyAuditEntry {
                                id: 0,
                                job_key: job.job.composite_key(),
                                stage_reached: "stage2a_decisions_fallback".to_string(),
                                gate_failure_reasons: Vec::new(),
                                client_metrics_snapshot_json: metrics
                                    .as_ref()
                                    .and_then(ClientMetrics::to_json_if_non_empty),
                                profile_version: profile.profile_version,
                                rules_version: policy.rules_version,
                                llm_model: Some(
                                    scoring_cfg.effective_decisions_model_id().to_string(),
                                ),
                                score: Some(static_out.score),
                                rationale: Some(static_out.rationale.clone()),
                                prompt_excerpt: Some(prompt_excerpt),
                                response_excerpt: Some(err_msg),
                                system_prompt_id: policy.system_prompt_id,
                                style_example_ids: Vec::new(),
                                linter_flags: Vec::new(),
                                action_taken: "fallback_gemini_api".to_string(),
                                credit_balance_before: credit_before,
                                credit_balance_after: credit_before,
                                error_code: Some(err_code.to_string()),
                                occurred_at: now,
                            });
                            run_stage2a_direct_api(
                                http,
                                &scoring_cfg,
                                base_url,
                                timeout,
                                Some(api_key),
                                providers.llm,
                                &job.job,
                                metrics.as_ref(),
                                &profile,
                            )
                            .await
                        }
                        Err(err) => Stage2aExecResult::Fallback {
                            attempted_model: Some(
                                scoring_cfg.effective_decisions_model_id().to_string(),
                            ),
                            error_code: gemini_error_code(err.category),
                            detail: err.to_string(),
                            prompt_excerpt: Some(prompt_excerpt),
                            response_excerpt: Some(err.to_string()),
                        },
                    }
                } else {
                    Stage2aExecResult::Fallback {
                        attempted_model: Some(expected_model_label.clone()),
                        error_code: "missing_api_key",
                        detail: "Gemini API key is missing.".to_string(),
                        prompt_excerpt: None,
                        response_excerpt: None,
                    }
                }
            }
            EstimateExecutionMode::DirectApi => {
                if !ai_cfg.gemini_privacy_confirmed {
                    Stage2aExecResult::Fallback {
                        attempted_model: Some(expected_model_label.clone()),
                        error_code: "privacy_not_confirmed",
                        detail:
                            "Gemini privacy confirmation is required before scoring refinement."
                                .to_string(),
                        prompt_excerpt: None,
                        response_excerpt: None,
                    }
                } else {
                    run_stage2a_direct_api(
                        http,
                        &scoring_cfg,
                        base_url,
                        timeout,
                        providers.gemini_api_key,
                        providers.llm,
                        &job.job,
                        metrics.as_ref(),
                        &profile,
                    )
                    .await
                }
            }
            EstimateExecutionMode::WebBridge => {
                if !ai_cfg.bridge_enabled {
                    Stage2aExecResult::Fallback {
                        attempted_model: Some(expected_model_label.clone()),
                        error_code: "bridge_disabled",
                        detail: "Browser bridge is disabled in Settings -> Bridge.".to_string(),
                        prompt_excerpt: None,
                        response_excerpt: None,
                    }
                } else {
                    let target = scoring_cfg.bridge_target;
                    let bridge_prompt =
                        build_stage2a_bridge_prompt(&job.job, metrics.as_ref(), &profile);
                    let req_id = format!("score-{}", generate_uuid_v4());
                    let outcome_opt =
                        if let Some(srv) = providers.bridge_server.filter(|s| s.is_connected()) {
                            let (outcome, launched_tab) = srv
                                .dispatch_ai_generate_with_launch_info(
                                    &req_id,
                                    target,
                                    &bridge_prompt,
                                    ai_cfg.auto_click_generate,
                                )
                                .await;
                            if launched_tab
                                && ai_cfg.close_cold_launched_tab
                                && let BridgeDispatchResult::Completed { ref tab_url, .. } = outcome
                            {
                                srv.close_launched_tab(
                                    tab_url
                                        .as_deref()
                                        .unwrap_or_else(|| target.fresh_chat_url()),
                                );
                            }
                            Some(outcome)
                        } else {
                            providers
                                .bridge_dispatch
                                .filter(|b| b.is_connected())
                                .map(|port| {
                                    port.dispatch_ai_generate(
                                        &req_id,
                                        target,
                                        &bridge_prompt,
                                        ai_cfg.auto_click_generate,
                                    )
                                })
                        };
                    match outcome_opt {
                        None => Stage2aExecResult::Fallback {
                            attempted_model: Some(expected_model_label.clone()),
                            error_code: "bridge_offline",
                            detail: "Radar Companion browser bridge is offline.".to_string(),
                            prompt_excerpt: None,
                            response_excerpt: None,
                        },
                        Some(BridgeDispatchResult::Completed { output, .. }) => {
                            match parse_stage2a_bridge_response(&output) {
                                Ok(parsed) => Stage2aExecResult::Refined {
                                    parsed,
                                    used_mode: EstimateExecutionMode::WebBridge,
                                    used_model: expected_model_label.clone(),
                                    used_thinking: None,
                                    prompt_excerpt: bridge_prompt,
                                    response_excerpt: output,
                                },
                                Err(parse_err) => Stage2aExecResult::Fallback {
                                    attempted_model: Some(expected_model_label.clone()),
                                    error_code: "schema_mismatch",
                                    detail: parse_err.to_string(),
                                    prompt_excerpt: Some(bridge_prompt),
                                    response_excerpt: Some(output),
                                },
                            }
                        }
                        Some(BridgeDispatchResult::Offline) => Stage2aExecResult::Fallback {
                            attempted_model: Some(expected_model_label.clone()),
                            error_code: "bridge_offline",
                            detail: "Radar Companion browser bridge is offline.".to_string(),
                            prompt_excerpt: Some(bridge_prompt),
                            response_excerpt: None,
                        },
                        Some(BridgeDispatchResult::Expired) => Stage2aExecResult::Fallback {
                            attempted_model: Some(expected_model_label.clone()),
                            error_code: "bridge_timeout",
                            detail: "Browser bridge request expired before returning a score."
                                .to_string(),
                            prompt_excerpt: Some(bridge_prompt),
                            response_excerpt: None,
                        },
                        Some(BridgeDispatchResult::SelectorFailed { reason, .. }) => {
                            Stage2aExecResult::Fallback {
                                attempted_model: Some(expected_model_label.clone()),
                                error_code: "bridge_selector_failed",
                                detail: reason.clone(),
                                prompt_excerpt: Some(bridge_prompt),
                                response_excerpt: Some(reason),
                            }
                        }
                        Some(BridgeDispatchResult::PermissionRequired { provider }) => {
                            let detail = format!(
                                "Grant browser permission for {} in Radar Companion.",
                                provider.display_name()
                            );
                            Stage2aExecResult::Fallback {
                                attempted_model: Some(expected_model_label.clone()),
                                error_code: "bridge_permission_required",
                                detail: detail.clone(),
                                prompt_excerpt: Some(bridge_prompt),
                                response_excerpt: Some(detail),
                            }
                        }
                        Some(BridgeDispatchResult::Failed { reason, .. }) => {
                            Stage2aExecResult::Fallback {
                                attempted_model: Some(expected_model_label.clone()),
                                error_code: "bridge_error",
                                detail: reason.clone(),
                                prompt_excerpt: Some(bridge_prompt),
                                response_excerpt: Some(reason),
                            }
                        }
                        Some(BridgeDispatchResult::Injected { .. })
                        | Some(BridgeDispatchResult::Clicked { .. }) => {
                            Stage2aExecResult::Fallback {
                                attempted_model: Some(expected_model_label.clone()),
                                error_code: "bridge_incomplete",
                                detail:
                                    "Browser bridge did not return a completed scoring response."
                                        .to_string(),
                                prompt_excerpt: Some(bridge_prompt),
                                response_excerpt: None,
                            }
                        }
                    }
                }
            }
        };

        match exec_result {
            Stage2aExecResult::Fallback {
                attempted_model,
                error_code,
                detail,
                prompt_excerpt,
                response_excerpt,
            } => {
                let saved = save_static()?;
                let _ = store.append_apply_audit_log(&ApplyAuditEntry {
                    id: 0,
                    job_key: job.job.composite_key(),
                    stage_reached: "stage2a_fallback".to_string(),
                    gate_failure_reasons: Vec::new(),
                    client_metrics_snapshot_json: metrics
                        .as_ref()
                        .and_then(ClientMetrics::to_json_if_non_empty),
                    profile_version: profile.profile_version,
                    rules_version: policy.rules_version,
                    llm_model: attempted_model,
                    score: saved.score,
                    rationale: saved.rationale.clone(),
                    prompt_excerpt,
                    response_excerpt,
                    system_prompt_id: policy.system_prompt_id,
                    style_example_ids: Vec::new(),
                    linter_flags: Vec::new(),
                    action_taken: "fallback_static".to_string(),
                    credit_balance_before: credit_before,
                    credit_balance_after: credit_before,
                    error_code: Some(error_code.to_string()),
                    occurred_at: now,
                });
                (saved, false, Some(detail))
            }
            Stage2aExecResult::Refined {
                parsed,
                used_mode,
                used_model,
                used_thinking,
                prompt_excerpt,
                response_excerpt,
            } => {
                let merged = merge_static_and_llm_refinement(
                    &job.job,
                    &static_out,
                    &parsed,
                    &stage1,
                    &policy,
                    pricing,
                );
                let mut final_decision = merged.decision;
                let mut risk_flags = merged.risk_flags;
                // Validate numeric bid & duration bounds without distorting estimates.
                if merged.suggested_bid.is_some() || merged.suggested_days.is_some() {
                    let bid_check = validate_bid_and_duration(
                        &job.job,
                        &profile,
                        merged.suggested_bid,
                        merged.suggested_days,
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
                        score: Some(merged.score),
                        sub_scores: Some(merged.sub_scores),
                        score_tier: Some(merged.tier),
                        decision: final_decision,
                        rationale: Some(merged.rationale),
                        top_reasons: merged.top_reasons,
                        risk_flags,
                        suggested_bid: merged.suggested_bid,
                        suggested_days: merged.suggested_days,
                        model_name: Some(used_model.clone()),
                        job_content_hash: Some(job_content_hash.clone()),
                        thinking_level: used_thinking,
                        llm_refined: true,
                        baseline_score: Some(static_out.score),
                        baseline_sub_scores: Some(static_out.sub_scores.clone()),
                        baseline_score_tier: Some(static_out.tier),
                        baseline_decision: Some(static_out.decision),
                        refinement_mode: Some(used_mode),
                        evaluated_at: now,
                    })
                    .map_err(|e| e.to_string())?;

                let _ = store.append_apply_audit_log(&ApplyAuditEntry {
                    id: 0,
                    job_key: job.job.composite_key(),
                    stage_reached: "stage2a_refined".to_string(),
                    gate_failure_reasons: Vec::new(),
                    client_metrics_snapshot_json: metrics
                        .as_ref()
                        .and_then(ClientMetrics::to_json_if_non_empty),
                    profile_version: profile.profile_version,
                    rules_version: policy.rules_version,
                    llm_model: Some(used_model),
                    score: saved.score,
                    rationale: saved.rationale.clone(),
                    prompt_excerpt: Some(prompt_excerpt),
                    response_excerpt: Some(response_excerpt),
                    system_prompt_id: policy.system_prompt_id,
                    style_example_ids: Vec::new(),
                    linter_flags: Vec::new(),
                    action_taken: format!("decision_{}", saved.decision.as_str()),
                    credit_balance_before: credit_before,
                    credit_balance_after: credit_before,
                    error_code: None,
                    occurred_at: now,
                });

                (saved, false, None)
            }
        }
    };

    // 4. Optional Stage 2b style-matched drafting (only when Stage 2a succeeded/cached, Drafting
    //    uses Direct Gemini API, and privacy is confirmed).
    let skip_auto_draft_existing = from_cache
        && store
            .list_drafts_for_job(job.id)
            .map(|drafts| !drafts.is_empty())
            .unwrap_or(false);
    if allow_drafting
        && !skip_auto_draft_existing
        && fallback_reason.is_none()
        && ai_cfg.gemini_privacy_confirmed
        && ai_cfg.drafting.normalized_mode() == ExecutionMode::DirectApi
        && should_auto_draft(decision.decision, decision.score, &policy)
    {
        let owned_draft_client = if providers.llm.is_none() {
            providers
                .gemini_api_key
                .map(str::trim)
                .filter(|k| !k.is_empty())
                .map(|k| {
                    let base_url = normalize_custom_base_url(ai_cfg.gemini_base_url.as_deref());
                    let timeout = providers
                        .gemini_timeout
                        .filter(|d| !d.is_zero())
                        .unwrap_or_else(|| StdDuration::from_secs(GEMINI_TIMEOUT_SECS));
                    GeminiLlmClient::new(http, k)
                        .with_base_url(base_url)
                        .with_timeout(timeout)
                })
        } else {
            None
        };
        let draft_llm: Option<&dyn LlmClient> = providers
            .llm
            .or_else(|| owned_draft_client.as_ref().map(|c| c as &dyn LlmClient));
        if let Some(llm) = draft_llm {
            match draft_proposal_for_job_inner(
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
            .await
            {
                Ok(DraftSaveOutcome::Saved(d)) => {
                    return Ok(EvaluateJobOutcome {
                        decision,
                        from_cache,
                        draft: Some(*d),
                        blocked_by_user_edit: None,
                        fallback_reason: None,
                    });
                }
                Ok(DraftSaveOutcome::BlockedByUserEdit { existing_draft_id }) => {
                    return Ok(EvaluateJobOutcome {
                        decision,
                        from_cache,
                        draft: None,
                        blocked_by_user_edit: Some(existing_draft_id),
                        fallback_reason: None,
                    });
                }
                Err(err) => {
                    let _ = store.append_apply_audit_log(&ApplyAuditEntry {
                        id: 0,
                        job_key: job.job.composite_key(),
                        stage_reached: "stage2b_error".to_string(),
                        gate_failure_reasons: Vec::new(),
                        client_metrics_snapshot_json: metrics
                            .as_ref()
                            .and_then(ClientMetrics::to_json_if_non_empty),
                        profile_version: profile.profile_version,
                        rules_version: policy.rules_version,
                        llm_model: Some(ai_cfg.drafting.effective_model_id().to_string()),
                        score: decision.score,
                        rationale: decision.rationale.clone(),
                        prompt_excerpt: None,
                        response_excerpt: Some(err.clone()),
                        system_prompt_id: policy.system_prompt_id,
                        style_example_ids: Vec::new(),
                        linter_flags: Vec::new(),
                        action_taken: "auto_draft_skipped".to_string(),
                        credit_balance_before: credit_before,
                        credit_balance_after: credit_before,
                        error_code: Some("draft_failed".to_string()),
                        occurred_at: now,
                    });
                    return Ok(EvaluateJobOutcome {
                        decision,
                        from_cache,
                        draft: None,
                        blocked_by_user_edit: None,
                        fallback_reason: Some(format!("Draft skipped: {err}")),
                    });
                }
            }
        }
    }

    Ok(EvaluateJobOutcome {
        decision,
        from_cache,
        draft: None,
        blocked_by_user_edit: None,
        fallback_reason,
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
        policy.effective_style_example_limit(),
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
        model_id: ai_cfg.drafting.effective_model_id().to_string(),
        system_prompt: sys_instr,
        user_prompt: user_prompt.clone(),
        thinking_level: ai_cfg.drafting.thinking_level,
        temperature: ai_cfg.drafting.temperature,
        max_output_tokens: ai_cfg.drafting.max_output_tokens,
    };

    let draft_text = llm.draft_proposal(&req).await.map_err(|e| e.to_string())?;
    let linter_min_chars = store
        .get_tuning()
        .map(|t| t.proposal_linter_min_chars as usize)
        .unwrap_or(radar_core::DEFAULT_PROPOSAL_LINTER_MIN_CHARS as usize);
    let lint_flags = lint_proposal_draft_with_min_chars(&draft_text, linter_min_chars);
    let linter_flag_strings: Vec<String> =
        lint_flags.iter().map(|f| f.as_str().to_string()).collect();

    let computed = compute_prefill_numbers(
        &job.job,
        prefill_cfg,
        PrefillFormLimits::baseline_for_platform(job.job.platform),
    );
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
    handoff_draft_to_prefill_with_context(
        store, clock, bridge, sink, job, draft, pricing, None, None,
    )
}

/// Extended version of [`handoff_draft_to_prefill`] accepting optional live `PrefillFormLimitsCache`
/// and immediate [`ProposalSyncTrigger`] channel for `#88` `AlreadyBid` handling.
#[allow(clippy::too_many_arguments)]
pub fn handoff_draft_to_prefill_with_context(
    store: &DesktopStore,
    clock: &dyn Clock,
    bridge: &dyn SubmissionBridge,
    sink: &dyn NotificationTraySink,
    job: &DesktopJob,
    draft: &ProposalDraft,
    pricing: PrefillPricingConfig,
    form_limits_cache: Option<&PrefillFormLimitsCache>,
    proposal_sync_trigger: Option<&tokio::sync::mpsc::UnboundedSender<ProposalSyncTrigger>>,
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
        let eff_limit = policy.active_project_limit;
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

    let form_limits = form_limits_cache
        .map(|cache| cache.resolve_for_job(&job.job))
        .unwrap_or_else(|| PrefillFormLimits::baseline_for_platform(job.job.platform));
    let request_id = generate_uuid_v4();
    let mut req = PrefillRequest::build(
        &job.job,
        &draft.draft_text,
        pricing,
        form_limits,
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

    if let Some(limits) = outcome.form_limits()
        && let Some(cache) = form_limits_cache
    {
        cache.record_for_job(&job.job, limits);
    }

    // Inspect outcome for fail-fast pause triggers (auth/WAF/timeout). Never pause on AlreadyBid.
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
    let action_taken = match &outcome {
        AutofillDispatchOutcome::Prefilled { .. }
        | AutofillDispatchOutcome::Partial { .. }
        | AutofillDispatchOutcome::Submitted { .. } => {
            updated_draft.status = DraftStatus::Prefilled;
            updated_draft.error_reason = None;
            updated_draft.status.as_str().to_string()
        }
        AutofillDispatchOutcome::SubmitBlocked { message, .. } => {
            updated_draft.status = DraftStatus::Prefilled;
            updated_draft.error_reason = Some(message.clone());
            updated_draft.status.as_str().to_string()
        }
        AutofillDispatchOutcome::AlreadyBid { .. } => {
            let _ = store.set_job_applied(job.id, true);
            if let Some(tx) = proposal_sync_trigger {
                let _ = tx.send(ProposalSyncTrigger::DelayedPlatform {
                    platform: job.job.platform,
                    delay: std::time::Duration::ZERO,
                });
            }
            if updated_draft.status == DraftStatus::Queued {
                updated_draft.status = DraftStatus::Draft;
            }
            updated_draft.error_reason = None;
            "already_bid".to_string()
        }
        AutofillDispatchOutcome::Expired { reason, .. } => {
            updated_draft.status = DraftStatus::Expired;
            updated_draft.error_reason = Some(reason.clone());
            updated_draft.status.as_str().to_string()
        }
        AutofillDispatchOutcome::Disconnected { reason, .. }
        | AutofillDispatchOutcome::Rejected { reason, .. } => {
            updated_draft.status = DraftStatus::Failed;
            updated_draft.error_reason = Some(reason.clone());
            updated_draft.status.as_str().to_string()
        }
    };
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
        action_taken,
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

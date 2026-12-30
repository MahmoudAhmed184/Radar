use crate::apply_rules::{ApplyAction, AutoSubmitMode, ResolvedApplySettings};
use crate::model::{Platform, ProjectType, ScrapedJob};
use crate::prefill::{PrefillFormLimits, PrefillPricingConfig, platform_min_bid_usd};
use crate::proposal_sync::ProposalSyncState;
use crate::scoring::{
    ApplyPolicy, FreelancerProfile, LinterFlag, lint_proposal_draft_with_min_chars,
    score_job_static,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Audit `stage_reached` value shared by all auto-submit guardrail and outcome rows (`#166`).
pub const AUTO_SUBMIT_AUDIT_STAGE: &str = "auto_submit";

/// Audit `action_taken` vocabulary recorded in `apply_audit_log` (`#166`).
pub const AUTO_SUBMIT_ACTION_SUBMITTED: &str = "submitted";
pub const AUTO_SUBMIT_ACTION_BLOCKED_PREFILLED: &str = "blocked_prefilled";
pub const AUTO_SUBMIT_ACTION_BLOCKED_ABORTED: &str = "blocked_aborted";
pub const AUTO_SUBMIT_ACTION_AMBIGUOUS: &str = "submit_ambiguous";
pub const AUTO_SUBMIT_ACTION_FAILED: &str = "submit_failed";

/// Origin of the proposal content evaluated by auto-submit guardrails (`#166`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoSubmitSource {
    Template,
    AiGenerated,
}

impl AutoSubmitSource {
    pub fn as_str(self) -> &'static str {
        match self {
            AutoSubmitSource::Template => "template",
            AutoSubmitSource::AiGenerated => "ai_generated",
        }
    }
}

/// Trigger surface that initiated an Apply click (`#166`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoSubmitTrigger {
    App,
    Notification,
}

impl AutoSubmitTrigger {
    pub fn as_str(self) -> &'static str {
        match self {
            AutoSubmitTrigger::App => "app",
            AutoSubmitTrigger::Notification => "notification",
        }
    }
}

/// Structured fail-closed reason explaining why auto-submit stopped before clicking Submit (`#166`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum AutoSubmitGuardrailFailure {
    GlobalPaused { reason: String },
    AutoSubmitDisabled,
    PlatformUnsupported { platform: Platform },
    PlatformDisabled { platform: Platform },
    RuleDisabled,
    ActionNotEligible { action: ApplyAction },
    AlreadyApplied,
    MinScoreNotMet { actual: u8, required: u8 },
    DailyCapReached { used: u32, cap: u32 },
    CreditBalanceMissing,
    CreditFloorReached { available: u32, floor: u32 },
    QuotaStale { age_hours: i64, max_hours: u32 },
    GenerationFailed { reason: String },
    EmptyBody,
    LinterFlagBlocked { flag: LinterFlag },
    InvalidBidOrDays { reason: String },
    AlreadyBid,
    LoginRequired,
    ChallengeDetected,
}

impl AutoSubmitGuardrailFailure {
    pub fn code(&self) -> &'static str {
        match self {
            AutoSubmitGuardrailFailure::GlobalPaused { .. } => "global_paused",
            AutoSubmitGuardrailFailure::AutoSubmitDisabled => "auto_submit_disabled",
            AutoSubmitGuardrailFailure::PlatformUnsupported { .. } => "platform_unsupported",
            AutoSubmitGuardrailFailure::PlatformDisabled { .. } => "platform_disabled",
            AutoSubmitGuardrailFailure::RuleDisabled => "rule_disabled",
            AutoSubmitGuardrailFailure::ActionNotEligible { .. } => "action_not_eligible",
            AutoSubmitGuardrailFailure::AlreadyApplied => "already_applied",
            AutoSubmitGuardrailFailure::MinScoreNotMet { .. } => "min_score_not_met",
            AutoSubmitGuardrailFailure::DailyCapReached { .. } => "daily_cap_reached",
            AutoSubmitGuardrailFailure::CreditBalanceMissing => "credit_balance_missing",
            AutoSubmitGuardrailFailure::CreditFloorReached { .. } => "credit_floor_reached",
            AutoSubmitGuardrailFailure::QuotaStale { .. } => "quota_stale",
            AutoSubmitGuardrailFailure::GenerationFailed { .. } => "generation_failed",
            AutoSubmitGuardrailFailure::EmptyBody => "empty_body",
            AutoSubmitGuardrailFailure::LinterFlagBlocked { .. } => "linter_flag_blocked",
            AutoSubmitGuardrailFailure::InvalidBidOrDays { .. } => "invalid_bid_or_days",
            AutoSubmitGuardrailFailure::AlreadyBid => "already_bid",
            AutoSubmitGuardrailFailure::LoginRequired => "login_required",
            AutoSubmitGuardrailFailure::ChallengeDetected => "challenge_detected",
        }
    }

    pub fn summary(&self) -> String {
        match self {
            AutoSubmitGuardrailFailure::GlobalPaused { reason } => {
                format!("Global pause active: {reason}")
            }
            AutoSubmitGuardrailFailure::AutoSubmitDisabled => {
                "Auto-submit kill switch is turned off".into()
            }
            AutoSubmitGuardrailFailure::PlatformUnsupported { platform } => format!(
                "{} auto-submit is unavailable until live selectors are verified (#48)",
                platform.display_name()
            ),
            AutoSubmitGuardrailFailure::PlatformDisabled { platform } => {
                format!("Auto-submit is disabled for {}", platform.display_name())
            }
            AutoSubmitGuardrailFailure::RuleDisabled => {
                "Auto-submit is disabled by Apply Rules".into()
            }
            AutoSubmitGuardrailFailure::ActionNotEligible { action } => {
                format!(
                    "Action '{}' is not eligible for auto-submit",
                    action.display_name()
                )
            }
            AutoSubmitGuardrailFailure::AlreadyApplied => {
                "Job is already marked under Applications".into()
            }
            AutoSubmitGuardrailFailure::MinScoreNotMet { actual, required } => {
                format!("Job score {actual} is below auto-submit minimum {required}")
            }
            AutoSubmitGuardrailFailure::DailyCapReached { used, cap } => {
                format!("Daily bid cap reached ({used}/{cap} today, Cairo time)")
            }
            AutoSubmitGuardrailFailure::CreditBalanceMissing => {
                "Available bid balance is missing (fail-closed)".into()
            }
            AutoSubmitGuardrailFailure::CreditFloorReached { available, floor } => {
                format!("Available bids ({available}) at or below floor ({floor})")
            }
            AutoSubmitGuardrailFailure::QuotaStale {
                age_hours,
                max_hours,
            } => format!("Bid quota snapshot is stale ({age_hours}h > {max_hours}h)"),
            AutoSubmitGuardrailFailure::GenerationFailed { reason } => {
                format!("AI generation failed: {reason}")
            }
            AutoSubmitGuardrailFailure::EmptyBody => "Proposal text is empty".into(),
            AutoSubmitGuardrailFailure::LinterFlagBlocked { flag } => {
                format!("Content check blocked: {}", flag.display_label())
            }
            AutoSubmitGuardrailFailure::InvalidBidOrDays { reason } => reason.clone(),
            AutoSubmitGuardrailFailure::AlreadyBid => {
                "Already submitted a proposal on this project".into()
            }
            AutoSubmitGuardrailFailure::LoginRequired => "Marketplace sign-in required".into(),
            AutoSubmitGuardrailFailure::ChallengeDetected => {
                "Anti-bot challenge or CAPTCHA detected".into()
            }
        }
    }
}

/// Complete runtime inputs evaluated strictly before any `submit: true` bridge dispatch (`#166`).
pub struct AutoSubmitGuardrailInput<'a> {
    pub job: &'a ScrapedJob,
    pub is_applied: bool,
    pub policy: &'a ApplyPolicy,
    pub profile: &'a FreelancerProfile,
    pub resolved: &'a ResolvedApplySettings,
    pub platform_auto_submit_enabled: bool,
    pub source: AutoSubmitSource,
    pub proposal_text: &'a str,
    pub generation_error: Option<&'a str>,
    pub bid_usd: Option<f64>,
    pub delivery_days: Option<u32>,
    pub form_limits: PrefillFormLimits,
    pub recurring_form: bool,
    pub cached_score: Option<u8>,
    pub sync_state: Option<&'a ProposalSyncState>,
    pub cairo_day_actions_count: u32,
    pub linter_min_chars: usize,
    pub pricing: PrefillPricingConfig,
    pub historical_stats: Option<&'a crate::prefill::HistoricalDurationStats>,
    pub precheck_already_bid: bool,
    pub precheck_login_required: bool,
    pub precheck_challenge_detected: bool,
    pub now: DateTime<Utc>,
}

/// Outcome of running all fail-closed auto-submit guardrails in Rust (`#166`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutoSubmitGuardrailVerdict {
    pub allow_submit: bool,
    pub allow_prefill: bool,
    pub failures: Vec<AutoSubmitGuardrailFailure>,
    pub effective_score: Option<u8>,
    pub linter_flags: Vec<String>,
}

impl AutoSubmitGuardrailVerdict {
    pub fn primary_error_code(&self) -> Option<&'static str> {
        self.failures.first().map(AutoSubmitGuardrailFailure::code)
    }

    pub fn failure_reasons(&self) -> Vec<String> {
        self.failures
            .iter()
            .map(AutoSubmitGuardrailFailure::summary)
            .collect()
    }

    pub fn summary(&self) -> String {
        self.failure_reasons().join("; ")
    }
}

/// Evaluates every pre-submit safety guardrail deterministically in Rust (fail-closed) (`#166`).
///
/// Unlike Stage 1 scoring, daily bid cap and Mostaql/Kafiil bid-quota floor/staleness checks are
/// **always** enforced here even if `policy.enforce_account_guardrails` is disabled.
pub fn evaluate_auto_submit_guardrails(
    input: &AutoSubmitGuardrailInput<'_>,
) -> AutoSubmitGuardrailVerdict {
    let mut failures = Vec::new();
    let mut allow_prefill = true;
    let platform = input.job.platform;

    if input.policy.global_paused {
        failures.push(AutoSubmitGuardrailFailure::GlobalPaused {
            reason: input
                .policy
                .pause_reason
                .clone()
                .unwrap_or_else(|| "Paused in Settings → Scoring".into()),
        });
    }

    if input.policy.auto_submit_mode == AutoSubmitMode::Off {
        failures.push(AutoSubmitGuardrailFailure::AutoSubmitDisabled);
    }

    if !platform.supports_auto_submit() {
        failures.push(AutoSubmitGuardrailFailure::PlatformUnsupported { platform });
    } else if !input.platform_auto_submit_enabled {
        failures.push(AutoSubmitGuardrailFailure::PlatformDisabled { platform });
    }

    if !matches!(
        input.resolved.apply_action.value,
        ApplyAction::PrefillTemplate | ApplyAction::AiGenerateAndPrefill
    ) {
        failures.push(AutoSubmitGuardrailFailure::ActionNotEligible {
            action: input.resolved.apply_action.value,
        });
    }

    if !input.resolved.auto_submit.value {
        failures.push(AutoSubmitGuardrailFailure::RuleDisabled);
    }

    if input.is_applied {
        failures.push(AutoSubmitGuardrailFailure::AlreadyApplied);
        allow_prefill = false;
    }

    // Score check: reuse cached decision score or compute deterministic score inline on demand.
    let effective_score = input.cached_score.or_else(|| {
        input.policy.auto_submit_min_score.map(|_| {
            score_job_static(
                input.job,
                None,
                input.profile,
                input.policy,
                input.pricing,
                None,
                input.now,
            )
            .score
        })
    });
    if let Some(required) = input.policy.auto_submit_min_score {
        let actual = effective_score.unwrap_or(0);
        if actual < required {
            failures.push(AutoSubmitGuardrailFailure::MinScoreNotMet { actual, required });
        }
    }

    // Always enforce Cairo daily bid cap when configured (> 0).
    if input.policy.daily_cap_cairo > 0
        && input.cairo_day_actions_count >= input.policy.daily_cap_cairo
    {
        failures.push(AutoSubmitGuardrailFailure::DailyCapReached {
            used: input.cairo_day_actions_count,
            cap: input.policy.daily_cap_cairo,
        });
    }

    // Always enforce Mostaql/Kafiil bid quota floor & staleness (fail-closed regardless of
    // `apply_policy.enforce_account_guardrails`).
    if platform.has_bid_quota() {
        match input.sync_state {
            None => {
                failures.push(AutoSubmitGuardrailFailure::CreditBalanceMissing);
            }
            Some(st) => {
                match st.available_bids {
                    None => failures.push(AutoSubmitGuardrailFailure::CreditBalanceMissing),
                    Some(available) if available <= input.policy.credit_floor => {
                        failures.push(AutoSubmitGuardrailFailure::CreditFloorReached {
                            available,
                            floor: input.policy.credit_floor,
                        });
                    }
                    Some(_) => {}
                }
                if input.policy.quota_stale_hours > 0 {
                    let freshest = st.quota_fetched_at.or(st.last_synced_at);
                    match freshest {
                        None => failures.push(AutoSubmitGuardrailFailure::QuotaStale {
                            age_hours: i64::from(input.policy.quota_stale_hours) + 1,
                            max_hours: input.policy.quota_stale_hours,
                        }),
                        Some(ts) => {
                            let age_hours = (input.now - ts).num_hours();
                            if age_hours > i64::from(input.policy.quota_stale_hours) {
                                failures.push(AutoSubmitGuardrailFailure::QuotaStale {
                                    age_hours,
                                    max_hours: input.policy.quota_stale_hours,
                                });
                            }
                        }
                    }
                }
            }
        }
    }

    // Pre-check page state signals (already_bid, login_required, challenge).
    if input.precheck_already_bid {
        failures.push(AutoSubmitGuardrailFailure::AlreadyBid);
        allow_prefill = false;
    }
    if input.precheck_login_required {
        failures.push(AutoSubmitGuardrailFailure::LoginRequired);
        allow_prefill = false;
    }
    if input.precheck_challenge_detected {
        failures.push(AutoSubmitGuardrailFailure::ChallengeDetected);
    }

    // Generation failure / empty body / linter & AI preamble checks.
    let mut linter_flags = Vec::new();
    if let Some(err) = input
        .generation_error
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        failures.push(AutoSubmitGuardrailFailure::GenerationFailed {
            reason: err.to_string(),
        });
        allow_prefill = false;
    } else if input.proposal_text.trim().is_empty() {
        failures.push(AutoSubmitGuardrailFailure::EmptyBody);
        allow_prefill = false;
    } else {
        let flags = lint_proposal_draft_with_min_chars(input.proposal_text, input.linter_min_chars);
        for flag in flags {
            linter_flags.push(flag.as_str().to_string());
            let should_block = match input.source {
                AutoSubmitSource::AiGenerated => true,
                AutoSubmitSource::Template => flag != LinterFlag::AiPreambleLeak,
            };
            if should_block {
                failures.push(AutoSubmitGuardrailFailure::LinterFlagBlocked { flag });
            }
        }
    }

    // Bid & delivery days validation against live/baseline platform bounds.
    let eff_limits = input.form_limits.with_platform_baselines(platform);
    let bid_floor = platform_min_bid_usd(platform) as f64;
    match input.bid_usd {
        None => failures.push(AutoSubmitGuardrailFailure::InvalidBidOrDays {
            reason: "Bid amount is missing".into(),
        }),
        Some(bid) if !bid.is_finite() || bid <= 0.0 => {
            failures.push(AutoSubmitGuardrailFailure::InvalidBidOrDays {
                reason: "Bid amount must be a positive number".into(),
            });
        }
        Some(bid) => {
            let eff_min = eff_limits
                .bid_min
                .filter(|v| v.is_finite())
                .map(|v| v.max(bid_floor))
                .unwrap_or(bid_floor);
            if bid + 1e-6 < eff_min {
                failures.push(AutoSubmitGuardrailFailure::InvalidBidOrDays {
                    reason: format!("Bid ${bid:.0} is below platform minimum ${eff_min:.0}"),
                });
            }
            if let Some(max_b) = eff_limits.bid_max.filter(|v| v.is_finite())
                && bid - 1e-6 > max_b
            {
                failures.push(AutoSubmitGuardrailFailure::InvalidBidOrDays {
                    reason: format!("Bid ${bid:.0} exceeds form maximum ${max_b:.0}"),
                });
            }
        }
    }

    let is_recurring =
        input.recurring_form || input.job.project_type == Some(ProjectType::Recurring);
    if !is_recurring {
        match input.delivery_days {
            None => failures.push(AutoSubmitGuardrailFailure::InvalidBidOrDays {
                reason: "Delivery days value is missing".into(),
            }),
            Some(0) => failures.push(AutoSubmitGuardrailFailure::InvalidBidOrDays {
                reason: "Delivery days must be at least 1".into(),
            }),
            Some(days) => {
                if let Some(min_d) = eff_limits.days_min
                    && days < min_d
                {
                    failures.push(AutoSubmitGuardrailFailure::InvalidBidOrDays {
                        reason: format!("Delivery days ({days}) is below minimum ({min_d})"),
                    });
                }
                if let Some(max_d) = eff_limits.days_max
                    && days > max_d
                {
                    failures.push(AutoSubmitGuardrailFailure::InvalidBidOrDays {
                        reason: format!("Delivery days ({days}) exceeds maximum ({max_d})"),
                    });
                }
            }
        }
    }

    AutoSubmitGuardrailVerdict {
        allow_submit: failures.is_empty(),
        allow_prefill,
        failures,
        effective_score,
        linter_flags,
    }
}

/// Formats a concise audit rationale recording trigger surface, source, and winning rules (`#166`).
pub fn format_auto_submit_audit_rationale(
    trigger: AutoSubmitTrigger,
    source: AutoSubmitSource,
    resolved: &ResolvedApplySettings,
) -> String {
    format!(
        "trigger={} · source={} · {}",
        trigger.as_str(),
        source.as_str(),
        resolved.summary_for_prefill()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apply_rules::{
        ApplyResolutionDefaults, ApplyRule, ApplyRuleMatchContext, resolve_apply_settings,
    };
    use crate::model::{JobCategory, ProjectType};
    use crate::scoring::{detect_ai_preamble_leak, has_markdown_code_fence};
    use chrono::TimeZone;

    fn now_ts() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 30, 10, 0, 0).unwrap()
    }

    fn sample_job(platform: Platform) -> ScrapedJob {
        ScrapedJob {
            platform,
            external_id: "1301637".into(),
            title: "Build Rust API".into(),
            description: "Need a clean Rust backend service with PostgreSQL.".into(),
            url: format!("https://{}/project/1301637", platform.host()),
            budget_min: Some(100.0),
            budget_max: Some(300.0),
            currency: Some("USD".into()),
            budget_raw: None,
            category: Some("Programming".into()),
            skills: vec!["Rust".into()],
            offers_count: Some(2),
            offers_count_is_lower_bound: false,
            project_type: Some(ProjectType::Fixed),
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
            posted_at: Some(now_ts()),
            posted_raw: None,
            scraped_at: now_ts(),
        }
    }

    fn fresh_sync(platform: Platform, available_bids: Option<u32>) -> ProposalSyncState {
        let mut st = ProposalSyncState::not_connected(platform);
        st.available_bids = available_bids;
        st.quota_fetched_at = Some(now_ts());
        st
    }

    fn armed_policy() -> ApplyPolicy {
        ApplyPolicy {
            auto_submit_mode: AutoSubmitMode::RulesOnly,
            auto_submit_min_score: Some(75),
            daily_cap_cairo: 3,
            credit_floor: 5,
            quota_stale_hours: 24,
            enforce_account_guardrails: false, // Must STILL be enforced for auto-submit!
            ..ApplyPolicy::default()
        }
    }

    fn armed_resolved(job: &ScrapedJob, action: ApplyAction) -> ResolvedApplySettings {
        let ctx = ApplyRuleMatchContext::from_job(job, Some(88), &[]);
        let rules = [ApplyRule {
            id: 1,
            name: "Auto Rust".into(),
            enabled: true,
            sort_order: 0,
            categories: vec![JobCategory::ProgrammingDevelopment],
            apply_action: Some(action),
            auto_submit: Some(true),
            ..ApplyRule::default()
        }];
        let mut all_rule = rules[0].clone();
        all_rule.categories.clear();
        let defaults = ApplyResolutionDefaults {
            default_apply_action: action,
            auto_submit_mode: AutoSubmitMode::RulesOnly,
            default_templates: &[],
            personas: &[],
            system_prompts: &[],
            prompt_templates: &[],
            last_used_prompt_template_id: None,
            default_include_style_examples: false,
            prefill_pricing: PrefillPricingConfig::default(),
        };
        resolve_apply_settings(&[all_rule], &ctx, &defaults)
    }

    const GOOD_PROPOSAL: &str = "I reviewed your Rust and PostgreSQL backend requirements and can deliver a well-tested API with clear documentation and milestones within the agreed timeline.";

    #[test]
    fn passes_when_every_guardrail_is_satisfied() {
        let job = sample_job(Platform::Mostaql);
        let policy = armed_policy();
        let profile = FreelancerProfile::default();
        let resolved = armed_resolved(&job, ApplyAction::AiGenerateAndPrefill);
        let sync = fresh_sync(Platform::Mostaql, Some(10));

        let verdict = evaluate_auto_submit_guardrails(&AutoSubmitGuardrailInput {
            job: &job,
            is_applied: false,
            policy: &policy,
            profile: &profile,
            resolved: &resolved,
            platform_auto_submit_enabled: true,
            source: AutoSubmitSource::AiGenerated,
            proposal_text: GOOD_PROPOSAL,
            generation_error: None,
            bid_usd: Some(150.0),
            delivery_days: Some(7),
            form_limits: PrefillFormLimits::default(),
            recurring_form: false,
            cached_score: Some(85),
            sync_state: Some(&sync),
            cairo_day_actions_count: 1,
            linter_min_chars: 40,
            pricing: PrefillPricingConfig::default(),
            historical_stats: None,
            precheck_already_bid: false,
            precheck_login_required: false,
            precheck_challenge_detected: false,
            now: now_ts(),
        });

        assert!(verdict.allow_submit);
        assert!(verdict.allow_prefill);
        assert!(verdict.failures.is_empty());
        assert_eq!(verdict.effective_score, Some(85));
    }

    #[test]
    fn blocks_cap_quota_pause_khamsat_score_and_keeps_prefill_safe() {
        let job = sample_job(Platform::Mostaql);
        let profile = FreelancerProfile::default();
        let resolved = armed_resolved(&job, ApplyAction::PrefillTemplate);
        let mut policy = armed_policy();
        policy.global_paused = true;
        policy.daily_cap_cairo = 2;

        // Even with enforce_account_guardrails = false, cap/quota/staleness/pause all block!
        let stale_sync = ProposalSyncState {
            available_bids: Some(5), // == credit_floor -> blocked
            quota_fetched_at: Some(now_ts() - chrono::Duration::hours(30)),
            ..fresh_sync(Platform::Mostaql, Some(5))
        };
        let verdict = evaluate_auto_submit_guardrails(&AutoSubmitGuardrailInput {
            job: &job,
            is_applied: false,
            policy: &policy,
            profile: &profile,
            resolved: &resolved,
            platform_auto_submit_enabled: true,
            source: AutoSubmitSource::Template,
            proposal_text: GOOD_PROPOSAL,
            generation_error: None,
            bid_usd: Some(20.0), // below Mostaql $25 floor
            delivery_days: None, // missing on fixed job
            form_limits: PrefillFormLimits::default(),
            recurring_form: false,
            cached_score: Some(60), // below 75
            sync_state: Some(&stale_sync),
            cairo_day_actions_count: 2, // == cap
            linter_min_chars: 40,
            pricing: PrefillPricingConfig::default(),
            historical_stats: None,
            precheck_already_bid: false,
            precheck_login_required: false,
            precheck_challenge_detected: true,
            now: now_ts(),
        });

        assert!(!verdict.allow_submit);
        assert!(verdict.allow_prefill);
        let codes: Vec<&str> = verdict.failures.iter().map(|f| f.code()).collect();
        for expected in [
            "global_paused",
            "min_score_not_met",
            "daily_cap_reached",
            "credit_floor_reached",
            "quota_stale",
            "challenge_detected",
            "invalid_bid_or_days",
        ] {
            assert!(codes.contains(&expected), "missing {expected} in {codes:?}");
        }

        // Khamsat is hard-blocked until #48.
        let kh = sample_job(Platform::Khamsat);
        let kh_resolved = armed_resolved(&kh, ApplyAction::PrefillTemplate);
        let kh_verdict = evaluate_auto_submit_guardrails(&AutoSubmitGuardrailInput {
            job: &kh,
            is_applied: false,
            policy: &armed_policy(),
            profile: &profile,
            resolved: &kh_resolved,
            platform_auto_submit_enabled: true,
            source: AutoSubmitSource::Template,
            proposal_text: GOOD_PROPOSAL,
            generation_error: None,
            bid_usd: Some(15.0),
            delivery_days: Some(3),
            form_limits: PrefillFormLimits::default(),
            recurring_form: false,
            cached_score: Some(90),
            sync_state: None,
            cairo_day_actions_count: 0,
            linter_min_chars: 40,
            pricing: PrefillPricingConfig::default(),
            historical_stats: None,
            precheck_already_bid: false,
            precheck_login_required: false,
            precheck_challenge_detected: false,
            now: now_ts(),
        });
        assert!(!kh_verdict.allow_submit);
        assert!(
            kh_verdict
                .failures
                .iter()
                .any(|f| f.code() == "platform_unsupported")
        );
    }

    #[test]
    fn computes_inline_static_score_when_cached_score_missing() {
        let job = sample_job(Platform::Nafezly);
        let policy = ApplyPolicy {
            auto_submit_mode: AutoSubmitMode::DefaultOn,
            auto_submit_min_score: Some(95), // high threshold fails safe against neutral static score
            daily_cap_cairo: 0,
            ..ApplyPolicy::default()
        };
        let resolved = armed_resolved(&job, ApplyAction::PrefillTemplate);
        let verdict = evaluate_auto_submit_guardrails(&AutoSubmitGuardrailInput {
            job: &job,
            is_applied: false,
            policy: &policy,
            profile: &FreelancerProfile::default(),
            resolved: &resolved,
            platform_auto_submit_enabled: true,
            source: AutoSubmitSource::Template,
            proposal_text: GOOD_PROPOSAL,
            generation_error: None,
            bid_usd: Some(150.0),
            delivery_days: Some(7),
            form_limits: PrefillFormLimits::default(),
            recurring_form: false,
            cached_score: None,
            sync_state: None,
            cairo_day_actions_count: 0,
            linter_min_chars: 40,
            pricing: PrefillPricingConfig::default(),
            historical_stats: None,
            precheck_already_bid: false,
            precheck_login_required: false,
            precheck_challenge_detected: false,
            now: now_ts(),
        });
        assert!(verdict.effective_score.is_some());
        assert!(!verdict.allow_submit);
        assert!(
            verdict
                .failures
                .iter()
                .any(|f| f.code() == "min_score_not_met")
        );
    }

    #[test]
    fn rejects_ai_preamble_leaks_code_fences_and_linter_flags_while_allowing_template_text() {
        assert!(detect_ai_preamble_leak(
            "Sure, here's a tailored proposal for your project:"
        ));
        assert!(detect_ai_preamble_leak("Proposal: I will build this API."));
        assert!(detect_ai_preamble_leak("بالتأكيد، إليك العرض المقترح:"));
        assert!(detect_ai_preamble_leak("تفضل هذا هو العرض جاهز للإرسال:"));
        assert!(detect_ai_preamble_leak("As an AI language model, I cannot"));
        assert!(!detect_ai_preamble_leak(GOOD_PROPOSAL));
        assert!(has_markdown_code_fence("```text\nHello\n```"));
        assert!(!has_markdown_code_fence("Use `cargo test` to verify."));

        let job = sample_job(Platform::Nafezly);
        let policy = armed_policy();
        let resolved = armed_resolved(&job, ApplyAction::AiGenerateAndPrefill);
        let preamble_body = "Here is your proposal: I reviewed the Rust backend requirements carefully and can deliver the full solution cleanly on time.";

        // AI source blocks preamble leak while leaving form prefill-eligible.
        let ai_verdict = evaluate_auto_submit_guardrails(&AutoSubmitGuardrailInput {
            job: &job,
            is_applied: false,
            policy: &policy,
            profile: &FreelancerProfile::default(),
            resolved: &resolved,
            platform_auto_submit_enabled: true,
            source: AutoSubmitSource::AiGenerated,
            proposal_text: preamble_body,
            generation_error: None,
            bid_usd: Some(150.0),
            delivery_days: Some(7),
            form_limits: PrefillFormLimits::default(),
            recurring_form: false,
            cached_score: Some(90),
            sync_state: None,
            cairo_day_actions_count: 0,
            linter_min_chars: 40,
            pricing: PrefillPricingConfig::default(),
            historical_stats: None,
            precheck_already_bid: false,
            precheck_login_required: false,
            precheck_challenge_detected: false,
            now: now_ts(),
        });
        assert!(!ai_verdict.allow_submit);
        assert!(ai_verdict.allow_prefill);
        assert!(
            ai_verdict
                .linter_flags
                .contains(&"ai_preamble_leak".to_string())
        );

        // Static template skips AiPreambleLeak.
        let tpl_verdict = evaluate_auto_submit_guardrails(&AutoSubmitGuardrailInput {
            job: &job,
            is_applied: false,
            policy: &policy,
            profile: &FreelancerProfile::default(),
            resolved: &resolved,
            platform_auto_submit_enabled: true,
            source: AutoSubmitSource::Template,
            proposal_text: preamble_body,
            generation_error: None,
            bid_usd: Some(150.0),
            delivery_days: Some(7),
            form_limits: PrefillFormLimits::default(),
            recurring_form: false,
            cached_score: Some(90),
            sync_state: None,
            cairo_day_actions_count: 0,
            linter_min_chars: 40,
            pricing: PrefillPricingConfig::default(),
            historical_stats: None,
            precheck_already_bid: false,
            precheck_login_required: false,
            precheck_challenge_detected: false,
            now: now_ts(),
        });
        assert!(tpl_verdict.allow_submit);
    }
}

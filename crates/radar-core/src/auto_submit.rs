use crate::apply_rules::{ApplyAction, AutoSubmitMode, ResolvedApplySettings};
use crate::model::{Platform, ProjectType, QuietHoursConfig, ScrapedJob};
use crate::prefill::{PrefillFormLimits, PrefillPricingConfig, platform_min_bid_usd};
use crate::proposal_sync::ProposalSyncState;
use crate::schedule::is_within_cairo_window;
use crate::scoring::{
    ApplyDecisionKind, ApplyPolicy, FreelancerProfile, LinterFlag, Stage1Context,
    Stage1GateFailure, evaluate_stage1_gates, lint_proposal_draft_with_min_chars, score_job_static,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Audit `stage_reached` value shared by all click-triggered auto-submit guardrail and outcome rows (`#166`).
pub const AUTO_SUBMIT_AUDIT_STAGE: &str = "auto_submit";
/// Audit `stage_reached` value shared by all arrival-triggered auto-apply decisions and outcomes (`#167`).
pub const AUTO_APPLY_ARRIVAL_AUDIT_STAGE: &str = "auto_apply_arrival";

/// Audit `action_taken` vocabulary recorded in `apply_audit_log` (`#166`, `#167`).
pub const AUTO_SUBMIT_ACTION_SUBMITTED: &str = "submitted";
pub const AUTO_SUBMIT_ACTION_BLOCKED_PREFILLED: &str = "blocked_prefilled";
pub const AUTO_SUBMIT_ACTION_BLOCKED_ABORTED: &str = "blocked_aborted";
pub const AUTO_SUBMIT_ACTION_AMBIGUOUS: &str = "submit_ambiguous";
pub const AUTO_SUBMIT_ACTION_FAILED: &str = "submit_failed";
pub const AUTO_APPLY_ACTION_SKIPPED: &str = "skipped";
pub const AUTO_APPLY_ACTION_PREFILLED: &str = "prefilled";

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

/// Trigger surface that initiated an Apply / auto-apply action (`#166`, `#167`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoSubmitTrigger {
    App,
    Notification,
    Arrival,
}

impl AutoSubmitTrigger {
    pub fn as_str(self) -> &'static str {
        match self {
            AutoSubmitTrigger::App => "app",
            AutoSubmitTrigger::Notification => "notification",
            AutoSubmitTrigger::Arrival => "arrival",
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
    Stage1ScreeningFailed { reasons: Vec<String> },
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
            AutoSubmitGuardrailFailure::Stage1ScreeningFailed { .. } => "stage1_screening_failed",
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
            AutoSubmitGuardrailFailure::Stage1ScreeningFailed { reasons } => {
                format!("Skipped by screening rules: {}", reasons.join("; "))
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

struct AccountGuardrailArgs<'a> {
    job: &'a ScrapedJob,
    policy: &'a ApplyPolicy,
    profile: &'a FreelancerProfile,
    cached_score: Option<u8>,
    sync_state: Option<&'a ProposalSyncState>,
    cairo_day_actions_count: u32,
    pricing: PrefillPricingConfig,
    now: DateTime<Utc>,
}

/// Evaluates Stage 1 screening gates (account age, hiring rate, client caps, exclusions,
/// skill/language/budget/offer gates), decision != `Skip`, score threshold, Cairo daily cap,
/// and Mostaql/Kafiil bid quota floor/staleness fail-closed (regardless of
/// `policy.enforce_account_guardrails`), shared by click auto-submit (`#166`) and arrival
/// pre-flight (`#167`).
fn evaluate_account_guardrails(
    args: &AccountGuardrailArgs<'_>,
) -> (Option<u8>, Vec<AutoSubmitGuardrailFailure>) {
    let mut failures = Vec::new();
    let platform = args.job.platform;

    // 1. Stage 1 deterministic screening gates (skip PolicyPaused/daily-cap/cooldown/quota here
    //    because those have dedicated structured failure variants below and in callers).
    let stage1 = evaluate_stage1_gates(
        args.job,
        None,
        args.profile,
        args.policy,
        &Stage1Context {
            now: args.now,
            platform_enabled: true,
            sync_state: None,
            cairo_day_actions_count: 0,
            last_action_at: None,
            enforce_account_guardrails: false,
        },
    );
    let screening_reasons: Vec<String> = stage1
        .failures
        .iter()
        .filter(|f| !matches!(f, Stage1GateFailure::PolicyPaused { .. }))
        .map(Stage1GateFailure::summary)
        .collect();
    let stage1_screening_passed = screening_reasons.is_empty();
    if !stage1_screening_passed {
        failures.push(AutoSubmitGuardrailFailure::Stage1ScreeningFailed {
            reasons: screening_reasons,
        });
    }

    // 2. Score check and decision != Skip (reuse cached score or compute inline deterministically).
    let effective_score = args.cached_score.or_else(|| {
        Some(
            score_job_static(
                args.job,
                None,
                args.profile,
                args.policy,
                args.pricing,
                Some(&stage1),
                args.now,
            )
            .score,
        )
    });
    if let Some(required) = args.policy.auto_submit_min_score {
        let actual = effective_score.unwrap_or(0);
        if actual < required {
            failures.push(AutoSubmitGuardrailFailure::MinScoreNotMet { actual, required });
        }
    } else if stage1_screening_passed
        && let Some(actual) = effective_score
        && args.policy.derive_decision(true, actual) == ApplyDecisionKind::Skip
    {
        failures.push(AutoSubmitGuardrailFailure::Stage1ScreeningFailed {
            reasons: vec![format!(
                "Decision is Skip (score {actual} below draft threshold {})",
                args.policy.draft_threshold
            )],
        });
    }

    if args.policy.daily_cap_cairo > 0
        && args.cairo_day_actions_count >= args.policy.daily_cap_cairo
    {
        failures.push(AutoSubmitGuardrailFailure::DailyCapReached {
            used: args.cairo_day_actions_count,
            cap: args.policy.daily_cap_cairo,
        });
    }

    if platform.has_bid_quota() {
        match args.sync_state {
            None => {
                failures.push(AutoSubmitGuardrailFailure::CreditBalanceMissing);
            }
            Some(st) => {
                match st.available_bids {
                    None => failures.push(AutoSubmitGuardrailFailure::CreditBalanceMissing),
                    Some(available) if available <= args.policy.credit_floor => {
                        failures.push(AutoSubmitGuardrailFailure::CreditFloorReached {
                            available,
                            floor: args.policy.credit_floor,
                        });
                    }
                    Some(_) => {}
                }
                if args.policy.quota_stale_hours > 0 {
                    let freshest = st.quota_fetched_at.or(st.last_synced_at);
                    match freshest {
                        None => failures.push(AutoSubmitGuardrailFailure::QuotaStale {
                            age_hours: i64::from(args.policy.quota_stale_hours) + 1,
                            max_hours: args.policy.quota_stale_hours,
                        }),
                        Some(ts) => {
                            let age_hours = (args.now - ts).num_hours();
                            if age_hours > i64::from(args.policy.quota_stale_hours) {
                                failures.push(AutoSubmitGuardrailFailure::QuotaStale {
                                    age_hours,
                                    max_hours: args.policy.quota_stale_hours,
                                });
                            }
                        }
                    }
                }
            }
        }
    }

    (effective_score, failures)
}

/// Evaluates every pre-submit safety guardrail deterministically in Rust (fail-closed) (`#166`).
///
/// Unlike Stage 1 scoring, daily bid cap and Mostaql/Kafiil bid-quota floor/staleness checks are
/// **always** enforced here even if `policy.enforce_account_guardrails` is disabled.
pub fn evaluate_auto_submit_guardrails(
    input: &AutoSubmitGuardrailInput<'_>,
) -> AutoSubmitGuardrailVerdict {
    evaluate_auto_submit_guardrails_inner(input, None)
}

/// Same fail-closed guardrail check as [`evaluate_auto_submit_guardrails`], except the
/// button's own effective action and auto-submit setting control eligibility directly
/// instead of `policy.auto_submit_mode`, `resolved.apply_action`, and `resolved.auto_submit`.
pub fn evaluate_auto_submit_guardrails_for_button(
    input: &AutoSubmitGuardrailInput<'_>,
    effective_action: ApplyAction,
    button_auto_submit: bool,
) -> AutoSubmitGuardrailVerdict {
    evaluate_auto_submit_guardrails_inner(input, Some((effective_action, button_auto_submit)))
}

fn evaluate_auto_submit_guardrails_inner(
    input: &AutoSubmitGuardrailInput<'_>,
    button_override: Option<(ApplyAction, bool)>,
) -> AutoSubmitGuardrailVerdict {
    let mut failures = Vec::new();
    let mut allow_prefill = true;
    let platform = input.job.platform;

    if input.policy.pause_prefill_handoff {
        failures.push(AutoSubmitGuardrailFailure::GlobalPaused {
            reason: input
                .policy
                .pause_reason
                .clone()
                .unwrap_or_else(|| "Paused in Settings -> Guardrails".into()),
        });
    }

    let enabled = match button_override {
        Some((_, on)) => on,
        None => input.policy.auto_submit_mode != AutoSubmitMode::Off,
    };
    if !enabled {
        failures.push(AutoSubmitGuardrailFailure::AutoSubmitDisabled);
    }

    if !platform.supports_auto_submit() {
        failures.push(AutoSubmitGuardrailFailure::PlatformUnsupported { platform });
    } else if !input.platform_auto_submit_enabled {
        failures.push(AutoSubmitGuardrailFailure::PlatformDisabled { platform });
    }

    let checked_action = match button_override {
        Some((action, _)) => action,
        None => input.resolved.apply_action.value,
    };
    if !matches!(
        checked_action,
        ApplyAction::PrefillTemplate | ApplyAction::AiGenerateAndPrefill
    ) {
        failures.push(AutoSubmitGuardrailFailure::ActionNotEligible {
            action: checked_action,
        });
    }

    let rule_enabled = match button_override {
        Some((_, on)) => on,
        None => input.resolved.auto_submit.value,
    };
    if !rule_enabled {
        failures.push(AutoSubmitGuardrailFailure::RuleDisabled);
    }

    if input.is_applied {
        failures.push(AutoSubmitGuardrailFailure::AlreadyApplied);
        allow_prefill = false;
    }

    let (effective_score, account_failures) = evaluate_account_guardrails(&AccountGuardrailArgs {
        job: input.job,
        policy: input.policy,
        profile: input.profile,
        cached_score: input.cached_score,
        sync_state: input.sync_state,
        cairo_day_actions_count: input.cairo_day_actions_count,
        pricing: input.pricing,
        now: input.now,
    });
    failures.extend(account_failures);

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

/// Formats a concise audit rationale recording trigger surface, source, and winning rules (`#166`, `#167`).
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

/// Structured fail-closed skip reason produced before any background arrival auto-apply work runs (`#167`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum ArrivalPreflightFailure {
    ArrivalDisabled,
    GlobalPaused { reason: String },
    PlatformUnsupported { platform: Platform },
    PlatformDisabled { platform: Platform },
    RuleDisabled,
    ActionNotEligible { action: ApplyAction },
    QuietHoursActive { start_eet: String, end_eet: String },
    AlreadyApplied,
    AlreadyDrafted,
    StaleListing,
    Stage1ScreeningFailed { reasons: Vec<String> },
    MinScoreNotMet { actual: u8, required: u8 },
    DailyCapReached { used: u32, cap: u32 },
    CreditBalanceMissing,
    CreditFloorReached { available: u32, floor: u32 },
    QuotaStale { age_hours: i64, max_hours: u32 },
    BridgeOffline,
    PrivacyRequired,
    MissingApiKey,
    MissingTemplate,
}

impl ArrivalPreflightFailure {
    pub fn code(&self) -> &'static str {
        match self {
            ArrivalPreflightFailure::ArrivalDisabled => "arrival_disabled",
            ArrivalPreflightFailure::GlobalPaused { .. } => "global_paused",
            ArrivalPreflightFailure::PlatformUnsupported { .. } => "platform_unsupported",
            ArrivalPreflightFailure::PlatformDisabled { .. } => "platform_disabled",
            ArrivalPreflightFailure::RuleDisabled => "rule_disabled",
            ArrivalPreflightFailure::ActionNotEligible { .. } => "action_not_eligible",
            ArrivalPreflightFailure::QuietHoursActive { .. } => "quiet_hours_active",
            ArrivalPreflightFailure::AlreadyApplied => "already_applied",
            ArrivalPreflightFailure::AlreadyDrafted => "already_drafted",
            ArrivalPreflightFailure::StaleListing => "stale_listing",
            ArrivalPreflightFailure::Stage1ScreeningFailed { .. } => "stage1_screening_failed",
            ArrivalPreflightFailure::MinScoreNotMet { .. } => "min_score_not_met",
            ArrivalPreflightFailure::DailyCapReached { .. } => "daily_cap_reached",
            ArrivalPreflightFailure::CreditBalanceMissing => "credit_balance_missing",
            ArrivalPreflightFailure::CreditFloorReached { .. } => "credit_floor_reached",
            ArrivalPreflightFailure::QuotaStale { .. } => "quota_stale",
            ArrivalPreflightFailure::BridgeOffline => "bridge_offline",
            ArrivalPreflightFailure::PrivacyRequired => "privacy_required",
            ArrivalPreflightFailure::MissingApiKey => "missing_api_key",
            ArrivalPreflightFailure::MissingTemplate => "missing_template",
        }
    }

    pub fn summary(&self) -> String {
        match self {
            ArrivalPreflightFailure::ArrivalDisabled => {
                "Auto-apply on arrival is turned off".into()
            }
            ArrivalPreflightFailure::GlobalPaused { reason } => {
                format!("Global pause active: {reason}")
            }
            ArrivalPreflightFailure::PlatformUnsupported { platform } => format!(
                "{} auto-apply is unavailable until live selectors are verified (#48)",
                platform.display_name()
            ),
            ArrivalPreflightFailure::PlatformDisabled { platform } => format!(
                "Auto-apply on arrival is disabled for {}",
                platform.display_name()
            ),
            ArrivalPreflightFailure::RuleDisabled => {
                "Auto-apply on arrival is disabled by Apply Rules".into()
            }
            ArrivalPreflightFailure::ActionNotEligible { action } => format!(
                "Action '{}' cannot run automatically on arrival",
                action.display_name()
            ),
            ArrivalPreflightFailure::QuietHoursActive { start_eet, end_eet } => {
                format!("Skipped during quiet hours ({start_eet}–{end_eet} Cairo time)")
            }
            ArrivalPreflightFailure::AlreadyApplied => {
                "Job is already marked under Applications".into()
            }
            ArrivalPreflightFailure::AlreadyDrafted => {
                "An active draft already exists for this job".into()
            }
            ArrivalPreflightFailure::StaleListing => "Skipped stale marketplace listing".into(),
            ArrivalPreflightFailure::Stage1ScreeningFailed { reasons } => {
                format!("Skipped by screening rules: {}", reasons.join("; "))
            }
            ArrivalPreflightFailure::MinScoreNotMet { actual, required } => {
                format!("Job score {actual} is below minimum {required}")
            }
            ArrivalPreflightFailure::DailyCapReached { used, cap } => {
                format!("Daily bid cap reached ({used}/{cap} today, Cairo time)")
            }
            ArrivalPreflightFailure::CreditBalanceMissing => {
                "Available bid balance is missing (fail-closed)".into()
            }
            ArrivalPreflightFailure::CreditFloorReached { available, floor } => {
                format!("Available bids ({available}) at or below floor ({floor})")
            }
            ArrivalPreflightFailure::QuotaStale {
                age_hours,
                max_hours,
            } => format!("Bid quota snapshot is stale ({age_hours}h > {max_hours}h)"),
            ArrivalPreflightFailure::BridgeOffline => {
                "Radar Companion browser bridge is offline or disabled".into()
            }
            ArrivalPreflightFailure::PrivacyRequired => {
                "Direct Gemini privacy confirmation is required in Settings → Providers".into()
            }
            ArrivalPreflightFailure::MissingApiKey => {
                "Gemini API key is missing in Settings → Providers".into()
            }
            ArrivalPreflightFailure::MissingTemplate => {
                "No default proposal template is configured for this job".into()
            }
        }
    }
}

/// Complete pre-flight inputs checked before starting any background arrival auto-apply work (`#167`).
pub struct ArrivalPreflightInput<'a> {
    pub job: &'a ScrapedJob,
    pub is_applied: bool,
    pub has_active_draft: bool,
    pub is_stale_listing: bool,
    pub policy: &'a ApplyPolicy,
    pub profile: &'a FreelancerProfile,
    pub resolved: &'a ResolvedApplySettings,
    pub platform_auto_apply_enabled: bool,
    pub quiet_hours: &'a QuietHoursConfig,
    pub cached_score: Option<u8>,
    pub sync_state: Option<&'a ProposalSyncState>,
    pub cairo_day_actions_count: u32,
    pub pricing: PrefillPricingConfig,
    pub bridge_enabled: bool,
    pub bridge_connected: bool,
    pub uses_direct_gemini: bool,
    pub gemini_privacy_confirmed: bool,
    pub has_gemini_api_key: bool,
    pub now: DateTime<Utc>,
}

/// Outcome of arrival pre-flight evaluation (`#167`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArrivalPreflightVerdict {
    pub allow_run: bool,
    pub failures: Vec<ArrivalPreflightFailure>,
    pub effective_score: Option<u8>,
}

impl ArrivalPreflightVerdict {
    pub fn primary_error_code(&self) -> Option<&'static str> {
        self.failures.first().map(ArrivalPreflightFailure::code)
    }

    pub fn failure_reasons(&self) -> Vec<String> {
        self.failures
            .iter()
            .map(ArrivalPreflightFailure::summary)
            .collect()
    }

    pub fn summary(&self) -> String {
        self.failure_reasons().join("; ")
    }
}

/// Evaluates all pre-flight gates for background arrival auto-apply before spending any LLM call
/// or dispatching anything to the browser bridge (`#167`).
pub fn evaluate_arrival_preflight(input: &ArrivalPreflightInput<'_>) -> ArrivalPreflightVerdict {
    let mut failures = Vec::new();
    let platform = input.job.platform;

    if !input.policy.auto_apply_on_arrival_enabled {
        failures.push(ArrivalPreflightFailure::ArrivalDisabled);
    }
    if input.policy.pause_auto_apply_on_arrival || input.policy.pause_prefill_handoff {
        failures.push(ArrivalPreflightFailure::GlobalPaused {
            reason: input
                .policy
                .pause_reason
                .clone()
                .unwrap_or_else(|| "Paused in Settings -> Guardrails".into()),
        });
    }
    if !platform.supports_auto_submit() {
        failures.push(ArrivalPreflightFailure::PlatformUnsupported { platform });
    } else if !input.platform_auto_apply_enabled {
        failures.push(ArrivalPreflightFailure::PlatformDisabled { platform });
    }
    if !input.resolved.auto_apply_on_arrival.value {
        failures.push(ArrivalPreflightFailure::RuleDisabled);
    }
    if !matches!(
        input.resolved.apply_action.value,
        ApplyAction::PrefillTemplate | ApplyAction::AiGenerateAndPrefill
    ) {
        failures.push(ArrivalPreflightFailure::ActionNotEligible {
            action: input.resolved.apply_action.value,
        });
    }
    if input.policy.auto_apply_respect_quiet_hours
        && input.quiet_hours.enabled
        && is_within_cairo_window(
            input.now,
            &input.quiet_hours.start_eet,
            &input.quiet_hours.end_eet,
        )
    {
        failures.push(ArrivalPreflightFailure::QuietHoursActive {
            start_eet: input.quiet_hours.start_eet.clone(),
            end_eet: input.quiet_hours.end_eet.clone(),
        });
    }
    if input.is_applied {
        failures.push(ArrivalPreflightFailure::AlreadyApplied);
    }
    if input.has_active_draft {
        failures.push(ArrivalPreflightFailure::AlreadyDrafted);
    }
    if input.is_stale_listing {
        failures.push(ArrivalPreflightFailure::StaleListing);
    }

    let (effective_score, account_failures) = evaluate_account_guardrails(&AccountGuardrailArgs {
        job: input.job,
        policy: input.policy,
        profile: input.profile,
        cached_score: input.cached_score,
        sync_state: input.sync_state,
        cairo_day_actions_count: input.cairo_day_actions_count,
        pricing: input.pricing,
        now: input.now,
    });
    for f in account_failures {
        let mapped = match f {
            AutoSubmitGuardrailFailure::Stage1ScreeningFailed { reasons } => {
                ArrivalPreflightFailure::Stage1ScreeningFailed { reasons }
            }
            AutoSubmitGuardrailFailure::MinScoreNotMet { actual, required } => {
                ArrivalPreflightFailure::MinScoreNotMet { actual, required }
            }
            AutoSubmitGuardrailFailure::DailyCapReached { used, cap } => {
                ArrivalPreflightFailure::DailyCapReached { used, cap }
            }
            AutoSubmitGuardrailFailure::CreditBalanceMissing => {
                ArrivalPreflightFailure::CreditBalanceMissing
            }
            AutoSubmitGuardrailFailure::CreditFloorReached { available, floor } => {
                ArrivalPreflightFailure::CreditFloorReached { available, floor }
            }
            AutoSubmitGuardrailFailure::QuotaStale {
                age_hours,
                max_hours,
            } => ArrivalPreflightFailure::QuotaStale {
                age_hours,
                max_hours,
            },
            _ => continue,
        };
        failures.push(mapped);
    }

    if !input.bridge_enabled || !input.bridge_connected {
        failures.push(ArrivalPreflightFailure::BridgeOffline);
    }

    match input.resolved.apply_action.value {
        ApplyAction::AiGenerateAndPrefill if input.uses_direct_gemini => {
            if !input.gemini_privacy_confirmed {
                failures.push(ArrivalPreflightFailure::PrivacyRequired);
            }
            if !input.has_gemini_api_key {
                failures.push(ArrivalPreflightFailure::MissingApiKey);
            }
        }
        ApplyAction::PrefillTemplate
            if input
                .resolved
                .default_template
                .as_ref()
                .is_none_or(|t| t.value.body.trim().is_empty()) =>
        {
            failures.push(ArrivalPreflightFailure::MissingTemplate);
        }
        _ => {}
    }

    ArrivalPreflightVerdict {
        allow_run: failures.is_empty(),
        failures,
        effective_score,
    }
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
            app_apply_action: action,
            notification_apply_action: action,
            app_apply_auto_submit: false,
            notification_apply_auto_submit: false,
            app_apply_override_rules: false,
            notification_apply_override_rules: false,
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
        policy.pause_prefill_handoff = true;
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
            precheck_already_bid: false,
            precheck_login_required: false,
            precheck_challenge_detected: false,
            now: now_ts(),
        });
        assert!(tpl_verdict.allow_submit);
    }

    #[test]
    fn arrival_preflight_enforces_pause_quiet_hours_draft_bridge_privacy_cap_quota_and_khamsat() {
        let job = sample_job(Platform::Mostaql);
        let ctx = ApplyRuleMatchContext::from_job(&job, Some(88), &[]);
        let rule = ApplyRule {
            id: 1,
            name: "Arrival Rust".into(),
            enabled: true,
            apply_action: Some(ApplyAction::AiGenerateAndPrefill),
            auto_apply_on_arrival: Some(true),
            ..ApplyRule::default()
        };
        let defaults = ApplyResolutionDefaults {
            default_apply_action: ApplyAction::AiGenerateAndPrefill,
            app_apply_action: ApplyAction::AiGenerateAndPrefill,
            notification_apply_action: ApplyAction::AiGenerateAndPrefill,
            app_apply_auto_submit: false,
            notification_apply_auto_submit: false,
            app_apply_override_rules: false,
            notification_apply_override_rules: false,
            auto_submit_mode: AutoSubmitMode::Off,
            default_templates: &[],
            personas: &[],
            system_prompts: &[],
            prompt_templates: &[],
            last_used_prompt_template_id: None,
            default_include_style_examples: false,
            prefill_pricing: PrefillPricingConfig::default(),
        };
        let resolved = resolve_apply_settings(&[rule], &ctx, &defaults);
        let sync = fresh_sync(Platform::Mostaql, Some(12));
        let quiet_off = QuietHoursConfig {
            enabled: false,
            start_eet: "00:00".into(),
            end_eet: "23:59".into(),
        };
        let policy_on = ApplyPolicy {
            auto_apply_on_arrival_enabled: true,
            auto_apply_respect_quiet_hours: true,
            auto_submit_min_score: Some(75),
            daily_cap_cairo: 3,
            credit_floor: 5,
            quota_stale_hours: 24,
            enforce_account_guardrails: false,
            ..ApplyPolicy::default()
        };

        let ok = evaluate_arrival_preflight(&ArrivalPreflightInput {
            job: &job,
            is_applied: false,
            has_active_draft: false,
            is_stale_listing: false,
            policy: &policy_on,
            profile: &FreelancerProfile::default(),
            resolved: &resolved,
            platform_auto_apply_enabled: true,
            quiet_hours: &quiet_off,
            cached_score: Some(85),
            sync_state: Some(&sync),
            cairo_day_actions_count: 1,
            pricing: PrefillPricingConfig::default(),
            bridge_enabled: true,
            bridge_connected: true,
            uses_direct_gemini: true,
            gemini_privacy_confirmed: true,
            has_gemini_api_key: true,
            now: now_ts(),
        });
        assert!(ok.allow_run);
        assert!(ok.failures.is_empty());

        let mut policy_paused = policy_on.clone();
        policy_paused.pause_auto_apply_on_arrival = true;
        policy_paused.auto_apply_on_arrival_enabled = false;
        let quiet_on = QuietHoursConfig {
            enabled: true,
            start_eet: "00:00".into(),
            end_eet: "00:00".into(),
        };
        let stale_sync = ProposalSyncState {
            available_bids: Some(5),
            quota_fetched_at: Some(now_ts() - chrono::Duration::hours(30)),
            ..fresh_sync(Platform::Mostaql, Some(5))
        };
        let blocked = evaluate_arrival_preflight(&ArrivalPreflightInput {
            job: &job,
            is_applied: true,
            has_active_draft: true,
            is_stale_listing: true,
            policy: &policy_paused,
            profile: &FreelancerProfile::default(),
            resolved: &resolved,
            platform_auto_apply_enabled: false,
            quiet_hours: &quiet_on,
            cached_score: Some(60),
            sync_state: Some(&stale_sync),
            cairo_day_actions_count: 3,
            pricing: PrefillPricingConfig::default(),
            bridge_enabled: true,
            bridge_connected: false,
            uses_direct_gemini: true,
            gemini_privacy_confirmed: false,
            has_gemini_api_key: false,
            now: now_ts(),
        });
        assert!(!blocked.allow_run);
        let codes: Vec<&str> = blocked.failures.iter().map(|f| f.code()).collect();
        for expected in [
            "arrival_disabled",
            "global_paused",
            "platform_disabled",
            "quiet_hours_active",
            "already_applied",
            "already_drafted",
            "stale_listing",
            "min_score_not_met",
            "daily_cap_reached",
            "credit_floor_reached",
            "quota_stale",
            "bridge_offline",
            "privacy_required",
            "missing_api_key",
        ] {
            assert!(codes.contains(&expected), "missing {expected} in {codes:?}");
        }

        let mut ignore_quiet = policy_on.clone();
        ignore_quiet.auto_apply_respect_quiet_hours = false;
        let q_ignored = evaluate_arrival_preflight(&ArrivalPreflightInput {
            job: &job,
            is_applied: false,
            has_active_draft: false,
            is_stale_listing: false,
            policy: &ignore_quiet,
            profile: &FreelancerProfile::default(),
            resolved: &resolved,
            platform_auto_apply_enabled: true,
            quiet_hours: &quiet_on,
            cached_score: Some(85),
            sync_state: Some(&sync),
            cairo_day_actions_count: 0,
            pricing: PrefillPricingConfig::default(),
            bridge_enabled: true,
            bridge_connected: true,
            uses_direct_gemini: false,
            gemini_privacy_confirmed: false,
            has_gemini_api_key: false,
            now: now_ts(),
        });
        assert!(q_ignored.allow_run);

        let kh_job = sample_job(Platform::Khamsat);
        let kh_blocked = evaluate_arrival_preflight(&ArrivalPreflightInput {
            job: &kh_job,
            is_applied: false,
            has_active_draft: false,
            is_stale_listing: false,
            policy: &policy_on,
            profile: &FreelancerProfile::default(),
            resolved: &resolved,
            platform_auto_apply_enabled: true,
            quiet_hours: &quiet_off,
            cached_score: Some(90),
            sync_state: None,
            cairo_day_actions_count: 0,
            pricing: PrefillPricingConfig::default(),
            bridge_enabled: true,
            bridge_connected: true,
            uses_direct_gemini: false,
            gemini_privacy_confirmed: false,
            has_gemini_api_key: false,
            now: now_ts(),
        });
        assert!(!kh_blocked.allow_run);
        assert!(
            kh_blocked
                .failures
                .iter()
                .any(|f| f.code() == "platform_unsupported")
        );
    }

    #[test]
    fn honors_stage1_screening_gates_and_skip_decision_even_with_high_score() {
        use crate::model::{ClientMetrics, MetricValue};

        let mut job = sample_job(Platform::Mostaql);
        job.client_metrics_json = Some(
            serde_json::to_string(&ClientMetrics {
                client_joined: Some("2026-12-29".into()),
                client_joined_at: Some(Utc.with_ymd_and_hms(2026, 12, 29, 0, 0, 0).unwrap()),
                hiring_rate: MetricValue::NotCalculated,
                open_projects: MetricValue::Value(1),
                in_progress_projects: MetricValue::Value(0),
                ongoing_communications: MetricValue::Value(0),
                ..ClientMetrics::default()
            })
            .unwrap(),
        );
        let policy = ApplyPolicy {
            auto_submit_mode: AutoSubmitMode::RulesOnly,
            auto_submit_min_score: Some(75),
            auto_apply_on_arrival_enabled: true,
            min_account_age_days: 30,
            min_hiring_rate: 40.0,
            allow_new_client_metrics: true,
            daily_cap_cairo: 3,
            credit_floor: 5,
            quota_stale_hours: 24,
            ..ApplyPolicy::default()
        };
        let resolved = armed_resolved(&job, ApplyAction::PrefillTemplate);
        let sync = fresh_sync(Platform::Mostaql, Some(10));
        let quiet_off = QuietHoursConfig::default();

        // Mirrors screenshot: High score (81) >= min_score (75), but client account age 1d < 30d!
        let sub_verdict = evaluate_auto_submit_guardrails(&AutoSubmitGuardrailInput {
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
            cached_score: Some(81),
            sync_state: Some(&sync),
            cairo_day_actions_count: 0,
            linter_min_chars: 40,
            pricing: PrefillPricingConfig::default(),
            precheck_already_bid: false,
            precheck_login_required: false,
            precheck_challenge_detected: false,
            now: now_ts(),
        });
        assert!(!sub_verdict.allow_submit);
        assert!(sub_verdict.allow_prefill);
        assert!(
            sub_verdict
                .failures
                .iter()
                .any(|f| f.code() == "stage1_screening_failed"
                    && f.summary().contains("Client account age")),
            "got {:?}",
            sub_verdict.failures
        );

        let arr_resolved = {
            let ctx = ApplyRuleMatchContext::from_job(&job, Some(81), &[]);
            let rule = ApplyRule {
                id: 1,
                name: "Arrival Rust".into(),
                enabled: true,
                apply_action: Some(ApplyAction::AiGenerateAndPrefill),
                auto_apply_on_arrival: Some(true),
                ..ApplyRule::default()
            };
            let defaults = ApplyResolutionDefaults {
                default_apply_action: ApplyAction::AiGenerateAndPrefill,
                app_apply_action: ApplyAction::AiGenerateAndPrefill,
                notification_apply_action: ApplyAction::AiGenerateAndPrefill,
                app_apply_auto_submit: false,
                notification_apply_auto_submit: false,
                app_apply_override_rules: false,
                notification_apply_override_rules: false,
                auto_submit_mode: AutoSubmitMode::RulesOnly,
                default_templates: &[],
                personas: &[],
                system_prompts: &[],
                prompt_templates: &[],
                last_used_prompt_template_id: None,
                default_include_style_examples: false,
                prefill_pricing: PrefillPricingConfig::default(),
            };
            resolve_apply_settings(&[rule], &ctx, &defaults)
        };
        let arr_verdict = evaluate_arrival_preflight(&ArrivalPreflightInput {
            job: &job,
            is_applied: false,
            has_active_draft: false,
            is_stale_listing: false,
            policy: &policy,
            profile: &FreelancerProfile::default(),
            resolved: &arr_resolved,
            platform_auto_apply_enabled: true,
            quiet_hours: &quiet_off,
            cached_score: Some(81),
            sync_state: Some(&sync),
            cairo_day_actions_count: 0,
            pricing: PrefillPricingConfig::default(),
            bridge_enabled: true,
            bridge_connected: true,
            uses_direct_gemini: false,
            gemini_privacy_confirmed: false,
            has_gemini_api_key: false,
            now: now_ts(),
        });
        assert!(!arr_verdict.allow_run);
        assert!(
            arr_verdict
                .failures
                .iter()
                .any(|f| f.code() == "stage1_screening_failed"
                    && f.summary().contains("Client account age")),
            "got {:?}",
            arr_verdict.failures
        );

        // Low hiring rate (10% < 40%) also fails screening even with score 85.
        let mut low_hire = sample_job(Platform::Mostaql);
        low_hire.client_metrics_json = Some(
            serde_json::to_string(&ClientMetrics {
                client_joined_at: Some(Utc.with_ymd_and_hms(2024, 1, 1, 0, 0, 0).unwrap()),
                hiring_rate: MetricValue::Value(10.0),
                ..ClientMetrics::default()
            })
            .unwrap(),
        );
        let lh_verdict = evaluate_auto_submit_guardrails(&AutoSubmitGuardrailInput {
            job: &low_hire,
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
            cached_score: Some(85),
            sync_state: Some(&sync),
            cairo_day_actions_count: 0,
            linter_min_chars: 40,
            pricing: PrefillPricingConfig::default(),
            precheck_already_bid: false,
            precheck_login_required: false,
            precheck_challenge_detected: false,
            now: now_ts(),
        });
        assert!(!lh_verdict.allow_submit);
        assert!(
            lh_verdict
                .failures
                .iter()
                .any(|f| f.code() == "stage1_screening_failed"
                    && f.summary().contains("Hiring rate")),
            "got {:?}",
            lh_verdict.failures
        );

        // Stage 1 passes, but score < draft_threshold (decision == Skip) blocks when min_score is unset.
        let mut no_min_policy = policy.clone();
        no_min_policy.auto_submit_min_score = None;
        no_min_policy.draft_threshold = 65;
        let skip_verdict = evaluate_auto_submit_guardrails(&AutoSubmitGuardrailInput {
            job: &sample_job(Platform::Mostaql),
            is_applied: false,
            policy: &no_min_policy,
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
            cached_score: Some(55),
            sync_state: Some(&sync),
            cairo_day_actions_count: 0,
            linter_min_chars: 40,
            pricing: PrefillPricingConfig::default(),
            precheck_already_bid: false,
            precheck_login_required: false,
            precheck_challenge_detected: false,
            now: now_ts(),
        });
        assert!(!skip_verdict.allow_submit);
        assert!(
            skip_verdict
                .failures
                .iter()
                .any(|f| f.code() == "stage1_screening_failed"
                    && f.summary().contains("Decision is Skip")),
            "got {:?}",
            skip_verdict.failures
        );
    }
}

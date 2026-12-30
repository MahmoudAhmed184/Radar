use crate::actions::{
    AutofillDispatchOutcome, ClipboardPort, PrefillTransportPort, UrlLauncher,
    validate_external_url,
};
use crate::form_limits::{
    PrefillFormLimitsCache, apply_precheck_to_prefill_request, run_precheck_blocking,
};
use crate::proposal_sync::{AuthFetchPort, ProposalSyncTrigger};
use radar_core::{
    ApplyAction, AutofillStatus, Clock, DeliveryEstimateInput, NotificationClickAction,
    NotificationTraySink, PREFILL_NOTIFICATION_ACTION_ID, Platform, PrefillFormLimits,
    PrefillRequest, generate_uuid_v4, validate_prefill_url,
};
use radar_storage::DesktopStore;
use std::str::FromStr;
use std::time::Duration;

/// Dependencies injected into [`handle_notification_prefill`].
pub struct NotificationPrefillDeps<'a> {
    pub store: &'a DesktopStore,
    pub clock: &'a dyn Clock,
    pub sink: &'a dyn NotificationTraySink,
    pub transport: &'a dyn PrefillTransportPort,
    pub clipboard: &'a dyn ClipboardPort,
    pub launcher: &'a dyn UrlLauncher,
    pub bridge_enabled: bool,
    pub proposal_sync_trigger: Option<&'a tokio::sync::mpsc::UnboundedSender<ProposalSyncTrigger>>,
    pub form_limits_cache: Option<&'a PrefillFormLimitsCache>,
    pub auth_fetch: Option<&'a dyn AuthFetchPort>,
}

/// Pure routing decision derived from a `rune_notify::Click`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotificationClickRoute {
    OpenWindow {
        job_key: Option<String>,
        view: Option<String>,
        activation_token: Option<String>,
    },
    OpenExternalUrl {
        url: String,
        activation_token: Option<String>,
    },
    Prefill {
        job_key: String,
        activation_token: Option<String>,
    },
    IgnoreUnknownAction {
        action: String,
    },
}

/// Outcome returned by [`handle_notification_prefill`].
#[derive(Debug, Clone, PartialEq)]
pub enum NotificationPrefillOutcome {
    /// Job was missing, invalid key, disabled platform, or failed URL validation; no side effects.
    NoOp { reason: String },
    /// No saved draft existed and the resolved Apply Rule / default action is `open_propose`.
    /// Caller raises Radar directly to Composer for this job without running any background AI call.
    OpenComposer { job_id: i64, job_key: String },
    /// No saved draft existed and the resolved Apply Rule / default action is
    /// `ai_generate_and_prefill`, but Direct Gemini privacy consent has not been confirmed yet.
    /// Caller raises Radar onto the job and opens the privacy confirmation dialog (`#165`).
    NeedsGeminiPrivacy { job_id: i64, job_key: String },
    /// No saved draft existed and the resolved Apply Rule / default action is
    /// `ai_generate_and_prefill`. Caller runs non-blocking AI generation + prefill off the UI
    /// thread with the resolved Apply Rules stack without raising Radar (`#165`, `#166`).
    AiGenerateAndPrefill {
        job_id: i64,
        job_key: String,
        auto_submit_requested: bool,
    },
    /// No draft or default template existed; marked read, refreshed badge, opened job URL directly.
    NoProposalOpenedBrowser { job_id: i64, job_url: String },
    /// Dispatched to the `#14` bridge and completed (`Prefilled`, `Partial`, or `AlreadyBid`).
    Dispatched {
        job_id: i64,
        proposal_source: &'static str,
        request_id: String,
        outcome: AutofillDispatchOutcome,
    },
    /// Request building or `#14` bridge failed; actionable OS notification emitted and fallback run.
    Failed {
        job_id: i64,
        job_url: String,
        proposal_text: String,
        proposal_source: &'static str,
        request_id: Option<String>,
        title: String,
        message: String,
        copied_to_clipboard: bool,
        opened_browser: bool,
    },
}

fn parse_job_composite_key(job_key: &str) -> Option<(Platform, &str)> {
    let (plat_raw, ext_raw) = job_key.trim().split_once(':')?;
    let platform = Platform::from_str(plat_raw.trim()).ok()?;
    let external_id = ext_raw.trim();
    if external_id.is_empty() {
        return None;
    }
    Some((platform, external_id))
}

/// Routes a notification click (`#16`) using default [`NotificationClickAction::OpenWindow`].
/// - `None` (body click / `"default"` mapped by `rune-notify`): opens Radar (or external URL).
/// - `Some("prefill")`: runs tray-preserving Prefill without raising Radar.
/// - Any other `Some(action)`: logs and ignores (no window raise, no browser launch).
pub fn classify_notification_click(
    action: Option<&str>,
    job_key: Option<&str>,
    view: Option<&str>,
    external_url: Option<&str>,
    activation_token: Option<&str>,
) -> NotificationClickRoute {
    classify_notification_click_with_action(
        action,
        job_key,
        view,
        external_url,
        None,
        activation_token,
        NotificationClickAction::OpenWindow,
    )
}

/// Routes a notification click honoring the configured [`NotificationClickAction`] (#94).
/// When `default_click_action` is [`NotificationClickAction::OpenJobUrl`] and the notification
/// carries a validated `job_url`, clicking the body opens the job URL directly in the browser.
pub fn classify_notification_click_with_action(
    action: Option<&str>,
    job_key: Option<&str>,
    view: Option<&str>,
    external_url: Option<&str>,
    job_url: Option<&str>,
    activation_token: Option<&str>,
    default_click_action: NotificationClickAction,
) -> NotificationClickRoute {
    match action {
        Some(PREFILL_NOTIFICATION_ACTION_ID) => match job_key {
            Some(key) if !key.trim().is_empty() => NotificationClickRoute::Prefill {
                job_key: key.trim().to_string(),
                activation_token: activation_token.map(str::to_owned),
            },
            _ => NotificationClickRoute::IgnoreUnknownAction {
                action: PREFILL_NOTIFICATION_ACTION_ID.to_string(),
            },
        },
        Some(other) => NotificationClickRoute::IgnoreUnknownAction {
            action: other.to_string(),
        },
        None => {
            if let Some(raw_url) = external_url
                && let Ok(valid) = validate_external_url(raw_url)
            {
                return NotificationClickRoute::OpenExternalUrl {
                    url: valid,
                    activation_token: activation_token.map(str::to_owned),
                };
            }
            if default_click_action == NotificationClickAction::OpenJobUrl
                && let Some(raw_job_url) = job_url
                && let Ok(valid) = validate_external_url(raw_job_url)
            {
                return NotificationClickRoute::OpenExternalUrl {
                    url: valid,
                    activation_token: activation_token.map(str::to_owned),
                };
            }
            NotificationClickRoute::OpenWindow {
                job_key: job_key.map(str::to_owned),
                view: view.map(str::to_owned),
                activation_token: activation_token.map(str::to_owned),
            }
        }
    }
}

fn format_prefill_failure_guidance(
    platform: Platform,
    outcome: &AutofillDispatchOutcome,
    copied_to_clipboard: bool,
    opened_browser: bool,
) -> (String, String) {
    let fallback_suffix = match (copied_to_clipboard, opened_browser) {
        (true, true) => " Proposal copied to clipboard and opened in your browser.",
        (true, false) => " Proposal copied to clipboard.",
        (false, true) => " Opened the project in your browser.",
        (false, false) => "",
    };

    match outcome {
        AutofillDispatchOutcome::Disconnected { reason, .. } => (
            "Prefill failed — bridge disconnected".to_string(),
            format!(
                "{reason} Check Settings → Bridge to reconnect the browser bridge.{fallback_suffix}"
            ),
        ),
        AutofillDispatchOutcome::Expired { reason, .. } => (
            "Prefill timed out".to_string(),
            format!(
                "{reason} Confirm Radar Companion is connected in Settings → Bridge.{fallback_suffix}"
            ),
        ),
        AutofillDispatchOutcome::Submitted { .. } => (
            "Proposal submitted".to_string(),
            "Guarded auto-submit succeeded after all checks passed.".to_string(),
        ),
        AutofillDispatchOutcome::SubmitBlocked { message, .. } => (
            "Auto-submit stopped — form prefilled".to_string(),
            format!("{message} Review and submit manually."),
        ),
        AutofillDispatchOutcome::Rejected {
            status: AutofillStatus::PermissionRequired,
            ..
        } => (
            "Prefill needs site permission".to_string(),
            format!(
                "Grant {} access in the Radar Companion extension popup.{fallback_suffix}",
                platform.display_name()
            ),
        ),
        AutofillDispatchOutcome::Rejected {
            status: AutofillStatus::Unsupported,
            reason,
            ..
        } => (
            "Prefill unsupported on this page".to_string(),
            format!("{reason}{fallback_suffix}"),
        ),
        AutofillDispatchOutcome::Rejected {
            status: AutofillStatus::LoginRequired,
            reason,
            ..
        } => (
            "Prefill needs sign-in".to_string(),
            format!("{reason}{fallback_suffix}"),
        ),
        AutofillDispatchOutcome::AlreadyBid { reason, .. } => {
            ("Already submitted a bid".to_string(), reason.clone())
        }
        AutofillDispatchOutcome::Rejected {
            status: AutofillStatus::AlreadyBid,
            reason,
            ..
        } => ("Already submitted a bid".to_string(), reason.clone()),
        AutofillDispatchOutcome::Rejected {
            status: AutofillStatus::FormNotFound,
            reason,
            ..
        } => (
            "Prefill form not found".to_string(),
            format!("{reason}{fallback_suffix}"),
        ),
        AutofillDispatchOutcome::Rejected { reason, .. } => (
            "Prefill failed".to_string(),
            format!("{reason}{fallback_suffix}"),
        ),
        AutofillDispatchOutcome::Partial { summary, .. } => (
            "Prefill partially filled".to_string(),
            format!("{summary} Review and submit manually."),
        ),
        AutofillDispatchOutcome::Prefilled { .. } => (
            "Prefill completed".to_string(),
            "Proposal form prefilled — review and submit manually.".to_string(),
        ),
    }
}

fn schedule_post_prefill_sync(deps: &NotificationPrefillDeps<'_>, platform: Platform) {
    if !deps.bridge_enabled {
        return;
    }
    let Some(tx) = deps.proposal_sync_trigger else {
        return;
    };
    let ai_settings = deps.store.get_ai_settings().unwrap_or_default();
    if !ai_settings.proposal_auto_sync_enabled {
        return;
    }
    let delay_secs = radar_core::clamp_proposal_post_prefill_delay_secs(
        ai_settings.proposal_post_prefill_delay_secs,
    );
    let _ = tx.send(ProposalSyncTrigger::DelayedPlatform {
        platform,
        delay: Duration::from_secs(u64::from(delay_secs)),
    });
}

/// Reusable notification **Prefill** handler invoked by the OS notification action button (`#16`, `#63`).
///
/// Consistent with app **Apply**:
/// 1. If a reusable saved draft (`queued -> final -> draft`) already exists for the job, reuses it
///    immediately via the `#14` bridge without raising Radar.
/// 2. Otherwise resolves effective settings through the shared Apply Rules resolver:
///    - If `apply_action == open_propose`, returns [`NotificationPrefillOutcome::OpenComposer`] so
///      Radar opens directly to Composer for the job without running any background AI call.
///    - If `apply_action == ai_generate_and_prefill`, returns
///      [`NotificationPrefillOutcome::AiGenerateAndPrefill`] so Radar generates a draft in the
///      background using resolved rule settings and prefills the browser form (`#165`).
///    - If `apply_action == prefill_template`, prefills using the resolved static template and
///      rule-stacked `price_position_pct` / `extra_days` without raising Radar.
///
/// Always marks the job read and refreshes the unread badge idempotently, leaving `is_applied`
/// and `is_hidden` untouched.
pub fn handle_notification_prefill(
    deps: &NotificationPrefillDeps<'_>,
    job_key: &str,
    activation_token: Option<&str>,
) -> NotificationPrefillOutcome {
    let Some((platform, external_id)) = parse_job_composite_key(job_key) else {
        tracing::warn!(job_key = %job_key, "ignoring Prefill notification with invalid job_key");
        return NotificationPrefillOutcome::NoOp {
            reason: format!("Invalid job_key: {job_key}"),
        };
    };

    let job = match deps.store.get_job_by_composite_key(platform, external_id) {
        Ok(Some(j)) => j,
        Ok(None) => {
            tracing::warn!(job_key = %job_key, "ignoring Prefill notification for missing job");
            return NotificationPrefillOutcome::NoOp {
                reason: format!("Missing job: {job_key}"),
            };
        }
        Err(err) => {
            tracing::warn!(job_key = %job_key, error = %err, "failed to load job for Prefill");
            return NotificationPrefillOutcome::NoOp {
                reason: format!("Database error loading {job_key}: {err}"),
            };
        }
    };

    let valid_url = match validate_prefill_url(job.job.platform, &job.job.url) {
        Ok(url) => url,
        Err(err) => {
            tracing::warn!(
                job_key = %job_key,
                url = %job.job.url,
                error = %err,
                "ignoring Prefill notification with invalid URL"
            );
            return NotificationPrefillOutcome::NoOp {
                reason: err.to_string(),
            };
        }
    };

    // Valid jobs remain actionable even when already read, hidden, or applied.
    // Leave `is_applied` and `is_hidden` untouched.
    if let Err(err) = deps.store.set_job_read(job.id, true) {
        tracing::warn!(job_id = job.id, error = %err, "failed to mark job read on Prefill");
    }
    if let Ok(unread) = deps.store.unread_inbox_count() {
        deps.sink.set_unread_badge(unread);
    }

    let resolved = match deps.store.resolve_apply_settings_for_job(&job) {
        Ok(r) => r,
        Err(err) => {
            tracing::warn!(
                job_key = %job_key,
                error = %err,
                "failed to resolve Apply Rules during notification Prefill"
            );
            return NotificationPrefillOutcome::NoOp {
                reason: format!("Failed to resolve Apply Rules: {err}"),
            };
        }
    };

    let reusable_draft = match deps.store.find_reusable_draft_for_job(&job) {
        Ok(found) => found,
        Err(err) => {
            tracing::warn!(
                job_key = %job_key,
                error = %err,
                "saved draft lookup failed during notification Prefill"
            );
            None
        }
    };

    let (proposal_source, proposal_text, draft_bid, draft_days) = if let Some(draft) =
        reusable_draft
    {
        (
            "draft",
            draft.draft_text.trim().to_string(),
            draft.suggested_bid.filter(|v| v.is_finite() && *v > 0.0),
            draft.suggested_days.filter(|d| *d > 0),
        )
    } else if resolved.apply_action.value == ApplyAction::OpenPropose {
        tracing::info!(
            job_key = %job_key,
            summary = %resolved.summary_all(),
            "notification Prefill resolved to open_propose; opening Radar Composer without AI call"
        );
        return NotificationPrefillOutcome::OpenComposer {
            job_id: job.id,
            job_key: job.job.composite_key(),
        };
    } else if resolved.apply_action.value == ApplyAction::AiGenerateAndPrefill {
        let ai_settings = deps.store.get_ai_settings().unwrap_or_default();
        if ai_settings.drafting.normalized_mode() == radar_core::ExecutionMode::DirectApi
            && !ai_settings.gemini_privacy_confirmed
        {
            tracing::info!(
                job_key = %job_key,
                "notification Prefill resolved to ai_generate_and_prefill, awaiting Gemini privacy consent"
            );
            return NotificationPrefillOutcome::NeedsGeminiPrivacy {
                job_id: job.id,
                job_key: job.job.composite_key(),
            };
        }
        let policy = deps.store.get_apply_policy().unwrap_or_default();
        let auto_submit_requested = policy.auto_submit_mode != radar_core::AutoSubmitMode::Off
            && resolved.auto_submit.value;
        tracing::info!(
            job_key = %job_key,
            summary = %resolved.summary_all(),
            auto_submit_requested,
            "notification Prefill resolved to ai_generate_and_prefill; launching off-UI AI generation & prefill"
        );
        return NotificationPrefillOutcome::AiGenerateAndPrefill {
            job_id: job.id,
            job_key: job.job.composite_key(),
            auto_submit_requested,
        };
    } else if let Some(tpl) = resolved.default_template.as_ref() {
        ("template", tpl.value.body.trim().to_string(), None, None)
    } else {
        tracing::info!(
            job_key = %job_key,
            "no draft or default template found for notification Prefill; opening project URL"
        );
        if let Err(err) = deps
            .launcher
            .open_url_with_token(&valid_url, activation_token)
        {
            tracing::warn!(
                job_key = %job_key,
                url = %valid_url,
                error = %err,
                "failed to open project URL on Prefill"
            );
        }
        return NotificationPrefillOutcome::NoProposalOpenedBrowser {
            job_id: job.id,
            job_url: valid_url,
        };
    };

    let pricing = resolved.pricing_config();
    let historical_stats = deps
        .store
        .estimate_historical_duration_for_job(&job.job)
        .ok()
        .flatten();
    let saved_ai_estimate = deps.store.get_job_estimate(job.id).ok().flatten();
    let mut form_limits = deps
        .form_limits_cache
        .map(|cache| cache.resolve_for_job(&job.job))
        .unwrap_or_else(|| PrefillFormLimits::baseline_for_platform(job.job.platform));

    // Optional read-only `auth_fetch` pre-check on authenticated project pages before launching
    // browser Autofill so Radar detects `already_bid` and live form limits up front (#88).
    let precheck = if deps.bridge_enabled {
        deps.auth_fetch
            .filter(|port| port.is_connected())
            .and_then(|port| run_precheck_blocking(port, job.job.platform, &valid_url))
    } else {
        None
    };
    if let Some(ref pre) = precheck
        && !pre.form_limits.is_empty()
    {
        if let Some(cache) = deps.form_limits_cache {
            cache.record_for_job(&job.job, pre.form_limits);
            form_limits = cache.resolve_for_job(&job.job);
        } else {
            form_limits = pre.form_limits.merge_over(form_limits);
        }
    }

    let estimate_input = DeliveryEstimateInput {
        pricing,
        form_limits,
        historical_stats: historical_stats.as_ref(),
        saved_ai_estimate: saved_ai_estimate.as_ref(),
    };
    let now = deps.clock.now_utc();
    let request_id = generate_uuid_v4();
    let mut req = match PrefillRequest::build_with_estimate(
        &job.job,
        &proposal_text,
        &estimate_input,
        now,
        request_id,
    ) {
        Ok(r) => r,
        Err(err) => {
            let copied = deps.clipboard.copy_text(&proposal_text).is_ok();
            let opened = deps
                .launcher
                .open_url_with_token(&valid_url, activation_token)
                .is_ok();
            let title = "Prefill failed".to_string();
            let suffix = match (copied, opened) {
                (true, true) => " Proposal copied to clipboard and opened in your browser.",
                (true, false) => " Proposal copied to clipboard.",
                (false, true) => " Opened the project in your browser.",
                (false, false) => "",
            };
            let message = format!("{err}{suffix}");
            tracing::warn!(job_key = %job_key, error = %err, "Prefill request build failed");
            let _ = deps
                .sink
                .notify_prefill_failure(job_key, &title, &message, None);
            return NotificationPrefillOutcome::Failed {
                job_id: job.id,
                job_url: valid_url,
                proposal_text,
                proposal_source,
                request_id: None,
                title,
                message,
                copied_to_clipboard: copied,
                opened_browser: opened,
            };
        }
    };
    if let Some(bid) = draft_bid {
        req.amount = Some(bid);
    }
    if let Some(days) = draft_days {
        req.delivery_days = Some(days);
    }
    if let Some(ref pre) = precheck {
        apply_precheck_to_prefill_request(&mut req, job.job.platform, pre);
    }

    let auto_submit_intent = proposal_source == "template"
        && deps
            .store
            .get_apply_policy()
            .is_ok_and(|p| p.auto_submit_mode != radar_core::AutoSubmitMode::Off)
        && resolved.auto_submit.value;
    let apply_policy = deps.store.get_apply_policy().unwrap_or_default();
    let freelancer_profile = deps.store.get_freelancer_profile().unwrap_or_default();
    let sync_state = deps.store.get_proposal_sync_state(job.job.platform).ok();
    let cached_score = deps
        .store
        .list_latest_apply_decisions()
        .ok()
        .and_then(|m| m.get(&job.id).and_then(|d| d.score));
    let cairo_day_actions_count = deps
        .store
        .count_cairo_day_actions(job.job.platform, now)
        .unwrap_or(0);
    let platform_auto_submit_enabled = deps
        .store
        .is_platform_auto_submit_enabled(job.job.platform)
        .unwrap_or(false);
    let linter_min_chars = deps
        .store
        .get_sync_state()
        .map(|s| s.tuning.proposal_linter_min_chars as usize)
        .unwrap_or(radar_core::MIN_PROPOSAL_BODY_CHARS);
    let audit_rationale = radar_core::format_auto_submit_audit_rationale(
        radar_core::AutoSubmitTrigger::Notification,
        radar_core::AutoSubmitSource::Template,
        &resolved,
    );

    let verdict = auto_submit_intent.then(|| {
        radar_core::evaluate_auto_submit_guardrails(&radar_core::AutoSubmitGuardrailInput {
            job: &job.job,
            is_applied: job.is_applied,
            policy: &apply_policy,
            profile: &freelancer_profile,
            resolved: &resolved,
            platform_auto_submit_enabled,
            source: radar_core::AutoSubmitSource::Template,
            proposal_text: &req.proposal_text,
            generation_error: None,
            bid_usd: req.amount,
            delivery_days: req.delivery_days,
            form_limits,
            recurring_form: precheck.as_ref().is_some_and(|p| p.recurring_form),
            cached_score,
            sync_state: sync_state.as_ref(),
            cairo_day_actions_count,
            linter_min_chars,
            pricing,
            historical_stats: historical_stats.as_ref(),
            precheck_already_bid: precheck.as_ref().is_some_and(|p| p.already_bid),
            precheck_login_required: precheck.as_ref().is_some_and(|p| p.login_required),
            precheck_challenge_detected: false,
            now,
        })
    });
    let should_submit = verdict.as_ref().is_some_and(|v| v.allow_submit);
    let credit_before = sync_state.as_ref().and_then(|s| s.available_bids);

    let outcome = if !deps.bridge_enabled {
        AutofillDispatchOutcome::Disconnected {
            request_id: req.request_id.clone(),
            reason: "Browser bridge is disabled in Settings → Bridge.".to_string(),
        }
    } else if precheck.as_ref().is_some_and(|pre| pre.already_bid) {
        AutofillDispatchOutcome::AlreadyBid {
            request_id: req.request_id.clone(),
            reason: "You have already submitted a proposal on this project.".to_string(),
            tab_url: None,
        }
    } else {
        deps.transport.dispatch_autofill(&req, should_submit)
    };

    if let Some(limits) = outcome.form_limits()
        && let Some(cache) = deps.form_limits_cache
    {
        cache.record_for_job(&job.job, limits);
    }

    if let Some(ref v) = verdict {
        let (action_taken, gate_reasons, error_code) = match &outcome {
            AutofillDispatchOutcome::Submitted { .. } => {
                (radar_core::AUTO_SUBMIT_ACTION_SUBMITTED, Vec::new(), None)
            }
            AutofillDispatchOutcome::SubmitBlocked {
                reason, message, ..
            } => (
                radar_core::AUTO_SUBMIT_ACTION_BLOCKED_PREFILLED,
                vec![message.clone()],
                Some(reason.as_str().to_string()),
            ),
            AutofillDispatchOutcome::Prefilled { .. } | AutofillDispatchOutcome::Partial { .. }
                if !v.allow_submit =>
            {
                (
                    radar_core::AUTO_SUBMIT_ACTION_BLOCKED_PREFILLED,
                    v.failure_reasons(),
                    v.primary_error_code().map(ToOwned::to_owned),
                )
            }
            AutofillDispatchOutcome::Disconnected { .. }
            | AutofillDispatchOutcome::Expired { .. }
                if should_submit =>
            {
                (
                    radar_core::AUTO_SUBMIT_ACTION_AMBIGUOUS,
                    vec!["Auto-submit outcome unknown after disconnect or timeout.".to_string()],
                    Some("submit_ambiguous".to_string()),
                )
            }
            AutofillDispatchOutcome::AlreadyBid { reason, .. } => (
                radar_core::AUTO_SUBMIT_ACTION_BLOCKED_ABORTED,
                vec![reason.clone()],
                Some("already_bid".to_string()),
            ),
            AutofillDispatchOutcome::Rejected { status, reason, .. } => (
                if should_submit {
                    radar_core::AUTO_SUBMIT_ACTION_FAILED
                } else {
                    radar_core::AUTO_SUBMIT_ACTION_BLOCKED_ABORTED
                },
                vec![reason.clone()],
                Some(format!("{status:?}").to_ascii_lowercase()),
            ),
            _ => (
                radar_core::AUTO_SUBMIT_ACTION_BLOCKED_PREFILLED,
                v.failure_reasons(),
                v.primary_error_code().map(ToOwned::to_owned),
            ),
        };
        let _ = deps
            .store
            .append_apply_audit_log(&radar_core::ApplyAuditEntry {
                id: 0,
                job_key: job.job.composite_key(),
                stage_reached: radar_core::AUTO_SUBMIT_AUDIT_STAGE.to_string(),
                gate_failure_reasons: gate_reasons,
                client_metrics_snapshot_json: None,
                profile_version: freelancer_profile.profile_version,
                rules_version: apply_policy.rules_version,
                llm_model: None,
                score: v.effective_score,
                rationale: Some(audit_rationale.clone()),
                prompt_excerpt: None,
                response_excerpt: Some(req.proposal_text.clone()),
                system_prompt_id: None,
                style_example_ids: Vec::new(),
                linter_flags: v.linter_flags.clone(),
                action_taken: action_taken.to_string(),
                credit_balance_before: credit_before,
                credit_balance_after: None,
                error_code,
                occurred_at: now,
            });
    }

    match &outcome {
        AutofillDispatchOutcome::Submitted { .. } => {
            if let Err(err) = deps.store.set_job_applied(job.id, true) {
                tracing::warn!(
                    job_id = job.id,
                    error = %err,
                    "failed to mark job applied after notification auto-submit"
                );
            }
            if deps.bridge_enabled
                && let Some(tx) = deps.proposal_sync_trigger
            {
                let _ = tx.send(ProposalSyncTrigger::DelayedPlatform {
                    platform: job.job.platform,
                    delay: Duration::from_secs(5),
                });
            }
            let (title, message) =
                format_prefill_failure_guidance(job.job.platform, &outcome, false, false);
            let _ = deps
                .sink
                .notify_prefill_failure(job_key, &title, &message, Some(&valid_url));
            NotificationPrefillOutcome::Dispatched {
                job_id: job.id,
                proposal_source,
                request_id: req.request_id,
                outcome,
            }
        }
        AutofillDispatchOutcome::SubmitBlocked { .. } => {
            schedule_post_prefill_sync(deps, job.job.platform);
            let (title, message) =
                format_prefill_failure_guidance(job.job.platform, &outcome, false, false);
            let _ = deps
                .sink
                .notify_prefill_failure(job_key, &title, &message, Some(&valid_url));
            NotificationPrefillOutcome::Dispatched {
                job_id: job.id,
                proposal_source,
                request_id: req.request_id,
                outcome,
            }
        }
        AutofillDispatchOutcome::Prefilled { .. } => {
            schedule_post_prefill_sync(deps, job.job.platform);
            if let Some(ref v) = verdict
                && !v.allow_submit
            {
                let _ = deps.sink.notify_prefill_failure(
                    job_key,
                    "Auto-submit stopped — form prefilled",
                    &format!("{} Review and submit manually.", v.summary()),
                    Some(&valid_url),
                );
            }
            tracing::info!(
                job_key = %job_key,
                proposal_source,
                request_id = %req.request_id,
                "notification Prefill completed via browser bridge"
            );
            NotificationPrefillOutcome::Dispatched {
                job_id: job.id,
                proposal_source,
                request_id: req.request_id,
                outcome,
            }
        }
        AutofillDispatchOutcome::Partial { .. } => {
            schedule_post_prefill_sync(deps, job.job.platform);
            let (title, message) =
                format_prefill_failure_guidance(job.job.platform, &outcome, false, false);
            let _ = deps
                .sink
                .notify_prefill_failure(job_key, &title, &message, Some(&valid_url));
            NotificationPrefillOutcome::Dispatched {
                job_id: job.id,
                proposal_source,
                request_id: req.request_id,
                outcome,
            }
        }
        AutofillDispatchOutcome::AlreadyBid { .. } => {
            if let Err(err) = deps.store.set_job_applied(job.id, true) {
                tracing::warn!(
                    job_id = job.id,
                    error = %err,
                    "failed to mark job applied on notification Prefill AlreadyBid"
                );
            }
            if deps.bridge_enabled
                && let Some(tx) = deps.proposal_sync_trigger
            {
                let _ = tx.send(ProposalSyncTrigger::DelayedPlatform {
                    platform: job.job.platform,
                    delay: Duration::ZERO,
                });
            }
            let (title, message) =
                format_prefill_failure_guidance(job.job.platform, &outcome, false, false);
            let _ = deps
                .sink
                .notify_prefill_failure(job_key, &title, &message, Some(&valid_url));
            tracing::info!(
                job_key = %job_key,
                proposal_source,
                request_id = %req.request_id,
                "notification Prefill detected already_bid; marked applied and triggered proposal sync"
            );
            NotificationPrefillOutcome::Dispatched {
                job_id: job.id,
                proposal_source,
                request_id: req.request_id,
                outcome,
            }
        }
        AutofillDispatchOutcome::Disconnected { .. }
        | AutofillDispatchOutcome::Expired { .. }
        | AutofillDispatchOutcome::Rejected { .. } => {
            // Never retry or Copy & Open a duplicate tab when an auto-submit outcome is ambiguous.
            if should_submit
                && matches!(
                    &outcome,
                    AutofillDispatchOutcome::Disconnected { .. }
                        | AutofillDispatchOutcome::Expired { .. }
                )
            {
                if deps.bridge_enabled
                    && let Some(tx) = deps.proposal_sync_trigger
                {
                    let _ = tx.send(ProposalSyncTrigger::DelayedPlatform {
                        platform: job.job.platform,
                        delay: Duration::from_secs(5),
                    });
                }
                let title = "Auto-submit outcome unknown".to_string();
                let message =
                    "Connection dropped or timed out — check the open tab before retrying."
                        .to_string();
                let _ =
                    deps.sink
                        .notify_prefill_failure(job_key, &title, &message, Some(&valid_url));
                return NotificationPrefillOutcome::Failed {
                    job_id: job.id,
                    job_url: valid_url,
                    proposal_text: req.proposal_text,
                    proposal_source,
                    request_id: Some(req.request_id),
                    title,
                    message,
                    copied_to_clipboard: false,
                    opened_browser: false,
                };
            }
            let copied = deps.clipboard.copy_text(&req.proposal_text).is_ok();
            // Do not open a duplicate browser tab if the extension already opened one.
            let already_opened_tab = matches!(
                &outcome,
                AutofillDispatchOutcome::Rejected {
                    tab_url: Some(_),
                    ..
                }
            );
            let opened = if already_opened_tab {
                false
            } else {
                match deps
                    .launcher
                    .open_url_with_token(&valid_url, activation_token)
                {
                    Ok(()) => true,
                    Err(err) => {
                        tracing::warn!(
                            job_key = %job_key,
                            url = %valid_url,
                            error = %err,
                            "failed to open fallback browser URL after bridge failure"
                        );
                        false
                    }
                }
            };
            let (title, message) =
                format_prefill_failure_guidance(job.job.platform, &outcome, copied, opened);
            tracing::warn!(
                job_key = %job_key,
                proposal_source,
                request_id = %req.request_id,
                error = %message,
                "notification Prefill bridge dispatch failed"
            );
            let _ = deps
                .sink
                .notify_prefill_failure(job_key, &title, &message, None);
            NotificationPrefillOutcome::Failed {
                job_id: job.id,
                job_url: valid_url,
                proposal_text: req.proposal_text,
                proposal_source,
                request_id: Some(req.request_id),
                title,
                message,
                copied_to_clipboard: copied,
                opened_browser: opened,
            }
        }
    }
}

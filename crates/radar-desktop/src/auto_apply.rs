use crate::actions::{
    AutofillDispatchOutcome, BridgeDispatchPort, PrefillTransportPort,
    classify_autofill_audit_outcome,
};
use crate::ai_pipeline::{
    AiPrefillAutoSubmitContext, AiPrefillPipelineInput, AiPrefillPipelineOutcome,
    run_ai_prefill_pipeline, snapshot_ai_prefill_prompt_and_meta,
};
use crate::bridge::BridgeServer;
use crate::form_limits::{
    PrefillFormLimitsCache, apply_precheck_to_prefill_request, run_precheck_blocking,
};
use crate::proposal_sync::{AuthFetchPort, ProposalSyncTrigger};
use crate::secrets::SecretStore;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use radar_core::{
    AUTO_APPLY_ACTION_PREFILLED, AUTO_APPLY_ACTION_SKIPPED, AUTO_APPLY_ARRIVAL_AUDIT_STAGE,
    AUTO_SUBMIT_ACTION_BLOCKED_ABORTED, AUTO_SUBMIT_ACTION_BLOCKED_PREFILLED,
    AUTO_SUBMIT_ACTION_SUBMITTED, ApplyAction, ApplyAuditEntry, ArrivalPreflightInput,
    AutoSubmitGuardrailInput, AutoSubmitMode, AutoSubmitSource, AutoSubmitTrigger, Clock,
    DeliveryEstimateInput, DesktopJob, DraftStatus, ExecutionMode, HttpTransport,
    NotificationTraySink, PREFILL_TTL_SECS, Platform, PrefillRequest,
    clamp_proposal_post_prefill_delay_secs, evaluate_arrival_preflight,
    evaluate_auto_submit_guardrails, format_auto_submit_audit_rationale, generate_uuid_v4,
    is_stale_khamsat_listing, normalize_custom_base_url, truncate_utc_secs, validate_prefill_url,
};
use radar_storage::{DesktopStore, QueuePrefillDraftParams, QueuePrefillResult};
use std::collections::BTreeSet;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Duration;
use tokio::sync::{Notify, mpsc, watch};

/// Maximum queued arrival jobs buffered per platform before new bursts skip with `queue_full`.
pub const AUTO_APPLY_MAX_QUEUE_PER_PLATFORM: usize = 10;
/// Maximum time a queued job may wait in cooldown before being dropped as `stale_queued`.
pub const AUTO_APPLY_MAX_QUEUE_AGE_SECS: i64 = 30 * 60;

#[inline]
fn platform_idx(p: Platform) -> usize {
    match p {
        Platform::Mostaql => 0,
        Platform::Khamsat => 1,
        Platform::Nafezly => 2,
        Platform::Kafiil => 3,
    }
}

/// Dependencies injected into [`AutoApplyCoordinator`] and [`process_single_arrival_job`].
#[derive(Clone)]
pub struct AutoApplyDeps {
    pub store: DesktopStore,
    pub clock: Arc<dyn Clock>,
    pub sink: Arc<dyn NotificationTraySink>,
    pub secrets: SecretStore,
    pub ai_http_transport: Option<Arc<dyn HttpTransport>>,
    pub bridge_server: Option<BridgeServer>,
    pub bridge_dispatch: Option<Arc<dyn BridgeDispatchPort>>,
    pub prefill_transport: Option<Arc<dyn PrefillTransportPort>>,
    pub auth_fetch_port: Option<Arc<dyn AuthFetchPort>>,
    pub form_limits_cache: PrefillFormLimitsCache,
    pub proposal_sync_trigger: Option<mpsc::UnboundedSender<ProposalSyncTrigger>>,
    pub ui_wake: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl AutoApplyDeps {
    fn wake_ui(&self) {
        if let Some(ref wake) = self.ui_wake {
            wake();
        }
    }

    fn bridge_connected(&self) -> bool {
        self.prefill_transport
            .as_ref()
            .is_some_and(|p| p.is_connected())
            || self
                .bridge_server
                .as_ref()
                .is_some_and(BridgeServer::is_connected)
    }
}

#[derive(Debug, Clone)]
struct QueuedArrival {
    job_id: i64,
    job_key: String,
    job_url: String,
    enqueued_at: DateTime<Utc>,
}

/// Outcome returned by [`process_single_arrival_job`] for worker cooldown tracking and tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArrivalProcessResult {
    pub action_taken: String,
    pub error_code: Option<String>,
    pub dispatched_autofill: bool,
    pub submitted: bool,
    pub summary: String,
}

/// Lightweight clonable handle given to `DesktopEngine` and UI settings actions (`#167`).
#[derive(Clone)]
pub struct AutoApplyHandle {
    deps: AutoApplyDeps,
    tx_by_platform: [Option<mpsc::UnboundedSender<QueuedArrival>>; 4],
    queue_lens: Arc<[AtomicUsize; 4]>,
    tracked_job_ids: Arc<Mutex<BTreeSet<i64>>>,
    policy_changed: Arc<Notify>,
}

impl AutoApplyHandle {
    /// Signals all per-platform workers to immediately wake from cooldown and re-evaluate policy
    /// (for example when the user toggles the kill switch, global pause, or quiet hours).
    pub fn notify_policy_changed(&self) {
        self.policy_changed.notify_waiters();
    }

    /// Evaluates cheap opt-in gating for a freshly arrived, filter-matched job and enqueues it
    /// into its platform's serialized FIFO worker queue.
    ///
    /// Returns `true` when enqueued; returns `false` silently (0 audit rows, 0 notifications)
    /// when `auto_apply_on_arrival` is off globally, for the platform, or by Apply Rules.
    pub fn enqueue(&self, job: DesktopJob) -> bool {
        let platform = job.job.platform;
        if !platform.supports_auto_submit() {
            return false;
        }
        let Ok(policy) = self.deps.store.get_apply_policy() else {
            return false;
        };
        if !policy.auto_apply_on_arrival_enabled {
            return false;
        }
        if !self
            .deps
            .store
            .is_platform_auto_apply_on_arrival_enabled(platform)
            .unwrap_or(false)
        {
            return false;
        }
        let Ok(resolved) = self.deps.store.resolve_apply_settings_for_job(&job) else {
            return false;
        };
        if !resolved.auto_apply_on_arrival.value {
            return false;
        }

        let slot = platform_idx(platform);
        let Some(ref tx) = self.tx_by_platform[slot] else {
            return false;
        };

        {
            let mut active = self
                .tracked_job_ids
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if active.contains(&job.id) {
                return false;
            }
            let cur_len = self.queue_lens[slot].load(Ordering::SeqCst);
            if cur_len >= AUTO_APPLY_MAX_QUEUE_PER_PLATFORM {
                drop(active);
                let now = self.deps.clock.now_utc();
                let job_key = job.job.composite_key();
                let reason = format!(
                    "Auto-apply queue full ({AUTO_APPLY_MAX_QUEUE_PER_PLATFORM} pending for {})",
                    platform.display_name()
                );
                let rationale = format!(
                    "trigger={} · {}",
                    AutoSubmitTrigger::Arrival.as_str(),
                    resolved.summary_for_prefill()
                );
                record_arrival_audit(
                    &self.deps.store,
                    ArrivalAuditArgs {
                        job_key: &job_key,
                        profile_version: self
                            .deps
                            .store
                            .get_freelancer_profile()
                            .map(|p| p.profile_version)
                            .unwrap_or(1),
                        rules_version: policy.rules_version,
                        llm_model: None,
                        score: None,
                        rationale,
                        response_excerpt: None,
                        linter_flags: Vec::new(),
                        action_taken: AUTO_APPLY_ACTION_SKIPPED,
                        gate_failure_reasons: vec![reason.clone()],
                        credit_balance_before: None,
                        error_code: Some("queue_full".to_string()),
                        now,
                    },
                );
                let _ = self.deps.sink.notify_auto_apply_outcome(
                    &job_key,
                    "Auto-apply skipped — queue full",
                    &reason,
                    Some(&job.job.url),
                    "inbox",
                    false,
                );
                self.deps.wake_ui();
                return false;
            }
            active.insert(job.id);
        }

        self.queue_lens[slot].fetch_add(1, Ordering::SeqCst);
        let item = QueuedArrival {
            job_id: job.id,
            job_key: job.job.composite_key(),
            job_url: job.job.url,
            enqueued_at: self.deps.clock.now_utc(),
        };
        if tx.send(item).is_err() {
            self.queue_lens[slot].fetch_sub(1, Ordering::SeqCst);
            self.tracked_job_ids
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&job.id);
            return false;
        }
        true
    }
}

/// Spawns one serialized FIFO arrival worker task per supported marketplace platform (`#167`).
///
/// The queue is strictly in-memory so restarting Radar never blasts stale jobs hours later.
pub fn spawn_auto_apply_workers(
    deps: AutoApplyDeps,
    rt: &tokio::runtime::Handle,
    shutdown_rx: watch::Receiver<bool>,
) -> AutoApplyHandle {
    let mut tx_by_platform: [Option<mpsc::UnboundedSender<QueuedArrival>>; 4] =
        [None, None, None, None];
    let queue_lens = Arc::new([
        AtomicUsize::new(0),
        AtomicUsize::new(0),
        AtomicUsize::new(0),
        AtomicUsize::new(0),
    ]);
    let tracked_job_ids = Arc::new(Mutex::new(BTreeSet::new()));
    let policy_changed = Arc::new(Notify::new());

    for platform in Platform::ALL {
        if !platform.supports_auto_submit() {
            continue;
        }
        let slot = platform_idx(platform);
        let (tx, rx) = mpsc::unbounded_channel();
        tx_by_platform[slot] = Some(tx);

        let w_deps = deps.clone();
        let w_lens = Arc::clone(&queue_lens);
        let w_tracked = Arc::clone(&tracked_job_ids);
        let w_notify = Arc::clone(&policy_changed);
        let w_shutdown = shutdown_rx.clone();
        rt.spawn(async move {
            run_platform_worker(
                platform, slot, w_deps, rx, w_lens, w_tracked, w_notify, w_shutdown,
            )
            .await;
        });
    }

    AutoApplyHandle {
        deps,
        tx_by_platform,
        queue_lens,
        tracked_job_ids,
        policy_changed,
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_platform_worker(
    platform: Platform,
    slot: usize,
    deps: AutoApplyDeps,
    mut rx: mpsc::UnboundedReceiver<QueuedArrival>,
    queue_lens: Arc<[AtomicUsize; 4]>,
    tracked_job_ids: Arc<Mutex<BTreeSet<i64>>>,
    policy_changed: Arc<Notify>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let mut last_dispatch_at: Option<DateTime<Utc>> = deps
        .store
        .latest_platform_action_at(platform)
        .ok()
        .flatten();

    loop {
        let item = tokio::select! {
            biased;
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    break;
                }
                continue;
            }
            maybe_item = rx.recv() => match maybe_item {
                Some(it) => it,
                None => break,
            }
        };

        let _guard = QueueSlotGuard {
            slot,
            job_id: item.job_id,
            queue_lens: &queue_lens,
            tracked_job_ids: &tracked_job_ids,
        };

        // Wait through polite cooldown spacing (seeded from latest_platform_action_at), waking
        // immediately on kill-switch / pause / quiet-hours change or shutdown.
        let mut aborted_for_stale = false;
        loop {
            if *shutdown_rx.borrow() {
                return;
            }
            let now = deps.clock.now_utc();
            if (now - item.enqueued_at).num_seconds() > AUTO_APPLY_MAX_QUEUE_AGE_SECS {
                aborted_for_stale = true;
                break;
            }
            let policy = deps.store.get_apply_policy().unwrap_or_default();
            let plat_on = deps
                .store
                .is_platform_auto_apply_on_arrival_enabled(platform)
                .unwrap_or(false);
            if !policy.auto_apply_on_arrival_enabled
                || policy.pause_auto_apply_on_arrival
                || policy.pause_prefill_handoff
                || !plat_on
            {
                // Skip immediately rather than blocking behind a cooldown timer.
                break;
            }
            let cooldown_secs = u64::from(policy.cooldown_base_secs);
            if cooldown_secs == 0 {
                break;
            }
            let Some(last_at) = last_dispatch_at else {
                break;
            };
            let elapsed_ms = (now - last_at).num_milliseconds();
            let cooldown_ms = (cooldown_secs as i64).saturating_mul(1_000);
            if elapsed_ms >= cooldown_ms {
                break;
            }
            let wait_ms = (cooldown_ms - elapsed_ms).max(1) as u64;
            let notified = policy_changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(wait_ms)) => {}
                _ = notified => continue,
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        return;
                    }
                }
            }
        }

        if aborted_for_stale {
            let now = deps.clock.now_utc();
            let policy = deps.store.get_apply_policy().unwrap_or_default();
            let profile = deps.store.get_freelancer_profile().unwrap_or_default();
            let reason = format!(
                "Skipped after waiting more than {}m in the auto-apply queue.",
                AUTO_APPLY_MAX_QUEUE_AGE_SECS / 60
            );
            record_arrival_audit(
                &deps.store,
                ArrivalAuditArgs {
                    job_key: &item.job_key,
                    profile_version: profile.profile_version,
                    rules_version: policy.rules_version,
                    llm_model: None,
                    score: None,
                    rationale: format!("trigger={}", AutoSubmitTrigger::Arrival.as_str()),
                    response_excerpt: None,
                    linter_flags: Vec::new(),
                    action_taken: AUTO_APPLY_ACTION_SKIPPED,
                    gate_failure_reasons: vec![reason.clone()],
                    credit_balance_before: None,
                    error_code: Some("stale_queued".to_string()),
                    now,
                },
            );
            let _ = deps.sink.notify_auto_apply_outcome(
                &item.job_key,
                "Auto-apply skipped — expired in queue",
                &reason,
                Some(&item.job_url),
                "inbox",
                false,
            );
            deps.wake_ui();
            continue;
        }

        let res = process_single_arrival_job(&deps, item.job_id).await;
        if res.dispatched_autofill {
            last_dispatch_at = Some(deps.clock.now_utc());
        }
    }
}

struct QueueSlotGuard<'a> {
    slot: usize,
    job_id: i64,
    queue_lens: &'a Arc<[AtomicUsize; 4]>,
    tracked_job_ids: &'a Arc<Mutex<BTreeSet<i64>>>,
}

impl Drop for QueueSlotGuard<'_> {
    fn drop(&mut self) {
        self.queue_lens[self.slot].fetch_sub(1, Ordering::SeqCst);
        self.tracked_job_ids
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.job_id);
    }
}

struct ArrivalAuditArgs<'a> {
    job_key: &'a str,
    profile_version: i64,
    rules_version: i64,
    llm_model: Option<String>,
    score: Option<u8>,
    rationale: String,
    response_excerpt: Option<&'a str>,
    linter_flags: Vec<String>,
    action_taken: &'a str,
    gate_failure_reasons: Vec<String>,
    credit_balance_before: Option<u32>,
    error_code: Option<String>,
    now: DateTime<Utc>,
}

fn record_arrival_audit(store: &DesktopStore, args: ArrivalAuditArgs<'_>) {
    let _ = store.append_apply_audit_log(&ApplyAuditEntry {
        id: 0,
        job_key: args.job_key.to_string(),
        stage_reached: AUTO_APPLY_ARRIVAL_AUDIT_STAGE.to_string(),
        gate_failure_reasons: args.gate_failure_reasons,
        client_metrics_snapshot_json: None,
        profile_version: args.profile_version,
        rules_version: args.rules_version,
        llm_model: args.llm_model,
        score: args.score,
        rationale: Some(args.rationale),
        prompt_excerpt: None,
        response_excerpt: args.response_excerpt.map(ToOwned::to_owned),
        system_prompt_id: None,
        style_example_ids: Vec::new(),
        linter_flags: args.linter_flags,
        action_taken: args.action_taken.to_string(),
        credit_balance_before: args.credit_balance_before,
        credit_balance_after: None,
        error_code: args.error_code,
        occurred_at: args.now,
    });
}

/// Evaluates all dynamic pre-flight checks against fresh SQLite + bridge state and executes
/// the winning rule action (`prefill_template` or `ai_generate_and_prefill`) with
/// `allow_cold_launch = false` and one authoritative `auto_apply_arrival` audit row (`#167`).
pub async fn process_single_arrival_job(deps: &AutoApplyDeps, job_id: i64) -> ArrivalProcessResult {
    let now = deps.clock.now_utc();
    let Some(job) = deps.store.get_job_by_id(job_id).ok().flatten() else {
        return ArrivalProcessResult {
            action_taken: AUTO_APPLY_ACTION_SKIPPED.into(),
            error_code: Some("job_missing".into()),
            dispatched_autofill: false,
            submitted: false,
            summary: "Job no longer exists in local database.".into(),
        };
    };

    let platform = job.job.platform;
    let job_key = job.job.composite_key();
    let policy = deps.store.get_apply_policy().unwrap_or_default();
    let profile = deps.store.get_freelancer_profile().unwrap_or_default();
    let quiet_hours = deps.store.get_quiet_hours().unwrap_or_default();
    let ai_settings = deps.store.get_ai_settings().unwrap_or_default();
    let tuning = deps.store.get_tuning().unwrap_or_default();
    let Ok(resolved) = deps.store.resolve_apply_settings_for_job(&job) else {
        return ArrivalProcessResult {
            action_taken: AUTO_APPLY_ACTION_SKIPPED.into(),
            error_code: Some("resolve_failed".into()),
            dispatched_autofill: false,
            submitted: false,
            summary: "Failed to resolve Apply Rules.".into(),
        };
    };

    let platform_auto_apply_enabled = deps
        .store
        .is_platform_auto_apply_on_arrival_enabled(platform)
        .unwrap_or(false);
    let platform_auto_submit_enabled = deps
        .store
        .is_platform_auto_submit_enabled(platform)
        .unwrap_or(false);
    let has_active_draft = deps
        .store
        .has_active_draft_for_job(job.id, platform, &job.job.external_id)
        .unwrap_or(false);
    let sync_state = deps.store.get_proposal_sync_state(platform).ok();
    let credit_before = sync_state.as_ref().and_then(|s| s.available_bids);
    let cached_score = deps
        .store
        .list_latest_apply_decisions()
        .ok()
        .and_then(|map| map.get(&job.id).and_then(|d| d.score));
    let cairo_day_actions_count = deps
        .store
        .count_cairo_day_actions(platform, now)
        .unwrap_or(0);
    let pricing = resolved.pricing_config();
    let is_stale_listing = is_stale_khamsat_listing(&job.job, now);
    let drafting_mode = ai_settings.drafting.normalized_mode();
    let gemini_key = deps
        .secrets
        .read_gemini_api_key()
        .ok()
        .flatten()
        .filter(|k| !k.trim().is_empty());

    let preflight = evaluate_arrival_preflight(&ArrivalPreflightInput {
        job: &job.job,
        is_applied: job.is_applied,
        has_active_draft,
        is_stale_listing,
        policy: &policy,
        profile: &profile,
        resolved: &resolved,
        platform_auto_apply_enabled,
        quiet_hours: &quiet_hours,
        cached_score,
        sync_state: sync_state.as_ref(),
        cairo_day_actions_count,
        pricing,
        bridge_enabled: ai_settings.bridge_enabled,
        bridge_connected: deps.bridge_connected(),
        uses_direct_gemini: drafting_mode == ExecutionMode::DirectApi,
        gemini_privacy_confirmed: ai_settings.gemini_privacy_confirmed,
        has_gemini_api_key: gemini_key.is_some(),
        now,
    });

    if !preflight.allow_run {
        let reasons = preflight.failure_reasons();
        let summary = preflight.summary();
        let err_code = preflight.primary_error_code().map(ToOwned::to_owned);
        let src_hint = match resolved.apply_action.value {
            ApplyAction::AiGenerateAndPrefill => AutoSubmitSource::AiGenerated,
            _ => AutoSubmitSource::Template,
        };
        let rationale =
            format_auto_submit_audit_rationale(AutoSubmitTrigger::Arrival, src_hint, &resolved);
        record_arrival_audit(
            &deps.store,
            ArrivalAuditArgs {
                job_key: &job_key,
                profile_version: profile.profile_version,
                rules_version: policy.rules_version,
                llm_model: None,
                score: preflight.effective_score,
                rationale,
                response_excerpt: None,
                linter_flags: Vec::new(),
                action_taken: AUTO_APPLY_ACTION_SKIPPED,
                gate_failure_reasons: reasons,
                credit_balance_before: credit_before,
                error_code: err_code.clone(),
                now,
            },
        );
        let _ = deps.sink.notify_auto_apply_outcome(
            &job_key,
            &format!("Auto-apply skipped · {}", platform.display_name()),
            &summary,
            Some(&job.job.url),
            "inbox",
            false,
        );
        deps.wake_ui();
        return ArrivalProcessResult {
            action_taken: AUTO_APPLY_ACTION_SKIPPED.into(),
            error_code: err_code,
            dispatched_autofill: false,
            submitted: false,
            summary,
        };
    }

    match resolved.apply_action.value {
        ApplyAction::AiGenerateAndPrefill => {
            let sent = deps.store.list_proposals(false).unwrap_or_default();
            let default_templates = deps.store.list_default_templates().unwrap_or_default();
            let seq = now.timestamp_nanos_opt().unwrap_or(1) as u64;
            let (rendered, meta) = snapshot_ai_prefill_prompt_and_meta(
                seq,
                &job,
                &resolved,
                &sent,
                &default_templates,
                None,
                &policy,
                &ai_settings.drafting,
                tuning.bridge_prompt_max_chars as usize,
            );
            let model_name_for_audit = meta.model_name.clone();
            let historical_stats = deps
                .store
                .estimate_historical_duration_for_job(&job.job)
                .ok()
                .flatten();
            let observed_prices = deps
                .store
                .observe_platform_price_stats_for_job(&job.job)
                .ok()
                .flatten();
            let existing_saved_estimate = deps.store.get_job_estimate(job.id).ok().flatten();
            let auto_submit_armed =
                policy.auto_submit_mode != AutoSubmitMode::Off && resolved.auto_submit.value;
            let auto_submit_ctx = auto_submit_armed.then(|| AiPrefillAutoSubmitContext {
                trigger: AutoSubmitTrigger::Arrival,
                resolved: resolved.clone(),
                is_applied: job.is_applied,
                policy: policy.clone(),
                profile: profile.clone(),
                platform_auto_submit_enabled,
                cached_score: preflight.effective_score,
                sync_state: sync_state.clone(),
                cairo_day_actions_count,
                suppress_audit_persist: true,
            });
            let rationale = format_auto_submit_audit_rationale(
                AutoSubmitTrigger::Arrival,
                AutoSubmitSource::AiGenerated,
                &resolved,
            );

            let input = AiPrefillPipelineInput {
                meta,
                job: job.job.clone(),
                rendered,
                drafting_cfg: ai_settings.drafting,
                estimate_cfg: ai_settings.estimates,
                gemini_privacy_confirmed: ai_settings.gemini_privacy_confirmed,
                gemini_api_key: gemini_key,
                gemini_base_url: normalize_custom_base_url(ai_settings.gemini_base_url.as_deref()),
                gemini_timeout: Duration::from_secs(tuning.gemini_http_timeout_secs),
                bridge_enabled: ai_settings.bridge_enabled,
                allow_cold_launch: false,
                auto_click_generate: ai_settings.auto_click_generate,
                close_cold_launched_tab: ai_settings.close_cold_launched_tab,
                proposal_auto_sync_enabled: ai_settings.proposal_auto_sync_enabled,
                proposal_post_prefill_delay_secs: ai_settings.proposal_post_prefill_delay_secs,
                proposal_linter_min_chars: tuning.proposal_linter_min_chars as usize,
                existing_saved_estimate,
                historical_stats,
                observed_prices,
                form_limits_cache: deps.form_limits_cache.clone(),
                store: Some(deps.store.clone()),
                engine: None,
                ai_http_transport: deps.ai_http_transport.clone(),
                bridge_server: deps.bridge_server.clone(),
                bridge_dispatch: deps.bridge_dispatch.clone(),
                prefill_transport: deps.prefill_transport.clone(),
                auth_fetch_port: deps.auth_fetch_port.clone(),
                proposal_sync_trigger: deps.proposal_sync_trigger.clone(),
                auto_submit: auto_submit_ctx,
                now_override: Some(now),
            };

            let outcome = run_ai_prefill_pipeline(input, |_| {}).await;
            let finish_now = deps.clock.now_utc();
            let (
                action_taken,
                gate_reasons,
                err_code,
                response_excerpt,
                linter_flags,
                dispatched_autofill,
                submitted,
                title,
                body,
                view,
            ) = match outcome {
                AiPrefillPipelineOutcome::AlreadyBid {
                    reason,
                    auto_submit_audit,
                    ..
                } => (
                    AUTO_SUBMIT_ACTION_BLOCKED_ABORTED,
                    vec![reason.clone()],
                    auto_submit_audit
                        .as_deref()
                        .and_then(|e| e.error_code.clone())
                        .or_else(|| Some("already_bid".into())),
                    None,
                    Vec::new(),
                    false,
                    false,
                    format!("Auto-apply skipped · {}", platform.display_name()),
                    reason,
                    "inbox",
                ),
                AiPrefillPipelineOutcome::GenerationFailed {
                    reason,
                    auto_submit_audit,
                } => (
                    AUTO_APPLY_ACTION_SKIPPED,
                    vec![reason.clone()],
                    auto_submit_audit
                        .as_deref()
                        .and_then(|e| e.error_code.clone())
                        .or_else(|| Some("generation_failed".into())),
                    None,
                    auto_submit_audit
                        .as_deref()
                        .map(|e| e.linter_flags.clone())
                        .unwrap_or_default(),
                    false,
                    false,
                    format!("Auto-apply failed · {}", platform.display_name()),
                    reason,
                    "composer",
                ),
                AiPrefillPipelineOutcome::DraftSaveFailed { reason } => (
                    AUTO_APPLY_ACTION_SKIPPED,
                    vec![reason.clone()],
                    Some("draft_save_failed".into()),
                    None,
                    Vec::new(),
                    false,
                    false,
                    format!("Auto-apply failed · {}", platform.display_name()),
                    reason,
                    "composer",
                ),
                AiPrefillPipelineOutcome::PrefillBuildFailed {
                    proposal_text,
                    reason,
                    ..
                } => (
                    AUTO_APPLY_ACTION_SKIPPED,
                    vec![reason.clone()],
                    Some("prefill_build_failed".into()),
                    Some(proposal_text),
                    Vec::new(),
                    false,
                    false,
                    format!("Auto-apply failed · {}", platform.display_name()),
                    reason,
                    "composer",
                ),
                AiPrefillPipelineOutcome::PrefillCompleted {
                    draft,
                    proposal_text,
                    outcome: prefill_out,
                    submit_sent,
                    auto_submit_failure_reasons,
                    auto_submit_audit,
                    ..
                } => {
                    let fallback_code = auto_submit_audit
                        .as_deref()
                        .and_then(|e| e.error_code.as_deref());
                    let (act, reasons, code) = classify_autofill_audit_outcome(
                        &prefill_out,
                        submit_sent,
                        &auto_submit_failure_reasons,
                        fallback_code,
                        if auto_submit_armed {
                            AUTO_SUBMIT_ACTION_BLOCKED_PREFILLED
                        } else {
                            AUTO_APPLY_ACTION_PREFILLED
                        },
                    );
                    let dispatched = matches!(
                        prefill_out,
                        AutofillDispatchOutcome::Submitted { .. }
                            | AutofillDispatchOutcome::Prefilled { .. }
                            | AutofillDispatchOutcome::Partial { .. }
                            | AutofillDispatchOutcome::SubmitBlocked { .. }
                    ) || (submit_sent
                        && matches!(
                            prefill_out,
                            AutofillDispatchOutcome::Disconnected { .. }
                                | AutofillDispatchOutcome::Expired { .. }
                        ));
                    let is_sub = act == AUTO_SUBMIT_ACTION_SUBMITTED;
                    let (t, b, v) = summarize_dispatch_notification(
                        platform,
                        act,
                        &reasons,
                        &prefill_out,
                        submit_sent,
                    );
                    (
                        act,
                        reasons,
                        code,
                        Some(proposal_text),
                        draft.linter_flags,
                        dispatched,
                        is_sub,
                        t,
                        b,
                        v,
                    )
                }
            };

            let summary = if gate_reasons.is_empty() {
                body.clone()
            } else {
                gate_reasons.join("; ")
            };
            record_arrival_audit(
                &deps.store,
                ArrivalAuditArgs {
                    job_key: &job_key,
                    profile_version: profile.profile_version,
                    rules_version: policy.rules_version,
                    llm_model: model_name_for_audit,
                    score: preflight.effective_score,
                    rationale,
                    response_excerpt: response_excerpt.as_deref(),
                    linter_flags,
                    action_taken,
                    gate_failure_reasons: gate_reasons,
                    credit_balance_before: credit_before,
                    error_code: err_code.clone(),
                    now: finish_now,
                },
            );
            let _ = deps.sink.notify_auto_apply_outcome(
                &job_key,
                &title,
                &body,
                Some(&job.job.url),
                view,
                submitted,
            );
            deps.wake_ui();
            ArrivalProcessResult {
                action_taken: action_taken.into(),
                error_code: err_code,
                dispatched_autofill,
                submitted,
                summary,
            }
        }
        ApplyAction::PrefillTemplate => {
            run_arrival_template_prefill(
                deps,
                &job,
                &resolved,
                &policy,
                &profile,
                platform_auto_submit_enabled,
                sync_state.as_ref(),
                cairo_day_actions_count,
                preflight.effective_score,
                ai_settings.proposal_auto_sync_enabled,
                ai_settings.proposal_post_prefill_delay_secs,
                tuning.proposal_linter_min_chars as usize,
                now,
            )
            .await
        }
        ApplyAction::OpenPropose => ArrivalProcessResult {
            action_taken: AUTO_APPLY_ACTION_SKIPPED.into(),
            error_code: Some("action_not_eligible".into()),
            dispatched_autofill: false,
            submitted: false,
            summary: "Open Composer cannot run automatically on arrival.".into(),
        },
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_arrival_template_prefill(
    deps: &AutoApplyDeps,
    job: &DesktopJob,
    resolved: &radar_core::ResolvedApplySettings,
    policy: &radar_core::ApplyPolicy,
    profile: &radar_core::FreelancerProfile,
    platform_auto_submit_enabled: bool,
    sync_state: Option<&radar_core::ProposalSyncState>,
    cairo_day_actions_count: u32,
    effective_score: Option<u8>,
    proposal_auto_sync_enabled: bool,
    proposal_post_prefill_delay_secs: u32,
    linter_min_chars: usize,
    now: DateTime<Utc>,
) -> ArrivalProcessResult {
    let platform = job.job.platform;
    let job_key = job.job.composite_key();
    let credit_before = sync_state.and_then(|s| s.available_bids);
    let rationale = format_auto_submit_audit_rationale(
        AutoSubmitTrigger::Arrival,
        AutoSubmitSource::Template,
        resolved,
    );
    let Some(template) = resolved.default_template.as_ref().map(|r| &r.value) else {
        let reason = "No default proposal template is configured for this job.".to_string();
        record_arrival_audit(
            &deps.store,
            ArrivalAuditArgs {
                job_key: &job_key,
                profile_version: profile.profile_version,
                rules_version: policy.rules_version,
                llm_model: None,
                score: effective_score,
                rationale,
                response_excerpt: None,
                linter_flags: Vec::new(),
                action_taken: AUTO_APPLY_ACTION_SKIPPED,
                gate_failure_reasons: vec![reason.clone()],
                credit_balance_before: credit_before,
                error_code: Some("missing_template".into()),
                now,
            },
        );
        let _ = deps.sink.notify_auto_apply_outcome(
            &job_key,
            &format!("Auto-apply skipped · {}", platform.display_name()),
            &reason,
            Some(&job.job.url),
            "inbox",
            false,
        );
        deps.wake_ui();
        return ArrivalProcessResult {
            action_taken: AUTO_APPLY_ACTION_SKIPPED.into(),
            error_code: Some("missing_template".into()),
            dispatched_autofill: false,
            submitted: false,
            summary: reason,
        };
    };

    let valid_url = match validate_prefill_url(platform, &job.job.url) {
        Ok(u) => u,
        Err(err) => {
            let reason = err.to_string();
            record_arrival_audit(
                &deps.store,
                ArrivalAuditArgs {
                    job_key: &job_key,
                    profile_version: profile.profile_version,
                    rules_version: policy.rules_version,
                    llm_model: None,
                    score: effective_score,
                    rationale,
                    response_excerpt: None,
                    linter_flags: Vec::new(),
                    action_taken: AUTO_APPLY_ACTION_SKIPPED,
                    gate_failure_reasons: vec![reason.clone()],
                    credit_balance_before: credit_before,
                    error_code: Some("invalid_url".into()),
                    now,
                },
            );
            let _ = deps.sink.notify_auto_apply_outcome(
                &job_key,
                &format!("Auto-apply failed · {}", platform.display_name()),
                &reason,
                None,
                "inbox",
                false,
            );
            deps.wake_ui();
            return ArrivalProcessResult {
                action_taken: AUTO_APPLY_ACTION_SKIPPED.into(),
                error_code: Some("invalid_url".into()),
                dispatched_autofill: false,
                submitted: false,
                summary: reason,
            };
        }
    };

    let mut form_limits = deps.form_limits_cache.resolve_for_job(&job.job);
    let precheck = if let Some(port) = deps.auth_fetch_port.clone()
        && port.is_connected()
    {
        let url_c = valid_url.clone();
        tokio::task::spawn_blocking(move || run_precheck_blocking(port.as_ref(), platform, &url_c))
            .await
            .ok()
            .flatten()
    } else {
        None
    };
    if let Some(ref pre) = precheck
        && !pre.form_limits.is_empty()
    {
        deps.form_limits_cache
            .record_for_job(&job.job, pre.form_limits);
        form_limits = deps.form_limits_cache.resolve_for_job(&job.job);
    }
    if precheck.as_ref().is_some_and(|p| p.already_bid) {
        let _ = deps.store.set_job_applied(job.id, true);
        if let Some(tx) = &deps.proposal_sync_trigger {
            let _ = tx.send(ProposalSyncTrigger::DelayedPlatform {
                platform,
                delay: Duration::ZERO,
            });
        }
        let reason = "You have already submitted a proposal on this project.".to_string();
        record_arrival_audit(
            &deps.store,
            ArrivalAuditArgs {
                job_key: &job_key,
                profile_version: profile.profile_version,
                rules_version: policy.rules_version,
                llm_model: None,
                score: effective_score,
                rationale,
                response_excerpt: None,
                linter_flags: Vec::new(),
                action_taken: AUTO_SUBMIT_ACTION_BLOCKED_ABORTED,
                gate_failure_reasons: vec![reason.clone()],
                credit_balance_before: credit_before,
                error_code: Some("already_bid".into()),
                now,
            },
        );
        let _ = deps.sink.notify_auto_apply_outcome(
            &job_key,
            &format!("Auto-apply skipped · {}", platform.display_name()),
            &reason,
            Some(&valid_url),
            "inbox",
            false,
        );
        deps.wake_ui();
        return ArrivalProcessResult {
            action_taken: AUTO_SUBMIT_ACTION_BLOCKED_ABORTED.into(),
            error_code: Some("already_bid".into()),
            dispatched_autofill: false,
            submitted: false,
            summary: reason,
        };
    }

    let pricing = resolved.pricing_config();
    let historical_stats = deps
        .store
        .estimate_historical_duration_for_job(&job.job)
        .ok()
        .flatten();
    let saved_ai_estimate = deps.store.get_job_estimate(job.id).ok().flatten();
    let estimate_input = DeliveryEstimateInput {
        pricing,
        form_limits,
        historical_stats: historical_stats.as_ref(),
        saved_ai_estimate: saved_ai_estimate.as_ref(),
    };
    let request_id = generate_uuid_v4();
    let mut req = match PrefillRequest::build_with_estimate(
        &job.job,
        &template.body,
        &estimate_input,
        now,
        request_id,
    ) {
        Ok(r) => r,
        Err(err) => {
            let reason = err.to_string();
            record_arrival_audit(
                &deps.store,
                ArrivalAuditArgs {
                    job_key: &job_key,
                    profile_version: profile.profile_version,
                    rules_version: policy.rules_version,
                    llm_model: None,
                    score: effective_score,
                    rationale,
                    response_excerpt: None,
                    linter_flags: Vec::new(),
                    action_taken: AUTO_APPLY_ACTION_SKIPPED,
                    gate_failure_reasons: vec![reason.clone()],
                    credit_balance_before: credit_before,
                    error_code: Some("prefill_build_failed".into()),
                    now,
                },
            );
            let _ = deps.sink.notify_auto_apply_outcome(
                &job_key,
                &format!("Auto-apply failed · {}", platform.display_name()),
                &reason,
                Some(&valid_url),
                "inbox",
                false,
            );
            deps.wake_ui();
            return ArrivalProcessResult {
                action_taken: AUTO_APPLY_ACTION_SKIPPED.into(),
                error_code: Some("prefill_build_failed".into()),
                dispatched_autofill: false,
                submitted: false,
                summary: reason,
            };
        }
    };
    if let Some(ref pre) = precheck {
        apply_precheck_to_prefill_request(&mut req, platform, pre);
    }

    let now_trunc = truncate_utc_secs(now);
    let expires_at = now_trunc + ChronoDuration::seconds(PREFILL_TTL_SECS);
    let queued_draft = match deps.store.queue_prefill_draft(QueuePrefillDraftParams {
        job_id: job.id,
        platform,
        external_job_id: job.job.external_id.clone(),
        template_id: Some(template.id),
        proposal_text: req.proposal_text.clone(),
        suggested_bid: req.amount,
        suggested_days: req.delivery_days,
        currency: job.job.currency.clone(),
        request_id: req.request_id.clone(),
        now: now_trunc,
        expires_at,
        allow_overwrite_user_edited: false,
        mark_job_read: false,
    }) {
        Ok(QueuePrefillResult::Queued(d)) => d,
        Ok(QueuePrefillResult::BlockedByUserEdit(_)) => {
            let reason = "An edited draft already exists for this job.".to_string();
            record_arrival_audit(
                &deps.store,
                ArrivalAuditArgs {
                    job_key: &job_key,
                    profile_version: profile.profile_version,
                    rules_version: policy.rules_version,
                    llm_model: None,
                    score: effective_score,
                    rationale,
                    response_excerpt: None,
                    linter_flags: Vec::new(),
                    action_taken: AUTO_APPLY_ACTION_SKIPPED,
                    gate_failure_reasons: vec![reason.clone()],
                    credit_balance_before: credit_before,
                    error_code: Some("already_drafted".into()),
                    now,
                },
            );
            let _ = deps.sink.notify_auto_apply_outcome(
                &job_key,
                &format!("Auto-apply skipped · {}", platform.display_name()),
                &reason,
                Some(&valid_url),
                "inbox",
                false,
            );
            deps.wake_ui();
            return ArrivalProcessResult {
                action_taken: AUTO_APPLY_ACTION_SKIPPED.into(),
                error_code: Some("already_drafted".into()),
                dispatched_autofill: false,
                submitted: false,
                summary: reason,
            };
        }
        Err(err) => {
            let reason = format!("Failed to queue draft: {err}");
            record_arrival_audit(
                &deps.store,
                ArrivalAuditArgs {
                    job_key: &job_key,
                    profile_version: profile.profile_version,
                    rules_version: policy.rules_version,
                    llm_model: None,
                    score: effective_score,
                    rationale,
                    response_excerpt: None,
                    linter_flags: Vec::new(),
                    action_taken: AUTO_APPLY_ACTION_SKIPPED,
                    gate_failure_reasons: vec![reason.clone()],
                    credit_balance_before: credit_before,
                    error_code: Some("draft_save_failed".into()),
                    now,
                },
            );
            let _ = deps.sink.notify_auto_apply_outcome(
                &job_key,
                &format!("Auto-apply failed · {}", platform.display_name()),
                &reason,
                Some(&valid_url),
                "inbox",
                false,
            );
            deps.wake_ui();
            return ArrivalProcessResult {
                action_taken: AUTO_APPLY_ACTION_SKIPPED.into(),
                error_code: Some("draft_save_failed".into()),
                dispatched_autofill: false,
                submitted: false,
                summary: reason,
            };
        }
    };

    let auto_submit_armed =
        policy.auto_submit_mode != AutoSubmitMode::Off && resolved.auto_submit.value;
    let verdict = auto_submit_armed.then(|| {
        evaluate_auto_submit_guardrails(&AutoSubmitGuardrailInput {
            job: &job.job,
            is_applied: job.is_applied,
            policy,
            profile,
            resolved,
            platform_auto_submit_enabled,
            source: AutoSubmitSource::Template,
            proposal_text: &req.proposal_text,
            generation_error: None,
            bid_usd: req.amount,
            delivery_days: req.delivery_days,
            form_limits,
            recurring_form: precheck.as_ref().is_some_and(|p| p.recurring_form),
            cached_score: effective_score,
            sync_state,
            cairo_day_actions_count,
            linter_min_chars,
            pricing,
            precheck_already_bid: precheck.as_ref().is_some_and(|p| p.already_bid),
            precheck_login_required: precheck.as_ref().is_some_and(|p| p.login_required),
            precheck_challenge_detected: false,
            now,
        })
    });
    let submit_sent = verdict.as_ref().is_some_and(|v| v.allow_submit);
    let fallback_reasons = verdict
        .as_ref()
        .map(|v| v.failure_reasons())
        .unwrap_or_default();
    let fallback_code = verdict.as_ref().and_then(|v| v.primary_error_code());
    let linter_flags = verdict
        .as_ref()
        .map(|v| v.linter_flags.clone())
        .unwrap_or_default();

    let proposal_text = req.proposal_text.clone();
    let out = if let Some(port) = deps.prefill_transport.clone() {
        let cache = deps.form_limits_cache.clone();
        let job_c = job.job.clone();
        tokio::task::spawn_blocking(move || {
            let res = port.dispatch_autofill_no_launch(&req, submit_sent);
            if let Some(limits) = res.form_limits() {
                cache.record_for_job(&job_c, limits);
            }
            res
        })
        .await
        .unwrap_or_else(|_| AutofillDispatchOutcome::Disconnected {
            request_id: queued_draft.request_id.clone().unwrap_or_default(),
            reason: "Prefill dispatch task failed unexpectedly.".into(),
        })
    } else {
        AutofillDispatchOutcome::Disconnected {
            request_id: queued_draft.request_id.clone().unwrap_or_default(),
            reason: "Radar Companion browser bridge is offline.".into(),
        }
    };

    let finish_now = deps.clock.now_utc();
    let is_ambiguous_submit = submit_sent
        && matches!(
            out,
            AutofillDispatchOutcome::Disconnected { .. } | AutofillDispatchOutcome::Expired { .. }
        );
    let (draft_status, draft_err) = match &out {
        AutofillDispatchOutcome::Submitted { .. }
        | AutofillDispatchOutcome::Prefilled { .. }
        | AutofillDispatchOutcome::Partial { .. }
        | AutofillDispatchOutcome::SubmitBlocked { .. } => (DraftStatus::Prefilled, None),
        AutofillDispatchOutcome::AlreadyBid { .. } => (DraftStatus::Draft, None),
        AutofillDispatchOutcome::Disconnected { .. } | AutofillDispatchOutcome::Expired { .. }
            if is_ambiguous_submit =>
        {
            (
                DraftStatus::Draft,
                Some("Auto-submit outcome unknown — check the open tab before retrying.".into()),
            )
        }
        AutofillDispatchOutcome::Disconnected { reason, .. }
        | AutofillDispatchOutcome::Rejected { reason, .. } => {
            (DraftStatus::Failed, Some(reason.clone()))
        }
        AutofillDispatchOutcome::Expired { reason, .. } => {
            (DraftStatus::Expired, Some(reason.clone()))
        }
    };
    let mut updated_draft = queued_draft;
    updated_draft.status = draft_status;
    updated_draft.error_reason = draft_err;
    updated_draft.updated_at = truncate_utc_secs(finish_now);
    let _ = deps.store.update_draft(&updated_draft);

    let (action_taken, gate_reasons, err_code) = classify_autofill_audit_outcome(
        &out,
        submit_sent,
        &fallback_reasons,
        fallback_code,
        if auto_submit_armed {
            AUTO_SUBMIT_ACTION_BLOCKED_PREFILLED
        } else {
            AUTO_APPLY_ACTION_PREFILLED
        },
    );
    let submitted = action_taken == AUTO_SUBMIT_ACTION_SUBMITTED;
    let dispatched = matches!(
        out,
        AutofillDispatchOutcome::Submitted { .. }
            | AutofillDispatchOutcome::Prefilled { .. }
            | AutofillDispatchOutcome::Partial { .. }
            | AutofillDispatchOutcome::SubmitBlocked { .. }
    ) || is_ambiguous_submit;

    if submitted {
        let _ = deps.store.set_job_applied(job.id, true);
        if let Some(tx) = &deps.proposal_sync_trigger {
            let _ = tx.send(ProposalSyncTrigger::DelayedPlatform {
                platform,
                delay: Duration::from_secs(5),
            });
        }
    } else if matches!(
        out,
        AutofillDispatchOutcome::AlreadyBid { .. }
            | AutofillDispatchOutcome::Rejected {
                status: radar_core::AutofillStatus::AlreadyBid,
                ..
            }
    ) {
        let _ = deps.store.set_job_applied(job.id, true);
        if let Some(tx) = &deps.proposal_sync_trigger {
            let _ = tx.send(ProposalSyncTrigger::DelayedPlatform {
                platform,
                delay: Duration::ZERO,
            });
        }
    } else if proposal_auto_sync_enabled
        && matches!(
            out,
            AutofillDispatchOutcome::Prefilled { .. }
                | AutofillDispatchOutcome::Partial { .. }
                | AutofillDispatchOutcome::SubmitBlocked { .. }
        )
        && let Some(tx) = &deps.proposal_sync_trigger
    {
        let delay_secs = clamp_proposal_post_prefill_delay_secs(proposal_post_prefill_delay_secs);
        let _ = tx.send(ProposalSyncTrigger::DelayedPlatform {
            platform,
            delay: Duration::from_secs(u64::from(delay_secs)),
        });
    }

    let (title, body, view) =
        summarize_dispatch_notification(platform, action_taken, &gate_reasons, &out, submit_sent);
    let summary = if gate_reasons.is_empty() {
        body.clone()
    } else {
        gate_reasons.join("; ")
    };

    record_arrival_audit(
        &deps.store,
        ArrivalAuditArgs {
            job_key: &job_key,
            profile_version: profile.profile_version,
            rules_version: policy.rules_version,
            llm_model: None,
            score: effective_score,
            rationale,
            response_excerpt: Some(&proposal_text),
            linter_flags,
            action_taken,
            gate_failure_reasons: gate_reasons,
            credit_balance_before: credit_before,
            error_code: err_code.clone(),
            now: finish_now,
        },
    );
    let _ = deps.sink.notify_auto_apply_outcome(
        &job_key,
        &title,
        &body,
        Some(&valid_url),
        view,
        submitted,
    );
    deps.wake_ui();
    ArrivalProcessResult {
        action_taken: action_taken.into(),
        error_code: err_code,
        dispatched_autofill: dispatched,
        submitted,
        summary,
    }
}

fn summarize_dispatch_notification(
    platform: Platform,
    action_taken: &str,
    gate_reasons: &[String],
    outcome: &AutofillDispatchOutcome,
    submit_sent: bool,
) -> (String, String, &'static str) {
    match action_taken {
        AUTO_SUBMIT_ACTION_SUBMITTED => (
            format!("Auto-applied · {}", platform.display_name()),
            "Proposal generated, verified, and submitted automatically.".into(),
            "inbox",
        ),
        AUTO_APPLY_ACTION_PREFILLED => (
            format!("Auto-prefilled · {}", platform.display_name()),
            "Proposal form prefilled — review and submit manually.".into(),
            "inbox",
        ),
        AUTO_SUBMIT_ACTION_BLOCKED_PREFILLED => (
            format!("Auto-submit stopped · {}", platform.display_name()),
            if gate_reasons.is_empty() {
                "Form prefilled — review and submit manually.".into()
            } else {
                format!("{} Form prefilled for review.", gate_reasons.join("; "))
            },
            "inbox",
        ),
        "submit_ambiguous" => (
            format!("Auto-submit uncertain · {}", platform.display_name()),
            "Connection dropped or timed out after Submit — check the open tab before retrying."
                .into(),
            "inbox",
        ),
        "blocked_aborted" => {
            let detail = match outcome {
                AutofillDispatchOutcome::AlreadyBid { reason, .. }
                | AutofillDispatchOutcome::Rejected { reason, .. } => reason.clone(),
                _ => gate_reasons.join("; "),
            };
            (
                format!("Auto-apply skipped · {}", platform.display_name()),
                detail,
                "inbox",
            )
        }
        _ => {
            let detail = match outcome {
                AutofillDispatchOutcome::Disconnected { reason, .. }
                | AutofillDispatchOutcome::Expired { reason, .. }
                | AutofillDispatchOutcome::Rejected { reason, .. } => reason.clone(),
                _ => gate_reasons.join("; "),
            };
            let title = if submit_sent {
                format!("Auto-submit failed · {}", platform.display_name())
            } else {
                format!("Auto-apply failed · {}", platform.display_name())
            };
            (title, detail, "composer")
        }
    }
}

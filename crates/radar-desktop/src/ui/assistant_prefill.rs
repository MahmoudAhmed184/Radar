use crate::actions::BridgeDispatchResult;
use crate::ui::inbox::format_relative_time;
use crate::ui::state::{AppState, ToastItem};
use chrono::Utc;
use radar_core::{
    AiStandingConsent, BridgeTarget, ClientMetrics, DesktopJob, DraftStatus, ExecutionMode,
    FreelancerPersona, GeminiRequest, PrefillCapability, PrefillFormLimits, PrefillRequest,
    ProposalDraft, Stage1Context, Stage1GateFailure, compute_prefill_numbers,
    evaluate_stage1_gates, generate_uuid_v4, generate_with_gemini, is_standing_consent_valid,
    lint_proposal_draft, normalize_custom_base_url, prefill_capability,
    render_prompt_with_examples_and_persona, standing_consent_base_url, standing_consent_model,
    standing_consent_provider_id, standing_consent_provider_label, truncate_utc_secs,
    validate_prefill_url,
};
use rune::{Direction, El, col, icon, row, spacer, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Callout, ControlSize, Dialog, Kit, Spinner,
};
use rune_theme_opencode::icons as ic;

/// Per-job in-flight lock state for `#33` **Prefill with Assistant**.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssistantPrefillStage {
    Generating,
    Prefilling,
}

impl AssistantPrefillStage {
    pub fn busy_label(self) -> &'static str {
        match self {
            Self::Generating => "Generating draft…",
            Self::Prefilling => "Prefilling browser…",
        }
    }

    pub fn reject_toast(self) -> &'static str {
        match self {
            Self::Generating => "Already generating a draft for this job…",
            Self::Prefilling => "Browser prefill already in progress for this job…",
        }
    }
}

/// Pending action paused behind the `#23` Stage 1 hard-gate confirmation dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AssistantHardGateAction {
    ReuseDraft {
        draft_id: i64,
        is_user_written: bool,
    },
    Generate {
        regenerate: bool,
        is_user_written: bool,
    },
}

/// Confirmation dialog state shown on confirmed `#23` Stage 1 hard-gate failures.
#[derive(Debug, Clone)]
pub struct AssistantHardGateDialog {
    pub job_id: i64,
    pub job_title: String,
    pub failures: Vec<Stage1GateFailure>,
    pub action: AssistantHardGateAction,
}

impl AssistantHardGateDialog {
    pub fn is_user_written(&self) -> bool {
        match self.action {
            AssistantHardGateAction::ReuseDraft {
                is_user_written, ..
            }
            | AssistantHardGateAction::Generate {
                is_user_written, ..
            } => is_user_written,
        }
    }

    pub fn confirm_label(&self) -> &'static str {
        match self.action {
            AssistantHardGateAction::ReuseDraft { .. } => "Prefill anyway",
            AssistantHardGateAction::Generate { .. } => "Generate anyway",
        }
    }
}

/// Preserved-draft failure banner shown in the Inbox detail pane when browser prefill fails
/// after a draft already exists or was just generated (`#33`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssistantPrefillFailure {
    pub job_id: i64,
    pub draft_id: i64,
    pub proposal_text: String,
    pub job_url: String,
    pub reason: String,
}

/// Captured metadata for one in-flight `#33` assistant generation call (zero automatic retries).
#[derive(Debug, Clone)]
pub(crate) struct AssistantGenMeta {
    pub job_id: i64,
    pub mode: ExecutionMode,
    pub provider: String,
    pub model_name: Option<String>,
    pub system_prompt_id: Option<i64>,
    pub prompt_template_id: Option<i64>,
    pub prompt_snapshot: String,
    pub persona_id: Option<String>,
    pub persona_name: Option<String>,
}

/// Async result pushed when the single `#33` assistant generation call resolves.
pub(crate) struct AssistantGenAsyncResult {
    pub meta: AssistantGenMeta,
    pub outcome: Result<String, String>,
}

/// Formats the provenance line for a saved draft (`"Draft from <persona_name> · <relative_time>"`).
pub fn format_draft_provenance(draft: &ProposalDraft, now_ms: i64) -> (String, Option<i64>) {
    let (rel_time, wake_at) = format_relative_time(draft.updated_at, now_ms);
    let persona_name = draft
        .persona_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let label = match (persona_name, draft.user_edited) {
        (Some(name), true) => format!("Draft from {name} (edited) · {rel_time}"),
        (Some(name), false) => format!("Draft from {name} · {rel_time}"),
        (None, true) => format!("Edited draft · {rel_time}"),
        (None, false) => format!("Saved draft · {rel_time}"),
    };
    (label, wake_at)
}

/// Selects the highest-priority non-blank saved draft for `job` matching
/// `DesktopStore::lookup_prefill_proposal` (`queued -> final -> draft`, `job_id` before
/// `(platform, external_job_id)` with `job_id IS NULL`, newest `updated_at DESC, id DESC`).
pub fn lookup_saved_draft_in_memory(
    drafts: &[ProposalDraft],
    job: &DesktopJob,
) -> Option<ProposalDraft> {
    let status_rank = |st: DraftStatus| match st {
        DraftStatus::Queued => Some(0_u8),
        DraftStatus::Final => Some(1_u8),
        DraftStatus::Draft => Some(2_u8),
        _ => None,
    };
    drafts
        .iter()
        .filter_map(|d| {
            let rank = status_rank(d.status)?;
            if d.draft_text.trim().is_empty() {
                return None;
            }
            let match_rank = if d.job_id == Some(job.id) {
                0_u8
            } else if d.job_id.is_none()
                && d.platform == job.job.platform
                && d.external_job_id.as_deref() == Some(job.job.external_id.as_str())
            {
                1_u8
            } else {
                return None;
            };
            Some(((rank, match_rank), d))
        })
        .min_by(|((ra, ma), da), ((rb, mb), db)| {
            ra.cmp(rb)
                .then_with(|| ma.cmp(mb))
                .then_with(|| db.updated_at.cmp(&da.updated_at))
                .then_with(|| db.id.cmp(&da.id))
        })
        .map(|(_, d)| d.clone())
}

/// Renders the compact `#33` draft provenance bar inside the Inbox detail pane when a saved
/// draft exists, a generation/prefill run is active, or a preserved-draft prefill failure occurred.
pub fn build_draft_provenance_bar(
    s: &AppState,
    job: &DesktopJob,
    now_ms: i64,
    k: &Kit,
) -> Option<(El, Option<i64>)> {
    let job_id = job.id;
    let saved_draft = s.lookup_existing_draft_for_job(job);
    let in_flight = s.assistant_in_flight.get(&job_id).copied();
    let prefill_err = s
        .assistant_prefill_error
        .as_ref()
        .filter(|e| e.job_id == job_id);

    if saved_draft.is_none() && in_flight.is_none() && prefill_err.is_none() {
        return None;
    }

    let mut next_wake: Option<i64> = None;
    let mut stack = col()
        .key("assistant-draft-section")
        .w_full()
        .min_w(0.0)
        .gap(8.0);

    if saved_draft.is_some() || in_flight.is_some() {
        let mut bar = row()
            .key("assistant-provenance-bar")
            .w_full()
            .min_w(0.0)
            .px(12.0)
            .py(8.0)
            .gap(8.0)
            .center_y()
            .flex_wrap()
            .radius(k.radius.lg)
            .fill(k.c.layer_01)
            .border(0.5, k.c.border_muted);

        if let Some(stage) = in_flight {
            bar = bar.child(
                row()
                    .key("assistant-busy-indicator")
                    .gap(6.0)
                    .center_y()
                    .child(Spinner::new().size(12.0).color(k.c.text_muted).build(k))
                    .child(
                        text(stage.busy_label())
                            .font(k.ty.small_medium)
                            .color(k.c.text_base)
                            .single_line(),
                    ),
            );
        } else if let Some(ref draft) = saved_draft {
            let (prov, wake_at) = format_draft_provenance(draft, now_ms);
            next_wake = wake_at;
            bar = bar
                .child(icon(&ic::PROMPT, 13.0).color(k.c.icon_muted).a11y_hidden())
                .child(
                    text(prov)
                        .key("assistant-draft-provenance")
                        .font(k.ty.small)
                        .color(k.c.text_muted)
                        .dir(Direction::Auto)
                        .single_line(),
                );
        }

        bar = bar.child(spacer());

        if let Some(ref draft) = saved_draft {
            let draft_busy = in_flight.is_some();
            bar = bar
                .child(
                    Button::new("Regenerate")
                        .icon(&ic::REFRESH)
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .disabled(draft_busy)
                        .on_press(move |st: &mut AppState| {
                            st.trigger_prefill_with_assistant(job_id, true);
                        })
                        .build(k)
                        .key("assistant-regenerate-btn"),
                )
                .child(
                    Button::new("Prefill with Assistant")
                        .icon(&ic::CIRCLE_CHECK)
                        .variant(ButtonVariant::Neutral)
                        .control_size(ControlSize::Small)
                        .disabled(draft_busy || !prefill_capability(job.job.platform).is_enabled())
                        .on_press(move |st: &mut AppState| {
                            st.trigger_prefill_with_assistant(job_id, false);
                        })
                        .build(k)
                        .key("assistant-reuse-prefill-btn"),
                );
            let _ = draft;
        }
        stack = stack.child(bar);
    }

    if let Some(err) = prefill_err {
        let draft_id = err.draft_id;
        let copy_body = err.proposal_text.clone();
        let copy_url = err.job_url.clone();
        let err_callout = Callout::danger()
            .role("alert")
            .title("Browser prefill failed — draft kept saved")
            .child(
                col()
                    .w_full()
                    .gap(8.0)
                    .child(
                        text(err.reason.clone())
                            .font(k.ty.small)
                            .color(k.c.danger.fg)
                            .w_full()
                            .wrap(),
                    )
                    .child(
                        row()
                            .w_full()
                            .gap(6.0)
                            .center_y()
                            .flex_wrap()
                            .child(
                                Button::new("Retry prefill")
                                    .icon(&ic::REFRESH)
                                    .variant(ButtonVariant::Neutral)
                                    .control_size(ControlSize::Small)
                                    .disabled(in_flight.is_some())
                                    .on_press(move |st: &mut AppState| {
                                        st.retry_assistant_prefill(job_id, draft_id);
                                    })
                                    .build(k)
                                    .key("assistant-retry-prefill-btn"),
                            )
                            .child(
                                Button::new("Copy & Open")
                                    .icon(&ic::COPY)
                                    .variant(ButtonVariant::Ghost)
                                    .control_size(ControlSize::Small)
                                    .on_press(move |st: &mut AppState| {
                                        st.copy_and_open_fallback(&copy_body, &copy_url);
                                    })
                                    .build(k)
                                    .key("assistant-copy-open-btn"),
                            ),
                    ),
            )
            .build(k)
            .key("assistant-prefill-error");
        stack = stack.child(err_callout);
    }

    Some((stack, next_wake))
}

/// Confirmation alert dialog shown whenever a `#23` Stage 1 hard gate fails before `#33`
/// generates or reuses a draft. **Cancel** is placed first so Rune's modal stack gives it
/// default initial focus (`Enter` cancels safely with zero LLM calls).
pub fn build_hard_gate_dialog(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    let Some(ref dlg) = s.assistant_hard_gate_dialog else {
        return;
    };
    let confirm_label = dlg.confirm_label();
    let is_user_written = dlg.is_user_written();
    let mut body = col().w_full().gap(10.0).child(
        text(format!(
            "\"{}\" failed {} hard gate check(s). Standing consent does not bypass hard gates.",
            dlg.job_title,
            dlg.failures.len()
        ))
        .font(k.ty.ui)
        .color(k.c.text_muted)
        .w_full()
        .wrap()
        .dir(Direction::Auto),
    );

    let mut reasons = col().key("assistant-hard-gate-reasons").w_full().gap(6.0);
    for (idx, failure) in dlg.failures.iter().enumerate() {
        reasons = reasons.child(
            row()
                .key(format!("assistant-hard-gate-reason-{idx}"))
                .w_full()
                .gap(6.0)
                .center_y()
                .child(Badge::new("Gate").variant(BadgeVariant::Danger).build(k))
                .child(
                    text(failure.summary())
                        .font(k.ty.small)
                        .color(k.c.text_base)
                        .grow(1.0)
                        .min_w(0.0)
                        .wrap(),
                ),
        );
    }
    body = body.child(reasons);

    if is_user_written {
        body = body.child(
            Callout::warning()
                .title("User-written draft override")
                .description(
                    "This draft contains manual edits. Proceeding overrides the failed hard gates for this single action only.",
                )
                .build(k)
                .key("assistant-hard-gate-user-draft-warning"),
        );
    } else {
        body = body.child(
            text(
                "Proceeding overrides these failed gates for this single call only and leaves your rules unchanged.",
            )
            .font(k.ty.small)
            .color(k.c.text_faint)
            .w_full()
            .wrap(),
        );
    }

    // Cancel MUST be the first focusable control in the dialog so it receives initial focus.
    let footer = row()
        .w_full()
        .gap(8.0)
        .child(spacer())
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Contrast)
                .on_press(|st: &mut AppState| st.cancel_assistant_hard_gate_dialog())
                .build(k)
                .default_button()
                .key("assistant-hard-gate-cancel"),
        )
        .child(
            Button::new(confirm_label)
                .variant(ButtonVariant::Neutral)
                .on_press(|st: &mut AppState| st.confirm_assistant_hard_gate_override())
                .build(k)
                .key("assistant-hard-gate-confirm"),
        );

    Dialog::alert("assistant-hard-gate-dialog", "Hard gate check failed")
        .open(true)
        .close_button(false)
        .width(480.0)
        .fit()
        .body_padded(true)
        .on_close(|st: &mut AppState| st.cancel_assistant_hard_gate_dialog())
        .child(body)
        .footer(footer)
        .build(k, layer);
}

impl AppState {
    /// Returns the active `(provider_id, model, key_revision, base_url)` tuple for `#33`.
    pub fn active_standing_consent_binding(&self) -> (String, String, u64, Option<String>) {
        let provider = standing_consent_provider_id(&self.ai_settings);
        let model = standing_consent_model(&self.ai_settings);
        let key_revision = self.secrets.provider_key_revision(&provider);
        let base_url = standing_consent_base_url(&self.ai_settings);
        (provider, model, key_revision, base_url)
    }

    /// Returns a human-readable disclosure label for the active provider.
    pub fn active_standing_consent_provider_label(&self) -> String {
        standing_consent_provider_label(&self.ai_settings)
    }

    /// Checks whether persisted standing consent matches the exact active configuration.
    pub fn is_active_standing_consent_valid(&self) -> bool {
        let (provider, model, key_rev, base_url) = self.active_standing_consent_binding();
        is_standing_consent_valid(
            &self.standing_consent,
            &provider,
            &model,
            key_rev,
            base_url.as_deref(),
        )
    }

    /// Clears persisted and in-memory standing consent; returns `true` if it had been enabled.
    pub(crate) fn clear_standing_consent_internal(&mut self) -> bool {
        let was_enabled = self.standing_consent.enabled;
        if let Some(engine) = &self.engine {
            let _ = engine.store.clear_ai_standing_consent();
        }
        self.standing_consent = AiStandingConsent::cleared();
        was_enabled
    }

    /// Clears stale standing consent if any bound field drifted (e.g. external key revision bump).
    pub(crate) fn invalidate_standing_consent_if_stale(&mut self) -> bool {
        if self.standing_consent.enabled && !self.is_active_standing_consent_valid() {
            return self.clear_standing_consent_internal();
        }
        false
    }

    pub fn enable_standing_consent_now(&mut self) {
        let (provider, model, key_rev, base_url) = self.active_standing_consent_binding();
        let now = self
            .engine
            .as_ref()
            .map(|e| e.now_utc())
            .unwrap_or_else(Utc::now);
        if let Some(engine) = &self.engine {
            match engine.store.enable_ai_standing_consent(
                &provider,
                &model,
                key_rev,
                base_url.as_deref(),
                now,
            ) {
                Ok(saved) => self.standing_consent = saved,
                Err(err) => {
                    self.push_toast(format!("Failed to enable standing consent: {err}"), None);
                    return;
                }
            }
        } else {
            self.standing_consent = AiStandingConsent {
                enabled: true,
                provider: provider.clone(),
                model: model.clone(),
                key_revision: key_rev,
                base_url: base_url.clone(),
                accepted_at: Some(truncate_utc_secs(now)),
            };
        }
        self.push_toast(
            format!(
                "Standing consent enabled for {} · {model}",
                self.active_standing_consent_provider_label()
            ),
            None,
        );
    }

    pub fn withdraw_standing_consent_now(&mut self) {
        self.clear_standing_consent_internal();
        self.push_toast("Standing consent withdrawn", None);
    }

    pub fn toggle_standing_consent(&mut self) {
        if self.is_active_standing_consent_valid() {
            self.withdraw_standing_consent_now();
        } else {
            self.enable_standing_consent_now();
        }
    }

    /// Returns the active in-session `#31` persona override if still valid, else the default persona.
    pub fn active_assistant_persona(&self) -> Option<&FreelancerPersona> {
        self.active_persona_override_id
            .as_deref()
            .and_then(|id| self.personas.iter().find(|p| p.id == id))
            .or_else(|| self.default_persona())
    }

    pub(crate) fn reconcile_active_persona_override(&mut self) {
        if let Some(ref pid) = self.active_persona_override_id
            && !self.personas.iter().any(|p| p.id == *pid)
        {
            self.active_persona_override_id = None;
        }
    }

    /// Looks up an existing saved draft for `job` using `DesktopStore::lookup_prefill_proposal`
    /// (`PrefillProposalLookup::Draft` only — never treats a static template as a saved draft).
    pub fn lookup_existing_draft_for_job(&self, job: &DesktopJob) -> Option<ProposalDraft> {
        if let Some(engine) = &self.engine {
            match engine.store.lookup_prefill_proposal(job) {
                Ok(radar_storage::PrefillProposalLookup::Draft(d)) => Some(*d),
                _ => None,
            }
        } else {
            lookup_saved_draft_in_memory(&self.all_drafts, job)
        }
    }

    fn evaluate_stage1_for_assistant(&self, job: &DesktopJob) -> radar_core::Stage1Result {
        let now = self
            .engine
            .as_ref()
            .map(|e| e.now_utc())
            .unwrap_or_else(Utc::now);
        let metrics = job
            .job
            .client_metrics_json
            .as_deref()
            .and_then(ClientMetrics::from_json_str);
        evaluate_stage1_gates(
            &job.job,
            metrics.as_ref(),
            &self.freelancer_profile,
            &self.apply_policy,
            &Stage1Context {
                now,
                platform_enabled: self.is_platform_enabled(job.job.platform),
                sync_state: self.proposal_sync_states.get(&job.job.platform),
                cairo_day_actions_count: 0,
                last_action_at: None,
                // Do not block manual one-click actions on unset account quota readbacks;
                // three-state toggles on client metrics and budget still apply strictly.
                enforce_account_guardrails: false,
            },
        )
    }

    /// Primary `#33` entry point triggered from the Prefill split button, provenance bar, or
    /// command palette.
    pub fn trigger_prefill_with_assistant(&mut self, job_id: i64, regenerate: bool) {
        self.execute_prefill_with_assistant(job_id, regenerate, false);
    }

    pub fn cancel_assistant_hard_gate_dialog(&mut self) {
        self.assistant_hard_gate_dialog = None;
    }

    pub fn confirm_assistant_hard_gate_override(&mut self) {
        let Some(dlg) = self.assistant_hard_gate_dialog.take() else {
            return;
        };
        match dlg.action {
            AssistantHardGateAction::ReuseDraft { draft_id, .. } => {
                let Some(job) = self.jobs.iter().find(|j| j.id == dlg.job_id).cloned() else {
                    return;
                };
                let Some(draft) = self.all_drafts.iter().find(|d| d.id == draft_id).cloned() else {
                    return;
                };
                self.dispatch_saved_draft_prefill(&job, &draft);
            }
            AssistantHardGateAction::Generate { regenerate, .. } => {
                // One-call override only: never modifies global hard-gate policy.
                self.execute_prefill_with_assistant(dlg.job_id, regenerate, true);
            }
        }
    }

    /// Retries browser prefill for a preserved saved draft with ZERO LLM calls (`#33`).
    pub fn retry_assistant_prefill(&mut self, job_id: i64, draft_id: i64) {
        if let Some(stage) = self.assistant_in_flight.get(&job_id).copied() {
            self.push_toast(stage.reject_toast(), None);
            return;
        }
        let Some(job) = self.jobs.iter().find(|j| j.id == job_id).cloned() else {
            return;
        };
        let Some(draft) = self.all_drafts.iter().find(|d| d.id == draft_id).cloned() else {
            self.push_toast("Saved draft is no longer available.", None);
            return;
        };
        if let PrefillCapability::Disabled { reason } = prefill_capability(job.job.platform) {
            self.push_unsupported_prefill_toast(&job, Some(&draft.draft_text), reason);
            return;
        }
        self.assistant_prefill_error = None;
        self.dispatch_saved_draft_prefill(&job, &draft);
    }

    fn push_unsupported_prefill_toast(
        &mut self,
        job: &DesktopJob,
        fallback_text: Option<&str>,
        reason: &str,
    ) {
        let copy_text = fallback_text
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| {
                if let Some(engine) = &self.engine {
                    engine
                        .store
                        .resolve_default_template_for_job(
                            job.job.platform,
                            job.job.category.as_deref(),
                        )
                        .ok()
                        .flatten()
                        .map(|r| r.template.body)
                } else {
                    crate::ui::prefill::resolve_template_in_memory(
                        &self.default_templates,
                        job.job.platform,
                        job.job.category.as_deref(),
                    )
                    .map(|r| r.template.body)
                }
            });
        let valid_url = validate_prefill_url(job.job.platform, &job.job.url)
            .ok()
            .or_else(|| crate::actions::validate_external_url(&job.job.url).ok());
        let copy_and_open = match (copy_text, valid_url) {
            (Some(body), Some(url)) => Some((body, url)),
            _ => None,
        };
        self.push_toast_item(ToastItem {
            message: format!("{reason} Use Copy & Open to apply manually."),
            undo_job_id: None,
            undo_proposal_id: None,
            persistent: true,
            copy_and_open,
            open_templates_tab: false,
        });
    }

    fn execute_prefill_with_assistant(
        &mut self,
        job_id: i64,
        regenerate: bool,
        skip_hard_gate_override: bool,
    ) {
        // 0. Per-job in-flight lock rejects concurrent triggers immediately.
        if let Some(stage) = self.assistant_in_flight.get(&job_id).copied() {
            self.push_toast(stage.reject_toast(), None);
            return;
        }
        let Some(job) = self.jobs.iter().find(|j| j.id == job_id).cloned() else {
            return;
        };

        // 1. Platform capability check (`#14`/`#19`).
        if let PrefillCapability::Disabled { reason } = prefill_capability(job.job.platform) {
            let existing_text = self
                .lookup_existing_draft_for_job(&job)
                .map(|d| d.draft_text);
            self.push_unsupported_prefill_toast(&job, existing_text.as_deref(), reason);
            return;
        }

        // 2. Existing saved draft reuse (zero LLM calls when Regenerate was not requested).
        let existing_draft = self.lookup_existing_draft_for_job(&job);
        if !regenerate && let Some(draft) = existing_draft {
            if !skip_hard_gate_override {
                let stage1 = self.evaluate_stage1_for_assistant(&job);
                if !stage1.passed {
                    self.assistant_hard_gate_dialog = Some(AssistantHardGateDialog {
                        job_id: job.id,
                        job_title: job.job.title.clone(),
                        failures: stage1.failures,
                        action: AssistantHardGateAction::ReuseDraft {
                            draft_id: draft.id,
                            is_user_written: draft.user_edited,
                        },
                    });
                    return;
                }
            }
            self.dispatch_saved_draft_prefill(&job, &draft);
            return;
        }

        // 3. No saved draft (or explicit Regenerate): evaluate `#23` Stage 1 hard gates first.
        let existing_user_written = existing_draft.as_ref().is_some_and(|d| d.user_edited);
        if !skip_hard_gate_override {
            let stage1 = self.evaluate_stage1_for_assistant(&job);
            if !stage1.passed {
                self.assistant_hard_gate_dialog = Some(AssistantHardGateDialog {
                    job_id: job.id,
                    job_title: job.job.title.clone(),
                    failures: stage1.failures,
                    action: AssistantHardGateAction::Generate {
                        regenerate,
                        is_user_written: regenerate && existing_user_written,
                    },
                });
                return;
            }
        }

        // Require valid standing consent even on explicit Regenerate; else open Propose composer
        // explaining why preview is required.
        let was_enabled_but_stale = self.invalidate_standing_consent_if_stale();
        if !self.is_active_standing_consent_valid() {
            let reason = if was_enabled_but_stale {
                "Standing consent was cleared because your provider, model, API key, or custom base URL changed. Review the prompt before generating."
            } else {
                "Standing consent is turned off — preview the prompt here before generating, or enable Standing consent in Settings → Drafting."
            };
            self.open_composer_for_job(job.id);
            if let Some(comp) = self.composer.as_mut() {
                comp.preview_required_reason = Some(reason.to_string());
            }
            return;
        }

        // 4. Acquire lock and run EXACTLY ONE AI generation call (zero automatic retries).
        self.start_assistant_generation(&job);
    }
}

struct AssistantPromptInputs {
    system_prompt_id: Option<i64>,
    prompt_template_id: Option<i64>,
    system_prompt: String,
    user_prompt: String,
    bridge_prompt: String,
    persona_id: Option<String>,
    persona_name: Option<String>,
}

impl AppState {
    fn build_assistant_prompt_inputs(&self, job: &DesktopJob) -> AssistantPromptInputs {
        let sys = self
            .system_prompts
            .iter()
            .find(|p| p.is_default)
            .or_else(|| self.system_prompts.first());
        let sys_id = sys.map(|p| p.id);
        let sys_text = sys.map(|p| p.prompt_text.as_str()).unwrap_or("");
        let tpl = self
            .last_used_template_id
            .and_then(|tid| self.prompt_templates.iter().find(|t| t.id == tid))
            .or_else(|| self.prompt_templates.first());
        let tpl_id = tpl.map(|t| t.id);
        let tpl_body = tpl
            .map(|t| t.body.as_str())
            .unwrap_or("{title}\n\n{description}");
        let persona = self.active_assistant_persona();
        let persona_id = persona.map(|p| p.id.clone());
        let persona_name = persona.map(|p| p.name.clone());
        let rendered =
            render_prompt_with_examples_and_persona(sys_text, tpl_body, &job.job, &[], persona);
        let bridge_prompt = radar_core::build_bridge_prompt(&rendered).text;
        AssistantPromptInputs {
            system_prompt_id: sys_id,
            prompt_template_id: tpl_id,
            system_prompt: rendered.system,
            user_prompt: rendered.user,
            bridge_prompt,
            persona_id,
            persona_name,
        }
    }

    fn start_assistant_generation(&mut self, job: &DesktopJob) {
        let job_id = job.id;
        let mode = match self.ai_settings.default_execution_mode {
            ExecutionMode::DirectApi => ExecutionMode::DirectApi,
            ExecutionMode::WebBridge | ExecutionMode::Prefill => ExecutionMode::WebBridge,
        };
        let inputs = self.build_assistant_prompt_inputs(job);

        if mode == ExecutionMode::DirectApi {
            let api_key = match self.secrets.read_gemini_api_key().ok().flatten() {
                Some(k) if !k.trim().is_empty() => k,
                _ => {
                    self.push_toast(
                        "Gemini API key is missing. Add it in Settings → Drafting.",
                        None,
                    );
                    return;
                }
            };
            let Some(transport) = self.ai_http_transport.clone() else {
                self.push_toast("Direct Gemini transport is unavailable.", None);
                return;
            };
            let Some(rt) = self.tokio_handle.clone() else {
                self.push_toast("Async runtime is unavailable for Direct Gemini.", None);
                return;
            };
            let model_id = standing_consent_model(&self.ai_settings);
            let mut req = GeminiRequest::new(
                api_key,
                &model_id,
                inputs.system_prompt,
                inputs.user_prompt.clone(),
            );
            req.base_url = normalize_custom_base_url(self.ai_settings.gemini_base_url.as_deref());
            req.thinking_level = Some(self.ai_settings.gemini_thinking_level);
            req.temperature = self.ai_settings.gemini_temperature;
            req.max_output_tokens = self.ai_settings.gemini_max_output_tokens;

            let meta = AssistantGenMeta {
                job_id,
                mode: ExecutionMode::DirectApi,
                provider: radar_core::STANDING_CONSENT_GEMINI_PROVIDER.to_string(),
                model_name: Some(model_id),
                system_prompt_id: inputs.system_prompt_id,
                prompt_template_id: inputs.prompt_template_id,
                prompt_snapshot: inputs.user_prompt,
                persona_id: inputs.persona_id,
                persona_name: inputs.persona_name,
            };

            self.assistant_prefill_error = None;
            self.assistant_in_flight
                .insert(job_id, AssistantPrefillStage::Generating);
            let slot = self.assistant_async_results.clone();
            let eng_opt = self.engine.clone();
            self.push_toast("Generating draft with Assistant…", None);
            // Exactly ONE call; zero automatic retries.
            rt.spawn(async move {
                let outcome = generate_with_gemini(transport.as_ref(), &req)
                    .await
                    .map(|r| r.output)
                    .map_err(|e| e.to_string());
                if let Ok(mut q) = slot.lock() {
                    q.push(AssistantGenAsyncResult { meta, outcome });
                }
                if let Some(eng) = eng_opt {
                    eng.notify_ui();
                }
            });
            return;
        }

        // WebBridge mode.
        let target: BridgeTarget = self.ai_settings.default_bridge_target;
        let auto_click = self.ai_settings.auto_click_generate;
        let req_id = generate_uuid_v4();
        let bridge_prompt = inputs.bridge_prompt;
        let meta = AssistantGenMeta {
            job_id,
            mode: ExecutionMode::WebBridge,
            provider: target.as_str().to_string(),
            model_name: None,
            system_prompt_id: inputs.system_prompt_id,
            prompt_template_id: inputs.prompt_template_id,
            prompt_snapshot: bridge_prompt.clone(),
            persona_id: inputs.persona_id,
            persona_name: inputs.persona_name,
        };

        if let (Some(srv), Some(rt)) = (self.bridge_server.clone(), self.tokio_handle.clone()) {
            self.assistant_prefill_error = None;
            self.assistant_in_flight
                .insert(job_id, AssistantPrefillStage::Generating);
            let slot = self.assistant_async_results.clone();
            let eng_opt = self.engine.clone();
            self.push_toast(
                format!("Generating draft via {}…", target.display_name()),
                None,
            );
            // Single bridge call; zero automatic retries.
            rt.spawn(async move {
                let result = if srv.is_connected() {
                    srv.dispatch_ai_generate_async(
                        &req_id,
                        target,
                        &bridge_prompt,
                        auto_click,
                        false,
                    )
                    .await
                } else {
                    let (connected, launched_tab) = srv
                        .ensure_connected_or_launch(target.fresh_chat_url())
                        .await;
                    if connected {
                        srv.dispatch_ai_generate_async(
                            &req_id,
                            target,
                            &bridge_prompt,
                            auto_click,
                            launched_tab,
                        )
                        .await
                    } else {
                        BridgeDispatchResult::Offline
                    }
                };
                let outcome = bridge_result_to_text(result);
                if let Ok(mut q) = slot.lock() {
                    q.push(AssistantGenAsyncResult { meta, outcome });
                }
                if let Some(eng) = eng_opt {
                    eng.notify_ui();
                }
            });
            return;
        }

        if let Some(port) = self.bridge_dispatch.clone() {
            self.assistant_prefill_error = None;
            self.assistant_in_flight
                .insert(job_id, AssistantPrefillStage::Generating);
            if let Some(rt) = self.tokio_handle.clone() {
                let slot = self.assistant_async_results.clone();
                let eng_opt = self.engine.clone();
                self.push_toast(
                    format!("Generating draft via {}…", target.display_name()),
                    None,
                );
                rt.spawn_blocking(move || {
                    let res =
                        port.dispatch_ai_generate(&req_id, target, &bridge_prompt, auto_click);
                    let outcome = bridge_result_to_text(res);
                    if let Ok(mut q) = slot.lock() {
                        q.push(AssistantGenAsyncResult { meta, outcome });
                    }
                    if let Some(eng) = eng_opt {
                        eng.notify_ui();
                    }
                });
            } else {
                let res = port.dispatch_ai_generate(&req_id, target, &bridge_prompt, auto_click);
                let outcome = bridge_result_to_text(res);
                self.finish_assistant_generation(meta, outcome);
            }
            return;
        }

        self.push_toast(
            "Browser bridge is unavailable. Connect Radar Companion in Settings → Drafting.",
            None,
        );
    }

    pub fn drain_assistant_async_results(&mut self) -> bool {
        let batch: Vec<AssistantGenAsyncResult> = self
            .assistant_async_results
            .lock()
            .ok()
            .map(|mut q| std::mem::take(&mut *q))
            .unwrap_or_default();
        if batch.is_empty() {
            return false;
        }
        for item in batch {
            self.finish_assistant_generation(item.meta, item.outcome);
        }
        true
    }

    fn finish_assistant_generation(
        &mut self,
        meta: AssistantGenMeta,
        outcome: Result<String, String>,
    ) {
        let text = match outcome {
            Ok(raw) if !raw.trim().is_empty() => raw,
            Ok(_) => {
                // Release lock on empty output; zero retries.
                self.assistant_in_flight.remove(&meta.job_id);
                self.push_toast("Assistant returned an empty draft (no retry).", None);
                return;
            }
            Err(err) => {
                // Release lock on error; zero retries.
                self.assistant_in_flight.remove(&meta.job_id);
                self.push_toast(format!("Assistant generation failed: {err}"), None);
                return;
            }
        };

        let Some(job) = self.jobs.iter().find(|j| j.id == meta.job_id).cloned() else {
            self.assistant_in_flight.remove(&meta.job_id);
            self.push_toast("Job is no longer in local archive.", None);
            return;
        };

        let now = truncate_utc_secs(
            self.engine
                .as_ref()
                .map(|e| e.now_utc())
                .unwrap_or_else(Utc::now),
        );
        let computed = compute_prefill_numbers(
            &job.job,
            self.prefill_settings,
            PrefillFormLimits::default(),
        );
        let linter_flags: Vec<String> = lint_proposal_draft(&text)
            .into_iter()
            .map(|f| f.as_str().to_string())
            .collect();

        let draft = ProposalDraft {
            id: 0,
            job_id: Some(job.id),
            platform: job.job.platform,
            external_job_id: Some(job.job.external_id.clone()),
            system_prompt_id: meta.system_prompt_id,
            template_id: None,
            prompt_template_id: meta.prompt_template_id,
            draft_text: text,
            model_name: meta.model_name,
            execution_mode: Some(meta.mode),
            provider: Some(meta.provider),
            prompt_snapshot: Some(meta.prompt_snapshot),
            suggested_bid: computed.bid_usd.map(|v| v as f64),
            suggested_days: computed.delivery_days,
            currency: job.job.currency.clone().or_else(|| Some("USD".into())),
            request_id: None,
            error_reason: None,
            expires_at: None,
            user_edited: false,
            style_example_ids: Vec::new(),
            linter_flags,
            persona_id: meta.persona_id,
            persona_name: meta.persona_name,
            status: DraftStatus::Draft,
            created_at: now,
            updated_at: now,
        };

        let saved = if let Some(engine) = &self.engine {
            match engine.store.create_draft(&draft) {
                Ok(created) => {
                    if let Ok(list) = engine.store.list_drafts() {
                        self.all_drafts = list;
                    }
                    created
                }
                Err(err) => {
                    self.assistant_in_flight.remove(&meta.job_id);
                    self.push_toast(format!("Failed to save generated draft: {err}"), None);
                    return;
                }
            }
        } else {
            let next_id = self.all_drafts.iter().map(|d| d.id).max().unwrap_or(0) + 1;
            let mut created = draft;
            created.id = next_id;
            self.all_drafts.insert(0, created.clone());
            created
        };

        // Transition lock to Prefilling and hand off to `#14`/`#19` browser prefill with `#32` numbers.
        self.dispatch_saved_draft_prefill(&job, &saved);
    }

    fn dispatch_saved_draft_prefill(&mut self, job: &DesktopJob, draft: &ProposalDraft) {
        let now = self
            .engine
            .as_ref()
            .map(|e| e.now_utc())
            .unwrap_or_else(Utc::now);
        let request_id = generate_uuid_v4();
        let req = match PrefillRequest::build(
            &job.job,
            &draft.draft_text,
            self.prefill_settings,
            PrefillFormLimits::default(),
            now,
            request_id,
        ) {
            Ok(r) => r,
            Err(err) => {
                self.assistant_in_flight.remove(&job.id);
                let reason = err.to_string();
                self.assistant_prefill_error = Some(AssistantPrefillFailure {
                    job_id: job.id,
                    draft_id: draft.id,
                    proposal_text: draft.draft_text.clone(),
                    job_url: job.job.url.clone(),
                    reason: reason.clone(),
                });
                self.push_toast_item(ToastItem {
                    message: format!("Draft saved, prefill failed: {reason}"),
                    undo_job_id: None,
                    undo_proposal_id: None,
                    persistent: true,
                    copy_and_open: Some((draft.draft_text.clone(), job.job.url.clone())),
                    open_templates_tab: false,
                });
                return;
            }
        };

        // Keep per-job lock held across prefill dispatch; `handle_prefill_outcome_ctx` releases it
        // on every outcome (success, partial, disconnected, expired, rejected).
        self.assistant_prefill_error = None;
        self.assistant_in_flight
            .insert(job.id, AssistantPrefillStage::Prefilling);
        self.dispatch_prefill_request(
            req,
            Some(job.id),
            Some(draft.id),
            true,
            "Prefilling browser with Assistant draft…",
        );
    }
}

fn bridge_result_to_text(res: BridgeDispatchResult) -> Result<String, String> {
    match res {
        BridgeDispatchResult::Completed { output, .. } => Ok(output),
        BridgeDispatchResult::Offline => Err("Radar Companion extension is offline.".to_string()),
        BridgeDispatchResult::Expired => Err("Browser bridge request expired.".to_string()),
        BridgeDispatchResult::PermissionRequired { provider } => Err(format!(
            "Grant {} host access in the Radar Companion popup.",
            provider.display_name()
        )),
        BridgeDispatchResult::SelectorFailed { reason, .. }
        | BridgeDispatchResult::Failed { reason, .. } => Err(reason),
        BridgeDispatchResult::Injected { .. } | BridgeDispatchResult::Clicked { .. } => {
            Err("Extension did not return completed assistant text.".to_string())
        }
    }
}

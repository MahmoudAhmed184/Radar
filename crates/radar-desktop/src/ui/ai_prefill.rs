use crate::actions::AutofillDispatchOutcome;
use crate::ai_pipeline::{
    AiPrefillAutoSubmitContext, AiPrefillDraftMeta, AiPrefillPipelineEvent, AiPrefillPipelineInput,
    AiPrefillPipelineOutcome, render_job_prompt_parts, run_ai_prefill_pipeline,
};
pub use crate::ai_pipeline::{AiPrefillStage, map_bridge_draft_outcome};
use crate::ui::state::{AppState, PendingGeminiPrivacyAction, ToastItem};
use chrono::Utc;
use radar_core::{
    ExecutionMode, ProposalDraft, ProposalRecord, normalize_custom_base_url,
    select_scoring_style_examples, validate_prefill_url,
};
use std::sync::Arc;

fn push_ai_prefill_failure_toast(
    state: &mut AppState,
    message: String,
    job_id: i64,
    draft_id: Option<i64>,
    copy_and_open: Option<(String, String)>,
) {
    state.push_toast_item(ToastItem {
        message,
        undo_job_id: None,
        undo_proposal_id: None,
        persistent: true,
        copy_and_open,
        open_templates_tab: false,
        coverage_warning_platform: None,
        open_composer_for_job: Some((job_id, draft_id)),
    });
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

        // Validate destination URL before prompting for Gemini privacy or spending any AI call.
        if let Err(err) = validate_prefill_url(job.job.platform, &job.job.url) {
            push_ai_prefill_failure_toast(self, err.to_string(), job_id, None, None);
            return;
        }

        let resolved = self.resolve_apply_settings_for_job(&job);
        let drafting_cfg = self.ai_settings.drafting.clone();
        let mode = drafting_cfg.normalized_mode();
        let target = drafting_cfg.bridge_target;
        let gemini_key = self
            .secrets
            .read_gemini_api_key()
            .ok()
            .flatten()
            .filter(|k| !k.trim().is_empty());

        if mode == ExecutionMode::DirectApi {
            if !self.ai_settings.gemini_privacy_confirmed {
                self.pending_gemini_privacy_action =
                    Some(PendingGeminiPrivacyAction::AiPrefill(job_id));
                self.gemini_privacy_dialog_open = true;
                return;
            }
            if gemini_key.is_none() {
                push_ai_prefill_failure_toast(
                    self,
                    "Gemini API key is missing. Add it in Settings → Providers.".to_string(),
                    job_id,
                    None,
                    None,
                );
                return;
            }
            if self.ai_http_transport.is_none() {
                push_ai_prefill_failure_toast(
                    self,
                    "Direct Gemini transport unavailable.".to_string(),
                    job_id,
                    None,
                    None,
                );
                return;
            }
        } else if self.bridge_server.is_some() && !self.ai_settings.bridge_enabled {
            push_ai_prefill_failure_toast(
                self,
                "Browser bridge is disabled in Settings → Bridge.".to_string(),
                job_id,
                None,
                None,
            );
            return;
        } else if self.bridge_server.is_none() && self.bridge_dispatch.is_none() {
            push_ai_prefill_failure_toast(
                self,
                "Radar Companion is offline — connect the extension or open in Composer."
                    .to_string(),
                job_id,
                None,
                None,
            );
            return;
        }

        // Snapshot winning Apply Rules stack and rendered prompt once at trigger time.
        let persona = resolved.persona.as_ref().map(|r| &r.value);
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
        let examples: Vec<&ProposalRecord> = style_example_ids
            .iter()
            .filter_map(|id| self.sent_applications.iter().find(|p| p.id == *id))
            .take(style_limit)
            .collect();
        let rendered = render_job_prompt_parts(
            sys_text,
            tpl_body,
            &job.job,
            &examples,
            persona.or_else(|| self.default_persona()),
            self.tuning.bridge_prompt_max_chars as usize,
        );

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
            pricing: resolved.pricing_config(),
        };

        let now_eval = self
            .engine
            .as_ref()
            .map(|e| e.now_utc())
            .unwrap_or_else(Utc::now);
        let auto_submit = auto_submit_trigger.and_then(|trigger| {
            (self.apply_policy.auto_submit_mode != radar_core::AutoSubmitMode::Off
                && resolved.auto_submit.value)
                .then(|| AiPrefillAutoSubmitContext {
                    trigger,
                    resolved: resolved.clone(),
                    is_applied: job.is_applied,
                    policy: self.apply_policy.clone(),
                    profile: self.freelancer_profile.clone(),
                    platform_auto_submit_enabled: self
                        .is_platform_auto_submit_enabled(job.job.platform),
                    cached_score: self.apply_decisions.get(&job.id).and_then(|d| d.score),
                    sync_state: self.proposal_sync_states.get(&job.job.platform).cloned(),
                    cairo_day_actions_count: self
                        .engine
                        .as_ref()
                        .and_then(|e| {
                            e.store
                                .count_cairo_day_actions(job.job.platform, now_eval)
                                .ok()
                        })
                        .unwrap_or(0),
                })
        });

        // Mark read immediately after all confirmation/pre-flight gates pass; never touch is_applied.
        if let Some(engine) = &self.engine {
            let _ = engine.store.set_job_read(job.id, true);
        }
        self.sync_local_job_read(job.id, true);
        self.refresh_unread_count();

        let initial_stage = if matches!(mode, ExecutionMode::WebBridge | ExecutionMode::Prefill)
            && self
                .bridge_server
                .as_ref()
                .is_some_and(|s| s.ai_bridge_busy())
        {
            AiPrefillStage::Queued { seq }
        } else {
            AiPrefillStage::Generating { seq }
        };
        self.ai_prefill_in_flight.insert(job_id, initial_stage);

        let input = AiPrefillPipelineInput {
            meta,
            job: job.job.clone(),
            rendered,
            drafting_cfg,
            estimate_cfg: self.ai_settings.estimates.clone(),
            gemini_privacy_confirmed: self.ai_settings.gemini_privacy_confirmed,
            gemini_api_key: gemini_key,
            gemini_base_url: normalize_custom_base_url(self.ai_settings.gemini_base_url.as_deref()),
            gemini_timeout: std::time::Duration::from_secs(self.tuning.gemini_http_timeout_secs),
            bridge_enabled: self.ai_settings.bridge_enabled,
            auto_click_generate: self.ai_settings.auto_click_generate,
            close_cold_launched_tab: self.ai_settings.close_cold_launched_tab,
            proposal_auto_sync_enabled: self.ai_settings.proposal_auto_sync_enabled,
            proposal_post_prefill_delay_secs: self.ai_settings.proposal_post_prefill_delay_secs,
            proposal_linter_min_chars: self.tuning.proposal_linter_min_chars as usize,
            existing_saved_estimate: self.job_estimates.get(&job_id).cloned(),
            historical_stats: self.historical_duration_stats_for_job(&job.job),
            observed_prices: self.observed_platform_price_stats_for_job(&job.job),
            form_limits_cache: self.form_limits_cache.clone(),
            store: self.engine.as_ref().map(|e| e.store.clone()),
            engine: self.engine.clone(),
            ai_http_transport: self.ai_http_transport.clone(),
            bridge_server: self.bridge_server.clone(),
            bridge_dispatch: self.bridge_dispatch.clone(),
            prefill_transport: self.prefill_transport.clone(),
            auth_fetch_port: self.auth_fetch_port.clone(),
            proposal_sync_trigger: self.proposal_sync_trigger.clone(),
            auto_submit,
            now_override: self.engine.is_none().then(Utc::now),
        };

        let Some(rt) = self.tokio_handle.clone() else {
            // Synchronous fallback for headless/in-memory unit tests without a Tokio handle.
            let mut events = Vec::new();
            let temp_rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build();
            if let Ok(r) = temp_rt {
                r.block_on(run_ai_prefill_pipeline(input, |ev| events.push(ev)));
            } else {
                self.ai_prefill_in_flight.remove(&job_id);
                push_ai_prefill_failure_toast(
                    self,
                    "AI Generate & Prefill failed: async runtime unavailable.".to_string(),
                    job_id,
                    None,
                    None,
                );
                return;
            }
            for ev in events {
                self.handle_ai_prefill_event(ev);
            }
            return;
        };

        let slot = Arc::clone(&self.ai_prefill_async_events);
        let engine_opt = self.engine.clone();
        rt.spawn(async move {
            run_ai_prefill_pipeline(input, move |ev| {
                if let Ok(mut q) = slot.lock() {
                    q.push(ev);
                }
                if let Some(ref eng) = engine_opt {
                    eng.notify_ui();
                }
            })
            .await;
        });
    }

    pub fn drain_ai_prefill_async_results(&mut self) -> bool {
        let batch: Vec<AiPrefillPipelineEvent> = self
            .ai_prefill_async_events
            .lock()
            .ok()
            .map(|mut q| std::mem::take(&mut *q))
            .unwrap_or_default();
        if batch.is_empty() {
            return false;
        }
        for ev in batch {
            self.handle_ai_prefill_event(ev);
        }
        true
    }

    fn upsert_local_draft(&mut self, draft: ProposalDraft) -> ProposalDraft {
        let stored = if draft.id > 0 {
            if let Some(slot) = self.all_drafts.iter_mut().find(|d| d.id == draft.id) {
                *slot = draft.clone();
            } else {
                self.all_drafts.insert(0, draft.clone());
            }
            draft
        } else {
            self.save_draft_record(draft.clone()).unwrap_or(draft)
        };
        if let Some(comp) = self.composer.as_mut()
            && Some(comp.job_id) == stored.job_id
            && comp.draft_id.is_none()
            && comp.body.text.trim().is_empty()
            && !comp.generating
        {
            comp.draft_id = Some(stored.id);
        }
        stored
    }

    fn sync_auto_submit_audit_entry(&mut self, entry: Option<Box<radar_core::ApplyAuditEntry>>) {
        let Some(local) = entry.map(|b| *b) else {
            return;
        };
        if let Some(engine) = &self.engine {
            if let Ok(log) = engine.store.list_apply_audit_log(50) {
                self.apply_audit_log = log;
            }
            if let Ok(as_log) = engine.store.list_auto_submit_audit_log(15) {
                self.auto_submit_audit_log = as_log;
            }
        } else {
            let duplicate = self.auto_submit_audit_log.iter().any(|e| {
                e.job_key == local.job_key
                    && e.occurred_at == local.occurred_at
                    && e.action_taken == local.action_taken
            });
            if !duplicate {
                self.apply_audit_log.insert(0, local.clone());
                self.apply_audit_log.truncate(50);
                self.auto_submit_audit_log.insert(0, local);
                self.auto_submit_audit_log.truncate(15);
            }
        }
    }

    pub fn handle_ai_prefill_event(&mut self, event: AiPrefillPipelineEvent) {
        match event {
            AiPrefillPipelineEvent::StageChanged { seq, job_id, stage } => {
                let matches_seq = self
                    .ai_prefill_in_flight
                    .get(&job_id)
                    .and_then(AiPrefillStage::seq)
                    .is_none_or(|cur| cur == seq);
                if matches_seq {
                    self.ai_prefill_in_flight.insert(job_id, stage);
                }
            }
            AiPrefillPipelineEvent::Completed {
                seq,
                job_id,
                saved_estimate,
                outcome,
            } => {
                if let Some(est) = saved_estimate {
                    self.job_estimates.insert(job_id, est);
                }
                let matches_active =
                    self.ai_prefill_in_flight
                        .get(&job_id)
                        .is_some_and(|st| match st {
                            AiPrefillStage::Queued { seq: cur }
                            | AiPrefillStage::Generating { seq: cur } => *cur == seq,
                            AiPrefillStage::Prefilling { .. } => true,
                        });
                if matches_active {
                    self.ai_prefill_in_flight.remove(&job_id);
                }

                match *outcome {
                    AiPrefillPipelineOutcome::AlreadyBid {
                        reason,
                        auto_submit_audit,
                        ..
                    } => {
                        self.sync_auto_submit_audit_entry(auto_submit_audit);
                        self.sync_local_job_applied(job_id, true);
                        self.push_toast(reason, None);
                    }
                    AiPrefillPipelineOutcome::GenerationFailed {
                        reason,
                        auto_submit_audit,
                    } => {
                        self.sync_auto_submit_audit_entry(auto_submit_audit);
                        push_ai_prefill_failure_toast(self, reason, job_id, None, None);
                    }
                    AiPrefillPipelineOutcome::DraftSaveFailed { reason } => {
                        push_ai_prefill_failure_toast(self, reason, job_id, None, None);
                    }
                    AiPrefillPipelineOutcome::PrefillBuildFailed {
                        draft,
                        proposal_text,
                        job_url,
                        reason,
                    } => {
                        let stored = self.upsert_local_draft(*draft);
                        push_ai_prefill_failure_toast(
                            self,
                            reason,
                            job_id,
                            Some(stored.id),
                            Some((proposal_text, job_url)),
                        );
                    }
                    AiPrefillPipelineOutcome::PrefillCompleted {
                        draft,
                        proposal_text,
                        job_url,
                        outcome: prefill_out,
                        submit_sent,
                        auto_submit_failure_reasons,
                        auto_submit_audit,
                        ..
                    } => {
                        let stored = self.upsert_local_draft(*draft);
                        self.sync_auto_submit_audit_entry(auto_submit_audit);
                        let is_submitted =
                            matches!(prefill_out, AutofillDispatchOutcome::Submitted { .. });
                        let is_ambiguous_submit = submit_sent
                            && matches!(
                                prefill_out,
                                AutofillDispatchOutcome::Disconnected { .. }
                                    | AutofillDispatchOutcome::Expired { .. }
                            );
                        let is_already_bid = matches!(
                            prefill_out,
                            AutofillDispatchOutcome::AlreadyBid { .. }
                                | AutofillDispatchOutcome::Rejected {
                                    status: radar_core::AutofillStatus::AlreadyBid,
                                    ..
                                }
                        );
                        if is_submitted || is_already_bid {
                            self.sync_local_job_applied(job_id, true);
                        }
                        match prefill_out {
                            AutofillDispatchOutcome::Submitted { .. } => {
                                self.push_toast("Proposal submitted via guarded auto-submit", None);
                            }
                            AutofillDispatchOutcome::SubmitBlocked { message, .. } => {
                                push_ai_prefill_failure_toast(
                                    self,
                                    format!("Auto-submit stopped (form prefilled): {message}"),
                                    job_id,
                                    Some(stored.id),
                                    None,
                                );
                            }
                            AutofillDispatchOutcome::Prefilled { .. } => {
                                if !submit_sent && !auto_submit_failure_reasons.is_empty() {
                                    push_ai_prefill_failure_toast(
                                        self,
                                        format!(
                                            "Auto-submit stopped (form prefilled): {}",
                                            auto_submit_failure_reasons.join("; ")
                                        ),
                                        job_id,
                                        Some(stored.id),
                                        None,
                                    );
                                } else {
                                    self.push_toast(
                                        "Proposal form prefilled — review and submit manually",
                                        None,
                                    );
                                }
                            }
                            AutofillDispatchOutcome::Partial { summary, .. } => {
                                self.push_toast(
                                    format!("Prefilled with warnings: {summary}"),
                                    None,
                                );
                            }
                            AutofillDispatchOutcome::AlreadyBid { reason, .. } => {
                                self.push_toast(reason, None);
                            }
                            AutofillDispatchOutcome::Rejected {
                                status: radar_core::AutofillStatus::AlreadyBid,
                                reason,
                                ..
                            } => {
                                self.push_toast(reason, None);
                            }
                            AutofillDispatchOutcome::Disconnected { .. }
                            | AutofillDispatchOutcome::Expired { .. }
                                if is_ambiguous_submit =>
                            {
                                push_ai_prefill_failure_toast(
                                    self,
                                    "Auto-submit outcome unknown — check the open tab before retrying."
                                        .to_string(),
                                    job_id,
                                    Some(stored.id),
                                    None,
                                );
                            }
                            AutofillDispatchOutcome::Disconnected { reason, .. }
                            | AutofillDispatchOutcome::Expired { reason, .. }
                            | AutofillDispatchOutcome::Rejected { reason, .. } => {
                                push_ai_prefill_failure_toast(
                                    self,
                                    reason,
                                    job_id,
                                    Some(stored.id),
                                    (!submit_sent).then_some((proposal_text, job_url)),
                                );
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::BridgeDispatchResult;
    use radar_core::BridgeTarget;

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

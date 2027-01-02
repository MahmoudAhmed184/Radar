use crate::actions::{BridgeDispatchResult, apply_bridge_fallback, dispatch_bridge_with_fallback};
use crate::ui::state::{
    AppState, ApplicationsTab, InFlightDraftMeta, NoteSaveState, PromptTemplateEditorState,
    ProposalComposerState, ProposalSyncAsyncEvent, SystemPromptEditorState, ToastItem,
};
use crate::ui::unsaved::{DirtyEditor, PromptTemplateSnapshot, SystemPromptSnapshot};
use chrono::{Duration, Utc};
use radar_core::{
    BridgeTarget, DEFAULT_GEMINI_MODEL_ID, DraftStatus, ExecutionMode, GeminiRequest,
    PREFILL_TTL_SECS, Platform, PrefillRequest, ProposalDraft, ProposalOutcome, ProposalRecord,
    ProposalStatus, ProposalSyncOutcome, ProposalSyncState, RADAR_SERVER_RESERVED_PORT,
    build_bridge_prompt_with_limit, generate_uuid_v4, generate_with_gemini,
    lint_proposal_draft_with_min_chars, render_prompt_with_examples_and_persona,
    select_scoring_style_examples, test_gemini_connection_with_base_and_timeout, truncate_utc_secs,
    validate_bridge_port, validate_custom_base_url, validate_proposal_auto_sync_settings,
};
use radar_storage::normalize_note;
use rune::TextEdit;

pub(crate) struct RenderedJobPrompt {
    pub system: String,
    pub user: String,
    pub bridge_text: String,
}

fn parse_composer_opt_bid(raw: &str) -> Result<Option<f64>, String> {
    let trimmed = raw.trim().trim_start_matches('$').trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let val = trimmed
        .parse::<f64>()
        .map_err(|_| "Bid amount must be a valid number.".to_string())?;
    if !val.is_finite() || val <= 0.0 {
        return Err("Bid amount must be greater than zero.".to_string());
    }
    Ok(Some(val))
}

fn parse_composer_opt_days(raw: &str) -> Result<Option<u32>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let val = trimmed
        .parse::<u32>()
        .map_err(|_| "Delivery days must be a whole number.".to_string())?;
    if val == 0 {
        return Err("Delivery days must be at least 1.".to_string());
    }
    Ok(Some(val))
}

impl AppState {
    pub(crate) fn render_job_prompt(
        &self,
        job: &radar_core::DesktopJob,
        system_prompt_id: Option<i64>,
        template_id: Option<i64>,
        persona_override: Option<&radar_core::FreelancerPersona>,
        style_example_ids: &[i64],
    ) -> RenderedJobPrompt {
        let sys_text = system_prompt_id
            .and_then(|id| self.system_prompts.iter().find(|p| p.id == id))
            .map(|p| p.prompt_text.as_str())
            .unwrap_or("");
        let tpl_body = template_id
            .and_then(|id| self.prompt_templates.iter().find(|t| t.id == id))
            .map(|t| t.body.as_str())
            .unwrap_or("{title}\n\n{description}");
        let limit = self.apply_policy.effective_style_example_limit();
        let examples: Vec<&ProposalRecord> = style_example_ids
            .iter()
            .filter_map(|id| self.sent_applications.iter().find(|p| p.id == *id))
            .take(limit)
            .collect();
        let persona = persona_override.or_else(|| self.default_persona());
        let rendered = render_prompt_with_examples_and_persona(
            sys_text, tpl_body, &job.job, &examples, persona,
        );
        let bridge =
            build_bridge_prompt_with_limit(&rendered, self.tuning.bridge_prompt_max_chars as usize);
        RenderedJobPrompt {
            system: rendered.system,
            user: rendered.user,
            bridge_text: bridge.text,
        }
    }

    /// Single shared draft persistence helper (SQLite create/update or in-memory demo fallback).
    pub(crate) fn save_draft_record(&mut self, draft: ProposalDraft) -> Option<ProposalDraft> {
        let saved = if let Some(engine) = &self.engine {
            if draft.id > 0 {
                if let Err(err) = engine.store.update_draft(&draft) {
                    self.push_toast(format!("Failed to save draft: {err}"), None);
                    return None;
                }
                draft
            } else {
                match engine.store.create_draft(&draft) {
                    Ok(created) => created,
                    Err(err) => {
                        self.push_toast(format!("Failed to create draft: {err}"), None);
                        return None;
                    }
                }
            }
        } else if draft.id > 0
            && let Some(slot) = self.all_drafts.iter_mut().find(|d| d.id == draft.id)
        {
            *slot = draft.clone();
            draft
        } else {
            let next_id = self.all_drafts.iter().map(|d| d.id).max().unwrap_or(0) + 1;
            let mut created = draft;
            created.id = next_id;
            self.all_drafts.insert(0, created.clone());
            created
        };

        if let Some(engine) = &self.engine
            && let Ok(list) = engine.store.list_drafts()
        {
            self.all_drafts = list;
        }
        Some(saved)
    }

    pub fn reload_ai_from_store(&mut self) {
        let Some(engine) = self.engine.clone() else {
            return;
        };
        if let Ok(settings) = engine.store.get_ai_settings() {
            let sync_edit = |field: &mut TextEdit, next: &str| {
                if !field.focused && field.text != next {
                    *field = TextEdit::new(next);
                }
            };
            let next_base = settings.gemini_base_url.as_deref().unwrap_or("");
            if !self.gemini_base_url_input.focused && self.gemini_base_url_input.text != next_base {
                self.gemini_base_url_input = TextEdit::new(next_base);
                self.gemini_base_url_error = None;
            }
            // Drafting inputs
            sync_edit(
                &mut self.drafting_model_input,
                &settings.drafting.gemini_model_id,
            );
            self.drafting_temp_enabled = settings.drafting.temperature.is_some();
            let d_temp = settings
                .drafting
                .temperature
                .map(|t| format!("{t}"))
                .unwrap_or_default();
            sync_edit(&mut self.drafting_temp_input, &d_temp);
            let d_max = settings
                .drafting
                .max_output_tokens
                .map(|m| m.to_string())
                .unwrap_or_default();
            sync_edit(&mut self.drafting_max_tokens_input, &d_max);
            // Estimates inputs
            sync_edit(
                &mut self.estimate_decisions_model_input,
                &settings.estimates.decisions_model_id,
            );
            sync_edit(
                &mut self.estimate_model_input,
                &settings.estimates.gemini_model_id,
            );
            self.estimate_temp_enabled = settings.estimates.temperature.is_some();
            let e_temp = settings
                .estimates
                .temperature
                .map(|t| format!("{t}"))
                .unwrap_or_default();
            sync_edit(&mut self.estimate_temp_input, &e_temp);
            let e_max = settings
                .estimates
                .max_output_tokens
                .map(|m| m.to_string())
                .unwrap_or_default();
            sync_edit(&mut self.estimate_max_tokens_input, &e_max);
            // Scoring refinement inputs
            sync_edit(
                &mut self.scoring_decisions_model_input,
                &settings.scoring.decisions_model_id,
            );
            sync_edit(
                &mut self.scoring_model_input,
                &settings.scoring.gemini_model_id,
            );
            self.scoring_temp_enabled = settings.scoring.temperature.is_some();
            let s_temp = settings
                .scoring
                .temperature
                .map(|t| format!("{t}"))
                .unwrap_or_default();
            sync_edit(&mut self.scoring_temp_input, &s_temp);
            let s_max = settings
                .scoring
                .max_output_tokens
                .map(|m| m.to_string())
                .unwrap_or_default();
            sync_edit(&mut self.scoring_max_tokens_input, &s_max);
            // Bridge & Applications inputs
            let next_port = settings.bridge_port.to_string();
            if !self.bridge_port_input.focused
                && self.bridge_port_error.is_none()
                && self.bridge_port_input.text != next_port
            {
                self.bridge_port_input = TextEdit::new(&next_port);
            }
            let next_interval = settings.proposal_auto_sync_interval_mins.to_string();
            sync_edit(&mut self.proposal_auto_sync_interval_input, &next_interval);
            let next_delay = settings.proposal_post_prefill_delay_secs.to_string();
            sync_edit(&mut self.proposal_post_prefill_delay_input, &next_delay);
            self.ai_settings = settings;
        }
        if let Ok(sps) = engine.store.list_system_prompts() {
            self.system_prompts = sps;
        }
        if let Ok(tpls) = engine.store.list_prompt_templates() {
            self.prompt_templates = tpls;
        }
        if let Ok(default_tpls) = engine.store.list_default_templates() {
            self.default_templates = default_tpls;
        }
        if let Ok(rules) = engine.store.list_apply_rules() {
            self.apply_rules = rules;
        }
        if let Ok(personas) = engine.store.list_personas() {
            self.personas = personas;
        }
        self.reconcile_composer_persona_selection();
        if let Ok(last_tpl) = engine.store.get_last_used_template_id() {
            self.last_used_template_id = last_tpl;
        }
        if let Ok(props) = engine.store.list_proposals(true) {
            self.sent_applications = props;
        }
        if let Ok(states) = engine.store.list_proposal_sync_states() {
            for st in states {
                self.proposal_sync_states.insert(st.platform, st);
            }
        }
        if !self.is_proposal_note_dirty()
            && self.proposal_note_save_state != NoteSaveState::SaveFailed
        {
            let cur_id = self.proposal_note_id;
            if let Some(pid) = cur_id {
                let saved = self.stored_note_for_proposal(pid);
                self.proposal_note_editor = TextEdit::new(saved.as_deref().unwrap_or(""));
            } else {
                self.sync_proposal_note_editor_for_selection();
            }
        }
        if let Ok(drafts) = engine.store.list_drafts() {
            self.all_drafts = drafts;
        }
        self.reload_draft_linked_jobs();
        if let Ok(estimates) = engine.store.list_job_estimates() {
            self.job_estimates = estimates;
        }
        if let Some(srv) = &self.bridge_server {
            self.bridge_status = srv.status();
        }
        self.reload_scoring_from_store();
        self.refresh_selected_client_history();
    }

    pub fn drafts_for_job(&self, job_id: i64) -> Vec<&ProposalDraft> {
        let mut out: Vec<&ProposalDraft> = self
            .all_drafts
            .iter()
            .filter(|d| d.job_id == Some(job_id))
            .collect();
        out.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| b.id.cmp(&a.id))
        });
        out
    }

    pub fn draft_count_for_job(&self, job_id: i64) -> usize {
        self.all_drafts
            .iter()
            .filter(|d| d.job_id == Some(job_id))
            .count()
    }

    pub fn open_composer_for_job(&mut self, job_id: i64) {
        let latest = self.drafts_for_job(job_id).first().map(|d| d.id);
        self.open_composer_inner(job_id, latest, None);
    }

    pub fn open_composer_for_job_draft(&mut self, job_id: i64, draft_id: i64) {
        self.open_composer_inner(job_id, Some(draft_id), None);
    }

    /// Opens Composer seeded with a one-time template body and computed bid/days from
    /// **Prefill Preview** (**Edit in Composer**) without mutating existing drafts or rules (`#63`).
    pub fn open_composer_from_preview(
        &mut self,
        job_id: i64,
        template_body: String,
        bid_usd: Option<i64>,
        delivery_days: Option<u32>,
    ) {
        self.open_composer_inner(job_id, None, Some((template_body, bid_usd, delivery_days)));
    }

    fn open_composer_inner(
        &mut self,
        job_id: i64,
        target_draft_id: Option<i64>,
        preview_seed: Option<(String, Option<i64>, Option<u32>)>,
    ) {
        let Some(job) = self.resolve_full_job(job_id) else {
            return;
        };
        let draft = target_draft_id.and_then(|did| {
            self.all_drafts
                .iter()
                .find(|d| d.id == did && d.job_id == Some(job_id))
                .cloned()
        });
        let resolved = self.resolve_apply_settings_for_job(&job);
        let default_sys = resolved.system_prompt.as_ref().map(|r| r.value.id);
        let default_tpl = resolved.prompt_template.as_ref().map(|r| r.value.id);
        let default_persona_id = resolved.persona.as_ref().map(|r| r.value.id.clone());
        let rule_summary = resolved.summary_for_composer();

        let normalize_composer_mode = |draft_mode: Option<ExecutionMode>| match draft_mode
            .filter(|m| *m != ExecutionMode::Prefill)
            .unwrap_or_else(|| self.ai_settings.drafting.normalized_mode())
        {
            ExecutionMode::DirectApi => ExecutionMode::DirectApi,
            ExecutionMode::WebBridge | ExecutionMode::Prefill => ExecutionMode::WebBridge,
        };
        let (mode, bridge_target, sys_id, tpl_id, persona_id, body_text, style_ids) =
            if let Some(ref d) = draft {
                let target = d
                    .provider
                    .as_deref()
                    .and_then(|p| p.parse::<BridgeTarget>().ok())
                    .unwrap_or(self.ai_settings.drafting.bridge_target);
                let resolved_persona = d
                    .persona_id
                    .as_deref()
                    .filter(|pid| self.personas.iter().any(|p| p.id == *pid))
                    .map(str::to_string)
                    .or_else(|| default_persona_id.clone());
                (
                    normalize_composer_mode(d.execution_mode),
                    target,
                    d.system_prompt_id.or(default_sys),
                    d.prompt_template_id.or(default_tpl),
                    resolved_persona,
                    d.draft_text.clone(),
                    d.style_example_ids.clone(),
                )
            } else {
                let seed_body = preview_seed
                    .as_ref()
                    .map(|(b, _, _)| b.clone())
                    .unwrap_or_default();
                (
                    normalize_composer_mode(None),
                    self.ai_settings.drafting.bridge_target,
                    default_sys,
                    default_tpl,
                    default_persona_id,
                    seed_body,
                    Vec::new(),
                )
            };

        let est = self.compute_prefill_estimate_for_desktop_job(&job, resolved.pricing_config());
        let computed = est.numbers;
        let formula_bid_hint = match (computed.bid_usd, est.bid_source) {
            (Some(b), radar_core::BidEstimateSource::AiEstimate) => est
                .bid_range_usd
                .map(|(lo, hi)| {
                    if lo == hi {
                        format!("AI ~${lo}")
                    } else {
                        format!("AI ~${lo}–${hi}")
                    }
                })
                .or_else(|| Some(format!("AI ${b}"))),
            (Some(b), _) => Some(format!("formula ${b}")),
            (None, _) => None,
        };
        let formula_days_hint = match (computed.delivery_days, est.delivery.source) {
            (Some(d), radar_core::DeliveryEstimateSource::AiEstimate) => Some(format!("AI {d}d")),
            (Some(d), radar_core::DeliveryEstimateSource::HistoricalMedian) => {
                Some(format!("median {d}d"))
            }
            (Some(d), _) => Some(match job.job.duration_days {
                Some(base) if d > base => format!("{base} + {} extra", d - base),
                _ => format!("{d} days"),
            }),
            (None, _) => None,
        };
        let seed_bid = preview_seed.as_ref().and_then(|(_, b, _)| *b);
        let seed_days = preview_seed.as_ref().and_then(|(_, _, d)| *d);
        let init_bid = draft
            .as_ref()
            .and_then(|d| d.suggested_bid)
            .filter(|v| v.is_finite() && *v > 0.0)
            .map(|v| {
                if (v - v.round()).abs() < 1e-6 {
                    format!("{:.0}", v.round())
                } else {
                    format!("{v:.2}")
                }
            })
            .or_else(|| seed_bid.or(computed.bid_usd).map(|b| b.to_string()))
            .unwrap_or_default();
        let init_days = draft
            .as_ref()
            .and_then(|d| d.suggested_days)
            .filter(|d| *d > 0)
            .or(seed_days)
            .or(computed.delivery_days)
            .map(|d| d.to_string())
            .unwrap_or_default();

        let (include_style_examples, selected_example_ids) = if draft.is_some() {
            let limit = self.apply_policy.effective_style_example_limit();
            let capped: Vec<i64> = style_ids.into_iter().take(limit).collect();
            (!capped.is_empty(), capped)
        } else if resolved.include_style_examples.value {
            let limit = self.apply_policy.effective_style_example_limit();
            let preselected: Vec<i64> = select_scoring_style_examples(
                &job.job,
                &self.sent_applications,
                &self.default_templates,
                limit,
                self.apply_policy.max_example_chars,
            )
            .into_iter()
            .filter_map(|e| e.proposal_id())
            .take(limit)
            .collect();
            (true, preselected)
        } else {
            (false, Vec::new())
        };

        self.cmd_palette_open = false;
        self.settings_open = false;
        self.filter_form_open = false;
        self.apply_menu_open = false;
        self.composer = Some(ProposalComposerState {
            job_id,
            platform: job.job.platform,
            external_job_id: job.job.external_id,
            job_title: job.job.title,
            draft_id: draft.map(|d| d.id),
            mode,
            bridge_target,
            system_prompt_id: sys_id,
            template_id: tpl_id,
            persona_id,
            include_style_examples,
            selected_example_ids,
            body: TextEdit::new(&body_text),
            bid_input: TextEdit::new(&init_bid),
            days_input: TextEdit::new(&init_days),
            formula_bid_hint,
            formula_days_hint,
            rule_summary,
            user_edited: false,
            generating: false,
            in_flight_seq: None,
            preview_prompt: String::new(),
        });
        self.recompute_composer_preview();
    }

    /// Selects a prompt template for this Composer session only without mutating global defaults
    /// or Apply Rules (`#63`).
    pub fn set_composer_template(&mut self, template_id: i64) {
        if let Some(c) = self.composer.as_mut() {
            c.template_id = Some(template_id);
        }
        self.recompute_composer_preview();
    }

    /// Selects a persona for the current draft without mutating the global default (#31).
    pub fn set_composer_persona(&mut self, persona_id: String) {
        if !self.personas.iter().any(|p| p.id == persona_id) {
            return;
        }
        if let Some(c) = self.composer.as_mut() {
            c.persona_id = Some(persona_id);
        }
        self.recompute_composer_preview();
    }

    /// Runs on-demand AI estimation (budget range + delivery days) for the open Propose modal,
    /// persisting the result on the job and filling Bid (USD) & Delivery (days) (`#62`).
    pub fn estimate_composer_offer(&mut self) {
        let Some(job_id) = self.composer.as_ref().map(|c| c.job_id) else {
            return;
        };
        self.request_job_offer_ai_estimate(job_id);
    }

    /// Deterministically calculates Bid (USD) and Delivery (days) offline using Settings → Prefill
    /// formula and local historical medians (zero AI calls, `#32`, `#62`).
    pub fn calculate_composer_offer(&mut self) {
        let Some(job_id) = self.composer.as_ref().map(|c| c.job_id) else {
            return;
        };
        let Some(job) = self.resolve_full_job(job_id) else {
            return;
        };
        let pricing = self.resolve_apply_settings_for_job(&job).pricing_config();
        let est =
            self.compute_deterministic_prefill_estimate_for_job_with_pricing(&job.job, pricing);
        let computed = est.numbers;
        let mut updated = false;
        if let Some(comp) = self.composer.as_mut() {
            if let Some(bid) = computed.bid_usd {
                comp.bid_input = TextEdit::new(bid.to_string());
                comp.formula_bid_hint = Some(format!("formula ${bid}"));
                updated = true;
            }
            if let Some(days) = computed.delivery_days {
                comp.days_input = TextEdit::new(days.to_string());
                comp.formula_days_hint = Some(match est.delivery.source {
                    radar_core::DeliveryEstimateSource::HistoricalMedian => {
                        format!("median {days}d")
                    }
                    _ => match job.job.duration_days {
                        Some(base) if days > base => format!("{base} + {} extra", days - base),
                        _ => format!("{days} days"),
                    },
                });
                updated = true;
            }
        }
        let msg = if updated {
            if est.delivery.source == radar_core::DeliveryEstimateSource::HistoricalMedian {
                "Calculated from Prefill settings & historical median".to_string()
            } else {
                "Calculated from Prefill settings".to_string()
            }
        } else {
            let mut reasons = Vec::new();
            if let Some(r) = computed.bid_skip_reason {
                reasons.push(r.display_label());
            }
            if let Some(r) = computed.duration_skip_reason {
                reasons.push(r.display_label());
            }
            if reasons.is_empty() {
                "Nothing to calculate deterministically".to_string()
            } else {
                format!("Cannot calculate: {}", reasons.join("; "))
            }
        };
        self.push_toast(msg, None);
    }

    /// Saves the unified Propose draft (proposal text, bid, delivery days) and dispatches
    /// it to the companion browser extension for prefill. Manual submit stays required.
    pub fn prefill_from_composer(&mut self) {
        let (job_id, _platform, body_text, bid_raw, days_raw) = match self.composer.as_ref() {
            Some(c) => (
                c.job_id,
                c.platform,
                c.body.text.clone(),
                c.bid_input.text.clone(),
                c.days_input.text.clone(),
            ),
            None => return,
        };
        if body_text.trim().is_empty() {
            self.push_toast("Write or generate a proposal first.", None);
            return;
        }
        let bid = match parse_composer_opt_bid(&bid_raw) {
            Ok(v) => v,
            Err(err) => {
                self.push_toast(err, None);
                return;
            }
        };
        let days = match parse_composer_opt_days(&days_raw) {
            Ok(v) => v,
            Err(err) => {
                self.push_toast(err, None);
                return;
            }
        };
        let Some(job) = self.resolve_full_job(job_id) else {
            self.push_toast("Job not found in local archive.", None);
            return;
        };
        let Some(saved_id) = self.persist_composer_draft() else {
            return;
        };
        let now = self
            .engine
            .as_ref()
            .map(|e| e.now_utc())
            .unwrap_or_else(Utc::now);
        let request_id = generate_uuid_v4();
        let form_limits = self.form_limits_for_job(&job.job);
        let pricing = self.resolve_apply_settings_for_job(&job).pricing_config();
        let mut req = match PrefillRequest::build(
            &job.job,
            &body_text,
            pricing,
            form_limits,
            now,
            request_id.clone(),
        ) {
            Ok(r) => r,
            Err(err) => {
                self.push_toast(err.to_string(), None);
                return;
            }
        };
        if bid.is_some() {
            req.amount = bid;
        }
        if days.is_some() {
            req.delivery_days = days;
        }
        let expires_at = truncate_utc_secs(now) + Duration::seconds(PREFILL_TTL_SECS);
        if let Some(d) = self.all_drafts.iter_mut().find(|d| d.id == saved_id) {
            d.request_id = Some(request_id);
            d.expires_at = Some(expires_at);
            d.suggested_bid = bid;
            d.suggested_days = days;
            d.updated_at = truncate_utc_secs(now);
            let clone = d.clone();
            if let Some(engine) = &self.engine {
                let _ = engine.store.update_draft(&clone);
            }
        }
        self.composer = None;
        self.dispatch_prefill_request(
            req,
            Some(job.id),
            Some(saved_id),
            true,
            "Prefilling browser…",
            None,
        );
    }

    /// Closes the `Propose` modal without ever showing the Unsaved changes dialog (#35).
    ///
    /// - Idle non-empty drafts auto-save silently to `Drafts`.
    /// - If an AI generation (Direct Gemini or Web Bridge) is still in flight, the pending request
    ///   continues silently in the background and saves its output to `Drafts` on completion.
    pub fn close_composer(&mut self) {
        let (should_autosave, was_generating, active_seq) =
            if let Some(comp) = self.composer.as_ref() {
                let current = comp.body.text.trim();
                let autosave = if current.is_empty() {
                    false
                } else if let Some(did) = comp.draft_id {
                    self.all_drafts
                        .iter()
                        .find(|d| d.id == did)
                        .map(|d| d.draft_text.trim() != current)
                        .unwrap_or(true)
                } else {
                    true
                };
                (autosave, comp.generating, comp.in_flight_seq)
            } else {
                (false, false, None)
            };
        if should_autosave && let Some(saved_id) = self.persist_composer_draft() {
            if !was_generating {
                self.push_toast("Draft saved", None);
            }
            if let Some(seq) = active_seq {
                if let Some(meta) = self.in_flight_ai.as_mut()
                    && meta.seq == seq
                {
                    meta.draft_id = Some(saved_id);
                }
                if let Some(meta) = self.in_flight_bridge.as_mut()
                    && meta.seq == seq
                {
                    meta.draft_id = Some(saved_id);
                }
            }
        }
        if was_generating {
            self.push_toast("Generating in background — will save to Drafts", None);
        }
        self.composer = None;
    }

    pub fn set_composer_mode(&mut self, mode: ExecutionMode) {
        let normalized = match mode {
            ExecutionMode::DirectApi => ExecutionMode::DirectApi,
            ExecutionMode::WebBridge | ExecutionMode::Prefill => ExecutionMode::WebBridge,
        };
        if let Some(c) = self.composer.as_mut() {
            c.mode = normalized;
        }
        self.recompute_composer_preview();
    }

    pub fn toggle_composer_include_examples(&mut self) {
        let Some((job_id, turn_on)) = self
            .composer
            .as_ref()
            .map(|c| (c.job_id, !c.include_style_examples))
        else {
            return;
        };
        let preselected = if turn_on {
            if let Some(job) = self.resolve_full_job(job_id) {
                let limit = self.apply_policy.effective_style_example_limit();
                select_scoring_style_examples(
                    &job.job,
                    &self.sent_applications,
                    &self.default_templates,
                    limit,
                    self.apply_policy.max_example_chars,
                )
                .into_iter()
                .filter_map(|e| e.proposal_id())
                .take(limit)
                .collect()
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };
        if let Some(c) = self.composer.as_mut() {
            c.include_style_examples = turn_on;
            c.selected_example_ids = preselected;
        }
        self.recompute_composer_preview();
    }

    pub fn toggle_composer_example(&mut self, proposal_id: i64) {
        let limit = self.apply_policy.effective_style_example_limit();
        if let Some(c) = self.composer.as_mut() {
            if let Some(pos) = c
                .selected_example_ids
                .iter()
                .position(|id| *id == proposal_id)
            {
                c.selected_example_ids.remove(pos);
            } else if c.selected_example_ids.len() < limit {
                c.selected_example_ids.push(proposal_id);
            }
        }
        self.recompute_composer_preview();
    }

    pub fn recompute_composer_preview(&mut self) {
        let Some(rendered) = self.current_composer_rendered() else {
            return;
        };
        if let Some(c) = self.composer.as_mut() {
            c.preview_prompt = rendered.bridge_text;
        }
    }

    fn current_composer_rendered(&self) -> Option<RenderedJobPrompt> {
        let comp = self.composer.as_ref()?;
        let job = self.resolve_full_job(comp.job_id)?;
        let selected_persona = comp
            .persona_id
            .as_deref()
            .and_then(|id| self.personas.iter().find(|p| p.id == id));
        let style_ids: &[i64] = if comp.include_style_examples {
            &comp.selected_example_ids
        } else {
            &[]
        };
        Some(self.render_job_prompt(
            &job,
            comp.system_prompt_id,
            comp.template_id,
            selected_persona,
            style_ids,
        ))
    }

    pub fn copy_composer_prompt(&mut self) {
        let Some(rendered) = self.current_composer_rendered() else {
            return;
        };
        match self.clipboard.copy_text(&rendered.bridge_text) {
            Ok(()) => self.push_toast("Prompt copied to clipboard", None),
            Err(err) => self.push_toast(format!("Copy failed: {err}"), None),
        }
    }

    fn persist_composer_draft(&mut self) -> Option<i64> {
        self.recompute_composer_preview();
        let comp = self.composer.as_ref()?;
        let persona_snapshot = comp
            .persona_id
            .as_deref()
            .and_then(|id| self.personas.iter().find(|p| p.id == id))
            .or_else(|| self.default_persona());
        let persona_id = persona_snapshot.map(|p| p.id.clone());
        let persona_name = persona_snapshot.map(|p| p.name.clone());
        let now = Utc::now();
        let existing_id = comp.draft_id;
        let model_name = (comp.mode == ExecutionMode::DirectApi)
            .then(|| self.ai_settings.drafting.effective_model_id().to_string());
        let provider = match comp.mode {
            ExecutionMode::DirectApi => Some("gemini".to_string()),
            ExecutionMode::WebBridge => Some(comp.bridge_target.as_str().to_string()),
            ExecutionMode::Prefill => None,
        };
        let suggested_bid = parse_composer_opt_bid(&comp.bid_input.text).ok().flatten();
        let suggested_days = parse_composer_opt_days(&comp.days_input.text)
            .ok()
            .flatten();
        let linter_min = self.tuning.proposal_linter_min_chars as usize;
        let linter_flags: Vec<String> =
            lint_proposal_draft_with_min_chars(&comp.body.text, linter_min)
                .into_iter()
                .map(|f| f.as_str().to_string())
                .collect();
        let draft = ProposalDraft {
            id: existing_id.unwrap_or(0),
            job_id: Some(comp.job_id),
            platform: comp.platform,
            external_job_id: Some(comp.external_job_id.clone()),
            system_prompt_id: comp.system_prompt_id,
            template_id: None,
            prompt_template_id: comp.template_id,
            draft_text: comp.body.text.clone(),
            model_name,
            execution_mode: Some(comp.mode),
            provider,
            prompt_snapshot: Some(comp.preview_prompt.clone()),
            suggested_bid,
            suggested_days,
            currency: Some("USD".into()),
            request_id: None,
            error_reason: None,
            expires_at: None,
            user_edited: comp.user_edited,
            style_example_ids: if comp.include_style_examples {
                comp.selected_example_ids.clone()
            } else {
                Vec::new()
            },
            linter_flags,
            persona_id,
            persona_name,
            status: DraftStatus::Draft,
            created_at: now,
            updated_at: now,
        };

        let saved = self.save_draft_record(draft)?;
        if let Some(c) = self.composer.as_mut() {
            c.draft_id = Some(saved.id);
        }
        Some(saved.id)
    }

    fn persist_draft_from_meta(&mut self, meta: &InFlightDraftMeta, text: &str) -> Option<i64> {
        let now = Utc::now();
        let linter_min = self.tuning.proposal_linter_min_chars as usize;
        let linter_flags: Vec<String> = lint_proposal_draft_with_min_chars(text, linter_min)
            .into_iter()
            .map(|f| f.as_str().to_string())
            .collect();
        let draft = ProposalDraft {
            id: meta.draft_id.unwrap_or(0),
            job_id: Some(meta.job_id),
            platform: meta.platform,
            external_job_id: Some(meta.external_job_id.clone()),
            system_prompt_id: meta.system_prompt_id,
            template_id: None,
            prompt_template_id: meta.prompt_template_id,
            draft_text: text.to_string(),
            model_name: meta.model_name.clone(),
            execution_mode: Some(meta.mode),
            provider: meta.provider.clone(),
            prompt_snapshot: meta.prompt_snapshot.clone(),
            suggested_bid: meta.suggested_bid,
            suggested_days: meta.suggested_days,
            currency: Some("USD".into()),
            request_id: None,
            error_reason: None,
            expires_at: None,
            user_edited: meta.user_edited,
            style_example_ids: meta.style_example_ids.clone(),
            linter_flags,
            persona_id: meta.persona_id.clone(),
            persona_name: meta.persona_name.clone(),
            status: DraftStatus::Draft,
            created_at: now,
            updated_at: now,
        };
        self.save_draft_record(draft).map(|d| d.id)
    }

    fn capture_in_flight_meta(
        &mut self,
        mode: ExecutionMode,
        target: BridgeTarget,
    ) -> InFlightDraftMeta {
        self.recompute_composer_preview();
        let seq = self.next_in_flight_seq;
        self.next_in_flight_seq = self.next_in_flight_seq.wrapping_add(1);
        let comp = self.composer.as_ref().expect("composer open for generate");
        let persona_snapshot = comp
            .persona_id
            .as_deref()
            .and_then(|id| self.personas.iter().find(|p| p.id == id))
            .or_else(|| self.default_persona());
        let persona_id = persona_snapshot.map(|p| p.id.clone());
        let persona_name = persona_snapshot.map(|p| p.name.clone());
        let model_name = (mode == ExecutionMode::DirectApi)
            .then(|| self.ai_settings.drafting.effective_model_id().to_string());
        let provider = match mode {
            ExecutionMode::DirectApi => Some("gemini".to_string()),
            ExecutionMode::WebBridge => Some(target.as_str().to_string()),
            ExecutionMode::Prefill => None,
        };
        let suggested_bid = parse_composer_opt_bid(&comp.bid_input.text).ok().flatten();
        let suggested_days = parse_composer_opt_days(&comp.days_input.text)
            .ok()
            .flatten();
        InFlightDraftMeta {
            seq,
            job_id: comp.job_id,
            platform: comp.platform,
            external_job_id: comp.external_job_id.clone(),
            draft_id: comp.draft_id,
            mode,
            provider,
            model_name,
            system_prompt_id: comp.system_prompt_id,
            prompt_template_id: comp.template_id,
            prompt_snapshot: Some(comp.preview_prompt.clone()),
            style_example_ids: if comp.include_style_examples {
                comp.selected_example_ids.clone()
            } else {
                Vec::new()
            },
            persona_id,
            persona_name,
            suggested_bid,
            suggested_days,
            user_edited: comp.user_edited,
        }
    }

    pub fn run_composer_generate(&mut self) {
        let Some(rendered) = self.current_composer_rendered() else {
            return;
        };
        let system_prompt = rendered.system;
        let user_prompt = rendered.user;
        let bridge_prompt = rendered.bridge_text;
        let Some(mode) = self.composer.as_ref().map(|c| c.mode) else {
            return;
        };
        let target = self
            .composer
            .as_ref()
            .map(|c| c.bridge_target)
            .unwrap_or(BridgeTarget::Claude);

        let effective_mode = match mode {
            ExecutionMode::DirectApi => ExecutionMode::DirectApi,
            ExecutionMode::WebBridge | ExecutionMode::Prefill => ExecutionMode::WebBridge,
        };

        if effective_mode == ExecutionMode::WebBridge {
            // Defer saving until a reply arrives so we never toast "Draft saved"
            // or create an empty draft row before anything is in the textbox.
            let req_id = format!("draft-{}", Utc::now().timestamp_millis());
            let saved_id = self.composer.as_ref().and_then(|c| c.draft_id);
            let auto_click = self.ai_settings.auto_click_generate;

            // Non-blocking async dispatch through live BridgeServer when Tokio handle is available.
            if let (Some(srv), Some(rt)) = (self.bridge_server.clone(), self.tokio_handle.clone()) {
                let already_connected = srv.is_connected();
                let meta = self.capture_in_flight_meta(effective_mode, target);
                let seq = meta.seq;
                self.in_flight_bridge = Some(meta);
                if let Some(c) = self.composer.as_mut() {
                    c.generating = true;
                    c.in_flight_seq = Some(seq);
                }
                if !already_connected {
                    self.push_toast("Waiting for Radar Companion...", None);
                }
                let slot = std::sync::Arc::clone(&self.bridge_async_result);
                let engine_opt = self.engine.clone();
                let prompt_owned = bridge_prompt.clone();
                let close_tab_fallback = self.ai_settings.close_cold_launched_tab;
                rt.spawn(async move {
                    let (result, launched_tab) = srv
                        .dispatch_ai_generate_with_launch_info(
                            &req_id,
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
                    if launched_tab
                        && should_close
                        && let BridgeDispatchResult::Completed { ref tab_url, .. } = result
                    {
                        srv.close_launched_tab(
                            tab_url
                                .as_deref()
                                .unwrap_or_else(|| target.fresh_chat_url()),
                        );
                    }
                    *slot.lock().expect("bridge async result mutex") =
                        Some((saved_id, target, prompt_owned, result));
                    if let Some(eng) = engine_opt {
                        eng.notify_ui();
                    }
                });
                return;
            }

            let outcome = if let Some(port) = self.bridge_dispatch.clone() {
                dispatch_bridge_with_fallback(
                    port.as_ref(),
                    self.clipboard.as_ref(),
                    self.url_launcher.as_ref(),
                    &req_id,
                    target,
                    &bridge_prompt,
                    auto_click,
                )
            } else {
                apply_bridge_fallback(
                    BridgeDispatchResult::Offline,
                    self.clipboard.as_ref(),
                    self.url_launcher.as_ref(),
                    target,
                    &bridge_prompt,
                )
            };
            self.apply_bridge_outcome_to_composer(saved_id, outcome);
            return;
        }

        // Direct Gemini API mode.
        if !self.ai_settings.gemini_privacy_confirmed {
            self.pending_gemini_privacy_action =
                Some(crate::ui::state::PendingGeminiPrivacyAction::ComposerGenerate);
            self.gemini_privacy_dialog_open = true;
            return;
        }
        let api_key = self.secrets.read_gemini_api_key().ok().flatten();
        let Some(api_key) = api_key.filter(|k| !k.trim().is_empty()) else {
            self.push_toast(
                "Gemini API key is missing. Add it in Settings → Providers.",
                None,
            );
            return;
        };

        let Some(transport) = self.ai_http_transport.clone() else {
            self.push_toast("Direct Gemini transport unavailable in preview mode.", None);
            return;
        };
        let Some(rt) = self.tokio_handle.clone() else {
            return;
        };
        let draft_id = self.composer.as_ref().and_then(|c| c.draft_id).unwrap_or(0);
        let drafting = &self.ai_settings.drafting;
        let mut req = GeminiRequest::new(
            api_key,
            drafting.effective_model_id(),
            system_prompt,
            user_prompt,
        );
        req.base_url =
            radar_core::normalize_custom_base_url(self.ai_settings.gemini_base_url.as_deref());
        req.thinking_level = Some(drafting.thinking_level);
        req.temperature = drafting.temperature;
        req.max_output_tokens = drafting.max_output_tokens;
        req.timeout = std::time::Duration::from_secs(self.tuning.gemini_http_timeout_secs);
        let meta = self.capture_in_flight_meta(mode, target);
        let seq = meta.seq;
        self.in_flight_ai = Some(meta);
        if let Some(c) = self.composer.as_mut() {
            c.generating = true;
            c.in_flight_seq = Some(seq);
        }
        let slot = std::sync::Arc::clone(&self.ai_async_result);
        let engine_opt = self.engine.clone();
        rt.spawn(async move {
            let res = generate_with_gemini(transport.as_ref(), &req)
                .await
                .map(|r| r.output)
                .map_err(|e| e.to_string());
            *slot.lock().expect("ai async result mutex") = Some((draft_id, res));
            if let Some(eng) = engine_opt {
                eng.notify_ui();
            }
        });
    }

    fn apply_bridge_outcome_to_composer(
        &mut self,
        saved_id: Option<i64>,
        outcome: crate::actions::BridgeFallbackOutcome,
    ) {
        if let BridgeDispatchResult::Completed { output, .. } = &outcome.result
            && !output.trim().is_empty()
        {
            if let Some(c) = self.composer.as_mut() {
                c.body = TextEdit::new(output);
                c.generating = false;
                c.in_flight_seq = None;
                let _ = self.persist_composer_draft();
            } else if let Some(did) = saved_id
                && let Some(d) = self.all_drafts.iter_mut().find(|x| x.id == did)
            {
                d.draft_text = output.clone();
                d.linter_flags = lint_proposal_draft_with_min_chars(
                    &d.draft_text,
                    self.tuning.proposal_linter_min_chars as usize,
                )
                .into_iter()
                .map(|f| f.as_str().to_string())
                .collect();
                if let Some(eng) = &self.engine {
                    let _ = eng.store.update_draft(d);
                }
            }
        } else if let Some(c) = self.composer.as_mut() {
            c.generating = false;
            c.in_flight_seq = None;
        }
        self.push_toast(outcome.message, None);
    }

    pub fn drain_bridge_async_result(&mut self) -> bool {
        let res = self
            .bridge_async_result
            .lock()
            .expect("bridge async result mutex")
            .take();
        let Some((saved_id, target, prompt, result)) = res else {
            return false;
        };
        let meta = self.in_flight_bridge.take();
        let matches_open_composer = match (&self.composer, &meta) {
            (Some(c), Some(m)) => c.in_flight_seq == Some(m.seq) && c.job_id == m.job_id,
            (Some(_), None) => true,
            (None, _) => false,
        };

        if matches_open_composer {
            let outcome = apply_bridge_fallback(
                result,
                self.clipboard.as_ref(),
                self.url_launcher.as_ref(),
                target,
                &prompt,
            );
            self.apply_bridge_outcome_to_composer(saved_id, outcome);
            return true;
        }

        // Composer was closed or switched to another job while generation was in flight:
        // silently persist finished output to Drafts without stealing clipboard or launching tabs.
        match result {
            BridgeDispatchResult::Completed { output, .. } if !output.trim().is_empty() => {
                if let Some(m) = meta {
                    let _ = self.persist_draft_from_meta(&m, &output);
                    self.push_toast("Draft saved in background", None);
                } else if let Some(did) = saved_id
                    && let Some(d) = self.all_drafts.iter_mut().find(|x| x.id == did)
                {
                    d.draft_text = output;
                    d.linter_flags = lint_proposal_draft_with_min_chars(
                        &d.draft_text,
                        self.tuning.proposal_linter_min_chars as usize,
                    )
                    .into_iter()
                    .map(|f| f.as_str().to_string())
                    .collect();
                    if let Some(eng) = &self.engine {
                        let _ = eng.store.update_draft(d);
                    }
                    self.push_toast("Draft saved in background", None);
                }
            }
            BridgeDispatchResult::Completed { .. }
            | BridgeDispatchResult::Injected { .. }
            | BridgeDispatchResult::Clicked { .. } => {}
            BridgeDispatchResult::Offline => {
                self.push_toast("Background draft failed: Radar Companion is offline", None);
            }
            BridgeDispatchResult::Expired => {
                self.push_toast("Background draft failed: browser bridge expired", None);
            }
            BridgeDispatchResult::PermissionRequired { provider } => {
                self.push_toast(
                    format!(
                        "Background draft failed: grant permission for {}",
                        provider.display_name()
                    ),
                    None,
                );
            }
            BridgeDispatchResult::SelectorFailed { reason, .. }
            | BridgeDispatchResult::Failed { reason, .. } => {
                self.push_toast(format!("Background draft failed: {reason}"), None);
            }
        }
        true
    }

    pub fn drain_gemini_test_async_result(&mut self) -> bool {
        let res = self
            .gemini_test_async_result
            .lock()
            .expect("gemini test async result mutex")
            .take();
        let Some(outcome) = res else {
            return false;
        };
        self.gemini_testing = false;
        self.gemini_test_status = Some(match outcome {
            Ok(()) => "Verified (HTTP 200)".into(),
            Err(err) => format!("Failed: {err}"),
        });
        true
    }

    pub fn drain_ai_async_result(&mut self) -> bool {
        let res = self
            .ai_async_result
            .lock()
            .expect("ai async result mutex")
            .take();
        let Some((draft_id, outcome)) = res else {
            return false;
        };
        let meta = self.in_flight_ai.take();
        let matches_open_composer = match (&self.composer, &meta) {
            (Some(c), Some(m)) => c.in_flight_seq == Some(m.seq) && c.job_id == m.job_id,
            (Some(_), None) => true,
            (None, _) => false,
        };
        let toast_msg = match outcome {
            Ok(text) => {
                if matches_open_composer {
                    if let Some(c) = self.composer.as_mut() {
                        c.generating = false;
                        c.in_flight_seq = None;
                        c.body = TextEdit::new(&text);
                        let _ = self.persist_composer_draft();
                    }
                    Some("Draft generated".to_string())
                } else if !text.trim().is_empty() {
                    if let Some(m) = meta {
                        let _ = self.persist_draft_from_meta(&m, &text);
                        Some("Draft saved in background".to_string())
                    } else if draft_id > 0
                        && let Some(d) = self.all_drafts.iter_mut().find(|d| d.id == draft_id)
                    {
                        d.draft_text = text;
                        d.linter_flags = lint_proposal_draft_with_min_chars(
                            &d.draft_text,
                            self.tuning.proposal_linter_min_chars as usize,
                        )
                        .into_iter()
                        .map(|f| f.as_str().to_string())
                        .collect();
                        if let Some(eng) = &self.engine {
                            let _ = eng.store.update_draft(d);
                        }
                        Some("Draft saved in background".to_string())
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
            Err(err) => {
                if matches_open_composer {
                    if let Some(c) = self.composer.as_mut() {
                        c.generating = false;
                        c.in_flight_seq = None;
                    }
                    Some(format!("Generation failed: {err}"))
                } else {
                    Some(format!("Background draft failed: {err}"))
                }
            }
        };
        if let Some(msg) = toast_msg {
            self.push_toast(msg, None);
        }
        true
    }

    pub fn set_applications_tab(&mut self, tab: ApplicationsTab) {
        if self.applications_tab == tab {
            return;
        }
        if !self.flush_active_proposal_note() {
            return;
        }
        self.applications_tab = tab;
    }

    pub fn toggle_sent_status_filter(&mut self, status: ProposalStatus) {
        if !self.flush_active_proposal_note() {
            return;
        }
        if let Some(pos) = self.sent_status_filters.iter().position(|s| *s == status) {
            self.sent_status_filters.remove(pos);
        } else {
            self.sent_status_filters.push(status);
        }
        self.sync_proposal_note_editor_for_selection();
    }

    pub fn toggle_sent_pinned_only(&mut self) {
        if !self.flush_active_proposal_note() {
            return;
        }
        self.sent_pinned_only = !self.sent_pinned_only;
        self.sync_proposal_note_editor_for_selection();
    }

    pub fn clear_applications_filters(&mut self) {
        if !self.flush_active_proposal_note() {
            return;
        }
        self.sent_status_filters.clear();
        self.sent_show_hidden = false;
        self.sent_pinned_only = false;
        if self.applications_search_results_sent.is_some() {
            self.refresh_applications_search();
        }
        self.sync_proposal_note_editor_for_selection();
    }

    pub fn applications_active_filter_count(&self) -> usize {
        self.sent_status_filters.len()
            + usize::from(self.sent_show_hidden)
            + usize::from(self.sent_pinned_only)
    }

    pub fn matches_sent_filters(&self, p: &ProposalRecord) -> bool {
        (self.sent_show_hidden || !p.is_hidden)
            && (!self.sent_pinned_only || p.is_pinned)
            && self.matches_platform_filter(p.platform)
            && (self.sent_status_filters.is_empty() || self.sent_status_filters.contains(&p.status))
    }

    pub fn toggle_sent_show_hidden(&mut self) {
        if !self.flush_active_proposal_note() {
            return;
        }
        self.sent_show_hidden = !self.sent_show_hidden;
        if self.applications_search_results_sent.is_some() {
            self.refresh_applications_search();
        }
        self.sync_proposal_note_editor_for_selection();
    }

    pub fn select_sent_proposal(&mut self, id: i64) {
        if self.selected_sent_id != Some(id) && !self.flush_active_proposal_note() {
            return;
        }
        self.selected_sent_id = Some(id);
        self.sync_proposal_note_editor_for_selection();
    }

    pub fn stored_note_for_proposal(&self, proposal_id: i64) -> Option<String> {
        self.sent_applications
            .iter()
            .chain(self.applications_search_results_sent.iter().flatten())
            .find(|p| p.id == proposal_id)
            .and_then(|p| p.notes.clone())
    }

    pub fn is_proposal_note_dirty(&self) -> bool {
        let Some(pid) = self.proposal_note_id else {
            return false;
        };
        normalize_note(&self.proposal_note_editor.text) != self.stored_note_for_proposal(pid)
    }

    pub fn sync_proposal_note_editor_for_selection(&mut self) {
        let target_id = self
            .selected_sent_id
            .filter(|id| {
                self.sent_applications
                    .iter()
                    .any(|p| p.id == *id && (self.sent_show_hidden || !p.is_hidden))
            })
            .or_else(|| {
                self.sent_applications
                    .iter()
                    .find(|p| self.matches_sent_filters(p))
                    .map(|p| p.id)
            });
        if self.proposal_note_id == target_id {
            return;
        }
        self.proposal_note_id = target_id;
        let saved = target_id.and_then(|pid| self.stored_note_for_proposal(pid));
        self.proposal_note_editor = TextEdit::new(saved.as_deref().unwrap_or(""));
        self.proposal_note_save_state = NoteSaveState::Clean;
        self.proposal_note_save_error = None;
        self.proposal_note_autosave_due = None;
        self.proposal_note_autosave_needs_arm = false;
    }

    pub fn on_proposal_note_editor_changed(&mut self) {
        if self.is_proposal_note_dirty() {
            self.proposal_note_save_state = NoteSaveState::Unsaved;
            self.proposal_note_save_error = None;
            self.proposal_note_autosave_due =
                Some(self.last_clock + self.note_autosave_debounce_secs());
            self.proposal_note_autosave_needs_arm = true;
        } else {
            self.proposal_note_save_state = NoteSaveState::Clean;
            self.proposal_note_save_error = None;
            self.proposal_note_autosave_due = None;
            self.proposal_note_autosave_needs_arm = false;
        }
    }

    /// Toggles the floating filter menu popover beside Search applications.
    pub fn toggle_applications_filter_menu(&mut self) {
        self.applications_filter_menu_open = !self.applications_filter_menu_open;
    }

    /// Toggles the floating sticky-note popover on Applications → Sent.
    pub fn toggle_proposal_note_popover(&mut self) {
        if self.proposal_note_popover_open {
            self.close_proposal_note_popover();
        } else {
            self.sync_proposal_note_editor_for_selection();
            self.proposal_note_popover_open = true;
        }
    }

    /// Flushes and closes the floating sticky-note popover on Applications → Sent.
    pub fn close_proposal_note_popover(&mut self) {
        if self.flush_active_proposal_note() {
            self.proposal_note_popover_open = false;
        }
    }

    /// Jumps from an Applications → Sent note popover straight to that note on the Notes page.
    pub fn open_notes_for_proposal(&mut self, proposal_id: i64) {
        if !self.flush_active_proposal_note() {
            return;
        }
        self.proposal_note_popover_open = false;
        self.notes_search_query = TextEdit::new("");
        self.sidebar_view = crate::ui::state::SidebarView::Notes;
        if self
            .sent_applications
            .iter()
            .any(|p| p.id == proposal_id && p.notes.is_some())
        {
            self.selected_note_ref = Some(crate::ui::state::NoteEntryRef::Proposal(proposal_id));
            self.ensure_notes_selection_synced();
        } else {
            self.ensure_notes_selection_synced();
        }
    }

    /// Persists the Sent proposal private note immediately:
    /// linked proposals write straight to `jobs.notes` and synchronize Inbox state in memory.
    pub fn flush_active_proposal_note(&mut self) -> bool {
        self.proposal_note_autosave_due = None;
        self.proposal_note_autosave_needs_arm = false;
        let Some(pid) = self.proposal_note_id else {
            self.proposal_note_save_state = NoteSaveState::Clean;
            self.proposal_note_save_error = None;
            return true;
        };
        let normalized = normalize_note(&self.proposal_note_editor.text);
        let current = self.stored_note_for_proposal(pid);
        if normalized == current && self.proposal_note_save_state != NoteSaveState::SaveFailed {
            if matches!(
                self.proposal_note_save_state,
                NoteSaveState::Unsaved | NoteSaveState::Saving
            ) {
                self.proposal_note_save_state = NoteSaveState::Clean;
            }
            self.proposal_note_save_error = None;
            return true;
        }

        self.proposal_note_save_state = NoteSaveState::Saving;
        let saved = if let Some(engine) = &self.engine {
            match engine
                .store
                .update_proposal_note(pid, &self.proposal_note_editor.text)
            {
                Ok(val) => val,
                Err(err) => {
                    self.proposal_note_save_error = Some(err.to_string());
                    self.proposal_note_save_state = NoteSaveState::SaveFailed;
                    return false;
                }
            }
        } else {
            normalized
        };

        let linked_job_id = self
            .sent_applications
            .iter()
            .find(|p| p.id == pid)
            .and_then(|p| p.job_id);
        if let Some(p) = self.sent_applications.iter_mut().find(|p| p.id == pid) {
            p.notes = saved.clone();
        }
        if let Some(results) = &mut self.applications_search_results_sent
            && let Some(p) = results.iter_mut().find(|p| p.id == pid)
        {
            p.notes = saved.clone();
        }
        if let Some(jid) = linked_job_id {
            self.sync_local_job_note(jid, saved.clone());
            for p in &mut self.sent_applications {
                if p.job_id == Some(jid) {
                    p.notes = saved.clone();
                }
            }
            if self.note_job_id == Some(jid)
                && matches!(
                    self.note_save_state,
                    NoteSaveState::Clean | NoteSaveState::Saved
                )
            {
                self.note_editor = TextEdit::new(saved.as_deref().unwrap_or(""));
            }
        }
        self.proposal_note_save_error = None;
        self.proposal_note_save_state = NoteSaveState::Saved;
        self.refresh_selected_client_history();
        true
    }

    pub fn hide_sent_proposal(&mut self, id: i64) {
        if self.proposal_note_id == Some(id) && !self.flush_active_proposal_note() {
            return;
        }
        if let Some(p) = self.sent_applications.iter_mut().find(|p| p.id == id) {
            p.is_hidden = true;
        }
        if let Some(engine) = &self.engine {
            let _ = engine.store.set_proposal_hidden(id, true);
        }
        self.refresh_selected_client_history();
        if self.applications_search_results_sent.is_some() {
            self.refresh_applications_search();
        }
        self.sync_proposal_note_editor_for_selection();
        self.push_toast_item(ToastItem {
            message: "Application hidden".to_string(),
            undo_job_id: None,
            undo_proposal_id: Some(id),
            persistent: false,
            copy_and_open: None,
            open_templates_tab: false,
            coverage_warning_platform: None,
            open_composer_for_job: None,
        });
    }

    pub fn restore_sent_proposal(&mut self, id: i64) {
        if let Some(p) = self.sent_applications.iter_mut().find(|p| p.id == id) {
            p.is_hidden = false;
        }
        if let Some(engine) = &self.engine {
            let _ = engine.store.set_proposal_hidden(id, false);
        }
        if self.applications_search_results_sent.is_some() {
            self.refresh_applications_search();
        }
        self.selected_sent_id = Some(id);
        self.sync_proposal_note_editor_for_selection();
        self.dismiss_all_toasts();
        self.push_toast("Application restored", None);
    }

    pub fn toggle_sent_proposal_pinned(&mut self, id: i64) {
        let Some(next) = self
            .sent_applications
            .iter_mut()
            .find(|p| p.id == id)
            .map(|p| {
                p.is_pinned = !p.is_pinned;
                p.is_pinned
            })
        else {
            return;
        };
        if let Some(results) = &mut self.applications_search_results_sent
            && let Some(p) = results.iter_mut().find(|p| p.id == id)
        {
            p.is_pinned = next;
        }
        if let Some(engine) = &self.engine {
            let _ = engine.store.set_proposal_pinned(id, next);
        }
        self.push_toast(
            if next {
                "Pinned proposal"
            } else {
                "Unpinned proposal"
            },
            None,
        );
    }

    pub fn set_sent_proposal_outcome(&mut self, id: i64, outcome: Option<ProposalOutcome>) {
        if let Some(p) = self.sent_applications.iter_mut().find(|p| p.id == id) {
            p.outcome = outcome;
        }
        if let Some(results) = &mut self.applications_search_results_sent
            && let Some(p) = results.iter_mut().find(|p| p.id == id)
        {
            p.outcome = outcome;
        }
        if let Some(engine) = &self.engine {
            let _ = engine.store.set_proposal_outcome(id, outcome);
        }
        self.refresh_selected_client_history();
        let msg = match outcome {
            Some(o) => format!("Outcome set to {}", o.display_name()),
            None => "Outcome cleared".to_string(),
        };
        self.push_toast(msg, None);
    }

    /// Triggers an on-demand proposal sync via `#14`'s `auth_fetch` for the currently filtered
    /// platform, or across all enabled marketplaces when "All platforms" is selected.
    /// If the browser is closed, launches it straight onto the first marketplace URL, syncs all
    /// platforms concurrently, and closes the launched temporary tab (or browser if no other tabs
    /// remain) as soon as syncing finishes — matching Propose's browser lifecycle.
    pub fn sync_proposals_now(&mut self) {
        let targets: Vec<Platform> = if !self.platform_filters.is_empty() {
            self.platform_filters.clone()
        } else {
            let enabled: Vec<Platform> = Platform::ALL
                .into_iter()
                .filter(|p| {
                    self.platform_preferences
                        .iter()
                        .find(|pref| pref.platform == *p)
                        .is_none_or(|pref| pref.enabled)
                })
                .collect();
            if enabled.is_empty() {
                Platform::ALL.to_vec()
            } else {
                enabled
            }
        };

        let pending: Vec<Platform> = targets
            .into_iter()
            .filter(|p| !self.proposal_sync_in_flight.contains(p))
            .collect();
        if pending.is_empty() {
            return;
        }

        let bridge_srv = self.bridge_server.clone();
        let Some(port) = self.auth_fetch_port.clone() else {
            self.push_toast(
                "Connect the Radar Companion extension to sync submitted proposals.",
                None,
            );
            return;
        };
        if bridge_srv.is_none() && !port.is_connected() {
            self.push_toast(
                "Extension offline — open your browser with Radar Companion to sync.",
                None,
            );
            return;
        }
        let (Some(engine), Some(rt)) = (self.engine.clone(), self.tokio_handle.clone()) else {
            self.push_toast("Proposal sync is unavailable in preview mode.", None);
            return;
        };

        if !port.is_connected() {
            self.push_toast("Waiting for Radar Companion…", None);
        }
        for &platform in &pending {
            self.proposal_sync_in_flight.insert(platform);
        }
        let slot = std::sync::Arc::clone(&self.proposal_sync_results);
        let gate = self.proposal_sync_gate.clone();
        let launch_url = crate::proposal_sync::primary_sync_launch_url(pending[0]);
        let close_tab_fallback = self.ai_settings.close_cold_launched_tab;

        rt.spawn(async move {
            let mut launched_tab = false;
            if let Some(ref srv) = bridge_srv
                && !srv.is_connected()
            {
                let (connected, did_launch) = srv.ensure_connected_or_launch(launch_url).await;
                launched_tab = did_launch;
                if !connected {
                    for platform in pending {
                        slot.lock().expect("proposal sync results mutex").push(
                            ProposalSyncAsyncEvent::Finished {
                                platform,
                                result: Err(
                                    "Extension offline — open your browser with Radar Companion to sync."
                                        .to_string(),
                                ),
                            },
                        );
                    }
                    engine.notify_ui();
                    return;
                }
            }

            let mut join_set = tokio::task::JoinSet::new();
            for platform in pending {
                let port_c = std::sync::Arc::clone(&port);
                let store_c = engine.store.clone();
                let gate_c = gate.clone();
                join_set.spawn(async move {
                    let res = if let Some(_permit) = gate_c.try_acquire(platform) {
                        crate::proposal_sync::sync_platform_proposals(
                            platform,
                            port_c.as_ref(),
                            &store_c,
                            Utc::now(),
                        )
                        .await
                    } else {
                        store_c
                            .get_proposal_sync_state(platform)
                            .map(|sync_state| crate::proposal_sync::ProposalSyncRunResult {
                                ingest: radar_core::IngestResult::default(),
                                sync_state,
                                outcome: ProposalSyncOutcome::Full,
                            })
                            .map_err(|e| e.to_string())
                    };
                    (platform, res)
                });
            }

            while let Some(joined) = join_set.join_next().await {
                if let Ok((platform, res)) = joined {
                    slot.lock().expect("proposal sync results mutex").push(
                        ProposalSyncAsyncEvent::Finished {
                            platform,
                            result: res,
                        },
                    );
                    engine.notify_ui();
                }
            }

            let should_close = engine
                .store
                .get_ai_settings()
                .map(|s| s.close_cold_launched_tab)
                .unwrap_or(close_tab_fallback);
            if launched_tab
                && should_close
                && let Some(ref srv) = bridge_srv
            {
                srv.close_launched_tab(launch_url);
            }
        });
    }

    pub fn drain_proposal_sync_results(&mut self) -> bool {
        let batch = {
            let mut guard = self
                .proposal_sync_results
                .lock()
                .expect("proposal sync results mutex");
            std::mem::take(&mut *guard)
        };
        if batch.is_empty() {
            return false;
        }
        let mut last_toast: Option<String> = None;
        let mut any_ok = false;
        for event in batch {
            let ProposalSyncAsyncEvent::Finished { platform, result } = event;
            self.proposal_sync_in_flight.remove(&platform);
            match result {
                Ok(run) => {
                    self.proposal_sync_states.insert(platform, run.sync_state);
                    any_ok = true;
                    let msg = match run.outcome {
                        ProposalSyncOutcome::Full => {
                            if run.ingest.inserted == 0 && run.ingest.updated == 0 {
                                format!("Synced {} — up to date", platform.display_name())
                            } else {
                                format!(
                                    "Synced {} ({} new, {} updated)",
                                    platform.display_name(),
                                    run.ingest.inserted,
                                    run.ingest.updated
                                )
                            }
                        }
                        ProposalSyncOutcome::Partial { warning } => {
                            format!("{} partial sync: {warning}", platform.display_name())
                        }
                        ProposalSyncOutcome::AuthExpired { reason } => {
                            format!("{} session expired: {reason}", platform.display_name())
                        }
                        ProposalSyncOutcome::Failed { error } => {
                            format!("{} sync failed: {error}", platform.display_name())
                        }
                    };
                    last_toast = Some(msg);
                }
                Err(err) => {
                    let st = self
                        .proposal_sync_states
                        .entry(platform)
                        .or_insert_with(|| ProposalSyncState::not_connected(platform));
                    st.last_error = Some(err.clone());
                    last_toast = Some(format!("{} sync failed: {err}", platform.display_name()));
                }
            }
        }
        if any_ok {
            self.reload_ai_from_store();
            if self.applications_search_results_sent.is_some() {
                self.refresh_applications_search();
            }
        }
        if let Some(msg) = last_toast {
            self.push_toast(msg, None);
        }
        true
    }

    pub fn delete_draft(&mut self, id: i64) {
        if let Some(engine) = &self.engine {
            let _ = engine.store.delete_draft(id);
            self.reload_ai_from_store();
        } else {
            self.all_drafts.retain(|d| d.id != id);
        }
        self.push_toast("Draft deleted", None);
    }

    // --- Settings -> Providers, Bridge, Drafting, Estimates, and Applications actions ---

    pub fn request_save_gemini_api_key(&mut self) {
        let key = self.gemini_key_input.text.trim().to_string();
        if key.is_empty() {
            self.push_toast("Enter a Gemini API key first", None);
            return;
        }
        if !self.ai_settings.gemini_privacy_confirmed {
            self.pending_gemini_privacy_action =
                Some(crate::ui::state::PendingGeminiPrivacyAction::SaveKey(key));
            self.gemini_privacy_dialog_open = true;
            return;
        }
        self.commit_gemini_api_key(&key);
    }

    pub fn confirm_gemini_privacy_dialog(&mut self) {
        self.gemini_privacy_dialog_open = false;
        self.ai_settings.gemini_privacy_confirmed = true;
        if let Some(engine) = &self.engine {
            let _ = engine.store.update_ai_settings(&self.ai_settings);
        }
        if let Some(pending) = self.pending_gemini_privacy_action.take() {
            match pending {
                crate::ui::state::PendingGeminiPrivacyAction::SaveKey(key) => {
                    self.commit_gemini_api_key(&key);
                }
                crate::ui::state::PendingGeminiPrivacyAction::OfferEstimate(job_id) => {
                    self.start_job_offer_ai_estimate(job_id);
                }
                crate::ui::state::PendingGeminiPrivacyAction::AiPrefill(job_id) => {
                    self.start_ai_generate_and_prefill(job_id, false, None);
                }
                crate::ui::state::PendingGeminiPrivacyAction::ScoreJob(job_id) => {
                    self.start_score_job_now(job_id);
                }
                crate::ui::state::PendingGeminiPrivacyAction::ComposerGenerate => {
                    self.run_composer_generate();
                }
            }
        }
    }

    pub fn cancel_gemini_privacy_dialog(&mut self) {
        self.gemini_privacy_dialog_open = false;
        self.pending_gemini_privacy_action = None;
    }

    fn commit_gemini_api_key(&mut self, key: &str) {
        match self.secrets.store_gemini_api_key(key) {
            Ok(()) => {
                self.gemini_key_configured = true;
                self.gemini_key_input = TextEdit::new("").secure();
                self.push_toast("Gemini API key saved to system keyring", None);
            }
            Err(err) => self.push_toast(format!("Failed to save key: {err}"), None),
        }
    }

    pub fn delete_gemini_api_key(&mut self) {
        let _ = self.secrets.delete_gemini_api_key();
        self.gemini_key_configured = false;
        self.gemini_test_status = None;
        self.push_toast("Gemini API key removed from system keyring", None);
    }

    // --- Settings -> Providers, Bridge, Drafting, Estimates, Applications actions ---

    pub fn auto_save_providers_settings(&mut self) {
        let Ok(normalized) = validate_custom_base_url(&self.gemini_base_url_input.text) else {
            return;
        };
        if normalized == self.ai_settings.gemini_base_url {
            self.gemini_base_url_error = None;
            return;
        }
        self.gemini_base_url_error = None;
        self.ai_settings.gemini_base_url = normalized;
        if let Some(engine) = &self.engine {
            let _ = engine.store.update_ai_settings(&self.ai_settings);
        }
    }

    pub fn save_providers_settings(&mut self) {
        match validate_custom_base_url(&self.gemini_base_url_input.text) {
            Ok(normalized) => {
                self.gemini_base_url_error = None;
                self.ai_settings.gemini_base_url = normalized;
            }
            Err(err) => {
                self.gemini_base_url_error = Some(err.clone());
                self.push_toast(err, None);
                return;
            }
        }
        if let Some(engine) = &self.engine
            && let Err(err) = engine.store.update_ai_settings(&self.ai_settings)
        {
            self.push_toast(format!("Failed to save provider settings: {err}"), None);
            return;
        }
        self.push_toast("Provider settings saved", None);
    }

    fn notify_bridge_runtime_config(&self) {
        if let Some(tx) = &self.bridge_config_tx {
            let _ = tx.send(crate::bridge::BridgeRuntimeConfig {
                enabled: self.ai_settings.bridge_enabled,
                port: self.ai_settings.bridge_port,
            });
        }
        if let Some(tx) = &self.proposal_sync_trigger {
            let _ = tx.send(crate::proposal_sync::ProposalSyncTrigger::SettingsChanged);
        }
    }

    pub fn auto_save_bridge_settings(&mut self) {
        let Ok(parsed) = self.bridge_port_input.text.trim().parse::<u16>() else {
            return;
        };
        let Ok(validated) = validate_bridge_port(parsed) else {
            return;
        };
        if validated == self.ai_settings.bridge_port {
            self.bridge_port_error = None;
            return;
        }
        self.bridge_port_error = None;
        self.ai_settings.bridge_port = validated;
        if let Some(engine) = &self.engine {
            let _ = engine.store.update_ai_settings(&self.ai_settings);
        }
        self.notify_bridge_runtime_config();
    }

    pub fn save_bridge_settings(&mut self) {
        let raw_port = self.bridge_port_input.text.trim();
        let parsed = match raw_port.parse::<u16>() {
            Ok(p) => p,
            Err(_) => {
                let err = format!(
                    "Bridge port must be a whole number between 1 and 65535 ({RADAR_SERVER_RESERVED_PORT} is reserved for radar-server)."
                );
                self.bridge_port_error = Some(err.clone());
                self.push_toast(err, None);
                return;
            }
        };
        let validated = match validate_bridge_port(parsed) {
            Ok(p) => p,
            Err(err) => {
                self.bridge_port_error = Some(err.clone());
                self.push_toast(err, None);
                return;
            }
        };
        self.bridge_port_error = None;
        self.ai_settings.bridge_port = validated;
        self.bridge_port_input = TextEdit::new(validated.to_string());
        if let Some(engine) = &self.engine
            && let Err(err) = engine.store.update_ai_settings(&self.ai_settings)
        {
            self.push_toast(format!("Failed to save bridge settings: {err}"), None);
            return;
        }
        self.notify_bridge_runtime_config();
        self.push_toast("Bridge settings saved", None);
    }

    pub fn toggle_bridge_enabled(&mut self) {
        let next = !self.ai_settings.bridge_enabled;
        self.ai_settings.bridge_enabled = next;
        if let Some(engine) = &self.engine
            && let Err(err) = engine.store.update_ai_settings(&self.ai_settings)
        {
            self.ai_settings.bridge_enabled = !next;
            self.push_toast(format!("Failed to save bridge settings: {err}"), None);
            return;
        }
        self.notify_bridge_runtime_config();
        self.push_toast(
            if next {
                "Loopback bridge enabled"
            } else {
                "Loopback bridge disabled"
            },
            None,
        );
    }

    pub fn toggle_bridge_auto_click_generate(&mut self) {
        let next = !self.ai_settings.auto_click_generate;
        self.ai_settings.auto_click_generate = next;
        if let Some(engine) = &self.engine
            && let Err(err) = engine.store.update_ai_settings(&self.ai_settings)
        {
            self.ai_settings.auto_click_generate = !next;
            self.push_toast(format!("Failed to save bridge settings: {err}"), None);
            return;
        }
        self.push_toast("Bridge settings saved", None);
    }

    pub fn auto_save_drafting_model_settings(&mut self) {
        let model = self.drafting_model_input.text.trim();
        let next_model = if model.is_empty() {
            DEFAULT_GEMINI_MODEL_ID.to_string()
        } else {
            model.to_string()
        };
        let next_temp = if self.drafting_temp_enabled {
            let raw = self.drafting_temp_input.text.trim();
            if raw.is_empty() {
                return;
            }
            let Ok(t) = raw.parse::<f64>() else {
                return;
            };
            if !t.is_finite() || !(0.0..=2.0).contains(&t) {
                return;
            }
            Some(t)
        } else {
            None
        };
        let max_tok_raw = self.drafting_max_tokens_input.text.trim();
        let next_max_tokens = if max_tok_raw.is_empty() {
            None
        } else {
            let Ok(mt) = max_tok_raw.parse::<u32>() else {
                return;
            };
            if !(16..=65_536).contains(&mt) {
                return;
            }
            Some(mt)
        };
        if next_model == self.ai_settings.drafting.gemini_model_id
            && next_temp == self.ai_settings.drafting.temperature
            && next_max_tokens == self.ai_settings.drafting.max_output_tokens
        {
            return;
        }
        self.ai_settings.drafting.gemini_model_id = next_model;
        self.ai_settings.drafting.temperature = next_temp;
        self.ai_settings.drafting.max_output_tokens = next_max_tokens;
        if let Some(engine) = &self.engine {
            let _ = engine.store.update_ai_settings(&self.ai_settings);
        }
    }

    pub fn save_drafting_model_settings(&mut self) {
        let model = self.drafting_model_input.text.trim();
        self.ai_settings.drafting.gemini_model_id = if model.is_empty() {
            DEFAULT_GEMINI_MODEL_ID.to_string()
        } else {
            model.to_string()
        };
        if self.drafting_temp_enabled {
            if let Ok(t) = self.drafting_temp_input.text.trim().parse::<f64>()
                && t.is_finite()
            {
                self.ai_settings.drafting.temperature = Some(t.clamp(0.0, 2.0));
            } else if self.ai_settings.drafting.temperature.is_none() {
                self.ai_settings.drafting.temperature = Some(0.4);
            }
        } else {
            self.ai_settings.drafting.temperature = None;
        }
        let max_tok_raw = self.drafting_max_tokens_input.text.trim();
        if max_tok_raw.is_empty() {
            self.ai_settings.drafting.max_output_tokens = None;
        } else if let Ok(mt) = max_tok_raw.parse::<u32>() {
            self.ai_settings.drafting.max_output_tokens = Some(mt.clamp(16, 65_536));
        }
        if let Some(engine) = &self.engine
            && let Err(err) = engine.store.update_ai_settings(&self.ai_settings)
        {
            self.push_toast(format!("Failed to save drafting settings: {err}"), None);
            return;
        }
        self.push_toast("Drafting settings saved", None);
    }

    pub fn auto_save_estimate_model_settings(&mut self) {
        let d_model = self.estimate_decisions_model_input.text.trim();
        let next_d_model = if d_model.is_empty() {
            radar_core::DEFAULT_GEMINI_DECISION_MODEL_ID.to_string()
        } else {
            d_model.to_string()
        };
        let model = self.estimate_model_input.text.trim();
        let next_model = if model.is_empty() {
            DEFAULT_GEMINI_MODEL_ID.to_string()
        } else {
            model.to_string()
        };
        let next_temp = if self.estimate_temp_enabled {
            let raw = self.estimate_temp_input.text.trim();
            if raw.is_empty() {
                return;
            }
            let Ok(t) = raw.parse::<f64>() else {
                return;
            };
            if !t.is_finite() || !(0.0..=2.0).contains(&t) {
                return;
            }
            Some(t)
        } else {
            None
        };
        let max_tok_raw = self.estimate_max_tokens_input.text.trim();
        let next_max_tokens = if max_tok_raw.is_empty() {
            None
        } else {
            let Ok(mt) = max_tok_raw.parse::<u32>() else {
                return;
            };
            if !(16..=65_536).contains(&mt) {
                return;
            }
            Some(mt)
        };
        if next_d_model == self.ai_settings.estimates.decisions_model_id
            && next_model == self.ai_settings.estimates.gemini_model_id
            && next_temp == self.ai_settings.estimates.temperature
            && next_max_tokens == self.ai_settings.estimates.max_output_tokens
        {
            return;
        }
        self.ai_settings.estimates.decisions_model_id = next_d_model;
        self.ai_settings.estimates.gemini_model_id = next_model;
        self.ai_settings.estimates.temperature = next_temp;
        self.ai_settings.estimates.max_output_tokens = next_max_tokens;
        if let Some(engine) = &self.engine {
            let _ = engine.store.update_ai_settings(&self.ai_settings);
        }
    }

    pub fn save_estimate_model_settings(&mut self) {
        let d_model = self.estimate_decisions_model_input.text.trim();
        self.ai_settings.estimates.decisions_model_id = if d_model.is_empty() {
            radar_core::DEFAULT_GEMINI_DECISION_MODEL_ID.to_string()
        } else {
            d_model.to_string()
        };
        let model = self.estimate_model_input.text.trim();
        self.ai_settings.estimates.gemini_model_id = if model.is_empty() {
            DEFAULT_GEMINI_MODEL_ID.to_string()
        } else {
            model.to_string()
        };
        if self.estimate_temp_enabled {
            if let Ok(t) = self.estimate_temp_input.text.trim().parse::<f64>()
                && t.is_finite()
            {
                self.ai_settings.estimates.temperature = Some(t.clamp(0.0, 2.0));
            } else if self.ai_settings.estimates.temperature.is_none() {
                self.ai_settings.estimates.temperature = Some(0.4);
            }
        } else {
            self.ai_settings.estimates.temperature = None;
        }
        let max_tok_raw = self.estimate_max_tokens_input.text.trim();
        if max_tok_raw.is_empty() {
            self.ai_settings.estimates.max_output_tokens = None;
        } else if let Ok(mt) = max_tok_raw.parse::<u32>() {
            self.ai_settings.estimates.max_output_tokens = Some(mt.clamp(16, 65_536));
        }
        if let Some(engine) = &self.engine
            && let Err(err) = engine.store.update_ai_settings(&self.ai_settings)
        {
            self.push_toast(format!("Failed to save estimate settings: {err}"), None);
            return;
        }
        self.push_toast("Estimate settings saved", None);
    }

    pub fn toggle_scoring_model_enabled(&mut self) {
        let next = !self.ai_settings.scoring.enabled;
        self.ai_settings.scoring.enabled = next;
        if let Some(engine) = &self.engine
            && let Err(err) = engine.store.update_ai_settings(&self.ai_settings)
        {
            self.ai_settings.scoring.enabled = !next;
            self.push_toast(
                format!("Failed to save scoring refinement toggle: {err}"),
                None,
            );
            return;
        }
        self.push_toast(
            if next {
                "Job scoring refinement enabled"
            } else {
                "Job scoring refinement disabled — deterministic scoring only"
            },
            None,
        );
    }

    pub fn auto_save_scoring_model_settings(&mut self) {
        let d_model = self.scoring_decisions_model_input.text.trim();
        let next_d_model = if d_model.is_empty() {
            radar_core::DEFAULT_GEMINI_DECISION_MODEL_ID.to_string()
        } else {
            d_model.to_string()
        };
        let model = self.scoring_model_input.text.trim();
        let next_model = if model.is_empty() {
            DEFAULT_GEMINI_MODEL_ID.to_string()
        } else {
            model.to_string()
        };
        let next_temp = if self.scoring_temp_enabled {
            let raw = self.scoring_temp_input.text.trim();
            if raw.is_empty() {
                return;
            }
            let Ok(t) = raw.parse::<f64>() else {
                return;
            };
            if !t.is_finite() || !(0.0..=2.0).contains(&t) {
                return;
            }
            Some(t)
        } else {
            None
        };
        let max_tok_raw = self.scoring_max_tokens_input.text.trim();
        let next_max_tokens = if max_tok_raw.is_empty() {
            None
        } else {
            let Ok(mt) = max_tok_raw.parse::<u32>() else {
                return;
            };
            if !(16..=65_536).contains(&mt) {
                return;
            }
            Some(mt)
        };
        if next_d_model == self.ai_settings.scoring.decisions_model_id
            && next_model == self.ai_settings.scoring.gemini_model_id
            && next_temp == self.ai_settings.scoring.temperature
            && next_max_tokens == self.ai_settings.scoring.max_output_tokens
        {
            return;
        }
        self.ai_settings.scoring.decisions_model_id = next_d_model;
        self.ai_settings.scoring.gemini_model_id = next_model;
        self.ai_settings.scoring.temperature = next_temp;
        self.ai_settings.scoring.max_output_tokens = next_max_tokens;
        if let Some(engine) = &self.engine {
            let _ = engine.store.update_ai_settings(&self.ai_settings);
        }
    }

    pub fn save_scoring_model_settings(&mut self) {
        let next_temp = if self.scoring_temp_enabled {
            let raw = self.scoring_temp_input.text.trim();
            if raw.is_empty() {
                Some(self.ai_settings.scoring.temperature.unwrap_or(0.4))
            } else {
                match raw.parse::<f64>() {
                    Ok(t) if t.is_finite() => Some(t.clamp(0.0, 2.0)),
                    _ => {
                        self.push_toast(
                            "Scoring temperature must be a valid number between 0 and 2.",
                            None,
                        );
                        return;
                    }
                }
            }
        } else {
            None
        };
        let next_max_tokens = {
            let raw = self.scoring_max_tokens_input.text.trim();
            if raw.is_empty() {
                None
            } else {
                match raw.parse::<u32>() {
                    Ok(mt) => Some(mt.clamp(16, 65_536)),
                    Err(_) => {
                        self.push_toast(
                            "Scoring max output tokens must be a whole number (16–65536).",
                            None,
                        );
                        return;
                    }
                }
            }
        };
        let d_model = self.scoring_decisions_model_input.text.trim();
        self.ai_settings.scoring.decisions_model_id = if d_model.is_empty() {
            radar_core::DEFAULT_GEMINI_DECISION_MODEL_ID.to_string()
        } else {
            d_model.to_string()
        };
        let model = self.scoring_model_input.text.trim();
        self.ai_settings.scoring.gemini_model_id = if model.is_empty() {
            DEFAULT_GEMINI_MODEL_ID.to_string()
        } else {
            model.to_string()
        };
        self.ai_settings.scoring.temperature = next_temp;
        self.ai_settings.scoring.max_output_tokens = next_max_tokens;
        self.scoring_decisions_model_input =
            TextEdit::new(&self.ai_settings.scoring.decisions_model_id);
        self.scoring_model_input = TextEdit::new(&self.ai_settings.scoring.gemini_model_id);
        self.scoring_temp_input =
            TextEdit::new(next_temp.map(|t| format!("{t}")).unwrap_or_default());
        self.scoring_max_tokens_input =
            TextEdit::new(next_max_tokens.map(|m| m.to_string()).unwrap_or_default());
        if let Some(engine) = &self.engine
            && let Err(err) = engine.store.update_ai_settings(&self.ai_settings)
        {
            self.push_toast(
                format!("Failed to save scoring refinement settings: {err}"),
                None,
            );
            return;
        }
        self.push_toast("Scoring refinement settings saved", None);
    }

    pub fn auto_save_application_sync_settings(&mut self) {
        let Ok(interval_mins) = self
            .proposal_auto_sync_interval_input
            .text
            .trim()
            .parse::<u32>()
        else {
            return;
        };
        let Ok(prefill_delay_secs) = self
            .proposal_post_prefill_delay_input
            .text
            .trim()
            .parse::<u32>()
        else {
            return;
        };
        if validate_proposal_auto_sync_settings(interval_mins, prefill_delay_secs).is_err() {
            return;
        }
        if interval_mins == self.ai_settings.proposal_auto_sync_interval_mins
            && prefill_delay_secs == self.ai_settings.proposal_post_prefill_delay_secs
        {
            self.proposal_auto_sync_error = None;
            return;
        }
        self.proposal_auto_sync_error = None;
        self.ai_settings.proposal_auto_sync_interval_mins = interval_mins;
        self.ai_settings.proposal_post_prefill_delay_secs = prefill_delay_secs;
        if let Some(engine) = &self.engine {
            let _ = engine.store.update_ai_settings(&self.ai_settings);
        }
        if let Some(tx) = &self.proposal_sync_trigger {
            let _ = tx.send(crate::proposal_sync::ProposalSyncTrigger::SettingsChanged);
        }
    }

    pub fn save_application_sync_settings(&mut self) {
        let interval_mins = match self
            .proposal_auto_sync_interval_input
            .text
            .trim()
            .parse::<u32>()
        {
            Ok(v) => v,
            Err(_) => {
                let err = "Auto-sync interval must be a whole number between 5 and 120 minutes."
                    .to_string();
                self.proposal_auto_sync_error = Some(err.clone());
                self.push_toast(err, None);
                return;
            }
        };
        let prefill_delay_secs = match self
            .proposal_post_prefill_delay_input
            .text
            .trim()
            .parse::<u32>()
        {
            Ok(v) => v,
            Err(_) => {
                let err =
                    "Post-prefill sync delay must be a whole number between 15 and 600 seconds."
                        .to_string();
                self.proposal_auto_sync_error = Some(err.clone());
                self.push_toast(err, None);
                return;
            }
        };
        if let Err(err) = validate_proposal_auto_sync_settings(interval_mins, prefill_delay_secs) {
            self.proposal_auto_sync_error = Some(err.clone());
            self.push_toast(err, None);
            return;
        }
        self.proposal_auto_sync_error = None;
        self.ai_settings.proposal_auto_sync_interval_mins = interval_mins;
        self.ai_settings.proposal_post_prefill_delay_secs = prefill_delay_secs;
        self.proposal_auto_sync_interval_input = TextEdit::new(interval_mins.to_string());
        self.proposal_post_prefill_delay_input = TextEdit::new(prefill_delay_secs.to_string());
        if let Some(engine) = &self.engine
            && let Err(err) = engine.store.update_ai_settings(&self.ai_settings)
        {
            self.push_toast(format!("Failed to save sync settings: {err}"), None);
            return;
        }
        if let Some(tx) = &self.proposal_sync_trigger {
            let _ = tx.send(crate::proposal_sync::ProposalSyncTrigger::SettingsChanged);
        }
        self.push_toast("Application sync settings saved", None);
    }

    pub fn open_gemini_privacy_dialog(&mut self) {
        self.gemini_privacy_dialog_open = true;
    }

    /// Toggles background proposal auto-sync independently of `bridge_enabled` and wakes the
    /// coordinator live (#94).
    pub fn toggle_proposal_auto_sync(&mut self) {
        self.ai_settings.proposal_auto_sync_enabled = !self.ai_settings.proposal_auto_sync_enabled;
        if let Some(engine) = &self.engine
            && let Err(err) = engine.store.update_ai_settings(&self.ai_settings)
        {
            self.push_toast(format!("Failed to save auto-sync setting: {err}"), None);
            return;
        }
        if let Some(tx) = &self.proposal_sync_trigger {
            let _ = tx.send(crate::proposal_sync::ProposalSyncTrigger::SettingsChanged);
        }
        self.push_toast(
            if self.ai_settings.proposal_auto_sync_enabled {
                "Proposal auto-sync enabled"
            } else {
                "Proposal auto-sync paused"
            },
            None,
        );
    }

    /// Toggles whether brand-new Composer drafts default to including style examples (#95).
    pub fn toggle_default_include_style_examples(&mut self) {
        self.ai_settings.default_include_style_examples =
            !self.ai_settings.default_include_style_examples;
        if let Some(engine) = &self.engine
            && let Err(err) = engine.store.update_ai_settings(&self.ai_settings)
        {
            self.push_toast(
                format!("Failed to save style examples default: {err}"),
                None,
            );
            return;
        }
        self.push_toast(
            if self.ai_settings.default_include_style_examples {
                "New drafts will include style examples by default"
            } else {
                "New drafts will start with style examples off"
            },
            None,
        );
    }

    /// Toggles whether cold-launched browser tabs close automatically after `ai_generate`
    /// completion or proposal sync (#95).
    pub fn toggle_close_cold_launched_tab(&mut self) {
        self.ai_settings.close_cold_launched_tab = !self.ai_settings.close_cold_launched_tab;
        if let Some(engine) = &self.engine
            && let Err(err) = engine.store.update_ai_settings(&self.ai_settings)
        {
            self.push_toast(format!("Failed to save tab close preference: {err}"), None);
            return;
        }
        self.push_toast(
            if self.ai_settings.close_cold_launched_tab {
                "Cold-launched browser tabs will close when finished"
            } else {
                "Cold-launched browser tabs will stay open"
            },
            None,
        );
    }

    pub fn test_gemini_connection_now(&mut self) {
        if self.gemini_testing {
            return;
        }
        let Some(key) = self
            .secrets
            .read_gemini_api_key()
            .ok()
            .flatten()
            .filter(|k| !k.trim().is_empty())
        else {
            self.gemini_test_status = Some("Add a Gemini API key first".into());
            return;
        };
        let (Some(transport), Some(rt)) =
            (self.ai_http_transport.clone(), self.tokio_handle.clone())
        else {
            self.gemini_test_status = Some("Unavailable in preview mode".into());
            return;
        };
        let model_id = if self.drafting_model_input.text.trim().is_empty() {
            self.ai_settings.drafting.effective_model_id().to_string()
        } else {
            self.drafting_model_input.text.trim().to_string()
        };
        let base_url = match validate_custom_base_url(&self.gemini_base_url_input.text) {
            Ok(url) => url,
            Err(err) => {
                self.gemini_base_url_error = Some(err.clone());
                self.gemini_test_status = Some(err);
                return;
            }
        };
        self.gemini_testing = true;
        self.gemini_test_status = Some("Testing...".into());
        let gemini_timeout = std::time::Duration::from_secs(self.tuning.gemini_http_timeout_secs);
        let slot = std::sync::Arc::clone(&self.gemini_test_async_result);
        let engine_opt = self.engine.clone();
        rt.spawn(async move {
            let res = test_gemini_connection_with_base_and_timeout(
                transport.as_ref(),
                &key,
                &model_id,
                base_url.as_deref(),
                gemini_timeout,
            )
            .await
            .map_err(|e| e.to_string());
            *slot.lock().expect("gemini test async result mutex") = Some(res);
            if let Some(eng) = engine_opt {
                eng.notify_ui();
            }
        });
    }

    pub fn copy_bridge_token(&mut self) {
        match self.secrets.get_or_create_bridge_token() {
            Ok(tok) => {
                let _ = self.clipboard.copy_text(&tok);
                self.push_toast("Bridge pairing token copied", None);
            }
            Err(err) => self.push_toast(format!("Failed to read bridge token: {err}"), None),
        }
    }

    pub fn rotate_bridge_token(&mut self) {
        let res = if let Some(srv) = &self.bridge_server {
            srv.rotate_token()
        } else {
            self.secrets
                .rotate_bridge_token()
                .map_err(|e| e.to_string())
        };
        match res {
            Ok(_) => {
                self.ai_settings.bridge_pinned_origin = None;
                self.bridge_status.pinned_origin = None;
                self.bridge_status.connected = false;
                self.push_toast("Bridge token rotated. Re-pair extension", None);
            }
            Err(err) => self.push_toast(format!("Token rotation failed: {err}"), None),
        }
    }

    pub fn reset_bridge_origin(&mut self) {
        if let Some(srv) = &self.bridge_server {
            let _ = srv.reset_paired_origin();
        } else if let Some(engine) = &self.engine {
            let _ = engine.store.set_bridge_pinned_origin(None);
        }
        self.ai_settings.bridge_pinned_origin = None;
        self.bridge_status.pinned_origin = None;
        self.push_toast("Paired extension origin reset", None);
    }

    pub fn request_close_system_prompt_editor(&mut self) {
        if self.is_system_prompt_dirty()
            && let Err(err) = self.try_save_system_prompt_editor()
        {
            self.push_toast(err, None);
        }
        self.sys_prompt_editor = None;
    }

    pub fn open_new_system_prompt_editor(&mut self) {
        if self.is_system_prompt_dirty()
            && let Err(err) = self.try_save_system_prompt_editor()
        {
            self.push_toast(err, None);
        }
        self.open_new_system_prompt_editor_force();
    }

    pub(crate) fn open_new_system_prompt_editor_force(&mut self) {
        let is_default = self.system_prompts.is_empty();
        let snap = SystemPromptSnapshot {
            name: String::new(),
            body: String::new(),
            is_default,
        };
        self.sys_prompt_editor = Some(SystemPromptEditorState {
            id: None,
            name: TextEdit::new(""),
            body: TextEdit::new(""),
            is_default,
            error: None,
            dirty: DirtyEditor::new(snap),
        });
    }

    pub fn open_edit_system_prompt_editor(&mut self, id: i64) {
        if self.is_system_prompt_dirty()
            && self.sys_prompt_editor.as_ref().and_then(|e| e.id) != Some(id)
            && let Err(err) = self.try_save_system_prompt_editor()
        {
            self.push_toast(err, None);
        }
        self.open_edit_system_prompt_editor_force(id);
    }

    pub(crate) fn open_edit_system_prompt_editor_force(&mut self, id: i64) {
        let Some(sp) = self.system_prompts.iter().find(|p| p.id == id).cloned() else {
            return;
        };
        let snap = SystemPromptSnapshot {
            name: sp.name.trim().to_string(),
            body: sp.prompt_text.trim().to_string(),
            is_default: sp.is_default,
        };
        self.sys_prompt_editor = Some(SystemPromptEditorState {
            id: Some(sp.id),
            name: TextEdit::new(&sp.name),
            body: TextEdit::new(&sp.prompt_text),
            is_default: sp.is_default,
            error: None,
            dirty: DirtyEditor::new(snap),
        });
    }

    pub fn save_system_prompt_editor(&mut self) {
        if let Err(err) = self.try_save_system_prompt_editor() {
            self.push_toast(err, None);
        }
    }

    pub fn try_save_system_prompt_editor(&mut self) -> Result<(), String> {
        let Some(ed) = self.sys_prompt_editor.as_ref() else {
            return Ok(());
        };
        let id = ed.id;
        let name = ed.name.text.trim().to_string();
        let body = ed.body.text.trim().to_string();
        let is_default = ed.is_default;
        if name.is_empty() {
            let msg = "System prompt name is required.".to_string();
            if let Some(e) = self.sys_prompt_editor.as_mut() {
                e.error = Some(msg.clone());
            }
            return Err(msg);
        }
        if body.is_empty() {
            let msg = "System prompt instructions are required.".to_string();
            if let Some(e) = self.sys_prompt_editor.as_mut() {
                e.error = Some(msg.clone());
            }
            return Err(msg);
        }
        // Case-insensitive duplicate check ignoring the edited row's own ID (recasing succeeds).
        if self
            .system_prompts
            .iter()
            .any(|sp| Some(sp.id) != id && sp.name.eq_ignore_ascii_case(&name))
        {
            let msg = "A system prompt with that name already exists.".to_string();
            if let Some(e) = self.sys_prompt_editor.as_mut() {
                e.error = Some(msg.clone());
            }
            return Err(msg);
        }
        if let Some(engine) = &self.engine {
            let res = match id {
                Some(existing) => engine
                    .store
                    .update_system_prompt(existing, &name, &body, is_default),
                None => engine
                    .store
                    .create_system_prompt(&name, &body, is_default)
                    .map(|_| ()),
            };
            if let Err(err) = res {
                let msg = err.to_string();
                if let Some(e) = self.sys_prompt_editor.as_mut() {
                    e.error = Some(msg.clone());
                }
                return Err(msg);
            }
            self.reload_ai_from_store();
        } else {
            if is_default {
                for sp in &mut self.system_prompts {
                    sp.is_default = false;
                }
            }
            if let Some(existing) = id
                && let Some(slot) = self.system_prompts.iter_mut().find(|p| p.id == existing)
            {
                slot.name = name;
                slot.prompt_text = body;
                slot.is_default = is_default;
                slot.updated_at = Utc::now();
            } else {
                let next_id = self.system_prompts.iter().map(|s| s.id).max().unwrap_or(0) + 1;
                self.system_prompts.push(radar_core::SystemPrompt {
                    id: next_id,
                    name,
                    prompt_text: body,
                    is_default,
                    updated_at: Utc::now(),
                });
            }
        }
        self.sys_prompt_editor = None;
        self.push_toast(
            if id.is_some() {
                "System prompt updated"
            } else {
                "System prompt added"
            },
            None,
        );
        Ok(())
    }

    pub fn set_default_system_prompt(&mut self, id: i64) {
        if let Some(engine) = &self.engine {
            if let Err(err) = engine.store.set_default_system_prompt(id) {
                self.push_toast(err.to_string(), None);
                return;
            }
            self.reload_ai_from_store();
        } else if self.system_prompts.iter().any(|sp| sp.id == id) {
            for sp in &mut self.system_prompts {
                sp.is_default = sp.id == id;
            }
        }
    }

    pub fn request_delete_system_prompt(&mut self, id: i64) {
        let Some(sp) = self.system_prompts.iter().find(|p| p.id == id) else {
            return;
        };
        if sp.is_default {
            self.push_toast(
                "Mark another system prompt as default before deleting this one.",
                None,
            );
            return;
        }
        self.confirm_delete_system_prompt = Some((id, sp.name.clone()));
    }

    pub fn confirm_delete_system_prompt_now(&mut self) {
        let Some((id, _)) = self.confirm_delete_system_prompt.take() else {
            return;
        };
        self.delete_system_prompt(id);
    }

    pub fn delete_system_prompt(&mut self, id: i64) {
        if self
            .system_prompts
            .iter()
            .any(|p| p.id == id && p.is_default)
        {
            self.push_toast(
                "Cannot delete the active default system prompt. Mark another system prompt as default first.",
                None,
            );
            return;
        }
        if let Some(engine) = &self.engine {
            if let Err(err) = engine.store.delete_system_prompt(id) {
                self.push_toast(err.to_string(), None);
                return;
            }
            self.reload_ai_from_store();
        } else {
            self.system_prompts.retain(|s| s.id != id);
            for tpl in &mut self.prompt_templates {
                if tpl.system_prompt_id == Some(id) {
                    tpl.system_prompt_id = None;
                }
            }
        }
        self.push_toast("System prompt deleted", None);
    }

    pub fn request_close_template_editor(&mut self) {
        if self.is_template_dirty()
            && let Err(err) = self.try_save_template_editor()
        {
            self.push_toast(err, None);
        }
        self.tpl_editor = None;
    }

    pub fn open_new_template_editor(&mut self) {
        if self.is_template_dirty()
            && let Err(err) = self.try_save_template_editor()
        {
            self.push_toast(err, None);
        }
        self.open_new_template_editor_force();
    }

    pub(crate) fn open_new_template_editor_force(&mut self) {
        let snap = PromptTemplateSnapshot {
            name: String::new(),
            category: String::new(),
            system_prompt_id: None,
            body: String::new(),
        };
        self.tpl_editor_sys_select = rune_kit::SelectState::default();
        self.tpl_editor = Some(PromptTemplateEditorState {
            id: None,
            name: TextEdit::new(""),
            category: TextEdit::new(""),
            system_prompt_id: None,
            body: TextEdit::new(""),
            error: None,
            dirty: DirtyEditor::new(snap),
        });
    }

    pub fn open_edit_template_editor(&mut self, id: i64) {
        if self.is_template_dirty()
            && self.tpl_editor.as_ref().and_then(|e| e.id) != Some(id)
            && let Err(err) = self.try_save_template_editor()
        {
            self.push_toast(err, None);
        }
        self.open_edit_template_editor_force(id);
    }

    pub(crate) fn open_edit_template_editor_force(&mut self, id: i64) {
        let Some(tpl) = self.prompt_templates.iter().find(|t| t.id == id).cloned() else {
            return;
        };
        let cat = tpl.category.as_deref().unwrap_or("");
        let sys_id = tpl
            .system_prompt_id
            .filter(|sid| self.system_prompts.iter().any(|p| p.id == *sid));
        let snap = PromptTemplateSnapshot {
            name: tpl.name.trim().to_string(),
            category: cat.trim().to_string(),
            system_prompt_id: sys_id,
            body: tpl.body.trim().to_string(),
        };
        self.tpl_editor_sys_select = rune_kit::SelectState::default();
        self.tpl_editor = Some(PromptTemplateEditorState {
            id: Some(tpl.id),
            name: TextEdit::new(&tpl.name),
            category: TextEdit::new(cat),
            system_prompt_id: sys_id,
            body: TextEdit::new(&tpl.body),
            error: None,
            dirty: DirtyEditor::new(snap),
        });
    }

    pub fn insert_template_placeholder(&mut self, placeholder: &str) {
        let Some(ed) = self.tpl_editor.as_mut() else {
            return;
        };
        let token = format!("{{{placeholder}}}");
        // Insert at the active cursor or replace selection when Rune exposes caret state (#21).
        ed.body.insert(&token);
    }

    pub fn save_template_editor(&mut self) {
        if let Err(err) = self.try_save_template_editor() {
            self.push_toast(err, None);
        }
    }

    pub fn try_save_template_editor(&mut self) -> Result<(), String> {
        let Some(ed) = self.tpl_editor.as_ref() else {
            return Ok(());
        };
        let id = ed.id;
        let name = ed.name.text.trim().to_string();
        let category = ed.category.text.trim().to_string();
        let cat_opt = (!category.is_empty()).then_some(category.as_str());
        let sys_prompt_id = ed.system_prompt_id;
        let body = ed.body.text.trim().to_string();
        if name.is_empty() {
            let msg = "Template name is required.".to_string();
            if let Some(e) = self.tpl_editor.as_mut() {
                e.error = Some(msg.clone());
            }
            return Err(msg);
        }
        if body.is_empty() {
            let msg = "Template body is required.".to_string();
            if let Some(e) = self.tpl_editor.as_mut() {
                e.error = Some(msg.clone());
            }
            return Err(msg);
        }
        // Case-insensitive duplicate check ignoring the edited row's own ID (recasing succeeds).
        if self
            .prompt_templates
            .iter()
            .any(|t| Some(t.id) != id && t.name.eq_ignore_ascii_case(&name))
        {
            let msg = "A prompt template with that name already exists.".to_string();
            if let Some(e) = self.tpl_editor.as_mut() {
                e.error = Some(msg.clone());
            }
            return Err(msg);
        }
        if let Some(engine) = &self.engine {
            let res = match id {
                Some(existing) => engine.store.update_prompt_template(
                    existing,
                    &name,
                    cat_opt,
                    &body,
                    sys_prompt_id,
                ),
                None => engine
                    .store
                    .create_prompt_template(&name, cat_opt, &body, sys_prompt_id)
                    .map(|_| ()),
            };
            if let Err(err) = res {
                let msg = err.to_string();
                if let Some(e) = self.tpl_editor.as_mut() {
                    e.error = Some(msg.clone());
                }
                return Err(msg);
            }
            self.reload_ai_from_store();
        } else if let Some(existing) = id
            && let Some(slot) = self.prompt_templates.iter_mut().find(|t| t.id == existing)
        {
            slot.name = name;
            slot.category = cat_opt.map(ToOwned::to_owned);
            slot.body = body;
            slot.system_prompt_id = sys_prompt_id;
            slot.updated_at = Utc::now();
        } else {
            let next_id = self
                .prompt_templates
                .iter()
                .map(|t| t.id)
                .max()
                .unwrap_or(0)
                + 1;
            self.prompt_templates.push(radar_core::PromptTemplate {
                id: next_id,
                name,
                category: cat_opt.map(ToOwned::to_owned),
                body,
                system_prompt_id: sys_prompt_id,
                updated_at: Utc::now(),
            });
        }
        self.tpl_editor = None;
        self.push_toast(
            if id.is_some() {
                "Prompt template updated"
            } else {
                "Prompt template added"
            },
            None,
        );
        Ok(())
    }

    pub fn request_delete_prompt_template(&mut self, id: i64) {
        let Some(tpl) = self.prompt_templates.iter().find(|t| t.id == id) else {
            return;
        };
        self.confirm_delete_prompt_template = Some((id, tpl.name.clone()));
    }

    pub fn confirm_delete_prompt_template_now(&mut self) {
        let Some((id, _)) = self.confirm_delete_prompt_template.take() else {
            return;
        };
        self.delete_prompt_template(id);
    }

    pub fn delete_prompt_template(&mut self, id: i64) {
        if let Some(engine) = &self.engine {
            if let Err(err) = engine.store.delete_prompt_template(id) {
                self.push_toast(err.to_string(), None);
                return;
            }
            self.reload_ai_from_store();
        } else {
            self.prompt_templates.retain(|t| t.id != id);
            if self.last_used_template_id == Some(id) {
                self.last_used_template_id = None;
            }
        }
        self.push_toast("Prompt template deleted", None);
    }

    pub fn restore_default_prompts_now(&mut self) {
        if let Some(engine) = &self.engine {
            match engine.store.restore_default_prompts() {
                Ok(0) => {
                    self.push_toast("All default prompts are already present", None);
                }
                Ok(count) => {
                    self.reload_ai_from_store();
                    self.push_toast(format!("Restored {count} default prompt item(s)"), None);
                }
                Err(err) => {
                    self.push_toast(format!("Failed to restore defaults: {err}"), None);
                }
            }
        }
    }
}

use crate::actions::{
    BridgeDispatchResult, ClipboardPromptActionSink, PromptActionRequest, PromptActionSink,
    apply_bridge_fallback, dispatch_bridge_with_fallback,
};
use crate::ui::state::{
    AppState, ApplicationsTab, InFlightDraftMeta, NOTE_AUTOSAVE_DEBOUNCE_SECS, NoteSaveState,
    PromptTemplateEditorState, ProposalComposerState, ProposalSyncAsyncEvent,
    SystemPromptEditorState, ToastItem,
};
use crate::ui::unsaved::{
    DirtyEditor, PendingAction, PromptTemplateSnapshot, SystemPromptSnapshot, UnsavedEditorKind,
};
use chrono::Utc;
use radar_core::{
    BridgeTarget, DEFAULT_GEMINI_MODEL_ID, DraftStatus, ExecutionMode, GeminiRequest,
    MAX_STYLE_EXAMPLES, Platform, PromptTemplate, ProposalDraft, ProposalOutcome, ProposalRecord,
    ProposalStatus, ProposalSyncOutcome, ProposalSyncState, build_bridge_prompt,
    generate_with_gemini, render_prompt, render_prompt_with_examples_and_persona,
    select_style_examples, standing_consent_base_url, standing_consent_model,
    standing_consent_provider_id, test_gemini_connection_with_base, validate_custom_base_url,
};
use radar_storage::normalize_note;
use rune::TextEdit;

impl AppState {
    pub fn reload_ai_from_store(&mut self) {
        let Some(engine) = self.engine.clone() else {
            return;
        };
        if let Ok(settings) = engine.store.get_ai_settings() {
            self.gemini_model_input = TextEdit::new(&settings.gemini_model_id);
            self.gemini_base_url_input =
                TextEdit::new(settings.gemini_base_url.as_deref().unwrap_or(""));
            self.gemini_base_url_error = None;
            self.gemini_temperature_enabled = settings.gemini_temperature.is_some();
            self.gemini_temp_input = TextEdit::new(
                settings
                    .gemini_temperature
                    .map(|t| format!("{t}"))
                    .unwrap_or_default(),
            );
            self.gemini_max_tokens_input = TextEdit::new(
                settings
                    .gemini_max_output_tokens
                    .map(|m| m.to_string())
                    .unwrap_or_default(),
            );
            self.bridge_port_input = TextEdit::new(settings.bridge_port.to_string());
            self.ai_settings = settings;
        }
        if let Ok(consent) = engine.store.get_ai_standing_consent() {
            self.standing_consent = consent;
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
        if let Ok(personas) = engine.store.list_personas() {
            self.personas = personas;
        }
        self.reconcile_composer_persona_selection();
        self.reconcile_active_persona_override();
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
        if let Some(srv) = &self.bridge_server {
            self.bridge_status = srv.status();
        }
        self.gemini_key_configured = self.secrets.has_gemini_api_key().unwrap_or(false);
        self.invalidate_standing_consent_if_stale();
        self.reload_scoring_from_store();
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
        self.open_composer_inner(job_id, latest);
    }

    pub fn open_composer_for_job_draft(&mut self, job_id: i64, draft_id: i64) {
        self.open_composer_inner(job_id, Some(draft_id));
    }

    fn open_composer_inner(&mut self, job_id: i64, target_draft_id: Option<i64>) {
        let Some(job) = self.jobs.iter().find(|j| j.id == job_id).cloned() else {
            return;
        };
        let draft = target_draft_id.and_then(|did| {
            self.all_drafts
                .iter()
                .find(|d| d.id == did && d.job_id == Some(job_id))
                .cloned()
        });
        let default_sys = self
            .system_prompts
            .iter()
            .find(|p| p.is_default)
            .or_else(|| self.system_prompts.first())
            .map(|p| p.id);
        let default_tpl = self
            .last_used_template_id
            .filter(|tid| self.prompt_templates.iter().any(|t| t.id == *tid))
            .or_else(|| self.prompt_templates.first().map(|t| t.id));

        let default_persona_id = self.default_persona().map(|p| p.id.clone());
        let (mode, bridge_target, sys_id, tpl_id, persona_id, body_text, style_ids) =
            if let Some(ref d) = draft {
                let target = d
                    .provider
                    .as_deref()
                    .and_then(|p| p.parse::<BridgeTarget>().ok())
                    .unwrap_or(self.ai_settings.default_bridge_target);
                let resolved_persona = d
                    .persona_id
                    .as_deref()
                    .filter(|pid| self.personas.iter().any(|p| p.id == *pid))
                    .map(str::to_string)
                    .or_else(|| default_persona_id.clone());
                (
                    d.execution_mode
                        .unwrap_or(self.ai_settings.default_execution_mode),
                    target,
                    d.system_prompt_id.or(default_sys),
                    d.prompt_template_id.or(default_tpl),
                    resolved_persona,
                    d.draft_text.clone(),
                    d.style_example_ids.clone(),
                )
            } else {
                (
                    self.ai_settings.default_execution_mode,
                    self.ai_settings.default_bridge_target,
                    default_sys,
                    default_tpl,
                    default_persona_id,
                    String::new(),
                    Vec::new(),
                )
            };

        self.cmd_palette_open = false;
        self.settings_open = false;
        self.filter_form_open = false;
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
            include_style_examples: !style_ids.is_empty(),
            selected_example_ids: style_ids,
            body: TextEdit::new(&body_text),
            user_edited: false,
            generating: false,
            in_flight_seq: None,
            preview_prompt: String::new(),
            preview_original_chars: 0,
            preview_was_truncated: false,
            preview_required_reason: None,
        });
        self.recompute_composer_preview();
    }

    pub fn set_composer_template(&mut self, template_id: i64) {
        if let Some(c) = self.composer.as_mut() {
            c.template_id = Some(template_id);
        }
        self.last_used_template_id = Some(template_id);
        if let Some(engine) = &self.engine {
            let _ = engine.store.set_last_used_template_id(Some(template_id));
        }
        self.recompute_composer_preview();
    }

    /// Selects a persona for the current draft and in-session `#33` assistant override without
    /// mutating the global default (#31, #33).
    pub fn set_composer_persona(&mut self, persona_id: String) {
        if !self.personas.iter().any(|p| p.id == persona_id) {
            return;
        }
        self.active_persona_override_id = Some(persona_id.clone());
        if let Some(c) = self.composer.as_mut() {
            c.persona_id = Some(persona_id);
        }
        self.recompute_composer_preview();
    }

    /// Closes the `Propose` modal without ever showing the Unsaved changes dialog (#35, ADR 0001).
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

    pub fn select_composer_draft(&mut self, draft_id: i64) {
        if let Some(job_id) = self.composer.as_ref().map(|c| c.job_id) {
            self.open_composer_inner(job_id, Some(draft_id));
        }
    }

    pub fn start_new_composer_draft(&mut self) {
        if let Some(job_id) = self.composer.as_ref().map(|c| c.job_id) {
            self.open_composer_inner(job_id, None);
        }
    }

    pub fn set_composer_mode(&mut self, mode: ExecutionMode) {
        if let Some(c) = self.composer.as_mut() {
            c.mode = mode;
        }
        self.recompute_composer_preview();
    }

    pub fn toggle_composer_include_examples(&mut self) {
        let Some((platform, turn_on)) = self
            .composer
            .as_ref()
            .map(|c| (c.platform, !c.include_style_examples))
        else {
            return;
        };
        let preselected = if turn_on {
            select_style_examples(&self.sent_applications, platform, MAX_STYLE_EXAMPLES)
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
        if let Some(c) = self.composer.as_mut() {
            if let Some(pos) = c
                .selected_example_ids
                .iter()
                .position(|id| *id == proposal_id)
            {
                c.selected_example_ids.remove(pos);
            } else if c.selected_example_ids.len() < MAX_STYLE_EXAMPLES {
                c.selected_example_ids.push(proposal_id);
            }
        }
        self.recompute_composer_preview();
    }

    pub fn active_prompt_template(&self) -> Option<&PromptTemplate> {
        self.last_used_template_id
            .and_then(|tid| self.prompt_templates.iter().find(|t| t.id == tid))
            .or_else(|| self.prompt_templates.first())
    }

    /// Resolves `(effective_system_prompt_id, prompt_text)` for `tpl`:
    /// uses `tpl.system_prompt_id` if present and still valid, else falls back to the active
    /// default system prompt (`is_default == true`), else `(None, "")` (#21).
    pub fn resolve_effective_system_prompt(&self, tpl: &PromptTemplate) -> (Option<i64>, String) {
        if let Some(sid) = tpl.system_prompt_id
            && let Some(sp) = self.system_prompts.iter().find(|p| p.id == sid)
        {
            return (Some(sp.id), sp.prompt_text.clone());
        }
        if let Some(sp) = self.system_prompts.iter().find(|p| p.is_default) {
            return (Some(sp.id), sp.prompt_text.clone());
        }
        (None, String::new())
    }

    /// Runs the active prompt template (or opens Add template if zero templates exist) (#21).
    pub fn trigger_active_prompt(&mut self, job_id: i64) {
        self.prompt_menu_open = false;
        let Some(tid) = self.active_prompt_template().map(|t| t.id) else {
            self.open_new_template_editor();
            return;
        };
        self.run_prompt_template_for_job(job_id, tid);
    }

    /// Selects `template_id` as active (persisting `sync_state.last_used_template_id`), renders
    /// via `radar_core::render_prompt`, and hands `{ system, user }` + effective `system_prompt_id`
    /// to `PromptActionSink`. Leaves `is_read`, `is_bookmarked`, and `is_applied` untouched (#21).
    pub fn run_prompt_template_for_job(&mut self, job_id: i64, template_id: i64) {
        self.prompt_menu_open = false;
        let Some(tpl) = self
            .prompt_templates
            .iter()
            .find(|t| t.id == template_id)
            .cloned()
        else {
            self.push_toast("Prompt template not found", None);
            return;
        };
        let Some(job) = self.jobs.iter().find(|j| j.id == job_id).cloned() else {
            return;
        };

        // Persist last-used template selection.
        self.last_used_template_id = Some(template_id);
        if let Some(engine) = &self.engine
            && let Err(err) = engine.store.set_last_used_template_id(Some(template_id))
        {
            tracing::warn!(template_id, error = %err, "failed to persist last_used_template_id");
        }

        let (effective_sys_id, sys_text) = self.resolve_effective_system_prompt(&tpl);
        let rendered = render_prompt(&sys_text, &tpl.body, &job.job);
        let req = PromptActionRequest {
            job_id,
            template_id,
            system_prompt_id: effective_sys_id,
            rendered: &rendered,
        };
        let outcome = if let Some(sink) = self.prompt_action_sink.clone() {
            sink.execute(&req)
        } else {
            let sink = ClipboardPromptActionSink::new(self.clipboard.as_ref());
            sink.execute(&req)
        };
        match outcome {
            Ok(()) => self.push_toast(format!("Copied rendered prompt: {}", tpl.name), None),
            Err(err) => self.push_toast(format!("Failed to copy prompt: {err}"), None),
        }
    }

    pub fn recompute_composer_preview(&mut self) {
        let Some((_, _, bridge_text, original_chars, was_truncated)) =
            self.current_composer_rendered()
        else {
            return;
        };
        if let Some(c) = self.composer.as_mut() {
            c.preview_prompt = bridge_text;
            c.preview_original_chars = original_chars;
            c.preview_was_truncated = was_truncated;
        }
    }

    fn current_composer_rendered(&self) -> Option<(String, String, String, usize, bool)> {
        let comp = self.composer.as_ref()?;
        let job = self.jobs.iter().find(|j| j.id == comp.job_id)?;
        let sys_text = comp
            .system_prompt_id
            .and_then(|id| self.system_prompts.iter().find(|p| p.id == id))
            .map(|p| p.prompt_text.as_str())
            .unwrap_or("");
        let tpl_body = comp
            .template_id
            .and_then(|id| self.prompt_templates.iter().find(|t| t.id == id))
            .map(|t| t.body.as_str())
            .unwrap_or("{title}\n\n{description}");
        let examples: Vec<&ProposalRecord> = if comp.include_style_examples {
            comp.selected_example_ids
                .iter()
                .filter_map(|id| self.sent_applications.iter().find(|p| p.id == *id))
                .collect()
        } else {
            Vec::new()
        };
        let selected_persona = comp
            .persona_id
            .as_deref()
            .and_then(|id| self.personas.iter().find(|p| p.id == id))
            .or_else(|| self.default_persona());
        let rendered = render_prompt_with_examples_and_persona(
            sys_text,
            tpl_body,
            &job.job,
            &examples,
            selected_persona,
        );
        let bridge = build_bridge_prompt(&rendered);
        Some((
            rendered.system,
            rendered.user,
            bridge.text,
            bridge.original_chars,
            bridge.was_truncated,
        ))
    }

    pub fn copy_composer_prompt(&mut self) {
        let Some((_, _, bridge_text, _, _)) = self.current_composer_rendered() else {
            return;
        };
        match self.clipboard.copy_text(&bridge_text) {
            Ok(()) => self.push_toast("Prompt copied to clipboard", None),
            Err(err) => self.push_toast(format!("Copy failed: {err}"), None),
        }
    }

    pub fn paste_composer_from_clipboard(&mut self) {
        match self.clipboard.read_text() {
            Ok(txt) if !txt.is_empty() => {
                if let Some(c) = self.composer.as_mut() {
                    c.body = TextEdit::new(&txt);
                    c.user_edited = true;
                }
                self.push_toast("Pasted from clipboard", None);
            }
            Ok(_) => self.push_toast("Clipboard is empty", None),
            Err(err) => self.push_toast(format!("Paste failed: {err}"), None),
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
            .then(|| self.ai_settings.gemini_model_id.clone());
        let provider = match comp.mode {
            ExecutionMode::DirectApi => Some("gemini".to_string()),
            ExecutionMode::WebBridge => Some(comp.bridge_target.as_str().to_string()),
            ExecutionMode::Prefill => None,
        };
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
            suggested_bid: None,
            suggested_days: None,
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
            linter_flags: Vec::new(),
            persona_id,
            persona_name,
            status: DraftStatus::Draft,
            created_at: now,
            updated_at: now,
        };

        let saved_id = if let Some(engine) = &self.engine {
            if existing_id.is_some() {
                if let Err(err) = engine.store.update_draft(&draft) {
                    self.push_toast(format!("Failed to save draft: {err}"), None);
                    return None;
                }
                draft.id
            } else {
                match engine.store.create_draft(&draft) {
                    Ok(saved) => saved.id,
                    Err(err) => {
                        self.push_toast(format!("Failed to create draft: {err}"), None);
                        return None;
                    }
                }
            }
        } else if let Some(eid) = existing_id
            && let Some(slot) = self.all_drafts.iter_mut().find(|d| d.id == eid)
        {
            *slot = draft;
            eid
        } else {
            let next_id = self.all_drafts.iter().map(|d| d.id).max().unwrap_or(0) + 1;
            let mut saved = draft;
            saved.id = next_id;
            self.all_drafts.insert(0, saved);
            next_id
        };

        if let Some(engine) = &self.engine
            && let Ok(list) = engine.store.list_drafts()
        {
            self.all_drafts = list;
        }
        if let Some(c) = self.composer.as_mut() {
            c.draft_id = Some(saved_id);
        }
        Some(saved_id)
    }

    pub fn save_composer_draft(&mut self) -> Option<i64> {
        let has_text = self
            .composer
            .as_ref()
            .is_some_and(|c| !c.body.text.trim().is_empty());
        if !has_text {
            return None;
        }
        let saved_id = self.persist_composer_draft()?;
        self.push_toast("Draft saved", None);
        Some(saved_id)
    }

    fn persist_draft_from_meta(&mut self, meta: &InFlightDraftMeta, text: &str) -> Option<i64> {
        let now = Utc::now();
        let existing_id = meta.draft_id;
        let draft = ProposalDraft {
            id: existing_id.unwrap_or(0),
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
            suggested_bid: None,
            suggested_days: None,
            currency: Some("USD".into()),
            request_id: None,
            error_reason: None,
            expires_at: None,
            user_edited: meta.user_edited,
            style_example_ids: meta.style_example_ids.clone(),
            linter_flags: Vec::new(),
            persona_id: meta.persona_id.clone(),
            persona_name: meta.persona_name.clone(),
            status: DraftStatus::Draft,
            created_at: now,
            updated_at: now,
        };

        let saved_id = if let Some(engine) = &self.engine {
            if existing_id.is_some() {
                if let Err(err) = engine.store.update_draft(&draft) {
                    self.push_toast(format!("Failed to save draft: {err}"), None);
                    return None;
                }
                draft.id
            } else {
                match engine.store.create_draft(&draft) {
                    Ok(saved) => saved.id,
                    Err(err) => {
                        self.push_toast(format!("Failed to create draft: {err}"), None);
                        return None;
                    }
                }
            }
        } else if let Some(eid) = existing_id
            && let Some(slot) = self.all_drafts.iter_mut().find(|d| d.id == eid)
        {
            *slot = draft;
            eid
        } else {
            let next_id = self.all_drafts.iter().map(|d| d.id).max().unwrap_or(0) + 1;
            let mut saved = draft;
            saved.id = next_id;
            self.all_drafts.insert(0, saved);
            next_id
        };

        if let Some(engine) = &self.engine
            && let Ok(list) = engine.store.list_drafts()
        {
            self.all_drafts = list;
        }
        Some(saved_id)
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
        let model_name =
            (mode == ExecutionMode::DirectApi).then(|| self.ai_settings.gemini_model_id.clone());
        let provider = match mode {
            ExecutionMode::DirectApi => Some("gemini".to_string()),
            ExecutionMode::WebBridge => Some(target.as_str().to_string()),
            ExecutionMode::Prefill => None,
        };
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
            user_edited: comp.user_edited,
        }
    }

    pub fn run_composer_generate(&mut self) {
        let Some((system_prompt, user_prompt, bridge_prompt, _, _)) =
            self.current_composer_rendered()
        else {
            return;
        };
        let Some(mode) = self.composer.as_ref().map(|c| c.mode) else {
            return;
        };
        let target = self
            .composer
            .as_ref()
            .map(|c| c.bridge_target)
            .unwrap_or(BridgeTarget::Claude);

        if mode == ExecutionMode::WebBridge {
            // Defer saving until a reply arrives so we never toast "Draft saved"
            // or create an empty draft row before anything is in the textbox.
            let req_id = format!("draft-{}", Utc::now().timestamp_millis());
            let saved_id = self.composer.as_ref().and_then(|c| c.draft_id);
            let auto_click = self.ai_settings.auto_click_generate;

            // Non-blocking async dispatch through live BridgeServer when Tokio handle is available.
            if let (Some(srv), Some(rt)) = (self.bridge_server.clone(), self.tokio_handle.clone()) {
                let already_connected = srv.is_connected();
                let meta = self.capture_in_flight_meta(mode, target);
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
                rt.spawn(async move {
                    let result = if srv.is_connected() {
                        srv.dispatch_ai_generate_async(
                            &req_id,
                            target,
                            &prompt_owned,
                            auto_click,
                            false,
                        )
                        .await
                    } else {
                        // Reuse shared browser-launch + reconnect-grace helper so Browser bridge
                        // and Prefill behave identically when the browser is closed.
                        let (connected, launched_tab) = srv
                            .ensure_connected_or_launch(target.fresh_chat_url())
                            .await;
                        if connected {
                            srv.dispatch_ai_generate_async(
                                &req_id,
                                target,
                                &prompt_owned,
                                auto_click,
                                launched_tab,
                            )
                            .await
                        } else {
                            BridgeDispatchResult::Offline
                        }
                    };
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
        let api_key = self.secrets.read_gemini_api_key().ok().flatten();
        let Some(api_key) = api_key.filter(|k| !k.trim().is_empty()) else {
            self.push_toast(
                "Gemini API key is missing. Add it in Settings -> Drafting.",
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
        let mut req = GeminiRequest::new(
            api_key,
            &self.ai_settings.gemini_model_id,
            system_prompt,
            user_prompt,
        );
        req.base_url =
            radar_core::normalize_custom_base_url(self.ai_settings.gemini_base_url.as_deref());
        req.thinking_level = Some(self.ai_settings.gemini_thinking_level);
        req.temperature = self.ai_settings.gemini_temperature;
        req.max_output_tokens = self.ai_settings.gemini_max_output_tokens;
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

    pub fn set_applications_platform_filter(&mut self, platform: Option<Platform>) {
        if self.platform_filter == platform {
            return;
        }
        if !self.flush_active_proposal_note() {
            return;
        }
        self.platform_filter = platform;
        self.refresh_applications_search();
        self.sync_proposal_note_editor_for_selection();
    }

    pub fn set_sent_status_filter(&mut self, status: Option<ProposalStatus>) {
        if self.sent_status_filter == status {
            return;
        }
        if !self.flush_active_proposal_note() {
            return;
        }
        self.sent_status_filter = status;
        self.sync_proposal_note_editor_for_selection();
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
                    .find(|p| {
                        (self.sent_show_hidden || !p.is_hidden)
                            && self.platform_filter.is_none_or(|pf| pf == p.platform)
                            && self.sent_status_filter.is_none_or(|sf| sf == p.status)
                    })
                    .map(|p| p.id)
            });
        if self.proposal_note_id == target_id {
            return;
        }
        self.proposal_note_id = target_id;
        let saved = target_id.and_then(|pid| self.stored_note_for_proposal(pid));
        self.proposal_notes_expanded = saved.is_some();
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
            self.proposal_note_autosave_due = Some(self.last_clock + NOTE_AUTOSAVE_DEBOUNCE_SECS);
            self.proposal_note_autosave_needs_arm = true;
        } else {
            self.proposal_note_save_state = NoteSaveState::Clean;
            self.proposal_note_save_error = None;
            self.proposal_note_autosave_due = None;
            self.proposal_note_autosave_needs_arm = false;
        }
    }

    pub fn toggle_proposal_notes_expanded(&mut self) {
        self.proposal_notes_expanded = !self.proposal_notes_expanded;
    }

    /// Persists the Sent proposal private note immediately following ADR 0001 C11:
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
            if let Some(job) = self.jobs.iter_mut().find(|j| j.id == jid) {
                job.notes = saved.clone();
            }
            if let Some(results) = &mut self.search_results
                && let Some(job) = results.iter_mut().find(|j| j.id == jid)
            {
                job.notes = saved.clone();
            }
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
                if saved.is_some() {
                    self.notes_expanded = true;
                }
            }
        }
        self.proposal_note_save_error = None;
        self.proposal_note_save_state = NoteSaveState::Saved;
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
        let targets: Vec<Platform> = if let Some(platform) = self.platform_filter {
            vec![platform]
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

            if launched_tab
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
        for event in batch {
            let ProposalSyncAsyncEvent::Finished { platform, result } = event;
            self.proposal_sync_in_flight.remove(&platform);
            match result {
                Ok(run) => {
                    self.proposal_sync_states.insert(platform, run.sync_state);
                    self.reload_ai_from_store();
                    if self.applications_search_results_sent.is_some() {
                        self.refresh_applications_search();
                    }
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

    // --- Settings -> Drafting actions ---

    pub fn request_save_gemini_api_key(&mut self) {
        let key = self.gemini_key_input.text.trim().to_string();
        if key.is_empty() {
            self.push_toast("Enter a Gemini API key first", None);
            return;
        }
        if !self.ai_settings.gemini_privacy_confirmed {
            self.pending_gemini_key_save = Some(key);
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
        if let Some(key) = self.pending_gemini_key_save.take() {
            self.commit_gemini_api_key(&key);
        }
    }

    pub fn cancel_gemini_privacy_dialog(&mut self) {
        self.gemini_privacy_dialog_open = false;
        self.pending_gemini_key_save = None;
    }

    fn commit_gemini_api_key(&mut self, key: &str) {
        match self.secrets.store_gemini_api_key(key) {
            Ok(()) => {
                self.gemini_key_configured = true;
                self.gemini_key_input = TextEdit::new("").secure();
                let cleared = self.clear_standing_consent_internal();
                self.push_toast(
                    if cleared {
                        "Gemini API key saved — standing consent cleared"
                    } else {
                        "Gemini API key saved to KWallet"
                    },
                    None,
                );
            }
            Err(err) => self.push_toast(format!("Failed to save key: {err}"), None),
        }
    }

    pub fn delete_gemini_api_key(&mut self) {
        let _ = self.secrets.delete_gemini_api_key();
        self.gemini_key_configured = false;
        self.gemini_test_status = None;
        let cleared = self.clear_standing_consent_internal();
        self.push_toast(
            if cleared {
                "Gemini API key removed — standing consent cleared"
            } else {
                "Gemini API key removed from KWallet"
            },
            None,
        );
    }

    pub fn save_ai_settings_inputs(&mut self) {
        let prev_binding = (
            standing_consent_provider_id(&self.ai_settings),
            standing_consent_model(&self.ai_settings),
            standing_consent_base_url(&self.ai_settings),
        );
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
        let model = self.gemini_model_input.text.trim();
        self.ai_settings.gemini_model_id = if model.is_empty() {
            DEFAULT_GEMINI_MODEL_ID.to_string()
        } else {
            model.to_string()
        };
        if self.gemini_temperature_enabled {
            if let Ok(t) = self.gemini_temp_input.text.trim().parse::<f64>() {
                self.ai_settings.gemini_temperature = Some(t.clamp(0.0, 2.0));
            } else if self.ai_settings.gemini_temperature.is_none() {
                self.ai_settings.gemini_temperature = Some(0.4);
            }
        } else {
            self.ai_settings.gemini_temperature = None;
        }
        let max_tok_raw = self.gemini_max_tokens_input.text.trim();
        if max_tok_raw.is_empty() {
            self.ai_settings.gemini_max_output_tokens = None;
        } else if let Ok(mt) = max_tok_raw.parse::<u32>() {
            self.ai_settings.gemini_max_output_tokens = Some(mt.clamp(16, 65_536));
        }
        if let Ok(p) = self.bridge_port_input.text.trim().parse::<u16>()
            && p > 0
        {
            self.ai_settings.bridge_port = p;
        }
        let next_provider = standing_consent_provider_id(&self.ai_settings);
        let next_model = standing_consent_model(&self.ai_settings);
        let next_base = standing_consent_base_url(&self.ai_settings);
        let next_binding = (next_provider.clone(), next_model, next_base);
        let key_rev = self.secrets.provider_key_revision(&next_provider);

        let consent_cleared = if let Some(engine) = &self.engine {
            match engine
                .store
                .update_ai_settings_and_invalidate_consent(&self.ai_settings, key_rev)
            {
                Ok(cleared) => {
                    if cleared || !self.is_active_standing_consent_valid() {
                        self.standing_consent = radar_core::AiStandingConsent::cleared();
                    }
                    cleared
                }
                Err(err) => {
                    self.push_toast(format!("Failed to save drafting settings: {err}"), None);
                    return;
                }
            }
        } else if prev_binding != next_binding {
            self.clear_standing_consent_internal()
        } else {
            self.invalidate_standing_consent_if_stale()
        };

        self.push_toast(
            if consent_cleared {
                "Drafting settings saved — standing consent cleared"
            } else {
                "Drafting settings saved"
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
        let model_id = if self.gemini_model_input.text.trim().is_empty() {
            DEFAULT_GEMINI_MODEL_ID.to_string()
        } else {
            self.gemini_model_input.text.trim().to_string()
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
        let slot = std::sync::Arc::clone(&self.gemini_test_async_result);
        let engine_opt = self.engine.clone();
        rt.spawn(async move {
            let res = test_gemini_connection_with_base(
                transport.as_ref(),
                &key,
                &model_id,
                base_url.as_deref(),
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
        if self.is_system_prompt_dirty() {
            self.unsaved_dialog = Some(crate::ui::unsaved::UnsavedChangesDialog {
                editor: UnsavedEditorKind::SystemPrompt,
                pending: PendingAction::CloseModal,
            });
            return;
        }
        self.sys_prompt_editor = None;
    }

    pub fn open_new_system_prompt_editor(&mut self) {
        if self.is_system_prompt_dirty() {
            self.unsaved_dialog = Some(crate::ui::unsaved::UnsavedChangesDialog {
                editor: UnsavedEditorKind::SystemPrompt,
                pending: PendingAction::SwitchItem { id: "new".into() },
            });
            return;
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
        {
            self.unsaved_dialog = Some(crate::ui::unsaved::UnsavedChangesDialog {
                editor: UnsavedEditorKind::SystemPrompt,
                pending: PendingAction::SwitchItem { id: id.to_string() },
            });
            return;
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
        let _ = self.try_save_system_prompt_editor();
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
        if self.is_template_dirty() {
            self.unsaved_dialog = Some(crate::ui::unsaved::UnsavedChangesDialog {
                editor: UnsavedEditorKind::PromptTemplate,
                pending: PendingAction::CloseModal,
            });
            return;
        }
        self.tpl_editor = None;
    }

    pub fn open_new_template_editor(&mut self) {
        if self.is_template_dirty() {
            self.unsaved_dialog = Some(crate::ui::unsaved::UnsavedChangesDialog {
                editor: UnsavedEditorKind::PromptTemplate,
                pending: PendingAction::SwitchItem { id: "new".into() },
            });
            return;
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
        if self.is_template_dirty() && self.tpl_editor.as_ref().and_then(|e| e.id) != Some(id) {
            self.unsaved_dialog = Some(crate::ui::unsaved::UnsavedChangesDialog {
                editor: UnsavedEditorKind::PromptTemplate,
                pending: PendingAction::SwitchItem { id: id.to_string() },
            });
            return;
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
        let _ = self.try_save_template_editor();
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

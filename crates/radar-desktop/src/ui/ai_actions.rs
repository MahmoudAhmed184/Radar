use crate::actions::{BridgeDispatchResult, apply_bridge_fallback, dispatch_bridge_with_fallback};
use crate::ui::state::{
    AppState, PromptTemplateEditorState, ProposalComposerState, SystemPromptEditorState,
};
use chrono::Utc;
use radar_core::{
    BridgeTarget, DEFAULT_GEMINI_MODEL_ID, DraftStatus, ExecutionMode, GeminiRequest,
    MAX_STYLE_EXAMPLES, ProposalDraft, ProposalRecord, build_bridge_prompt, generate_with_gemini,
    render_prompt_with_examples, select_style_examples, test_gemini_connection,
};
use rune::TextEdit;

impl AppState {
    pub fn reload_ai_from_store(&mut self) {
        let Some(engine) = self.engine.clone() else {
            return;
        };
        if let Ok(settings) = engine.store.get_ai_settings() {
            self.gemini_model_input = TextEdit::new(&settings.gemini_model_id);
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
        if let Ok(sps) = engine.store.list_system_prompts() {
            self.system_prompts = sps;
        }
        if let Ok(tpls) = engine.store.list_prompt_templates() {
            self.prompt_templates = tpls;
        }
        if let Ok(last_tpl) = engine.store.get_last_used_template_id() {
            self.last_used_template_id = last_tpl;
        }
        if let Ok(props) = engine.store.list_proposals(false) {
            self.submitted_proposals = props;
        }
        if let Ok(drafts) = engine.store.list_drafts() {
            self.all_drafts = drafts;
        }
        if let Some(srv) = &self.bridge_server {
            self.bridge_status = srv.status();
        }
        self.gemini_key_configured = self.secrets.has_gemini_api_key().unwrap_or(false);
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

        let (mode, bridge_target, sys_id, tpl_id, body_text, past_ids) = if let Some(ref d) = draft
        {
            let target = d
                .provider
                .as_deref()
                .and_then(|p| p.parse::<BridgeTarget>().ok())
                .unwrap_or(self.ai_settings.default_bridge_target);
            (
                d.execution_mode
                    .unwrap_or(self.ai_settings.default_execution_mode),
                target,
                d.system_prompt_id.or(default_sys),
                d.prompt_template_id.or(default_tpl),
                d.draft_text.clone(),
                d.past_proposal_ids.clone(),
            )
        } else {
            (
                self.ai_settings.default_execution_mode,
                self.ai_settings.default_bridge_target,
                default_sys,
                default_tpl,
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
            include_past_proposals: !past_ids.is_empty(),
            selected_example_ids: past_ids,
            body: TextEdit::new(&body_text),
            user_edited: false,
            generating: false,
            preview_prompt: String::new(),
            preview_original_chars: 0,
            preview_was_truncated: false,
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

    pub fn close_composer(&mut self) {
        let should_autosave = if let Some(comp) = self.composer.as_ref() {
            let current = comp.body.text.trim();
            if current.is_empty() {
                false
            } else if let Some(did) = comp.draft_id {
                self.all_drafts
                    .iter()
                    .find(|d| d.id == did)
                    .map(|d| d.draft_text.trim() != current)
                    .unwrap_or(true)
            } else {
                true
            }
        } else {
            false
        };
        if should_autosave {
            let _ = self.save_composer_draft();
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
            .map(|c| (c.platform, !c.include_past_proposals))
        else {
            return;
        };
        let preselected = if turn_on {
            select_style_examples(&self.submitted_proposals, platform, MAX_STYLE_EXAMPLES)
        } else {
            Vec::new()
        };
        if let Some(c) = self.composer.as_mut() {
            c.include_past_proposals = turn_on;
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

    pub fn recompute_composer_preview(&mut self) {
        let Some(ref comp) = self.composer else {
            return;
        };
        let Some(job) = self.jobs.iter().find(|j| j.id == comp.job_id) else {
            return;
        };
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
        let examples: Vec<&ProposalRecord> = if comp.include_past_proposals {
            comp.selected_example_ids
                .iter()
                .filter_map(|id| self.submitted_proposals.iter().find(|p| p.id == *id))
                .collect()
        } else {
            Vec::new()
        };
        let rendered = render_prompt_with_examples(sys_text, tpl_body, &job.job, &examples);
        let bridge_payload = build_bridge_prompt(&rendered);
        if let Some(c) = self.composer.as_mut() {
            c.preview_prompt = bridge_payload.text;
            c.preview_original_chars = bridge_payload.original_chars;
            c.preview_was_truncated = bridge_payload.was_truncated;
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
        let examples: Vec<&ProposalRecord> = if comp.include_past_proposals {
            comp.selected_example_ids
                .iter()
                .filter_map(|id| self.submitted_proposals.iter().find(|p| p.id == *id))
                .collect()
        } else {
            Vec::new()
        };
        let rendered = render_prompt_with_examples(sys_text, tpl_body, &job.job, &examples);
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
        let now = Utc::now();
        let existing_id = comp.draft_id;
        let model_name = (comp.mode == ExecutionMode::DirectApi)
            .then(|| self.ai_settings.gemini_model_id.clone());
        let provider = match comp.mode {
            ExecutionMode::DirectApi => Some("gemini".to_string()),
            ExecutionMode::WebBridge => Some(comp.bridge_target.as_str().to_string()),
            ExecutionMode::QuickApply => None,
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
            past_proposal_ids: if comp.include_past_proposals {
                comp.selected_example_ids.clone()
            } else {
                Vec::new()
            },
            linter_flags: Vec::new(),
            persona_id: None,
            persona_name: None,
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
                if let Some(c) = self.composer.as_mut() {
                    c.generating = true;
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
                        // If the browser is already running, give its MV3 worker a brief window
                        // to reconnect before launching a new window straight to the chat URL.
                        let (connected, launched_tab) = if crate::actions::is_browser_running() {
                            if srv.wait_connected(std::time::Duration::from_secs(2)).await {
                                (true, false)
                            } else {
                                let _ = crate::actions::launch_browser_window(Some(
                                    target.fresh_chat_url(),
                                ));
                                (
                                    srv.wait_connected(std::time::Duration::from_secs(20)).await,
                                    true,
                                )
                            }
                        } else {
                            let _ = crate::actions::launch_browser_window(Some(
                                target.fresh_chat_url(),
                            ));
                            (
                                srv.wait_connected(std::time::Duration::from_secs(25)).await,
                                true,
                            )
                        };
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
        req.thinking_level = Some(self.ai_settings.gemini_thinking_level);
        req.temperature = self.ai_settings.gemini_temperature;
        req.max_output_tokens = self.ai_settings.gemini_max_output_tokens;
        if let Some(c) = self.composer.as_mut() {
            c.generating = true;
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
        let outcome = apply_bridge_fallback(
            result,
            self.clipboard.as_ref(),
            self.url_launcher.as_ref(),
            target,
            &prompt,
        );
        self.apply_bridge_outcome_to_composer(saved_id, outcome);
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
        let toast_msg = match outcome {
            Ok(text) => {
                if let Some(c) = self.composer.as_mut() {
                    c.generating = false;
                    c.body = TextEdit::new(&text);
                    let _ = self.persist_composer_draft();
                    Some("Draft generated".to_string())
                } else {
                    if draft_id > 0
                        && let Some(d) = self.all_drafts.iter_mut().find(|d| d.id == draft_id)
                    {
                        d.draft_text = text;
                        if let Some(eng) = &self.engine {
                            let _ = eng.store.update_draft(d);
                        }
                    }
                    None
                }
            }
            Err(err) => {
                if let Some(c) = self.composer.as_mut() {
                    c.generating = false;
                    Some(format!("Generation failed: {err}"))
                } else {
                    None
                }
            }
        };
        if let Some(msg) = toast_msg {
            self.push_toast(msg, None);
        }
        true
    }

    pub fn delete_submitted_proposal(&mut self, id: i64) {
        if let Some(engine) = &self.engine {
            let _ = engine.store.delete_proposal(id);
            self.reload_ai_from_store();
        } else {
            self.submitted_proposals.retain(|p| p.id != id);
        }
        self.push_toast("Application removed", None);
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
                self.push_toast("Gemini API key saved to KWallet", None);
            }
            Err(err) => self.push_toast(format!("Failed to save key: {err}"), None),
        }
    }

    pub fn delete_gemini_api_key(&mut self) {
        let _ = self.secrets.delete_gemini_api_key();
        self.gemini_key_configured = false;
        self.gemini_test_status = None;
        self.push_toast("Gemini API key removed from KWallet", None);
    }

    pub fn save_ai_settings_inputs(&mut self) {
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
        if let Some(engine) = &self.engine {
            let _ = engine.store.update_ai_settings(&self.ai_settings);
        }
        self.push_toast("Drafting settings saved", None);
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
        self.gemini_testing = true;
        self.gemini_test_status = Some("Testing...".into());
        let slot = std::sync::Arc::clone(&self.gemini_test_async_result);
        let engine_opt = self.engine.clone();
        rt.spawn(async move {
            let res = test_gemini_connection(transport.as_ref(), &key, &model_id)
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

    pub fn open_new_system_prompt_editor(&mut self) {
        self.sys_prompt_editor = Some(SystemPromptEditorState {
            id: None,
            name: TextEdit::new(""),
            body: TextEdit::new(""),
            is_default: self.system_prompts.is_empty(),
            error: None,
        });
    }

    pub fn open_edit_system_prompt_editor(&mut self, id: i64) {
        let Some(sp) = self.system_prompts.iter().find(|p| p.id == id).cloned() else {
            return;
        };
        self.sys_prompt_editor = Some(SystemPromptEditorState {
            id: Some(sp.id),
            name: TextEdit::new(&sp.name),
            body: TextEdit::new(&sp.prompt_text),
            is_default: sp.is_default,
            error: None,
        });
    }

    pub fn save_system_prompt_editor(&mut self) {
        let Some(ed) = self.sys_prompt_editor.as_ref() else {
            return;
        };
        let id = ed.id;
        let name = ed.name.text.trim().to_string();
        let body = ed.body.text.trim().to_string();
        let is_default = ed.is_default;
        if name.is_empty() || body.is_empty() {
            if let Some(e) = self.sys_prompt_editor.as_mut() {
                e.error = Some("Both name and instructions are required.".into());
            }
            return;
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
                if let Some(e) = self.sys_prompt_editor.as_mut() {
                    e.error = Some(err.to_string());
                }
                return;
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
    }

    pub fn set_default_system_prompt(&mut self, id: i64) {
        if let Some(engine) = &self.engine {
            let _ = engine.store.set_default_system_prompt(id);
            self.reload_ai_from_store();
        } else {
            for sp in &mut self.system_prompts {
                sp.is_default = sp.id == id;
            }
        }
    }

    pub fn delete_system_prompt(&mut self, id: i64) {
        if let Some(engine) = &self.engine {
            let _ = engine.store.delete_system_prompt(id);
            self.reload_ai_from_store();
        } else {
            self.system_prompts.retain(|s| s.id != id);
        }
    }

    pub fn open_new_template_editor(&mut self) {
        self.tpl_editor = Some(PromptTemplateEditorState {
            id: None,
            name: TextEdit::new(""),
            category: TextEdit::new(""),
            body: TextEdit::new(""),
            error: None,
        });
    }

    pub fn open_edit_template_editor(&mut self, id: i64) {
        let Some(tpl) = self.prompt_templates.iter().find(|t| t.id == id).cloned() else {
            return;
        };
        self.tpl_editor = Some(PromptTemplateEditorState {
            id: Some(tpl.id),
            name: TextEdit::new(&tpl.name),
            category: TextEdit::new(tpl.category.as_deref().unwrap_or("")),
            body: TextEdit::new(&tpl.body),
            error: None,
        });
    }

    pub fn insert_template_placeholder(&mut self, placeholder: &str) {
        let Some(ed) = self.tpl_editor.as_mut() else {
            return;
        };
        let token = format!("{{{placeholder}}}");
        let mut next = ed.body.text.clone();
        if !next.is_empty() && !next.ends_with([' ', '\n']) {
            next.push(' ');
        }
        next.push_str(&token);
        ed.body = TextEdit::new(&next);
    }

    pub fn save_template_editor(&mut self) {
        let Some(ed) = self.tpl_editor.as_ref() else {
            return;
        };
        let id = ed.id;
        let name = ed.name.text.trim().to_string();
        let category = ed.category.text.trim().to_string();
        let cat_opt = (!category.is_empty()).then_some(category.as_str());
        let body = ed.body.text.trim().to_string();
        if name.is_empty() || body.is_empty() {
            if let Some(e) = self.tpl_editor.as_mut() {
                e.error = Some("Both template name and body are required.".into());
            }
            return;
        }
        if let Some(engine) = &self.engine {
            let res = match id {
                Some(existing) => engine
                    .store
                    .update_prompt_template(existing, &name, cat_opt, &body, None),
                None => engine
                    .store
                    .create_prompt_template(&name, cat_opt, &body, None)
                    .map(|_| ()),
            };
            if let Err(err) = res {
                if let Some(e) = self.tpl_editor.as_mut() {
                    e.error = Some(err.to_string());
                }
                return;
            }
            self.reload_ai_from_store();
        } else if let Some(existing) = id
            && let Some(slot) = self.prompt_templates.iter_mut().find(|t| t.id == existing)
        {
            slot.name = name;
            slot.category = cat_opt.map(ToOwned::to_owned);
            slot.body = body;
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
                system_prompt_id: None,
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
    }

    pub fn delete_prompt_template(&mut self, id: i64) {
        if let Some(engine) = &self.engine {
            let _ = engine.store.delete_prompt_template(id);
            self.reload_ai_from_store();
        } else {
            self.prompt_templates.retain(|t| t.id != id);
        }
    }

    pub fn restore_default_prompts_now(&mut self) {
        if let Some(engine) = &self.engine {
            let count = engine.store.restore_default_prompts().unwrap_or(0);
            self.reload_ai_from_store();
            self.push_toast(format!("Restored {count} default prompt item(s)"), None);
        }
    }
}

use crate::actions::AutofillDispatchOutcome;
use crate::ui::state::{AppState, SettingsTab, ToastItem};
use crate::ui::theme::{
    SplitButtonPalette, apply_split_segment_skin, split_button_shell, split_menu_item,
};
use chrono::{Duration, Utc};
use radar_core::{
    DEFAULT_TEMPLATE_MAX_CHARS, DraftStatus, ExecutionMode, PREFILL_TTL_SECS, PrefillCapability,
    PrefillFormLimits, PrefillNumbers, PrefillRequest, ResolvedDefaultTemplate,
    TemplateMatchReason, compute_prefill_numbers, generate_uuid_v4, job_category_lookup_keys,
    normalize_template_category, prefill_capability, validate_prefill_url,
};
use radar_storage::{QueuePrefillDraftParams, QueuePrefillResult};
use rune::{Direction, El, ScrollSpec, col, el, icon, row, spacer, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Callout, ControlSize, Dialog, Divider, Kit,
    Placement, Popover, ScrollBar,
};
use rune_theme_opencode::icons as ic;

/// Preview modal state for Prefill (`#19`, `#32`).
#[derive(Debug, Clone)]
pub struct PrefillPreviewState {
    pub job_id: i64,
    pub job_title: String,
    pub platform: radar_core::Platform,
    pub job_url: String,
    pub numbers: PrefillNumbers,
    pub resolved: ResolvedDefaultTemplate,
}

/// Pending confirmation when triggering Prefill on an already-applied job (`is_applied == true`).
#[derive(Debug, Clone)]
pub struct PrefillAlreadyAppliedDialog {
    pub job_id: i64,
    pub job_title: String,
}

/// Pending confirmation when an active `queued` draft has `user_edited = 1`.
#[derive(Debug, Clone)]
pub struct PrefillOverwriteDialog {
    pub job_id: i64,
    pub job_title: String,
}

/// Background completion event delivered from the `#14` bridge transport.
pub(crate) struct PrefillAsyncResult {
    pub request_id: String,
    pub job_url: String,
    pub proposal_text: String,
    pub assistant_job_id: Option<i64>,
    pub draft_id: Option<i64>,
    pub preserve_draft_on_failure: bool,
    pub outcome: AutofillDispatchOutcome,
}

/// Resolves the best matching static `DefaultTemplate` from the in-memory list when no engine
/// is attached (demo / headless scenes), matching `DesktopStore::resolve_default_template_for_job`.
pub fn resolve_template_in_memory(
    templates: &[radar_core::DefaultTemplate],
    platform: radar_core::Platform,
    raw_category: Option<&str>,
) -> Option<ResolvedDefaultTemplate> {
    for key in job_category_lookup_keys(platform, raw_category) {
        if let Some(tpl) = templates
            .iter()
            .find(|t| t.normalized_category.as_deref() == Some(key.as_str()))
        {
            return Some(ResolvedDefaultTemplate {
                template: tpl.clone(),
                reason: TemplateMatchReason::CategoryMatch,
            });
        }
    }
    templates
        .iter()
        .find(|t| t.is_default)
        .cloned()
        .map(|template| ResolvedDefaultTemplate {
            template,
            reason: TemplateMatchReason::GlobalDefault,
        })
}

/// Renders the **Prefill** split button placed in the Inbox reading pane top bar (`#19`, ADR 0001).
pub fn split_button(
    s: &AppState,
    job_id: i64,
    platform: radar_core::Platform,
    k: &Kit,
    layer: &mut Vec<El>,
) -> El {
    let cap = prefill_capability(platform);
    let enabled = cap.is_enabled();
    let disabled_reason = cap.disabled_reason();

    let palette = SplitButtonPalette::success(k, enabled);

    let mut main_btn = Button::new("Prefill")
        .icon(&ic::CIRCLE_CHECK)
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Regular)
        .skin_with(move |skin| apply_split_segment_skin(skin, palette))
        .disabled(!enabled)
        .on_press(move |st: &mut AppState| st.trigger_prefill(job_id));
    if let Some(reason) = disabled_reason {
        main_btn = main_btn.help(reason);
    }
    let main_el = main_btn
        .build(k)
        .key("prefill-btn")
        .label(if let Some(reason) = disabled_reason {
            format!("Prefill unavailable: {reason}")
        } else {
            "Prefill".to_string()
        })
        .radius(0.0);

    let menu_open = s.prefill_menu_open;
    let mut chev_btn = Button::new("")
        .icon(&ic::CHEVRON_DOWN)
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Regular)
        .skin_with(move |skin| apply_split_segment_skin(skin, palette))
        .on_press(move |st: &mut AppState| {
            st.prompt_menu_open = false;
            st.prefill_menu_open = !st.prefill_menu_open;
        });
    if let Some(reason) = disabled_reason {
        chev_btn = chev_btn.help(reason);
    }
    let chev_el = chev_btn
        .build(k)
        .key("prefill-menu-btn")
        .label("Prefill options")
        .expanded(menu_open)
        .w(26.0)
        .px(0.0)
        .radius(0.0);

    let mut menu_body = col().key("prefill-menu-list").w_full().gap(2.0);
    if enabled {
        let assistant_busy = s.assistant_in_flight.get(&job_id).copied();
        let assistant_label = assistant_busy
            .map(|stage| stage.busy_label())
            .unwrap_or("Prefill with Assistant");
        menu_body = menu_body
            .child(split_menu_item(
                "prefill-menu-assistant",
                assistant_label,
                &ic::PROMPT,
                k,
                move |st: &mut AppState| {
                    st.prefill_menu_open = false;
                    st.trigger_prefill_with_assistant(job_id, false);
                },
            ))
            .child(split_menu_item(
                "prefill-menu-preview",
                "Preview template…",
                &ic::OUTLINE_EYE,
                k,
                move |st: &mut AppState| {
                    st.prefill_menu_open = false;
                    st.open_prefill_preview(job_id);
                },
            ))
            .child(split_menu_item(
                "prefill-menu-apply",
                "Prefill now",
                &ic::CIRCLE_CHECK,
                k,
                move |st: &mut AppState| {
                    st.prefill_menu_open = false;
                    st.trigger_prefill(job_id);
                },
            ))
            .child(el().py(2.0).child(Divider::horizontal().build(k)));
    } else if let Some(reason) = disabled_reason {
        menu_body = menu_body
            .child(
                text(reason)
                    .key("prefill-menu-disabled-reason")
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .px(8.0)
                    .py(6.0),
            )
            .child(split_menu_item(
                "prefill-menu-assistant",
                "Prefill with Assistant",
                &ic::PROMPT,
                k,
                move |st: &mut AppState| {
                    st.prefill_menu_open = false;
                    st.trigger_prefill_with_assistant(job_id, false);
                },
            ));
    }
    menu_body = menu_body.child(split_menu_item(
        "prefill-menu-manage",
        "Manage templates…",
        &ic::SLIDERS,
        k,
        |st: &mut AppState| {
            st.prefill_menu_open = false;
            st.open_settings(SettingsTab::Templates);
        },
    ));

    Popover::new("prefill-menu")
        .open(menu_open)
        .anchor_key("prefill-split")
        .placement(Placement::BottomEnd)
        .gutter(4.0)
        .padding(4.0)
        .min_width(188.0)
        .max_width(280.0)
        .label("Prefill options")
        .close_on_escape(true)
        .exclude_dismiss_key("prefill-menu-btn")
        .on_close(|st: &mut AppState| st.prefill_menu_open = false)
        .child(menu_body)
        .build_overlay(k, layer);

    split_button_shell(
        "prefill-split",
        main_el,
        "prefill-split-divider",
        chev_el,
        palette,
        k,
    )
}

/// Renders the **Prefill Preview** modal showing the resolved static template,
/// match reason, optional bid amount, and `Direction::Auto` body preview.
pub fn build_preview_dialog(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    let Some(ref preview) = s.prefill_preview else {
        return;
    };
    let job_id = preview.job_id;
    let match_badge = match preview.resolved.reason {
        TemplateMatchReason::CategoryMatch => Badge::new("Category match")
            .variant(BadgeVariant::Success)
            .build(k),
        TemplateMatchReason::GlobalDefault => Badge::new("Global default")
            .variant(BadgeVariant::Subtle)
            .build(k),
    };
    let (bid_label, bid_variant) = match (preview.numbers.bid_usd, preview.numbers.bid_skip_reason)
    {
        (Some(bid), _) => (format!("Bid: ${bid}"), BadgeVariant::Subtle),
        (None, Some(reason)) => (
            format!("Bid: Blank ({})", reason.display_label()),
            BadgeVariant::Warning,
        ),
        (None, None) => ("Bid: Blank".to_string(), BadgeVariant::Subtle),
    };
    let (days_label, days_variant) = match (
        preview.numbers.delivery_days,
        preview.numbers.duration_skip_reason,
    ) {
        (Some(1), _) => ("Delivery: 1 day".to_string(), BadgeVariant::Subtle),
        (Some(days), _) => (format!("Delivery: {days} days"), BadgeVariant::Subtle),
        (None, Some(reason)) => (
            format!("Delivery: Blank ({})", reason.display_label()),
            BadgeVariant::Warning,
        ),
        (None, None) => ("Delivery: Blank".to_string(), BadgeVariant::Subtle),
    };

    let header_meta = col()
        .w_full()
        .gap(6.0)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .flex_wrap()
                .child(
                    text(preview.resolved.template.name.clone())
                        .font(k.ty.body_medium)
                        .color(k.c.text_base)
                        .dir(Direction::Auto),
                )
                .child(match_badge),
        )
        .child(
            text(preview.job_title.clone())
                .font(k.ty.small)
                .color(k.c.text_faint)
                .w_full()
                .wrap()
                .dir(Direction::Auto),
        )
        .child(
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .flex_wrap()
                .child(
                    Badge::new(bid_label)
                        .variant(bid_variant)
                        .build(k)
                        .key("prefill-preview-bid-badge"),
                )
                .child(
                    Badge::new(days_label)
                        .variant(days_variant)
                        .build(k)
                        .key("prefill-preview-days-badge"),
                ),
        );

    let body_box = col()
        .key("prefill-preview-body-scroll")
        .w_full()
        .h(260.0)
        .min_h(120.0)
        .radius(k.radius.md)
        .fill(k.c.bg_base)
        .border(0.5, k.c.border_muted)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(
            col().w_full().padding(14.0).child(
                text(preview.resolved.template.body.clone())
                    .font(k.ty.ui)
                    .color(k.c.text_base)
                    .w_full()
                    .wrap()
                    .dir(Direction::Auto),
            ),
        )
        .scroll_bar(k);

    let note = row()
        .w_full()
        .gap(6.0)
        .center_y()
        .child(icon(&ic::INFO, 13.0).color(k.c.icon_faint))
        .child(
            text("Static plain text — no {placeholder} interpolation. Prefill only; you review and submit manually.")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .wrap(),
        );

    let content = col()
        .w_full()
        .gap(12.0)
        .child(header_meta)
        .child(Divider::horizontal().build(k))
        .child(body_box)
        .child(note);

    let footer = row()
        .w_full()
        .gap(8.0)
        .child(
            Button::new("Manage templates")
                .variant(ButtonVariant::Ghost)
                .on_press(|st: &mut AppState| {
                    st.prefill_preview = None;
                    st.open_settings(SettingsTab::Templates);
                })
                .build(k)
                .key("prefill-preview-manage-btn"),
        )
        .child(spacer())
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Neutral)
                .on_press(|st: &mut AppState| st.prefill_preview = None)
                .build(k)
                .key("prefill-preview-cancel-btn"),
        )
        .child(
            Button::new("Copy & Open")
                .icon(&ic::COPY)
                .variant(ButtonVariant::Neutral)
                .on_press(|st: &mut AppState| st.copy_and_open_from_preview())
                .build(k)
                .key("prefill-preview-copy-open-btn"),
        )
        .child(
            Button::new("Prefill")
                .icon(&ic::CIRCLE_CHECK)
                .variant(ButtonVariant::Contrast)
                .on_press(move |st: &mut AppState| {
                    st.prefill_preview = None;
                    st.trigger_prefill(job_id);
                })
                .build(k)
                .key("prefill-preview-apply-btn"),
        );

    Dialog::new("prefill-preview", "Prefill Preview")
        .open(true)
        .width(640.0)
        .fit()
        .body_padded(true)
        .on_close(|st: &mut AppState| st.prefill_preview = None)
        .child(content)
        .footer(footer)
        .build(k, layer);
}

/// Alert dialog shown before queueing Prefill on a job already under Applications (`is_applied == true`).
/// Default focus stays on **Cancel** so accidental `A` then `Enter` never queues a duplicate.
pub fn build_already_applied_dialog(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    let Some(ref dlg) = s.prefill_already_applied else {
        return;
    };
    let job_id = dlg.job_id;
    let body = col()
        .w_full()
        .gap(8.0)
        .child(
            text(format!(
                "\"{}\" is already marked under Applications. Queue another Prefill draft anyway?",
                dlg.job_title
            ))
            .font(k.ty.ui)
            .color(k.c.text_muted)
            .w_full()
            .wrap()
            .dir(Direction::Auto),
        )
        .child(
            el().child(
                text("Prefill never submits automatically and leaves Applications unchanged.")
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .wrap(),
            ),
        );

    let footer = row()
        .w_full()
        .gap(8.0)
        .child(spacer())
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Contrast)
                .on_press(|st: &mut AppState| st.prefill_already_applied = None)
                .build(k)
                .key("prefill-already-applied-cancel"),
        )
        .child(
            Button::new("Queue anyway")
                .variant(ButtonVariant::Neutral)
                .on_press(move |st: &mut AppState| {
                    st.prefill_already_applied = None;
                    st.execute_prefill(job_id, false, true);
                })
                .build(k)
                .key("prefill-already-applied-confirm"),
        );

    Dialog::alert("prefill-already-applied", "Already in Applications")
        .open(true)
        .width(440.0)
        .fit()
        .body_padded(true)
        .on_close(|st: &mut AppState| st.prefill_already_applied = None)
        .child(body)
        .footer(footer)
        .build(k, layer);
}

/// Alert dialog shown when superseding an active `queued` draft with `user_edited = 1` (ADR 0001).
pub fn build_overwrite_user_edited_dialog(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    let Some(ref dlg) = s.prefill_overwrite_confirm else {
        return;
    };
    let job_id = dlg.job_id;
    let body = Callout::warning()
        .title("Active draft has manual edits")
        .description(format!(
            "A queued Prefill draft for \"{}\" has been manually edited. Overwrite it with the static template?",
            dlg.job_title
        ))
        .build(k)
        .key("prefill-overwrite-warning");

    let footer = row()
        .w_full()
        .gap(8.0)
        .child(spacer())
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Contrast)
                .on_press(|st: &mut AppState| st.prefill_overwrite_confirm = None)
                .build(k)
                .key("prefill-overwrite-cancel"),
        )
        .child(
            Button::new("Overwrite draft")
                .variant(ButtonVariant::Danger)
                .on_press(move |st: &mut AppState| {
                    st.prefill_overwrite_confirm = None;
                    st.execute_prefill(job_id, true, true);
                })
                .build(k)
                .key("prefill-overwrite-confirm"),
        );

    Dialog::alert("prefill-overwrite", "Overwrite edited draft?")
        .open(true)
        .width(460.0)
        .fit()
        .body_padded(true)
        .on_close(|st: &mut AppState| st.prefill_overwrite_confirm = None)
        .child(body)
        .footer(footer)
        .build(k, layer);
}

impl AppState {
    fn resolve_template_for_job_state(
        &self,
        platform: radar_core::Platform,
        raw_category: Option<&str>,
    ) -> Option<ResolvedDefaultTemplate> {
        if let Some(engine) = &self.engine {
            engine
                .store
                .resolve_default_template_for_job(platform, raw_category)
                .ok()
                .flatten()
        } else {
            resolve_template_in_memory(&self.default_templates, platform, raw_category)
        }
    }

    pub fn open_prefill_preview(&mut self, job_id: i64) {
        let Some(job) = self.jobs.iter().find(|j| j.id == job_id).cloned() else {
            return;
        };
        if let PrefillCapability::Disabled { reason } = prefill_capability(job.job.platform) {
            self.push_toast(reason, None);
            return;
        }
        let Some(resolved) =
            self.resolve_template_for_job_state(job.job.platform, job.job.category.as_deref())
        else {
            self.push_missing_template_toast();
            return;
        };
        let numbers = compute_prefill_numbers(
            &job.job,
            self.prefill_settings,
            PrefillFormLimits::default(),
        );
        self.prefill_preview = Some(PrefillPreviewState {
            job_id: job.id,
            job_title: job.job.title,
            platform: job.job.platform,
            job_url: job.job.url,
            numbers,
            resolved,
        });
    }

    pub fn copy_and_open_from_preview(&mut self) {
        let Some(preview) = self.prefill_preview.clone() else {
            return;
        };
        let valid_url = match validate_prefill_url(preview.platform, &preview.job_url) {
            Ok(u) => u,
            Err(err) => {
                self.push_toast(err.to_string(), None);
                return;
            }
        };
        if let Err(err) = self.clipboard.copy_text(&preview.resolved.template.body) {
            self.push_toast(format!("Failed to copy template: {err}"), None);
            return;
        }
        if let Err(err) = self.url_launcher.open_url(&valid_url) {
            self.push_toast(format!("Template copied, failed to open URL: {err}"), None);
            return;
        }
        self.prefill_preview = None;
        self.push_toast("Copied template and opened project", None);
    }

    /// Public entry point shared by the reading pane button, `A` shortcut, and command palette.
    pub fn trigger_prefill(&mut self, job_id: i64) {
        self.execute_prefill(job_id, false, false);
    }

    pub(crate) fn execute_prefill(
        &mut self,
        job_id: i64,
        allow_overwrite_user_edited: bool,
        skip_already_applied_confirm: bool,
    ) {
        let Some(job) = self.jobs.iter().find(|j| j.id == job_id).cloned() else {
            return;
        };
        // 1. Single centralized platform capability gate.
        if let PrefillCapability::Disabled { reason } = prefill_capability(job.job.platform) {
            self.push_toast(reason, None);
            return;
        }
        // 2. Confirm before queueing on a job already in Applications (`is_applied == true`).
        if job.is_applied && !skip_already_applied_confirm {
            self.prefill_already_applied = Some(PrefillAlreadyAppliedDialog {
                job_id: job.id,
                job_title: job.job.title,
            });
            return;
        }
        // 3. Resolve static template (normalized category -> global default).
        let Some(resolved) =
            self.resolve_template_for_job_state(job.job.platform, job.job.category.as_deref())
        else {
            self.push_missing_template_toast();
            return;
        };

        let now = self
            .engine
            .as_ref()
            .map(|e| e.now_utc())
            .unwrap_or_else(Utc::now);
        let request_id = generate_uuid_v4();
        let req = match PrefillRequest::build(
            &job.job,
            &resolved.template.body,
            self.prefill_settings,
            PrefillFormLimits::default(),
            now,
            request_id.clone(),
        ) {
            Ok(r) => r,
            Err(err) => {
                self.push_toast(err.to_string(), None);
                return;
            }
        };

        let expires_at = chrono::DateTime::from_timestamp(now.timestamp(), 0).unwrap_or(now)
            + Duration::seconds(PREFILL_TTL_SECS);

        // 4. Persist queued draft + mark job read (leaving `is_applied` strictly unchanged).
        if let Some(engine) = self.engine.clone() {
            let queued = engine.store.queue_prefill_draft(QueuePrefillDraftParams {
                job_id: job.id,
                platform: job.job.platform,
                external_job_id: job.job.external_id.clone(),
                template_id: Some(resolved.template.id),
                proposal_text: req.proposal_text.clone(),
                suggested_bid: req.amount,
                suggested_days: req.delivery_days,
                currency: job.job.currency.clone(),
                request_id: req.request_id.clone(),
                now,
                expires_at,
                allow_overwrite_user_edited,
                mark_job_read: true,
            });
            match queued {
                Ok(QueuePrefillResult::BlockedByUserEdit(_)) => {
                    self.prefill_overwrite_confirm = Some(PrefillOverwriteDialog {
                        job_id: job.id,
                        job_title: job.job.title,
                    });
                    return;
                }
                Ok(QueuePrefillResult::Queued(_)) => {
                    if let Ok(drafts) = engine.store.list_drafts() {
                        self.all_drafts = drafts;
                    }
                }
                Err(err) => {
                    self.push_toast(format!("Failed to queue Prefill draft: {err}"), None);
                    return;
                }
            }
        } else {
            // In-memory demo mode parity.
            if let Some(prev) = self
                .all_drafts
                .iter()
                .find(|d| d.job_id == Some(job.id) && d.status == DraftStatus::Queued)
                .cloned()
            {
                if prev.user_edited && !allow_overwrite_user_edited {
                    self.prefill_overwrite_confirm = Some(PrefillOverwriteDialog {
                        job_id: job.id,
                        job_title: job.job.title,
                    });
                    return;
                }
                if let Some(m) = self.all_drafts.iter_mut().find(|d| d.id == prev.id) {
                    m.status = DraftStatus::Superseded;
                    m.updated_at = now;
                }
            }
            let next_id = self.all_drafts.iter().map(|d| d.id).max().unwrap_or(0) + 1;
            self.all_drafts.push(radar_core::ProposalDraft {
                id: next_id,
                job_id: Some(job.id),
                platform: job.job.platform,
                external_job_id: Some(job.job.external_id.clone()),
                system_prompt_id: None,
                template_id: Some(resolved.template.id),
                prompt_template_id: None,
                draft_text: req.proposal_text.clone(),
                model_name: None,
                execution_mode: Some(ExecutionMode::Prefill),
                provider: Some("extension".into()),
                prompt_snapshot: None,
                suggested_bid: req.amount,
                suggested_days: req.delivery_days,
                currency: job.job.currency.clone(),
                request_id: Some(req.request_id.clone()),
                error_reason: None,
                expires_at: Some(expires_at),
                user_edited: false,
                style_example_ids: Vec::new(),
                linter_flags: Vec::new(),
                persona_id: None,
                persona_name: None,
                status: DraftStatus::Queued,
                created_at: now,
                updated_at: now,
            });
        }

        // Update local read state without touching `is_applied`.
        if let Some(j) = self.jobs.iter_mut().find(|j| j.id == job.id) {
            j.is_read = true;
        }
        self.refresh_unread_count();

        // 5. Dispatch via the shared `#14` prefill transport helper.
        let pending_toast = if self
            .prefill_transport
            .as_ref()
            .is_some_and(|t| t.is_connected())
        {
            "Sending Prefill to browser…"
        } else {
            "Waiting for Radar Companion…"
        };
        self.dispatch_prefill_request(req, None, None, false, pending_toast);
    }

    /// Single shared `#14`/`#19` prefill dispatch helper reused by `#19` template Prefill,
    /// `#23` Drafts handoff, and `#33` Prefill with Assistant.
    pub(crate) fn dispatch_prefill_request(
        &mut self,
        req: PrefillRequest,
        assistant_job_id: Option<i64>,
        draft_id: Option<i64>,
        preserve_draft_on_failure: bool,
        pending_toast: &str,
    ) {
        if self.bridge_server.is_some() && !self.ai_settings.bridge_enabled {
            self.handle_prefill_outcome_ctx(
                &req.request_id,
                &req.job_url,
                &req.proposal_text,
                AutofillDispatchOutcome::Disconnected {
                    request_id: req.request_id.clone(),
                    reason: "Browser bridge is disabled in Settings → Drafting.".to_string(),
                },
                assistant_job_id,
                draft_id,
                preserve_draft_on_failure,
            );
            return;
        }
        let Some(transport) = self.prefill_transport.clone() else {
            self.handle_prefill_outcome_ctx(
                &req.request_id,
                &req.job_url,
                &req.proposal_text,
                AutofillDispatchOutcome::Disconnected {
                    request_id: req.request_id.clone(),
                    reason: "Companion extension is not connected.".to_string(),
                },
                assistant_job_id,
                draft_id,
                preserve_draft_on_failure,
            );
            return;
        };

        if let Some(handle) = self.tokio_handle.clone() {
            let slot = self.prefill_async_results.clone();
            let engine_opt = self.engine.clone();
            let job_url = req.job_url.clone();
            let proposal_text = req.proposal_text.clone();
            let req_id = req.request_id.clone();
            self.push_toast(pending_toast, None);
            handle.spawn_blocking(move || {
                let outcome = transport.dispatch_autofill(&req);
                if let Ok(mut q) = slot.lock() {
                    q.push(PrefillAsyncResult {
                        request_id: req_id,
                        job_url,
                        proposal_text,
                        assistant_job_id,
                        draft_id,
                        preserve_draft_on_failure,
                        outcome,
                    });
                }
                if let Some(eng) = engine_opt {
                    eng.notify_ui();
                }
            });
        } else {
            let outcome = transport.dispatch_autofill(&req);
            self.handle_prefill_outcome_ctx(
                &req.request_id,
                &req.job_url,
                &req.proposal_text,
                outcome,
                assistant_job_id,
                draft_id,
                preserve_draft_on_failure,
            );
        }
    }

    pub fn drain_prefill_async_results(&mut self) -> bool {
        let batch: Vec<PrefillAsyncResult> = self
            .prefill_async_results
            .lock()
            .ok()
            .map(|mut q| std::mem::take(&mut *q))
            .unwrap_or_default();
        if batch.is_empty() {
            return false;
        }
        for item in batch {
            self.handle_prefill_outcome_ctx(
                &item.request_id,
                &item.job_url,
                &item.proposal_text,
                item.outcome,
                item.assistant_job_id,
                item.draft_id,
                item.preserve_draft_on_failure,
            );
        }
        true
    }

    /// Applies an extension callback/dispatch outcome, honoring terminal-state protection
    /// (`WHERE request_id = ? AND status = 'queued'`).
    pub fn handle_prefill_outcome(
        &mut self,
        request_id: &str,
        job_url: &str,
        proposal_text: &str,
        outcome: AutofillDispatchOutcome,
    ) {
        self.handle_prefill_outcome_ctx(
            request_id,
            job_url,
            proposal_text,
            outcome,
            None,
            None,
            false,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn handle_prefill_outcome_ctx(
        &mut self,
        request_id: &str,
        job_url: &str,
        proposal_text: &str,
        outcome: AutofillDispatchOutcome,
        assistant_job_id: Option<i64>,
        draft_id: Option<i64>,
        preserve_draft_on_failure: bool,
    ) {
        // Release per-job `#33` lock on all exit paths.
        if let Some(jid) = assistant_job_id {
            self.assistant_in_flight.remove(&jid);
        }

        let now = self
            .engine
            .as_ref()
            .map(|e| e.now_utc())
            .unwrap_or_else(Utc::now);
        let is_success = matches!(
            &outcome,
            AutofillDispatchOutcome::Prefilled { .. } | AutofillDispatchOutcome::Partial { .. }
        );
        let (target_status, err_reason) = match &outcome {
            AutofillDispatchOutcome::Prefilled { .. } | AutofillDispatchOutcome::Partial { .. } => {
                (DraftStatus::Prefilled, None)
            }
            AutofillDispatchOutcome::Disconnected { reason, .. } => {
                (DraftStatus::Failed, Some(reason.as_str()))
            }
            AutofillDispatchOutcome::Expired { reason, .. } => {
                (DraftStatus::Expired, Some(reason.as_str()))
            }
            AutofillDispatchOutcome::Rejected { reason, .. } => {
                (DraftStatus::Failed, Some(reason.as_str()))
            }
        };

        let applied = if preserve_draft_on_failure {
            // `#33`: keep saved drafts in `Draft` status on prefill failure so Retry prefill and
            // subsequent Prefill with Assistant clicks reuse them with zero LLM calls.
            let next_status = if is_success {
                DraftStatus::Prefilled
            } else {
                DraftStatus::Draft
            };
            if let Some(did) = draft_id {
                let mut updated = None;
                if let Some(d) = self.all_drafts.iter_mut().find(|d| d.id == did) {
                    d.status = next_status;
                    d.request_id = Some(request_id.to_string());
                    d.error_reason = err_reason.map(ToOwned::to_owned);
                    d.updated_at = now;
                    updated = Some(d.clone());
                }
                if let Some(engine) = &self.engine {
                    if let Some(ref d) = updated {
                        let _ = engine.store.update_draft(d);
                    }
                    if let Ok(drafts) = engine.store.list_drafts() {
                        self.all_drafts = drafts;
                    }
                }
                if is_success {
                    if let Some(jid) = assistant_job_id
                        && self
                            .assistant_prefill_error
                            .as_ref()
                            .is_some_and(|e| e.job_id == jid)
                    {
                        self.assistant_prefill_error = None;
                    }
                } else if let Some(jid) = assistant_job_id {
                    self.assistant_prefill_error =
                        Some(crate::ui::assistant_prefill::AssistantPrefillFailure {
                            job_id: jid,
                            draft_id: did,
                            proposal_text: proposal_text.to_string(),
                            job_url: job_url.to_string(),
                            reason: err_reason.unwrap_or("Browser prefill failed.").to_string(),
                        });
                }
                updated.is_some()
            } else {
                false
            }
        } else if let Some(engine) = &self.engine {
            let ok = engine
                .store
                .apply_prefill_outcome(request_id, target_status, err_reason, now)
                .unwrap_or(false);
            if let Ok(drafts) = engine.store.list_drafts() {
                self.all_drafts = drafts;
            }
            ok
        } else if let Some(d) = self.all_drafts.iter_mut().find(|d| {
            d.request_id.as_deref() == Some(request_id) && d.status == DraftStatus::Queued
        }) {
            d.status = target_status;
            d.error_reason = err_reason.map(ToOwned::to_owned);
            d.updated_at = now;
            true
        } else {
            false
        };

        if !applied {
            return;
        }

        // After a successful prefill, schedule an automatic follow-up proposal sync for that
        // platform so submitted bids are detected automatically without clicking "Sync now".
        if matches!(
            outcome,
            AutofillDispatchOutcome::Prefilled { .. } | AutofillDispatchOutcome::Partial { .. }
        ) && let Some(tx) = &self.proposal_sync_trigger
        {
            let target_platform = self
                .all_drafts
                .iter()
                .find(|d| d.request_id.as_deref() == Some(request_id))
                .map(|d| d.platform);
            if let Some(platform) = target_platform {
                let _ = tx.send(crate::proposal_sync::ProposalSyncTrigger::DelayedPlatform {
                    platform,
                    delay: crate::proposal_sync::PROPOSAL_POST_PREFILL_DELAY,
                });
            }
        }

        match outcome {
            AutofillDispatchOutcome::Prefilled { .. } => {
                self.push_toast("Proposal form prefilled — review and submit manually", None);
            }
            AutofillDispatchOutcome::Partial { summary, .. } => {
                self.push_toast(format!("Prefilled with warnings: {summary}"), None);
            }
            AutofillDispatchOutcome::Disconnected { reason, .. } => {
                self.push_toast_item(ToastItem {
                    message: reason,
                    undo_job_id: None,
                    undo_proposal_id: None,
                    persistent: true,
                    copy_and_open: Some((proposal_text.to_string(), job_url.to_string())),
                    open_templates_tab: false,
                });
            }
            AutofillDispatchOutcome::Expired { reason, .. } => {
                self.push_toast(reason, None);
            }
            AutofillDispatchOutcome::Rejected { reason, .. } => {
                self.push_toast_item(ToastItem {
                    message: reason,
                    undo_job_id: None,
                    undo_proposal_id: None,
                    persistent: true,
                    copy_and_open: Some((proposal_text.to_string(), job_url.to_string())),
                    open_templates_tab: false,
                });
            }
        }
    }

    pub fn push_missing_template_toast(&mut self) {
        self.push_toast_item(ToastItem {
            message: "No Prefill template matches this job and no global default is set."
                .to_string(),
            undo_job_id: None,
            undo_proposal_id: None,
            persistent: true,
            copy_and_open: None,
            open_templates_tab: true,
        });
    }

    /// Executes the toast's **Copy & Open** fallback without changing the draft from `failed`.
    pub fn copy_and_open_fallback(&mut self, proposal_text: &str, job_url: &str) {
        let valid_url = match url::Url::parse(job_url) {
            Ok(u) if u.scheme() == "https" => u.to_string(),
            _ => {
                self.push_toast("Blocked invalid fallback URL", None);
                return;
            }
        };
        if let Err(err) = self.clipboard.copy_text(proposal_text) {
            self.push_toast(format!("Failed to copy template: {err}"), None);
            return;
        }
        if let Err(err) = self.url_launcher.open_url(&valid_url) {
            self.push_toast(format!("Copied template, failed to open URL: {err}"), None);
            return;
        }
        self.dismiss_all_toasts();
        self.push_toast("Copied template and opened project", None);
    }

    pub fn template_char_limit_hint(body: &str) -> (usize, bool) {
        let count = body.trim().chars().count();
        (count, count > DEFAULT_TEMPLATE_MAX_CHARS)
    }

    pub fn normalize_category_preview(raw: &str) -> Option<String> {
        let norm = normalize_template_category(Some(raw))?;
        if let Ok(cat) = norm.parse::<radar_core::JobCategory>() {
            Some(cat.display_name().to_string())
        } else {
            Some(norm)
        }
    }
}

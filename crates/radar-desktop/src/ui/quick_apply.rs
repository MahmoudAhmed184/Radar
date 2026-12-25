use crate::actions::AutofillDispatchOutcome;
use crate::ui::state::{AppState, SettingsTab, ToastItem};
use crate::ui::theme::success_color;
use chrono::{Duration, Utc};
use radar_core::{
    DEFAULT_TEMPLATE_MAX_CHARS, DraftStatus, ExecutionMode, QUICK_APPLY_TTL_SECS,
    QuickApplyCapability, QuickApplyFormLimits, QuickApplyNumbers, QuickApplyRequest,
    ResolvedDefaultTemplate, TemplateMatchReason, compute_quick_apply_prefill_numbers,
    generate_uuid_v4, job_category_lookup_keys, normalize_template_category,
    quick_apply_capability, validate_quick_apply_url,
};
use radar_storage::{QueueQuickApplyDraftParams, QueueQuickApplyResult};
use rune::{Direction, El, ScrollSpec, col, el, icon, row, spacer, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonSkin, ButtonVariant, Callout, ControlSize, Dialog, Divider,
    Kit, Menu, MenuItem, ScrollBar,
};
use rune_theme_opencode::icons as ic;

/// Preview modal state for Quick Apply (`#19`, `#32`).
#[derive(Debug, Clone)]
pub struct QuickApplyPreviewState {
    pub job_id: i64,
    pub job_title: String,
    pub platform: radar_core::Platform,
    pub job_url: String,
    pub numbers: QuickApplyNumbers,
    pub resolved: ResolvedDefaultTemplate,
}

/// Pending confirmation when triggering Quick Apply on an already-applied job (`is_applied == true`).
#[derive(Debug, Clone)]
pub struct QuickApplyAlreadyAppliedDialog {
    pub job_id: i64,
    pub job_title: String,
    pub from_preview: bool,
}

/// Pending confirmation when an active `queued` draft has `user_edited = 1`.
#[derive(Debug, Clone)]
pub struct QuickApplyOverwriteDialog {
    pub job_id: i64,
    pub job_title: String,
    pub existing_draft_id: i64,
}

/// Background completion event delivered from the `#14` bridge transport.
pub(crate) struct QuickApplyAsyncResult {
    pub request_id: String,
    pub job_url: String,
    pub proposal_text: String,
    pub outcome: AutofillDispatchOutcome,
}

/// Applies the subtle green OpenCode-matched button skin for Quick Apply.
fn apply_quick_apply_skin(mut skin: ButtonSkin, k: &Kit, enabled: bool) -> ButtonSkin {
    let base = success_color(k);
    if !enabled {
        skin.fill = k.c.layer_03;
        skin.hover = k.c.layer_03;
        skin.pressed = k.c.layer_03;
        skin.ink = k.c.text_faint;
        skin.icon = k.c.icon_faint;
        skin.ring = Some((0.5, k.c.border_muted));
        return skin;
    }
    let fill = k.alpha(base, if k.dark { 0.22 } else { 0.14 });
    let hover = k.alpha(base, if k.dark { 0.30 } else { 0.21 });
    let pressed = k.alpha(base, if k.dark { 0.36 } else { 0.26 });
    let ring = k.alpha(base, if k.dark { 0.45 } else { 0.38 });
    let ink = rune_theme_opencode::scale("mint", k.dark, 11);
    skin.fill = fill;
    skin.hover = hover;
    skin.pressed = pressed;
    skin.ink = ink;
    skin.icon = ink;
    skin.ring = Some((0.75, ring));
    skin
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

/// Renders the **Quick Apply** split button placed in the Inbox reading pane top bar (`#19`, ADR 0001).
pub fn split_button(
    s: &AppState,
    job_id: i64,
    platform: radar_core::Platform,
    compact: bool,
    k: &Kit,
    layer: &mut Vec<El>,
) -> El {
    let cap = quick_apply_capability(platform);
    let enabled = cap.is_enabled();
    let disabled_reason = cap.disabled_reason();
    let primary_label = if compact { "Apply" } else { "Quick Apply" };

    let k_main = k.clone();
    let mut main_btn = Button::new(primary_label)
        .icon(&ic::CIRCLE_CHECK)
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Regular)
        .skin_with(move |skin| apply_quick_apply_skin(skin, &k_main, enabled))
        .disabled(!enabled)
        .on_press(move |st: &mut AppState| st.trigger_quick_apply(job_id));
    if let Some(reason) = disabled_reason {
        main_btn = main_btn.help(reason);
    }
    let main_el =
        main_btn
            .build(k)
            .key("quick-apply-btn")
            .label(if let Some(reason) = disabled_reason {
                format!("Quick Apply unavailable: {reason}")
            } else {
                "Quick Apply".to_string()
            });

    let menu_open = s.quick_apply_menu_open;
    let k_chev = k.clone();
    let mut chev_btn = Button::new("")
        .icon(&ic::CHEVRON_DOWN)
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Regular)
        .skin_with(move |skin| apply_quick_apply_skin(skin, &k_chev, enabled))
        .on_press(move |st: &mut AppState| {
            st.quick_apply_menu_open = !st.quick_apply_menu_open;
        });
    if let Some(reason) = disabled_reason {
        chev_btn = chev_btn.help(reason);
    }
    let chev_el = chev_btn
        .build(k)
        .key("quick-apply-menu-btn")
        .label("Quick Apply options")
        .expanded(menu_open)
        .w(26.0)
        .px(0.0);

    let make_menu = || {
        let mut menu = Menu::new("quick-apply-menu")
            .label("Quick Apply options")
            .open(menu_open)
            .min_width(188.0)
            .on_close(|st: &mut AppState| st.quick_apply_menu_open = false);
        if enabled {
            menu = menu
                .item(
                    MenuItem::new("Preview template…")
                        .key("qa-menu-preview")
                        .icon(&ic::OUTLINE_EYE)
                        .on_select(move |st: &mut AppState| {
                            st.quick_apply_menu_open = false;
                            st.open_quick_apply_preview(job_id);
                        }),
                )
                .item(
                    MenuItem::new("Quick Apply now")
                        .key("qa-menu-apply")
                        .icon(&ic::CIRCLE_CHECK)
                        .on_select(move |st: &mut AppState| {
                            st.quick_apply_menu_open = false;
                            st.trigger_quick_apply(job_id);
                        }),
                )
                .separator();
        } else if let Some(reason) = disabled_reason {
            menu = menu.item(
                MenuItem::new(reason)
                    .key("qa-menu-disabled-reason")
                    .disabled(true),
            );
        }
        menu.item(
            MenuItem::new("Manage templates…")
                .key("qa-menu-manage")
                .icon(&ic::SLIDERS)
                .on_select(|st: &mut AppState| {
                    st.quick_apply_menu_open = false;
                    st.open_settings(SettingsTab::Templates);
                }),
        )
    };
    let chev_trigger = make_menu().trigger(chev_el).build_trigger(k);
    if menu_open {
        make_menu().build_overlay(k, layer);
    }
    row()
        .key("quick-apply-split")
        .gap(1.0)
        .center_y()
        .child(main_el)
        .child(chev_trigger)
}

/// Renders the **Quick Apply Preview** modal showing the resolved static template,
/// match reason, optional bid amount, and `Direction::Auto` body preview.
pub fn build_preview_dialog(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    let Some(ref preview) = s.quick_apply_preview else {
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
                        .key("qa-preview-bid-badge"),
                )
                .child(
                    Badge::new(days_label)
                        .variant(days_variant)
                        .build(k)
                        .key("qa-preview-days-badge"),
                ),
        );

    let body_box = col()
        .key("qa-preview-body-scroll")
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
                    st.quick_apply_preview = None;
                    st.open_settings(SettingsTab::Templates);
                })
                .build(k)
                .key("qa-preview-manage-btn"),
        )
        .child(spacer())
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Neutral)
                .on_press(|st: &mut AppState| st.quick_apply_preview = None)
                .build(k)
                .key("qa-preview-cancel-btn"),
        )
        .child(
            Button::new("Copy & Open")
                .icon(&ic::COPY)
                .variant(ButtonVariant::Neutral)
                .on_press(|st: &mut AppState| st.copy_and_open_from_preview())
                .build(k)
                .key("qa-preview-copy-open-btn"),
        )
        .child(
            Button::new("Quick Apply")
                .icon(&ic::CIRCLE_CHECK)
                .variant(ButtonVariant::Contrast)
                .on_press(move |st: &mut AppState| {
                    st.quick_apply_preview = None;
                    st.trigger_quick_apply(job_id);
                })
                .build(k)
                .key("qa-preview-apply-btn"),
        );

    Dialog::new("quick-apply-preview", "Quick Apply Preview")
        .open(true)
        .width(640.0)
        .fit()
        .body_padded(true)
        .on_close(|st: &mut AppState| st.quick_apply_preview = None)
        .child(content)
        .footer(footer)
        .build(k, layer);
}

/// Alert dialog shown before queueing Quick Apply on a job already under Applications (`is_applied == true`).
/// Default focus stays on **Cancel** so accidental `A` then `Enter` never queues a duplicate.
pub fn build_already_applied_dialog(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    let Some(ref dlg) = s.quick_apply_already_applied else {
        return;
    };
    let job_id = dlg.job_id;
    let body = col()
        .w_full()
        .gap(8.0)
        .child(
            text(format!(
                "\"{}\" is already marked under Applications. Queue another Quick Apply prefill draft anyway?",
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
                .on_press(|st: &mut AppState| st.quick_apply_already_applied = None)
                .build(k)
                .key("qa-already-applied-cancel"),
        )
        .child(
            Button::new("Queue anyway")
                .variant(ButtonVariant::Neutral)
                .on_press(move |st: &mut AppState| {
                    st.quick_apply_already_applied = None;
                    st.execute_quick_apply(job_id, false, true);
                })
                .build(k)
                .key("qa-already-applied-confirm"),
        );

    Dialog::alert("quick-apply-already-applied", "Already in Applications")
        .open(true)
        .width(440.0)
        .fit()
        .body_padded(true)
        .on_close(|st: &mut AppState| st.quick_apply_already_applied = None)
        .child(body)
        .footer(footer)
        .build(k, layer);
}

/// Alert dialog shown when superseding an active `queued` draft with `user_edited = 1` (ADR 0001).
pub fn build_overwrite_user_edited_dialog(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    let Some(ref dlg) = s.quick_apply_overwrite_confirm else {
        return;
    };
    let job_id = dlg.job_id;
    let body = Callout::warning()
        .title("Active draft has manual edits")
        .description(format!(
            "A queued Quick Apply draft for \"{}\" has been manually edited. Overwrite it with the static template?",
            dlg.job_title
        ))
        .build(k)
        .key("qa-overwrite-warning");

    let footer = row()
        .w_full()
        .gap(8.0)
        .child(spacer())
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Contrast)
                .on_press(|st: &mut AppState| st.quick_apply_overwrite_confirm = None)
                .build(k)
                .key("qa-overwrite-cancel"),
        )
        .child(
            Button::new("Overwrite draft")
                .variant(ButtonVariant::Danger)
                .on_press(move |st: &mut AppState| {
                    st.quick_apply_overwrite_confirm = None;
                    st.execute_quick_apply(job_id, true, true);
                })
                .build(k)
                .key("qa-overwrite-confirm"),
        );

    Dialog::alert("quick-apply-overwrite", "Overwrite edited draft?")
        .open(true)
        .width(460.0)
        .fit()
        .body_padded(true)
        .on_close(|st: &mut AppState| st.quick_apply_overwrite_confirm = None)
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

    pub fn open_quick_apply_preview(&mut self, job_id: i64) {
        let Some(job) = self.jobs.iter().find(|j| j.id == job_id).cloned() else {
            return;
        };
        if let QuickApplyCapability::Disabled { reason } = quick_apply_capability(job.job.platform)
        {
            self.push_toast(reason, None);
            return;
        }
        let Some(resolved) =
            self.resolve_template_for_job_state(job.job.platform, job.job.category.as_deref())
        else {
            self.push_missing_template_toast();
            return;
        };
        let numbers = compute_quick_apply_prefill_numbers(
            &job.job,
            self.quick_apply_settings,
            QuickApplyFormLimits::default(),
        );
        self.quick_apply_preview = Some(QuickApplyPreviewState {
            job_id: job.id,
            job_title: job.job.title,
            platform: job.job.platform,
            job_url: job.job.url,
            numbers,
            resolved,
        });
    }

    pub fn copy_and_open_from_preview(&mut self) {
        let Some(preview) = self.quick_apply_preview.clone() else {
            return;
        };
        let valid_url = match validate_quick_apply_url(preview.platform, &preview.job_url) {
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
        self.quick_apply_preview = None;
        self.push_toast("Copied template and opened project", None);
    }

    /// Public entry point shared by the reading pane button, `A` shortcut, and command palette.
    pub fn trigger_quick_apply(&mut self, job_id: i64) {
        self.execute_quick_apply(job_id, false, false);
    }

    pub(crate) fn execute_quick_apply(
        &mut self,
        job_id: i64,
        allow_overwrite_user_edited: bool,
        skip_already_applied_confirm: bool,
    ) {
        let Some(job) = self.jobs.iter().find(|j| j.id == job_id).cloned() else {
            return;
        };
        // 1. Single centralized platform capability gate.
        if let QuickApplyCapability::Disabled { reason } = quick_apply_capability(job.job.platform)
        {
            self.push_toast(reason, None);
            return;
        }
        // 2. Confirm before queueing on a job already in Applications (`is_applied == true`).
        if job.is_applied && !skip_already_applied_confirm {
            self.quick_apply_already_applied = Some(QuickApplyAlreadyAppliedDialog {
                job_id: job.id,
                job_title: job.job.title,
                from_preview: false,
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
        let req = match QuickApplyRequest::build(
            &job.job,
            &resolved.template.body,
            self.quick_apply_settings,
            QuickApplyFormLimits::default(),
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
            + Duration::seconds(QUICK_APPLY_TTL_SECS);

        // 4. Persist queued draft + mark job read (leaving `is_applied` strictly unchanged).
        if let Some(engine) = self.engine.clone() {
            let queued = engine
                .store
                .queue_quick_apply_draft(QueueQuickApplyDraftParams {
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
                Ok(QueueQuickApplyResult::BlockedByUserEdit(existing)) => {
                    self.quick_apply_overwrite_confirm = Some(QuickApplyOverwriteDialog {
                        job_id: job.id,
                        job_title: job.job.title,
                        existing_draft_id: existing.id,
                    });
                    return;
                }
                Ok(QueueQuickApplyResult::Queued(_)) => {
                    if let Ok(drafts) = engine.store.list_drafts() {
                        self.all_drafts = drafts;
                    }
                }
                Err(err) => {
                    self.push_toast(format!("Failed to queue Quick Apply draft: {err}"), None);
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
                    self.quick_apply_overwrite_confirm = Some(QuickApplyOverwriteDialog {
                        job_id: job.id,
                        job_title: job.job.title,
                        existing_draft_id: prev.id,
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
                execution_mode: Some(ExecutionMode::QuickApply),
                provider: Some("extension".into()),
                prompt_snapshot: None,
                suggested_bid: req.amount,
                suggested_days: req.delivery_days,
                currency: job.job.currency.clone(),
                request_id: Some(req.request_id.clone()),
                error_reason: None,
                expires_at: Some(expires_at),
                user_edited: false,
                past_proposal_ids: Vec::new(),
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

        // 5. Dispatch via the `#14` prefill transport seam.
        if self.bridge_server.is_some() && !self.ai_settings.bridge_enabled {
            self.handle_quick_apply_outcome(
                &req.request_id,
                &req.job_url,
                &req.proposal_text,
                AutofillDispatchOutcome::Disconnected {
                    request_id: req.request_id.clone(),
                    reason: "Browser bridge is disabled in Settings → Drafting.".to_string(),
                },
            );
            return;
        }
        let Some(transport) = self.quick_apply_transport.clone() else {
            self.handle_quick_apply_outcome(
                &req.request_id,
                &req.job_url,
                &req.proposal_text,
                AutofillDispatchOutcome::Disconnected {
                    request_id: req.request_id.clone(),
                    reason: "Companion extension is not connected.".to_string(),
                },
            );
            return;
        };

        if let Some(handle) = self.tokio_handle.clone() {
            let slot = self.quick_apply_async_results.clone();
            let engine_opt = self.engine.clone();
            let job_url = req.job_url.clone();
            let proposal_text = req.proposal_text.clone();
            let req_id = req.request_id.clone();
            let toast_msg = if transport.is_connected() {
                "Sending Quick Apply prefill to browser…"
            } else {
                "Waiting for Radar Companion…"
            };
            self.push_toast(toast_msg, None);
            handle.spawn_blocking(move || {
                let outcome = transport.dispatch_autofill(&req);
                if let Ok(mut q) = slot.lock() {
                    q.push(QuickApplyAsyncResult {
                        request_id: req_id,
                        job_url,
                        proposal_text,
                        outcome,
                    });
                }
                if let Some(eng) = engine_opt {
                    eng.notify_ui();
                }
            });
        } else {
            let outcome = transport.dispatch_autofill(&req);
            self.handle_quick_apply_outcome(
                &req.request_id,
                &req.job_url,
                &req.proposal_text,
                outcome,
            );
        }
    }

    pub fn drain_quick_apply_async_results(&mut self) -> bool {
        let batch: Vec<QuickApplyAsyncResult> = self
            .quick_apply_async_results
            .lock()
            .ok()
            .map(|mut q| std::mem::take(&mut *q))
            .unwrap_or_default();
        if batch.is_empty() {
            return false;
        }
        for item in batch {
            self.handle_quick_apply_outcome(
                &item.request_id,
                &item.job_url,
                &item.proposal_text,
                item.outcome,
            );
        }
        true
    }

    /// Applies an extension callback/dispatch outcome, honoring terminal-state protection
    /// (`WHERE request_id = ? AND status = 'queued'`).
    pub fn handle_quick_apply_outcome(
        &mut self,
        request_id: &str,
        job_url: &str,
        proposal_text: &str,
        outcome: AutofillDispatchOutcome,
    ) {
        let now = self
            .engine
            .as_ref()
            .map(|e| e.now_utc())
            .unwrap_or_else(Utc::now);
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

        let applied = if let Some(engine) = &self.engine {
            let ok = engine
                .store
                .apply_quick_apply_outcome(request_id, target_status, err_reason, now)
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
                    persistent: true,
                    copy_and_open: Some((proposal_text.to_string(), job_url.to_string())),
                    open_templates_tab: false,
                });
            }
        }
    }

    pub fn push_missing_template_toast(&mut self) {
        self.push_toast_item(ToastItem {
            message: "No Quick Apply template matches this job and no global default is set."
                .to_string(),
            undo_job_id: None,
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

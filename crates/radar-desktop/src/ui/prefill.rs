use crate::actions::{AutofillDispatchOutcome, BridgeDispatchResult};
use crate::ui::state::{AppState, SettingsTab, ToastItem};
use crate::ui::theme::{
    SplitButtonPalette, apply_split_segment_skin, danger_color, split_button_shell, split_menu_item,
};
use chrono::{Duration, Utc};
use radar_core::{
    DEFAULT_TEMPLATE_MAX_CHARS, DeliveryDaysEstimate, DeliveryEstimateConfidence,
    DeliveryEstimateInput, DeliveryEstimateSource, DraftStatus, ExecutionMode, GeminiRequest,
    HistoricalDurationKind, HistoricalDurationSample, HistoricalDurationStats,
    MIN_HISTORICAL_DURATION_SAMPLES, PREFILL_TTL_SECS, Platform, PrefillFormLimits, PrefillNumbers,
    PrefillRequest, ProjectStatus, ProjectType, ProposalOutcome, ProposalStatus,
    ResolvedDefaultTemplate, ScrapedJob, TemplateMatchReason, build_delivery_estimate_prompt,
    compute_historical_duration_stats, compute_prefill_numbers_with_estimate,
    delivery_estimate_response_schema, generate_uuid_v4, generate_with_gemini,
    job_category_lookup_keys, normalize_custom_base_url, normalize_template_category,
    parse_ai_delivery_estimate, validate_prefill_url,
};
use radar_storage::{QueuePrefillDraftParams, QueuePrefillResult};
use rune::{Direction, El, ScrollSpec, col, el, icon, row, spacer, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Dialog, Divider, Kit, Placement,
    Popover, ScrollBar,
};
use rune_theme_opencode::icons as ic;
use std::collections::HashSet;

/// Preview modal state for Prefill (`#19`, `#32`, `#62`).
#[derive(Debug, Clone)]
pub struct PrefillPreviewState {
    pub job_id: i64,
    pub job_title: String,
    pub platform: radar_core::Platform,
    pub job_url: String,
    pub numbers: PrefillNumbers,
    pub delivery_estimate: DeliveryDaysEstimate,
    pub deterministic_estimate: DeliveryDaysEstimate,
    pub resolved: ResolvedDefaultTemplate,
    pub is_recurring: bool,
    pub ai_estimating: bool,
    pub ai_error: Option<String>,
    pub ai_seq: Option<u64>,
}

/// Pending confirmation when triggering Prefill on an already-applied job (`is_applied == true`).
#[derive(Debug, Clone)]
pub struct PrefillAlreadyAppliedDialog {
    pub job_id: i64,
    pub job_title: String,
    pub delivery_days_override: Option<Option<u32>>,
}

/// Pending confirmation when an active `queued` draft has `user_edited = 1`.
#[derive(Debug, Clone)]
pub struct PrefillOverwriteDialog {
    pub job_id: i64,
    pub job_title: String,
    pub delivery_days_override: Option<Option<u32>>,
}

/// Background completion event delivered from the `#14` bridge transport.
pub(crate) struct PrefillAsyncResult {
    pub request_id: String,
    pub job_url: String,
    pub proposal_text: String,
    pub draft_id: Option<i64>,
    pub preserve_draft_on_failure: bool,
    pub outcome: AutofillDispatchOutcome,
}

/// Background completion event for optional on-demand AI delivery-days estimation (`#62`).
pub(crate) struct DeliveryAiAsyncResult {
    pub seq: u64,
    pub job_id: i64,
    pub result: Result<DeliveryDaysEstimate, String>,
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

/// Renders the **Prefill** split button placed in the Inbox reading pane top bar.
pub fn split_button(
    s: &AppState,
    job_id: i64,
    _platform: radar_core::Platform,
    k: &Kit,
    layer: &mut Vec<El>,
) -> El {
    let palette = SplitButtonPalette::success(k, true);

    let main_el = Button::new("Prefill")
        .icon(&ic::CIRCLE_CHECK)
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Regular)
        .skin_with(move |skin| apply_split_segment_skin(skin, palette))
        .on_press(move |st: &mut AppState| st.trigger_prefill(job_id))
        .build(k)
        .key("prefill-btn")
        .label("Prefill")
        .radius(0.0);

    let menu_open = s.prefill_menu_open;
    let chev_el = Button::new("")
        .icon(&ic::CHEVRON_DOWN)
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Regular)
        .skin_with(move |skin| apply_split_segment_skin(skin, palette))
        .on_press(move |st: &mut AppState| {
            st.prefill_menu_open = !st.prefill_menu_open;
        })
        .build(k)
        .key("prefill-menu-btn")
        .label("Prefill options")
        .expanded(menu_open)
        .w(26.0)
        .px(0.0)
        .radius(0.0);

    if menu_open {
        let menu_body = col()
            .key("prefill-menu-list")
            .w_full()
            .gap(2.0)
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
            .child(el().py(2.0).child(Divider::horizontal().build(k)))
            .child(split_menu_item(
                "prefill-menu-manage",
                "Manage templates…",
                &ic::SLIDERS,
                k,
                |st: &mut AppState| {
                    st.prefill_menu_open = false;
                    st.open_settings(SettingsTab::Prefill);
                },
            ));

        Popover::new("prefill-menu")
            .open(true)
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
    }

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
/// match reason, computed bid, structured delivery-days estimate with provenance/rationale,
/// optional on-demand **Estimate with AI** action, and `Direction::Auto` body preview.
pub fn build_preview_dialog(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    let Some(ref preview) = s.prefill_preview else {
        return;
    };
    let job_id = preview.job_id;
    let preview_days_override = Some(preview.delivery_estimate.days);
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
        preview.delivery_estimate.days,
        preview.delivery_estimate.skip_reason,
    ) {
        (Some(1), _) => ("Delivery: 1 day".to_string(), BadgeVariant::Subtle),
        (Some(days), _) => (format!("Delivery: {days} days"), BadgeVariant::Subtle),
        (None, Some(reason)) => (
            format!("Delivery: Blank ({})", reason.display_label()),
            BadgeVariant::Warning,
        ),
        (None, None) => ("Delivery: Blank".to_string(), BadgeVariant::Subtle),
    };

    let mut badge_row = row()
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
        );

    if preview.delivery_estimate.source != DeliveryEstimateSource::Blank {
        let (src_label, src_variant) = match preview.delivery_estimate.source {
            DeliveryEstimateSource::ParsedDuration => (
                preview.delivery_estimate.source.display_label(),
                BadgeVariant::Subtle,
            ),
            DeliveryEstimateSource::HistoricalMedian => (
                preview.delivery_estimate.source.display_label(),
                BadgeVariant::Success,
            ),
            DeliveryEstimateSource::AiEstimate => (
                preview.delivery_estimate.source.display_label(),
                BadgeVariant::Neutral,
            ),
            DeliveryEstimateSource::Blank => ("Blank", BadgeVariant::Subtle),
        };
        badge_row = badge_row.child(
            Badge::new(src_label)
                .variant(src_variant)
                .build(k)
                .key("prefill-preview-days-source-badge"),
        );
    }

    if let Some(conf) = preview.delivery_estimate.confidence {
        let conf_variant = match conf {
            DeliveryEstimateConfidence::High => BadgeVariant::Success,
            DeliveryEstimateConfidence::Medium => BadgeVariant::Subtle,
            DeliveryEstimateConfidence::Low => BadgeVariant::Warning,
        };
        badge_row = badge_row.child(
            Badge::new(conf.display_label())
                .variant(conf_variant)
                .build(k)
                .key("prefill-preview-days-confidence-badge"),
        );
    }

    let mut estimate_bar = row().w_full().gap(8.0).center_y().child(
        col().grow(1.0).min_w(0.0).gap(2.0).child(
            text(preview.delivery_estimate.rationale.clone())
                .font(k.ty.small)
                .color(k.c.text_muted)
                .w_full()
                .wrap()
                .key("prefill-preview-days-rationale"),
        ),
    );

    if !preview.is_recurring {
        if preview.delivery_estimate.source == DeliveryEstimateSource::AiEstimate {
            estimate_bar = estimate_bar.child(
                Button::new("Reset")
                    .icon(&ic::REFRESH)
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .on_press(|st: &mut AppState| st.reset_prefill_preview_delivery_estimate())
                    .build(k)
                    .key("prefill-preview-reset-days-btn"),
            );
        }
        let ai_label = if preview.ai_estimating {
            "Estimating…"
        } else {
            "Estimate with AI"
        };
        estimate_bar = estimate_bar.child(
            Button::new(ai_label)
                .icon(&ic::PROMPT)
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Small)
                .disabled(preview.ai_estimating)
                .on_press(|st: &mut AppState| st.request_prefill_ai_delivery_estimate())
                .build(k)
                .key("prefill-preview-ai-estimate-btn"),
        );
    }

    let mut header_meta = col()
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
        .child(badge_row)
        .child(estimate_bar);

    if let Some(ref err) = preview.ai_error {
        header_meta = header_meta.child(
            text(err.clone())
                .font(k.ty.small)
                .color(danger_color(k))
                .w_full()
                .wrap()
                .key("prefill-preview-ai-error"),
        );
    }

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
                    st.open_settings(SettingsTab::Prefill);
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
                    st.execute_prefill_with_override(job_id, false, false, preview_days_override);
                })
                .build(k)
                .key("prefill-preview-apply-btn"),
        );

    Dialog::new("prefill-preview", "Prefill Preview")
        .open(true)
        .width(660.0)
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
    let delivery_override = dlg.delivery_days_override;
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
                    st.execute_prefill_with_override(job_id, false, true, delivery_override);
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

/// Alert dialog shown when superseding an active `queued` draft with `user_edited = 1`.
pub fn build_overwrite_user_edited_dialog(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    let Some(ref dlg) = s.prefill_overwrite_confirm else {
        return;
    };
    let job_id = dlg.job_id;
    let delivery_override = dlg.delivery_days_override;
    let body = text(format!(
        "A queued Prefill draft for \"{}\" has been manually edited. Overwrite it with the static template?",
        dlg.job_title
    ))
    .font(k.ty.ui)
    .color(k.c.text_muted)
    .w_full()
    .wrap()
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
                    st.execute_prefill_with_override(job_id, true, true, delivery_override);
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

    /// Computes local historical duration stats for `job` using SQLite when an engine is attached
    /// or in-memory proposals & completed Kafiil jobs in headless/demo mode (`#62`).
    pub fn historical_duration_stats_for_job(
        &self,
        job: &ScrapedJob,
    ) -> Option<HistoricalDurationStats> {
        if let Some(engine) = &self.engine {
            return engine
                .store
                .estimate_historical_duration_for_job(job)
                .ok()
                .flatten();
        }
        let mut samples = Vec::new();
        let mut seen_job_ids: HashSet<i64> = HashSet::new();
        let mut seen_platform_ext: HashSet<(Platform, String)> = HashSet::new();

        for p in &self.sent_applications {
            let Some(days) = p.duration_days.filter(|d| *d > 0) else {
                continue;
            };
            let is_won = p.outcome == Some(ProposalOutcome::Won)
                || (p.outcome.is_none()
                    && matches!(
                        p.status,
                        ProposalStatus::InProgress | ProposalStatus::Completed
                    ));
            if !is_won {
                continue;
            }
            if let Some(jid) = p.job_id {
                seen_job_ids.insert(jid);
            }
            if let Some(ext) = p
                .external_job_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                seen_platform_ext.insert((p.platform, ext.to_string()));
            }
            let linked_job = p
                .job_id
                .and_then(|jid| self.jobs.iter().find(|j| j.id == jid));
            let category = p
                .category
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .or_else(|| linked_job.and_then(|j| j.job.category.clone()));
            let prop_cur_ok = p
                .currency
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .is_none_or(|c| c.eq_ignore_ascii_case("USD"));
            let budget_usd = if prop_cur_ok {
                p.bid_amount.filter(|v| v.is_finite() && *v > 0.0)
            } else {
                None
            }
            .or_else(|| {
                linked_job.and_then(|j| {
                    let cur_ok = j
                        .job
                        .currency
                        .as_deref()
                        .map(str::trim)
                        .is_some_and(|c| c.eq_ignore_ascii_case("USD"));
                    if !cur_ok {
                        return None;
                    }
                    j.job.agreed_price.filter(|v| v.is_finite() && *v > 0.0).or(
                        match (j.job.budget_min, j.job.budget_max) {
                            (Some(a), Some(b)) if a > 0.0 && b >= a => Some((a + b) * 0.5),
                            (Some(a), None) if a > 0.0 => Some(a),
                            (None, Some(b)) if b > 0.0 => Some(b),
                            _ => None,
                        },
                    )
                })
            });
            samples.push(HistoricalDurationSample {
                platform: p.platform,
                category,
                budget_usd,
                duration_days: days,
                kind: HistoricalDurationKind::WonProposal,
            });
        }

        for j in &self.jobs {
            if j.job.platform != Platform::Kafiil
                || j.job.project_status != Some(ProjectStatus::Completed)
            {
                continue;
            }
            let Some(days) = j.job.agreed_duration_days.filter(|d| *d > 0) else {
                continue;
            };
            if seen_job_ids.contains(&j.id)
                || seen_platform_ext
                    .contains(&(Platform::Kafiil, j.job.external_id.trim().to_string()))
            {
                continue;
            }
            let cur_ok = j
                .job
                .currency
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .is_none_or(|c| c.eq_ignore_ascii_case("USD"));
            let budget_usd = if cur_ok {
                j.job.agreed_price.filter(|v| v.is_finite() && *v > 0.0).or(
                    match (j.job.budget_min, j.job.budget_max) {
                        (Some(a), Some(b)) if a > 0.0 && b >= a => Some((a + b) * 0.5),
                        (Some(a), None) if a > 0.0 => Some(a),
                        (None, Some(b)) if b > 0.0 => Some(b),
                        _ => None,
                    },
                )
            } else {
                None
            };
            samples.push(HistoricalDurationSample {
                platform: Platform::Kafiil,
                category: j.job.category.clone(),
                budget_usd,
                duration_days: days,
                kind: HistoricalDurationKind::CompletedKafiilAgreed,
            });
        }

        compute_historical_duration_stats(job, &samples, MIN_HISTORICAL_DURATION_SAMPLES)
    }

    pub fn open_prefill_preview(&mut self, job_id: i64) {
        let Some(job) = self.jobs.iter().find(|j| j.id == job_id).cloned() else {
            return;
        };
        let Some(resolved) =
            self.resolve_template_for_job_state(job.job.platform, job.job.category.as_deref())
        else {
            self.push_missing_template_toast();
            return;
        };
        let historical_stats = self.historical_duration_stats_for_job(&job.job);
        let input = DeliveryEstimateInput {
            pricing: self.prefill_settings,
            profile_extra_days: None,
            profile_name: None,
            form_limits: PrefillFormLimits::default(),
            historical_stats: historical_stats.as_ref(),
        };
        let (numbers, delivery_estimate) = compute_prefill_numbers_with_estimate(&job.job, &input);
        self.prefill_preview = Some(PrefillPreviewState {
            job_id: job.id,
            job_title: job.job.title,
            platform: job.job.platform,
            job_url: job.job.url,
            numbers,
            deterministic_estimate: delivery_estimate.clone(),
            delivery_estimate,
            resolved,
            is_recurring: job.job.project_type == Some(ProjectType::Recurring),
            ai_estimating: false,
            ai_error: None,
            ai_seq: None,
        });
    }

    /// Reverts an AI delivery-days estimate in **Prefill Preview** back to the deterministic estimate.
    pub fn reset_prefill_preview_delivery_estimate(&mut self) {
        if let Some(preview) = self.prefill_preview.as_mut() {
            preview.delivery_estimate = preview.deterministic_estimate.clone();
            preview.numbers.delivery_days = preview.delivery_estimate.days;
            preview.numbers.duration_skip_reason = preview.delivery_estimate.skip_reason;
            preview.ai_error = None;
            preview.ai_estimating = false;
            preview.ai_seq = None;
        }
    }

    /// Entry point for the optional **Estimate with AI** button inside **Prefill Preview** (`#62`).
    /// Strictly on-demand (never runs automatically), respects the Gemini Free Tier privacy
    /// confirmation, reuses Direct Gemini or browser Web Bridge, clamps output to platform limits,
    /// and falls back safely to deterministic behavior offline.
    pub fn request_prefill_ai_delivery_estimate(&mut self) {
        let Some((job_id, is_recurring, already_running)) = self
            .prefill_preview
            .as_ref()
            .map(|p| (p.job_id, p.is_recurring, p.ai_estimating))
        else {
            return;
        };
        if is_recurring || already_running {
            return;
        }
        let use_direct = self.ai_settings.default_execution_mode == ExecutionMode::DirectApi;
        if use_direct && !self.ai_settings.gemini_privacy_confirmed {
            self.pending_delivery_ai_estimate = Some(job_id);
            self.gemini_privacy_dialog_open = true;
            return;
        }
        self.start_prefill_ai_delivery_estimate();
    }

    pub(crate) fn start_prefill_ai_delivery_estimate(&mut self) {
        let Some((job_id, platform, is_recurring)) = self
            .prefill_preview
            .as_ref()
            .map(|p| (p.job_id, p.platform, p.is_recurring))
        else {
            return;
        };
        if is_recurring {
            return;
        }
        let Some(job) = self.jobs.iter().find(|j| j.id == job_id).cloned() else {
            return;
        };
        let historical_stats = self.historical_duration_stats_for_job(&job.job);
        let form_limits = PrefillFormLimits::default();
        let prompt =
            build_delivery_estimate_prompt(&job.job, historical_stats.as_ref(), form_limits);

        let use_direct = self.ai_settings.default_execution_mode == ExecutionMode::DirectApi;
        if use_direct {
            let api_key = self.secrets.read_gemini_api_key().ok().flatten();
            let Some(api_key) = api_key.filter(|k| !k.trim().is_empty()) else {
                let msg =
                    "Gemini API key is missing. Add it in Settings → Connections.".to_string();
                if let Some(p) = self.prefill_preview.as_mut() {
                    p.ai_error = Some(msg.clone());
                }
                self.push_toast(msg, None);
                return;
            };
            let Some(transport) = self.ai_http_transport.clone() else {
                let msg =
                    "Direct Gemini transport unavailable offline — keeping deterministic estimate."
                        .to_string();
                if let Some(p) = self.prefill_preview.as_mut() {
                    p.ai_error = Some(msg.clone());
                }
                self.push_toast(msg, None);
                return;
            };
            let Some(rt) = self.tokio_handle.clone() else {
                let msg = "Async runtime unavailable — keeping deterministic estimate.".to_string();
                if let Some(p) = self.prefill_preview.as_mut() {
                    p.ai_error = Some(msg.clone());
                }
                self.push_toast(msg, None);
                return;
            };

            let seq = self.next_in_flight_seq;
            self.next_in_flight_seq = self.next_in_flight_seq.wrapping_add(1);
            if let Some(p) = self.prefill_preview.as_mut() {
                p.ai_estimating = true;
                p.ai_error = None;
                p.ai_seq = Some(seq);
            }

            let mut req = GeminiRequest::new(
                api_key,
                &self.ai_settings.gemini_model_id,
                prompt.system,
                prompt.user,
            );
            req.base_url = normalize_custom_base_url(self.ai_settings.gemini_base_url.as_deref());
            req.thinking_level = Some(self.ai_settings.gemini_thinking_level);
            req.temperature = self.ai_settings.gemini_temperature;
            req.max_output_tokens = Some(
                self.ai_settings
                    .gemini_max_output_tokens
                    .unwrap_or(2048)
                    .clamp(512, 2048),
            );
            req.response_mime_type = Some("application/json".to_string());
            req.response_schema = Some(delivery_estimate_response_schema());

            let slot = std::sync::Arc::clone(&self.delivery_ai_async_result);
            let engine_opt = self.engine.clone();
            rt.spawn(async move {
                let res = match generate_with_gemini(transport.as_ref(), &req).await {
                    Ok(resp) => parse_ai_delivery_estimate(&resp.output, platform, form_limits),
                    Err(err) => Err(err.to_string()),
                };
                *slot.lock().expect("delivery ai result mutex") = Some(DeliveryAiAsyncResult {
                    seq,
                    job_id,
                    result: res,
                });
                if let Some(eng) = engine_opt {
                    eng.notify_ui();
                }
            });
            return;
        }

        // Browser Web Bridge mode.
        if !self.ai_settings.bridge_enabled {
            let msg = "Browser bridge is disabled in Settings → Connections — keeping deterministic estimate.".to_string();
            if let Some(p) = self.prefill_preview.as_mut() {
                p.ai_error = Some(msg.clone());
            }
            self.push_toast(msg, None);
            return;
        }

        let target = self.ai_settings.default_bridge_target;
        let auto_click = self.ai_settings.auto_click_generate;
        let req_id = format!("est-days-{}", Utc::now().timestamp_millis());

        if let (Some(srv), Some(rt)) = (self.bridge_server.clone(), self.tokio_handle.clone()) {
            let seq = self.next_in_flight_seq;
            self.next_in_flight_seq = self.next_in_flight_seq.wrapping_add(1);
            if let Some(p) = self.prefill_preview.as_mut() {
                p.ai_estimating = true;
                p.ai_error = None;
                p.ai_seq = Some(seq);
            }
            let slot = std::sync::Arc::clone(&self.delivery_ai_async_result);
            let engine_opt = self.engine.clone();
            let bridge_prompt = prompt.bridge_text;
            rt.spawn(async move {
                let outcome = srv
                    .dispatch_ai_generate_with_launch(&req_id, target, &bridge_prompt, auto_click)
                    .await;
                let res = match outcome {
                    BridgeDispatchResult::Completed { output, .. } => {
                        let parsed = parse_ai_delivery_estimate(&output, platform, form_limits);
                        if let Err(ref err) = parsed {
                            let preview_raw: String = output.chars().take(240).collect();
                            tracing::warn!(
                                target = %target.as_str(),
                                error = %err,
                                raw_preview = %preview_raw,
                                "failed to parse Web Bridge AI delivery estimate"
                            );
                        }
                        parsed
                    }
                    BridgeDispatchResult::Offline => {
                        Err("Radar Companion is offline — keeping deterministic estimate.".into())
                    }
                    BridgeDispatchResult::Expired => Err(
                        "Browser bridge request timed out — keeping deterministic estimate.".into(),
                    ),
                    BridgeDispatchResult::PermissionRequired { provider } => Err(format!(
                        "Grant {} permission in Radar Companion.",
                        provider.display_name()
                    )),
                    BridgeDispatchResult::SelectorFailed { reason, .. }
                    | BridgeDispatchResult::Failed { reason, .. } => Err(reason),
                    BridgeDispatchResult::Injected { .. }
                    | BridgeDispatchResult::Clicked { .. } => {
                        Err("Bridge did not return a completed estimate.".into())
                    }
                };
                *slot.lock().expect("delivery ai result mutex") = Some(DeliveryAiAsyncResult {
                    seq,
                    job_id,
                    result: res,
                });
                if let Some(eng) = engine_opt {
                    eng.notify_ui();
                }
            });
            return;
        }

        if let Some(port) = self.bridge_dispatch.clone() {
            let outcome =
                port.dispatch_ai_generate(&req_id, target, &prompt.bridge_text, auto_click);
            let res = match outcome {
                BridgeDispatchResult::Completed { output, .. } => {
                    parse_ai_delivery_estimate(&output, platform, form_limits)
                }
                BridgeDispatchResult::Offline => {
                    Err("Radar Companion is offline — keeping deterministic estimate.".into())
                }
                BridgeDispatchResult::Expired => {
                    Err("Browser bridge request timed out — keeping deterministic estimate.".into())
                }
                BridgeDispatchResult::PermissionRequired { provider } => Err(format!(
                    "Grant {} permission in Radar Companion.",
                    provider.display_name()
                )),
                BridgeDispatchResult::SelectorFailed { reason, .. }
                | BridgeDispatchResult::Failed { reason, .. } => Err(reason),
                BridgeDispatchResult::Injected { .. } | BridgeDispatchResult::Clicked { .. } => {
                    Err("Bridge did not return a completed estimate.".into())
                }
            };
            self.apply_delivery_ai_estimate_result(job_id, None, res);
            return;
        }

        let msg = "Radar Companion is offline — keeping deterministic estimate.".to_string();
        if let Some(p) = self.prefill_preview.as_mut() {
            p.ai_error = Some(msg.clone());
        }
        self.push_toast(msg, None);
    }

    fn apply_delivery_ai_estimate_result(
        &mut self,
        job_id: i64,
        expected_seq: Option<u64>,
        res: Result<DeliveryDaysEstimate, String>,
    ) {
        let matches_preview = self.prefill_preview.as_ref().is_some_and(|p| {
            p.job_id == job_id && expected_seq.is_none_or(|seq| p.ai_seq == Some(seq))
        });
        if !matches_preview {
            return;
        }
        match res {
            Ok(est) => {
                if let Some(p) = self.prefill_preview.as_mut() {
                    p.ai_estimating = false;
                    p.ai_seq = None;
                    p.ai_error = None;
                    p.numbers.delivery_days = est.days;
                    p.numbers.duration_skip_reason = est.skip_reason;
                    p.delivery_estimate = est;
                }
                self.push_toast("Delivery days estimated with AI", None);
            }
            Err(err) => {
                if let Some(p) = self.prefill_preview.as_mut() {
                    p.ai_estimating = false;
                    p.ai_seq = None;
                    p.ai_error = Some(err.clone());
                }
                self.push_toast(format!("AI estimation failed: {err}"), None);
            }
        }
    }

    pub fn drain_delivery_ai_async_result(&mut self) -> bool {
        let item = self
            .delivery_ai_async_result
            .lock()
            .expect("delivery ai result mutex")
            .take();
        let Some(item) = item else {
            return false;
        };
        self.apply_delivery_ai_estimate_result(item.job_id, Some(item.seq), item.result);
        true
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
        self.execute_prefill_with_override(
            job_id,
            allow_overwrite_user_edited,
            skip_already_applied_confirm,
            None,
        );
    }

    pub(crate) fn execute_prefill_with_override(
        &mut self,
        job_id: i64,
        allow_overwrite_user_edited: bool,
        skip_already_applied_confirm: bool,
        delivery_days_override: Option<Option<u32>>,
    ) {
        let Some(job) = self.jobs.iter().find(|j| j.id == job_id).cloned() else {
            return;
        };
        // 1. Confirm before queueing on a job already in Applications (`is_applied == true`).
        if job.is_applied && !skip_already_applied_confirm {
            self.prefill_already_applied = Some(PrefillAlreadyAppliedDialog {
                job_id: job.id,
                job_title: job.job.title,
                delivery_days_override,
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
        let historical_stats = self.historical_duration_stats_for_job(&job.job);
        let estimate_input = DeliveryEstimateInput {
            pricing: self.prefill_settings,
            profile_extra_days: None,
            profile_name: None,
            form_limits: PrefillFormLimits::default(),
            historical_stats: historical_stats.as_ref(),
        };
        let req = match PrefillRequest::build_with_estimate(
            &job.job,
            &resolved.template.body,
            &estimate_input,
            delivery_days_override,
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
                        delivery_days_override,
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
                        delivery_days_override,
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
        self.dispatch_prefill_request(req, None, false, pending_toast);
    }

    /// Single shared `#14`/`#19` prefill dispatch helper reused by `#19` template Prefill,
    /// `#23` Drafts handoff, and the unified Propose modal.
    pub(crate) fn dispatch_prefill_request(
        &mut self,
        req: PrefillRequest,
        draft_id: Option<i64>,
        preserve_draft_on_failure: bool,
        pending_toast: &str,
    ) {
        if self.bridge_server.is_some() && !self.ai_settings.bridge_enabled {
            self.handle_prefill_outcome(
                &req.request_id,
                &req.job_url,
                &req.proposal_text,
                AutofillDispatchOutcome::Disconnected {
                    request_id: req.request_id.clone(),
                    reason: "Browser bridge is disabled in Settings → Connections.".to_string(),
                },
                draft_id,
                preserve_draft_on_failure,
            );
            return;
        }
        let Some(transport) = self.prefill_transport.clone() else {
            self.handle_prefill_outcome(
                &req.request_id,
                &req.job_url,
                &req.proposal_text,
                AutofillDispatchOutcome::Disconnected {
                    request_id: req.request_id.clone(),
                    reason: "Companion extension is not connected.".to_string(),
                },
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
            self.handle_prefill_outcome(
                &req.request_id,
                &req.job_url,
                &req.proposal_text,
                outcome,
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
            self.handle_prefill_outcome(
                &item.request_id,
                &item.job_url,
                &item.proposal_text,
                item.outcome,
                item.draft_id,
                item.preserve_draft_on_failure,
            );
        }
        true
    }

    /// Applies an extension callback/dispatch outcome, honoring terminal-state protection
    /// (`WHERE request_id = ? AND status = 'queued'`) and preserving saved drafts on failure.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn handle_prefill_outcome(
        &mut self,
        request_id: &str,
        job_url: &str,
        proposal_text: &str,
        outcome: AutofillDispatchOutcome,
        draft_id: Option<i64>,
        preserve_draft_on_failure: bool,
    ) {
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
            // Keep saved drafts in `Draft` status on prefill failure so Retry / re-Prefill works
            // with zero extra LLM calls.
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
        if self.ai_settings.bridge_enabled
            && self.ai_settings.proposal_auto_sync_enabled
            && matches!(
                outcome,
                AutofillDispatchOutcome::Prefilled { .. } | AutofillDispatchOutcome::Partial { .. }
            )
            && let Some(tx) = &self.proposal_sync_trigger
        {
            let target_platform = self
                .all_drafts
                .iter()
                .find(|d| d.request_id.as_deref() == Some(request_id))
                .map(|d| d.platform);
            if let Some(platform) = target_platform {
                let delay_secs = radar_core::clamp_proposal_post_prefill_delay_secs(
                    self.ai_settings.proposal_post_prefill_delay_secs,
                );
                let _ = tx.send(crate::proposal_sync::ProposalSyncTrigger::DelayedPlatform {
                    platform,
                    delay: std::time::Duration::from_secs(u64::from(delay_secs)),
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
                    coverage_warning_platform: None,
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
                    coverage_warning_platform: None,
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
            coverage_warning_platform: None,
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

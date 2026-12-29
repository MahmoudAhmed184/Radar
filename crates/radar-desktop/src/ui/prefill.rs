use crate::actions::{AutofillDispatchOutcome, BridgeDispatchResult};
use crate::form_limits::{apply_precheck_to_prefill_request, run_precheck_blocking};
use crate::ui::state::{AppState, SettingsTab, ToastItem};
use crate::ui::theme::{
    SplitButtonPalette, apply_split_segment_skin, split_button_shell, split_menu_item,
};
use chrono::{Duration, Utc};
use radar_core::{
    BidEstimateSource, DEFAULT_TEMPLATE_MAX_CHARS, DeliveryEstimateConfidence,
    DeliveryEstimateInput, DeliveryEstimateSource, DraftStatus, EstimateExecutionMode,
    EstimateModelConfig, ExecutionMode, GeminiErrorCategory, GeminiRequest, HistoricalDurationKind,
    HistoricalDurationSample, HistoricalDurationStats, JobOfferEstimate,
    MIN_HISTORICAL_DURATION_SAMPLES, MIN_OBSERVED_PRICE_SAMPLES, ObservedPlatformPriceSample,
    ObservedPlatformPriceStats, PREFILL_TTL_SECS, Platform, PrefillEstimate, PrefillFormLimits,
    PrefillRequest, ProjectStatus, ProjectType, ProposalOutcome, ProposalStatus,
    ResolvedDefaultTemplate, ScrapedJob, TemplateMatchReason,
    build_offer_estimate_decision_request, build_offer_estimate_prompt,
    compute_historical_duration_stats, compute_observed_platform_price_stats,
    compute_prefill_numbers_with_estimate, create_gemini_decision, generate_uuid_v4,
    generate_with_gemini, job_category_lookup_keys, normalize_custom_base_url,
    normalize_template_category, offer_estimate_response_schema, parse_ai_offer_estimate,
    parse_decision_offer_estimate, usd_budget_midpoint, validate_prefill_url,
};
use radar_storage::{QueuePrefillDraftParams, QueuePrefillResult};
use rune::{Direction, El, ScrollSpec, TextEdit, col, el, icon, row, spacer, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Dialog, Divider, Kit, Placement,
    Popover, ScrollBar,
};
use rune_theme_opencode::icons as ic;
use std::collections::HashSet;

/// Pure read-only preview modal state for Prefill (`#19`, `#32`, `#62`).
#[derive(Debug, Clone)]
pub struct PrefillPreviewState {
    pub job_id: i64,
    pub job_title: String,
    pub platform: radar_core::Platform,
    pub job_url: String,
    pub estimate: PrefillEstimate,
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
    pub job_id: Option<i64>,
    pub platform: Platform,
    pub external_job_id: String,
    pub job_url: String,
    pub proposal_text: String,
    pub draft_id: Option<i64>,
    pub preserve_draft_on_failure: bool,
    pub outcome: AutofillDispatchOutcome,
}

/// Background completion event for on-demand AI offer estimation (`#62`).
pub(crate) struct OfferEstimateAsyncResult {
    pub job_id: i64,
    pub result: Result<JobOfferEstimate, String>,
}

fn map_offer_estimate_bridge_outcome(
    outcome: BridgeDispatchResult,
    target: radar_core::BridgeTarget,
    job_id: i64,
    scraped: &ScrapedJob,
    form_limits: PrefillFormLimits,
    now: chrono::DateTime<Utc>,
) -> Result<JobOfferEstimate, String> {
    match outcome {
        BridgeDispatchResult::Completed { output, .. } => {
            let parsed = parse_ai_offer_estimate(&output, job_id, scraped, form_limits, now);
            if let Err(ref err) = parsed {
                let preview_raw: String = output.chars().take(240).collect();
                tracing::warn!(
                    target = %target.as_str(),
                    error = %err,
                    raw_preview = %preview_raw,
                    "failed to parse Web Bridge AI offer estimate"
                );
            }
            parsed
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
    }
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

/// Renders the pure read-only **Prefill Preview** modal showing the resolved static template,
/// match reason, computed bid and delivery days with provenance/rationale, and `Direction::Auto` body preview.
pub fn build_preview_dialog(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    let Some(ref preview) = s.prefill_preview else {
        return;
    };
    let job_id = preview.job_id;
    let est = &preview.estimate;
    let match_badge = match preview.resolved.reason {
        TemplateMatchReason::CategoryMatch => Badge::new("Category match")
            .variant(BadgeVariant::Success)
            .build(k),
        TemplateMatchReason::GlobalDefault => Badge::new("Global default")
            .variant(BadgeVariant::Subtle)
            .build(k),
    };
    let (bid_label, bid_variant) = match (est.numbers.bid_usd, est.numbers.bid_skip_reason) {
        (Some(bid), _) => {
            if est.bid_source == BidEstimateSource::AiEstimate {
                if let Some((lo, hi)) = est.bid_range_usd {
                    if lo == hi {
                        (format!("Bid: ${bid} (AI)"), BadgeVariant::Neutral)
                    } else {
                        (
                            format!("Bid: ${bid} (AI ~${lo}–${hi})"),
                            BadgeVariant::Neutral,
                        )
                    }
                } else {
                    (format!("Bid: ${bid} (AI)"), BadgeVariant::Neutral)
                }
            } else {
                (format!("Bid: ${bid}"), BadgeVariant::Subtle)
            }
        }
        (None, Some(reason)) => (
            format!("Bid: Blank ({})", reason.display_label()),
            BadgeVariant::Warning,
        ),
        (None, None) => ("Bid: Blank".to_string(), BadgeVariant::Subtle),
    };
    let (days_label, days_variant) = match (est.delivery.days, est.delivery.skip_reason) {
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

    if est.delivery.source != DeliveryEstimateSource::Blank {
        let (src_label, src_variant) = match est.delivery.source {
            DeliveryEstimateSource::ParsedDuration => {
                (est.delivery.source.display_label(), BadgeVariant::Subtle)
            }
            DeliveryEstimateSource::HistoricalMedian => {
                (est.delivery.source.display_label(), BadgeVariant::Success)
            }
            DeliveryEstimateSource::AiEstimate => {
                (est.delivery.source.display_label(), BadgeVariant::Neutral)
            }
            DeliveryEstimateSource::Blank => ("Blank", BadgeVariant::Subtle),
        };
        badge_row = badge_row.child(
            Badge::new(src_label)
                .variant(src_variant)
                .build(k)
                .key("prefill-preview-days-source-badge"),
        );
    }

    if let Some(conf) = est.delivery.confidence {
        let conf_variant = match conf {
            DeliveryEstimateConfidence::High => BadgeVariant::Success,
            DeliveryEstimateConfidence::Medium => BadgeVariant::Subtle,
            DeliveryEstimateConfidence::Low => BadgeVariant::Warning,
        };
        badge_row = badge_row.child(
            Badge::new(conf.display_with_score(est.delivery.confidence_score))
                .variant(conf_variant)
                .build(k)
                .key("prefill-preview-days-confidence-badge"),
        );
    }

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
        .child(badge_row)
        .child(
            text(est.delivery.rationale.clone())
                .font(k.ty.small)
                .color(k.c.text_muted)
                .w_full()
                .wrap()
                .key("prefill-preview-days-rationale"),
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

/// Alert dialog shown when superseding an active `queued` draft with `user_edited = 1`.
pub fn build_overwrite_user_edited_dialog(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    let Some(ref dlg) = s.prefill_overwrite_confirm else {
        return;
    };
    let job_id = dlg.job_id;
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
                    j.job
                        .agreed_price
                        .filter(|v| v.is_finite() && *v > 0.0)
                        .or_else(|| {
                            usd_budget_midpoint(
                                j.job.budget_min,
                                j.job.budget_max,
                                j.job.currency.as_deref(),
                            )
                        })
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
                j.job
                    .agreed_price
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .or_else(|| {
                        usd_budget_midpoint(
                            j.job.budget_min,
                            j.job.budget_max,
                            j.job.currency.as_deref(),
                        )
                    })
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

    /// Computes local observed USD price percentiles (`p25`, `median`, `p75`) for `job` from
    /// SQLite when an engine is attached, or from in-memory jobs/proposals in demo/headless mode (`#62`).
    pub fn observed_platform_price_stats_for_job(
        &self,
        job: &ScrapedJob,
    ) -> Option<ObservedPlatformPriceStats> {
        if let Some(engine) = &self.engine {
            return engine
                .store
                .observe_platform_price_stats_for_job(job)
                .ok()
                .flatten();
        }
        let mut samples = Vec::new();
        let mut seen_job_ids: HashSet<i64> = HashSet::new();
        for p in &self.sent_applications {
            let Some(bid) = p.bid_amount.filter(|v| v.is_finite() && *v > 0.0) else {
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
            let cur_ok = p
                .currency
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .is_none_or(|c| c.eq_ignore_ascii_case("USD"));
            if !cur_ok {
                continue;
            }
            if let Some(jid) = p.job_id {
                seen_job_ids.insert(jid);
            }
            let linked_job = p
                .job_id
                .and_then(|jid| self.jobs.iter().find(|j| j.id == jid));
            samples.push(ObservedPlatformPriceSample {
                platform: p.platform,
                category: p
                    .category
                    .clone()
                    .or_else(|| linked_job.and_then(|j| j.job.category.clone())),
                price_usd: bid,
                is_recurring: linked_job
                    .is_some_and(|j| j.job.project_type == Some(ProjectType::Recurring)),
            });
        }
        for j in &self.jobs {
            if seen_job_ids.contains(&j.id) {
                continue;
            }
            let cur_ok = j
                .job
                .currency
                .as_deref()
                .map(str::trim)
                .is_some_and(|c| c.eq_ignore_ascii_case("USD"));
            if !cur_ok {
                continue;
            }
            let price_usd = j
                .job
                .agreed_price
                .filter(|v| v.is_finite() && *v > 0.0)
                .or_else(|| {
                    usd_budget_midpoint(
                        j.job.budget_min,
                        j.job.budget_max,
                        j.job.currency.as_deref(),
                    )
                });
            let Some(price_usd) = price_usd else {
                continue;
            };
            samples.push(ObservedPlatformPriceSample {
                platform: j.job.platform,
                category: j.job.category.clone(),
                price_usd,
                is_recurring: j.job.project_type == Some(ProjectType::Recurring),
            });
        }
        compute_observed_platform_price_stats(job, &samples, MIN_OBSERVED_PRICE_SAMPLES)
    }

    /// Resolves live-observed or baseline `PrefillFormLimits` for a job (`#88`).
    pub fn form_limits_for_job(&self, job: &ScrapedJob) -> PrefillFormLimits {
        self.form_limits_cache.resolve_for_job(job)
    }

    /// Resolves live-observed or baseline `PrefillFormLimits` for a platform (`#88`).
    pub fn form_limits_for_platform(&self, platform: Platform) -> PrefillFormLimits {
        self.form_limits_cache.resolve_for_platform(platform)
    }

    /// Computes the structured prefill estimate for `job` incorporating any persisted per-job AI
    /// estimate (`job_estimates`), local historical duration medians (`#62`), and cached live
    /// `PrefillFormLimits` (`#88`).
    pub fn compute_prefill_estimate_for_job(
        &self,
        job: &ScrapedJob,
        job_id: i64,
    ) -> PrefillEstimate {
        let historical_stats = self.historical_duration_stats_for_job(job);
        let saved_ai = self.job_estimates.get(&job_id);
        let input = DeliveryEstimateInput {
            pricing: self.prefill_settings,
            form_limits: self.form_limits_for_job(job),
            historical_stats: historical_stats.as_ref(),
            saved_ai_estimate: saved_ai,
        };
        compute_prefill_numbers_with_estimate(job, &input)
    }

    pub fn compute_deterministic_prefill_estimate_for_job(
        &self,
        job: &ScrapedJob,
    ) -> PrefillEstimate {
        let historical_stats = self.historical_duration_stats_for_job(job);
        let input = DeliveryEstimateInput {
            pricing: self.prefill_settings,
            form_limits: self.form_limits_for_job(job),
            historical_stats: historical_stats.as_ref(),
            saved_ai_estimate: None,
        };
        compute_prefill_numbers_with_estimate(job, &input)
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
        let estimate = self.compute_prefill_estimate_for_job(&job.job, job.id);
        self.prefill_preview = Some(PrefillPreviewState {
            job_id: job.id,
            job_title: job.job.title,
            platform: job.job.platform,
            job_url: job.job.url,
            estimate,
            resolved,
        });
    }

    /// Clears a saved per-job AI estimate from memory and SQLite (`job_estimates`).
    pub fn clear_job_offer_estimate(&mut self, job_id: i64) {
        self.job_estimates.remove(&job_id);
        if let Some(engine) = &self.engine {
            let _ = engine.store.delete_job_estimate(job_id);
        }
        if self
            .prefill_preview
            .as_ref()
            .is_some_and(|p| p.job_id == job_id)
            && let Some(job) = self.jobs.iter().find(|j| j.id == job_id).cloned()
        {
            let next_est = self.compute_prefill_estimate_for_job(&job.job, job_id);
            if let Some(preview) = self.prefill_preview.as_mut() {
                preview.estimate = next_est;
            }
        }
        self.push_toast("AI estimate cleared", None);
    }

    /// Entry point for on-demand AI offer estimation (reading pane toolbar Estimate icon and
    /// Propose **Estimate** button, `#62`). Strictly on-demand, uses `ai_settings.estimates`,
    /// respects the Gemini Free Tier privacy confirmation, persists results per job in SQLite,
    /// and falls back safely offline without clobbering deterministic behavior.
    pub fn request_job_offer_ai_estimate(&mut self, job_id: i64) {
        if self.estimating_job_id == Some(job_id) {
            return;
        }
        if !self.jobs.iter().any(|j| j.id == job_id) {
            return;
        }
        let uses_gemini = self.ai_settings.estimates.mode.uses_gemini_api();
        if uses_gemini && !self.ai_settings.gemini_privacy_confirmed {
            self.pending_offer_ai_estimate = Some(job_id);
            self.gemini_privacy_dialog_open = true;
            return;
        }
        self.start_job_offer_ai_estimate(job_id);
    }

    pub(crate) fn start_job_offer_ai_estimate(&mut self, job_id: i64) {
        let Some(job) = self.jobs.iter().find(|j| j.id == job_id).cloned() else {
            return;
        };
        let historical_stats = self.historical_duration_stats_for_job(&job.job);
        let observed_prices = self.observed_platform_price_stats_for_job(&job.job);
        let form_limits = self.form_limits_for_job(&job.job);
        let now = self
            .engine
            .as_ref()
            .map(|e| e.now_utc())
            .unwrap_or_else(Utc::now);

        let est_cfg = self.ai_settings.estimates.clone();
        let mode = est_cfg.mode;
        if mode.uses_gemini_api() {
            let api_key = self.secrets.read_gemini_api_key().ok().flatten();
            let Some(api_key) = api_key.filter(|k| !k.trim().is_empty()) else {
                self.push_toast(
                    "Gemini API key is missing. Add it in Settings → Providers.",
                    None,
                );
                return;
            };
            let Some(transport) = self.ai_http_transport.clone() else {
                self.push_toast(
                    "Direct Gemini transport unavailable offline — keeping deterministic estimate.",
                    None,
                );
                return;
            };
            let Some(rt) = self.tokio_handle.clone() else {
                self.push_toast(
                    "Async runtime unavailable — keeping deterministic estimate.",
                    None,
                );
                return;
            };

            self.estimating_job_id = Some(job_id);
            let slot = std::sync::Arc::clone(&self.offer_estimate_async_result);
            let engine_opt = self.engine.clone();
            let scraped = job.job.clone();
            let base_url = normalize_custom_base_url(self.ai_settings.gemini_base_url.as_deref());

            let gemini_timeout =
                std::time::Duration::from_secs(self.tuning.gemini_http_timeout_secs);
            if mode == EstimateExecutionMode::GeminiDecisions {
                let mut dreq = build_offer_estimate_decision_request(
                    api_key.clone(),
                    est_cfg.effective_decisions_model_id(),
                    base_url.clone(),
                    &scraped,
                    historical_stats.as_ref(),
                    observed_prices.as_ref(),
                    form_limits,
                );
                dreq.timeout = gemini_timeout;
                rt.spawn(async move {
                    let res = match create_gemini_decision(transport.as_ref(), &dreq).await {
                        Ok(resp) => {
                            parse_decision_offer_estimate(&resp, job_id, &scraped, form_limits, now)
                        }
                        Err(err)
                            if matches!(
                                err.category,
                                GeminiErrorCategory::RateLimit | GeminiErrorCategory::Provider
                            ) =>
                        {
                            run_direct_gemini_offer_estimate(
                                transport.as_ref(),
                                api_key,
                                base_url,
                                &est_cfg,
                                job_id,
                                &scraped,
                                historical_stats.as_ref(),
                                observed_prices.as_ref(),
                                form_limits,
                                now,
                                gemini_timeout,
                            )
                            .await
                        }
                        Err(err) => Err(err.to_string()),
                    };
                    *slot.lock().expect("offer estimate result mutex") =
                        Some(OfferEstimateAsyncResult {
                            job_id,
                            result: res,
                        });
                    if let Some(eng) = engine_opt {
                        eng.notify_ui();
                    }
                });
                return;
            }

            rt.spawn(async move {
                let res = run_direct_gemini_offer_estimate(
                    transport.as_ref(),
                    api_key,
                    base_url,
                    &est_cfg,
                    job_id,
                    &scraped,
                    historical_stats.as_ref(),
                    observed_prices.as_ref(),
                    form_limits,
                    now,
                    gemini_timeout,
                )
                .await;
                *slot.lock().expect("offer estimate result mutex") =
                    Some(OfferEstimateAsyncResult {
                        job_id,
                        result: res,
                    });
                if let Some(eng) = engine_opt {
                    eng.notify_ui();
                }
            });
            return;
        }

        let prompt = build_offer_estimate_prompt(
            &job.job,
            historical_stats.as_ref(),
            observed_prices.as_ref(),
            form_limits,
        );

        // Browser Web Bridge mode.
        if !self.ai_settings.bridge_enabled {
            self.push_toast(
                "Browser bridge is disabled in Settings → Bridge — keeping deterministic estimate.",
                None,
            );
            return;
        }

        let target = est_cfg.bridge_target;
        let auto_click = self.ai_settings.auto_click_generate;
        let req_id = format!("est-offer-{}", Utc::now().timestamp_millis());

        if let (Some(srv), Some(rt)) = (self.bridge_server.clone(), self.tokio_handle.clone()) {
            self.estimating_job_id = Some(job_id);
            let slot = std::sync::Arc::clone(&self.offer_estimate_async_result);
            let engine_opt = self.engine.clone();
            let bridge_prompt = prompt.bridge_text;
            let scraped = job.job.clone();
            let close_tab_fallback = self.ai_settings.close_cold_launched_tab;
            rt.spawn(async move {
                let (outcome, launched_tab) = srv
                    .dispatch_ai_generate_with_launch_info(
                        &req_id,
                        target,
                        &bridge_prompt,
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
                    && let crate::actions::BridgeDispatchResult::Completed { ref tab_url, .. } =
                        outcome
                {
                    srv.close_launched_tab(
                        tab_url
                            .as_deref()
                            .unwrap_or_else(|| target.fresh_chat_url()),
                    );
                }
                let res = map_offer_estimate_bridge_outcome(
                    outcome,
                    target,
                    job_id,
                    &scraped,
                    form_limits,
                    now,
                );
                *slot.lock().expect("offer estimate result mutex") =
                    Some(OfferEstimateAsyncResult {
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
            let res = map_offer_estimate_bridge_outcome(
                outcome,
                target,
                job_id,
                &job.job,
                form_limits,
                now,
            );
            self.apply_offer_estimate_result(job_id, res);
            return;
        }

        self.push_toast(
            "Radar Companion is offline — keeping deterministic estimate.",
            None,
        );
    }

    fn apply_offer_estimate_result(&mut self, job_id: i64, res: Result<JobOfferEstimate, String>) {
        if self.estimating_job_id == Some(job_id) {
            self.estimating_job_id = None;
        }
        match res {
            Ok(est) => {
                if let Some(engine) = &self.engine {
                    let _ = engine.store.upsert_job_estimate(&est);
                }
                self.job_estimates.insert(job_id, est.clone());

                if let Some(job) = self.jobs.iter().find(|j| j.id == job_id).cloned() {
                    let computed = self.compute_prefill_estimate_for_job(&job.job, job_id);
                    if let Some(preview) = self.prefill_preview.as_mut()
                        && preview.job_id == job_id
                    {
                        preview.estimate = computed;
                    }
                    if let Some(comp) = self.composer.as_mut()
                        && comp.job_id == job_id
                    {
                        let form_limits = self.form_limits_cache.resolve_for_job(&job.job);
                        if let Some(ai_bid) = est.computed_bid_usd(
                            self.prefill_settings.price_position_pct,
                            job.job.platform,
                            form_limits,
                        ) {
                            comp.bid_input = TextEdit::new(ai_bid.to_string());
                            comp.formula_bid_hint = est
                                .bid_range_label()
                                .map(|r| format!("AI {r}"))
                                .or_else(|| Some(format!("AI ${ai_bid}")));
                        }
                        if let Some(days) = est.delivery_days {
                            comp.days_input = TextEdit::new(days.to_string());
                            comp.formula_days_hint = Some(format!("AI {days}d"));
                        }
                    }
                }

                let mut parts = Vec::new();
                if let Some(range) = est.bid_range_label() {
                    parts.push(range);
                }
                if let Some(days) = est.delivery_days {
                    parts.push(format!("{days} {}", if days == 1 { "day" } else { "days" }));
                }
                let msg = if parts.is_empty() {
                    "Estimate saved".to_string()
                } else {
                    format!("Estimated: {}", parts.join(" · "))
                };
                self.push_toast(msg, None);
            }
            Err(err) => {
                self.push_toast(format!("AI estimation failed: {err}"), None);
            }
        }
    }

    pub fn drain_offer_estimate_async_result(&mut self) -> bool {
        let item = self
            .offer_estimate_async_result
            .lock()
            .expect("offer estimate result mutex")
            .take();
        let Some(item) = item else {
            return false;
        };
        self.apply_offer_estimate_result(item.job_id, item.result);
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
        let Some(job) = self.jobs.iter().find(|j| j.id == job_id).cloned() else {
            return;
        };
        // 1. Confirm before queueing on a job already in Applications (`is_applied == true`).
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
        let historical_stats = self.historical_duration_stats_for_job(&job.job);
        let saved_ai_estimate = self.job_estimates.get(&job.id);
        let estimate_input = DeliveryEstimateInput {
            pricing: self.prefill_settings,
            form_limits: self.form_limits_for_job(&job.job),
            historical_stats: historical_stats.as_ref(),
            saved_ai_estimate,
        };
        let req = match PrefillRequest::build_with_estimate(
            &job.job,
            &resolved.template.body,
            &estimate_input,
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
        self.dispatch_prefill_request(req, Some(job.id), None, false, pending_toast);
    }

    /// Single shared `#14`/`#19` prefill dispatch helper reused by `#19` template Prefill,
    /// `#23` Drafts handoff, and the unified Propose modal.
    ///
    /// When the companion extension's `auth_fetch` port is connected, performs an optional
    /// read-only pre-check on the authenticated project page to detect `already_bid` and
    /// live form limits before launching Autofill (`#88`).
    pub(crate) fn dispatch_prefill_request(
        &mut self,
        req: PrefillRequest,
        job_id: Option<i64>,
        draft_id: Option<i64>,
        preserve_draft_on_failure: bool,
        pending_toast: &str,
    ) {
        let platform = req
            .platform
            .parse::<Platform>()
            .unwrap_or(Platform::Mostaql);
        let external_job_id = req.external_job_id.clone();
        if self.bridge_server.is_some() && !self.ai_settings.bridge_enabled {
            self.handle_prefill_outcome(
                &req.request_id,
                job_id,
                platform,
                &external_job_id,
                &req.job_url,
                &req.proposal_text,
                AutofillDispatchOutcome::Disconnected {
                    request_id: req.request_id.clone(),
                    reason: "Browser bridge is disabled in Settings → Bridge.".to_string(),
                },
                draft_id,
                preserve_draft_on_failure,
            );
            return;
        }
        let Some(transport) = self.prefill_transport.clone() else {
            self.handle_prefill_outcome(
                &req.request_id,
                job_id,
                platform,
                &external_job_id,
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

        let auth_fetch = self.auth_fetch_port.clone();
        let limits_cache = self.form_limits_cache.clone();

        let execute_with_precheck = move |mut req: PrefillRequest| -> AutofillDispatchOutcome {
            let job_key = (!req.external_job_id.trim().is_empty())
                .then(|| format!("{}:{}", platform.as_str(), req.external_job_id.trim()));
            if let Some(port) = auth_fetch.as_deref()
                && port.is_connected()
                && let Some(precheck) = run_precheck_blocking(port, platform, &req.job_url)
            {
                if !precheck.form_limits.is_empty() {
                    limits_cache.record(platform, job_key.as_deref(), precheck.form_limits);
                }
                if precheck.already_bid {
                    return AutofillDispatchOutcome::AlreadyBid {
                        request_id: req.request_id.clone(),
                        reason: "You have already submitted a proposal on this project."
                            .to_string(),
                        tab_url: None,
                    };
                }
                apply_precheck_to_prefill_request(&mut req, platform, &precheck);
            }
            let outcome = transport.dispatch_autofill(&req);
            if let Some(limits) = outcome.form_limits() {
                limits_cache.record(platform, job_key.as_deref(), limits);
            }
            outcome
        };

        if let Some(handle) = self.tokio_handle.clone() {
            let slot = self.prefill_async_results.clone();
            let engine_opt = self.engine.clone();
            let job_url = req.job_url.clone();
            let proposal_text = req.proposal_text.clone();
            let req_id = req.request_id.clone();
            self.push_toast(pending_toast, None);
            handle.spawn_blocking(move || {
                let outcome = execute_with_precheck(req);
                if let Ok(mut q) = slot.lock() {
                    q.push(PrefillAsyncResult {
                        request_id: req_id,
                        job_id,
                        platform,
                        external_job_id,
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
            let job_url = req.job_url.clone();
            let proposal_text = req.proposal_text.clone();
            let req_id = req.request_id.clone();
            let outcome = execute_with_precheck(req);
            self.handle_prefill_outcome(
                &req_id,
                job_id,
                platform,
                &external_job_id,
                &job_url,
                &proposal_text,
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
                item.job_id,
                item.platform,
                &item.external_job_id,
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
    /// (`WHERE request_id = ? AND status = 'queued'`), preserving saved drafts on failure,
    /// caching observed live form limits, and handling `AlreadyBid` cleanly (`#88`).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn handle_prefill_outcome(
        &mut self,
        request_id: &str,
        job_id: Option<i64>,
        platform: Platform,
        external_job_id: &str,
        job_url: &str,
        proposal_text: &str,
        outcome: AutofillDispatchOutcome,
        draft_id: Option<i64>,
        preserve_draft_on_failure: bool,
    ) {
        if let Some(limits) = outcome.form_limits() {
            let job_key = (!external_job_id.trim().is_empty())
                .then(|| format!("{}:{}", platform.as_str(), external_job_id.trim()));
            self.form_limits_cache
                .record(platform, job_key.as_deref(), limits);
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
        let is_already_bid = matches!(&outcome, AutofillDispatchOutcome::AlreadyBid { .. });
        let (target_status, err_reason) = match &outcome {
            AutofillDispatchOutcome::Prefilled { .. } | AutofillDispatchOutcome::Partial { .. } => {
                (DraftStatus::Prefilled, None)
            }
            AutofillDispatchOutcome::AlreadyBid { .. } => (DraftStatus::Draft, None),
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

        let matched_draft_meta = draft_id
            .and_then(|did| self.all_drafts.iter().find(|d| d.id == did))
            .or_else(|| {
                self.all_drafts
                    .iter()
                    .find(|d| d.request_id.as_deref() == Some(request_id))
            })
            .map(|d| (d.job_id, d.platform));

        let applied = if preserve_draft_on_failure {
            // Keep saved drafts in `Draft` status on prefill failure or `AlreadyBid` so saved work
            // is never marked `Failed`.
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
                    d.error_reason = if is_already_bid {
                        None
                    } else {
                        err_reason.map(ToOwned::to_owned)
                    };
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

        let target_platform = matched_draft_meta.map(|(_, p)| p).unwrap_or(platform);
        let target_job_id = job_id.or_else(|| matched_draft_meta.and_then(|(jid, _)| jid));

        if is_already_bid {
            if let Some(jid) = target_job_id {
                if let Some(j) = self.jobs.iter_mut().find(|j| j.id == jid) {
                    j.is_applied = true;
                }
                if let Some(engine) = &self.engine {
                    let _ = engine.store.set_job_applied(jid, true);
                }
            }
            if self.ai_settings.bridge_enabled
                && let Some(tx) = &self.proposal_sync_trigger
            {
                let _ = tx.send(crate::proposal_sync::ProposalSyncTrigger::DelayedPlatform {
                    platform: target_platform,
                    delay: std::time::Duration::ZERO,
                });
            }
        } else if self.ai_settings.bridge_enabled
            && self.ai_settings.proposal_auto_sync_enabled
            && matches!(
                outcome,
                AutofillDispatchOutcome::Prefilled { .. } | AutofillDispatchOutcome::Partial { .. }
            )
            && let Some(tx) = &self.proposal_sync_trigger
        {
            let delay_secs = radar_core::clamp_proposal_post_prefill_delay_secs(
                self.ai_settings.proposal_post_prefill_delay_secs,
            );
            let _ = tx.send(crate::proposal_sync::ProposalSyncTrigger::DelayedPlatform {
                platform: target_platform,
                delay: std::time::Duration::from_secs(u64::from(delay_secs)),
            });
        }

        match outcome {
            AutofillDispatchOutcome::Prefilled { .. } => {
                self.push_toast("Proposal form prefilled — review and submit manually", None);
            }
            AutofillDispatchOutcome::Partial { summary, .. } => {
                self.push_toast(format!("Prefilled with warnings: {summary}"), None);
            }
            AutofillDispatchOutcome::AlreadyBid { reason, .. } => {
                self.push_toast(reason, None);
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

#[allow(clippy::too_many_arguments)]
async fn run_direct_gemini_offer_estimate(
    transport: &dyn radar_core::HttpTransport,
    api_key: String,
    base_url: Option<String>,
    est_cfg: &EstimateModelConfig,
    job_id: i64,
    scraped: &ScrapedJob,
    historical_stats: Option<&HistoricalDurationStats>,
    observed_prices: Option<&ObservedPlatformPriceStats>,
    form_limits: PrefillFormLimits,
    now: chrono::DateTime<Utc>,
    gemini_timeout: std::time::Duration,
) -> Result<JobOfferEstimate, String> {
    let prompt =
        build_offer_estimate_prompt(scraped, historical_stats, observed_prices, form_limits);
    let mut req = GeminiRequest::new(
        api_key,
        est_cfg.effective_gemini_model_id(),
        prompt.system,
        prompt.user,
    );
    req.base_url = base_url;
    req.thinking_level = Some(est_cfg.thinking_level);
    req.temperature = est_cfg.temperature;
    req.max_output_tokens = est_cfg.max_output_tokens;
    req.timeout = gemini_timeout;
    req.response_mime_type = Some("application/json".to_string());
    req.response_schema = Some(offer_estimate_response_schema());
    // Attempt Google Search grounding first so Gemini can check live comparable
    // marketplace prices; if the key has 0 search quota (429) or the model/proxy rejects
    // search+schema (400), fall back once to local-archive-grounded generation.
    req.google_search_grounding = true;

    let first_resp = generate_with_gemini(transport, &req).await;
    let final_resp = match first_resp {
        Ok(resp) => Ok(resp),
        Err(err)
            if matches!(
                err.category,
                GeminiErrorCategory::RateLimit | GeminiErrorCategory::Provider
            ) =>
        {
            let mut fallback_req = req;
            fallback_req.google_search_grounding = false;
            generate_with_gemini(transport, &fallback_req).await
        }
        Err(err) => Err(err),
    };
    match final_resp {
        Ok(resp) => parse_ai_offer_estimate(&resp.output, job_id, scraped, form_limits, now),
        Err(err) => Err(err.to_string()),
    }
}

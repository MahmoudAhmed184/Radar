use crate::actions::validate_external_url;
use crate::ui::state::{
    AppState, InboxSortOrder, InboxTab, LIST_AT_TOP_THRESHOLD_PX, QualityTierFilter, SidebarView,
    TrackedTab,
};
use crate::ui::theme::{
    CardActionSpec, DETAIL_TITLE, STILL_GROWTH, ScoreSectionKeys, StickyNotePopoverSpec,
    accent_amber, accent_blue, accent_orange, attach_quality_tooltip, bookmark_icon,
    card_action_btn, decision_score_section, emit_row_key, empty_state, filter_menu_trigger,
    filter_popover_shell, filter_section_label, filter_segmented, filter_switch_card, kpi_cell,
    kpi_strip, list_card_shell, meter_bar, note_icon_button, paragraph_prose, platform_tile,
    quality_tier_badge, rail_kv, rail_kv_text, rail_section_label, search_error_callout,
    split_inspector_body, status_dot, sticky_note_popover, success_color, tab_pill, track_icon,
    warning_color,
};
use chrono::{DateTime, Utc};
use radar_core::{
    ApplyDecisionKind, ApplyDecisionRecord, ApplyPolicy, ClientMetrics, DesktopJob,
    DetailFetchStatus, MetricValue, Platform, ProjectType, ProjectTypeFilter, ProposalOutcome,
    ScrapedJob, TrackedEvent, TrackedJob, TrackedSnapshot, TrackingState,
};
use radar_storage::{ClientHistoryItem, ClientHistorySummary};
use rune::{Cx, Direction, El, ScrollPos, ScrollSpec, Tx, col, el, icon, row, spacer, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Divider, IconButton,
    IconButtonVariant, Keybind, Kit, ScrollBar, TextInput,
};
use rune_theme_opencode::icons as ic;
use std::sync::Arc;

const SEC_MS: i64 = 1_000;
const MIN_MS: i64 = 60 * SEC_MS;
const HOUR_MS: i64 = 60 * MIN_MS;
const DAY_MS: i64 = 24 * HOUR_MS;
const ABSOLUTE_AFTER_DAYS: i64 = 30;

/// Formats a stored UTC timestamp relative to `now_ms` (from `Cx::unix_ms`) and returns
/// the next wall-clock boundary in Unix milliseconds for `Cx::wake_at_unix`.
pub fn format_relative_time(timestamp: DateTime<Utc>, now_ms: i64) -> (String, Option<i64>) {
    let posted_ms = timestamp.timestamp_millis();
    let elapsed_ms = now_ms.saturating_sub(posted_ms);

    if elapsed_ms < 0 {
        return (
            "just now".to_string(),
            Some(posted_ms.saturating_add(SEC_MS)),
        );
    }
    if elapsed_ms < SEC_MS {
        return (
            "just now".to_string(),
            Some(posted_ms.saturating_add(SEC_MS)),
        );
    }
    if elapsed_ms < MIN_MS {
        let secs = elapsed_ms / SEC_MS;
        let next = posted_ms.saturating_add((secs + 1).saturating_mul(SEC_MS));
        return (format!("{secs}s ago"), Some(next));
    }
    if elapsed_ms < HOUR_MS {
        let mins = elapsed_ms / MIN_MS;
        let next = posted_ms.saturating_add((mins + 1).saturating_mul(MIN_MS));
        return (format!("{mins} min ago"), Some(next));
    }
    if elapsed_ms < DAY_MS {
        let hours = elapsed_ms / HOUR_MS;
        let next = posted_ms.saturating_add((hours + 1).saturating_mul(HOUR_MS));
        return (format!("{hours} hr ago"), Some(next));
    }
    let days = elapsed_ms / DAY_MS;
    if days < ABSOLUTE_AFTER_DAYS {
        let label = if days == 1 {
            "1 day ago".to_string()
        } else {
            format!("{days} days ago")
        };
        let next = posted_ms.saturating_add((days + 1).saturating_mul(DAY_MS));
        return (label, Some(next));
    }
    (timestamp.format("%Y-%m-%d").to_string(), None)
}

/// Returns only the next wall-clock wake deadline in Unix milliseconds without allocating a label.
pub fn next_relative_wake_ms(timestamp: DateTime<Utc>, now_ms: i64) -> Option<i64> {
    let posted_ms = timestamp.timestamp_millis();
    let elapsed_ms = now_ms.saturating_sub(posted_ms);
    if elapsed_ms < SEC_MS {
        return Some(posted_ms.saturating_add(SEC_MS));
    }
    if elapsed_ms < MIN_MS {
        let secs = elapsed_ms / SEC_MS;
        return Some(posted_ms.saturating_add((secs + 1).saturating_mul(SEC_MS)));
    }
    if elapsed_ms < HOUR_MS {
        let mins = elapsed_ms / MIN_MS;
        return Some(posted_ms.saturating_add((mins + 1).saturating_mul(MIN_MS)));
    }
    if elapsed_ms < DAY_MS {
        let hours = elapsed_ms / HOUR_MS;
        return Some(posted_ms.saturating_add((hours + 1).saturating_mul(HOUR_MS)));
    }
    let days = elapsed_ms / DAY_MS;
    if days < ABSOLUTE_AFTER_DAYS {
        return Some(posted_ms.saturating_add((days + 1).saturating_mul(DAY_MS)));
    }
    None
}

fn next_job_wake_ms(job: &ScrapedJob, now_ms: i64) -> Option<i64> {
    if let Some(dt) = job.posted_at {
        next_relative_wake_ms(dt, now_ms)
    } else if job
        .posted_raw
        .as_deref()
        .map(str::trim)
        .is_some_and(|s| !s.is_empty())
    {
        None
    } else {
        next_relative_wake_ms(job.scraped_at, now_ms)
    }
}

/// Resolves the Inbox timestamp label for a job (#24):
/// - If `posted_at` is present, format it as live relative time and return the next wake deadline.
/// - Else if `posted_raw` is non-empty, display `posted_raw` verbatim with no fabricated age.
/// - Only fall back to `scraped_at` when both `posted_at` and `posted_raw` are absent/empty.
pub fn format_job_timestamp(job: &ScrapedJob, now_ms: i64) -> (String, Option<i64>) {
    if let Some(dt) = job.posted_at {
        format_relative_time(dt, now_ms)
    } else if let Some(raw) = job
        .posted_raw
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        (raw.to_string(), None)
    } else {
        format_relative_time(job.scraped_at, now_ms)
    }
}

fn format_money_full(val: f64) -> String {
    let rounded = val.round() as i64;
    if rounded.abs() >= 1000 {
        let s = rounded.abs().to_string();
        let mut out = String::new();
        for (i, ch) in s.chars().rev().enumerate() {
            if i > 0 && i % 3 == 0 {
                out.push(',');
            }
            out.push(ch);
        }
        let formatted: String = out.chars().rev().collect();
        if rounded < 0 {
            format!("-${formatted}")
        } else {
            format!("${formatted}")
        }
    } else {
        format!("${rounded}")
    }
}

fn format_money_short(val: f64) -> String {
    if val >= 1000.0 {
        let k_val = val / 1000.0;
        if (k_val - k_val.round()).abs() < 0.05 {
            format!("${:.0}k", k_val.round())
        } else {
            format!("${k_val:.1}k")
        }
    } else {
        format!("${val:.0}")
    }
}

fn format_category_display(raw: Option<&str>) -> String {
    match raw.map(str::trim) {
        None | Some("") => "Uncategorized".to_string(),
        Some(cat) if cat.eq_ignore_ascii_case("community_requests") => "Uncategorized".to_string(),
        Some(cat) => cat.to_string(),
    }
}

fn format_budget_full(job: &DesktopJob) -> String {
    let suffix = if job.job.project_type == Some(ProjectType::Recurring) {
        job.job
            .renew_every
            .map(|p| format!(" {}", p.budget_suffix()))
            .unwrap_or_default()
    } else {
        String::new()
    };
    match (job.job.budget_min, job.job.budget_max) {
        (Some(lo), Some(hi)) if (lo - hi).abs() < 0.01 => {
            format!("{}{suffix}", format_money_full(lo))
        }
        (Some(lo), Some(hi)) => format!(
            "{}–{}{suffix}",
            format_money_full(lo),
            format_money_full(hi)
        ),
        _ => job
            .job
            .budget_raw
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|raw| format!("{raw}{suffix}"))
            .unwrap_or_else(|| "Unlisted".to_string()),
    }
}

pub(crate) fn format_budget_short(job: &DesktopJob) -> String {
    let suffix = if job.job.project_type == Some(ProjectType::Recurring) {
        job.job
            .renew_every
            .map(|p| format!(" {}", p.budget_suffix()))
            .unwrap_or_default()
    } else {
        String::new()
    };
    match (job.job.budget_min, job.job.budget_max) {
        (Some(lo), Some(hi)) if (lo - hi).abs() < 0.01 => {
            format!("{}{suffix}", format_money_short(lo))
        }
        (Some(lo), Some(hi)) => format!(
            "{}–{}{suffix}",
            format_money_short(lo),
            format_money_short(hi)
        ),
        _ => job
            .job
            .budget_raw
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|raw| format!("{raw}{suffix}"))
            .unwrap_or_else(|| "Unlisted".to_string()),
    }
}

fn format_new_jobs_label(count: usize) -> String {
    if count == 1 {
        "1 new job".to_string()
    } else {
        format!("{count} new jobs")
    }
}

/// Compact inline OpenCode-styled reveal pill shown above the Inbox list when live arrivals are
/// deferred behind reading, modal, or inline-editor/note-save states (#34).
fn new_jobs_banner(count: usize, k: &Kit) -> El {
    let label = format_new_jobs_label(count);
    let fill = k.c.info.bg;
    let ring = k.c.info.border;
    let fg = k.c.info.fg;
    let ic_color = k.c.info.icon;
    let hover = k.alpha(fg, if k.dark { 0.14 } else { 0.08 });
    let pressed = k.alpha(fg, if k.dark { 0.22 } else { 0.14 });
    let btn = Button::new(label)
        .icon(&ic::ARROW_UP)
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Small)
        .skin_with(move |mut skin| {
            skin.fill = fill;
            skin.ring = Some((0.75, ring));
            skin.hover = hover;
            skin.pressed = pressed;
            skin.ink = fg;
            skin.icon = ic_color;
            skin
        })
        .on_press(|st: &mut AppState, tx: &mut Tx| {
            st.flush_pending_new_jobs();
            tx.scroll_to("inbox-list-scroll", 0.0, 0.0);
        })
        .build(k)
        .key("inbox-new-jobs-banner")
        .w_full()
        .radius(k.radius.lg);
    col()
        .key("inbox-new-jobs-strip")
        .w_full()
        .min_w(0.0)
        .px(8.0)
        .pt(8.0)
        .child(btn)
}

struct JobCardCtx<'a> {
    selected: bool,
    posted: &'a str,
    tracked: Option<&'a TrackedJob>,
    show_stop_reason: bool,
    decision: Option<&'a ApplyDecisionRecord>,
    policy: &'a ApplyPolicy,
    ai_prefill_stage: Option<&'a crate::ui::ai_prefill::AiPrefillStage>,
}

fn job_card(item: &DesktopJob, ctx: JobCardCtx<'_>, k: &Kit) -> El {
    let JobCardCtx {
        selected,
        posted,
        tracked,
        show_stop_reason,
        decision,
        policy,
        ai_prefill_stage,
    } = ctx;
    let job_id = item.id;
    let unread = !item.is_read;
    let bookmarked = item.is_bookmarked;
    let is_tracked = tracked.is_some_and(TrackedJob::is_active_watch);
    let has_tracked_unread = tracked.is_some_and(|t| t.has_unread_high_signal);
    let blue = accent_blue(k);
    let amber = accent_amber(k);
    let orange = accent_orange(k);

    let offers_short = item
        .job
        .offers_count
        .map(|n| {
            if item.job.offers_count_is_lower_bound {
                format!("{n}+ offers")
            } else if n == 1 {
                "1 offer".to_string()
            } else {
                format!("{n} offers")
            }
        })
        .unwrap_or_default();
    let budget_short = format_budget_short(item);

    let title_style = if unread {
        k.ty.text_xsmall_medium
    } else {
        k.ty.text_xsmall
    };
    let title_color = if unread || selected {
        k.c.text_base
    } else {
        k.c.text_muted
    };

    let mut top = row().w_full().min_w(0.0).gap(5.0).center_y();
    if unread {
        top = top.child(status_dot(blue, 5.0).key(format!("job-unread-dot-{job_id}")));
    }
    top = top.child(platform_tile(item.job.platform, 14.0, k)).child(
        text(item.job.platform.display_name())
            .font(k.ty.small)
            .color(k.c.text_faint)
            .single_line(),
    );
    if let Some(badge) = decision
        .and_then(|dec| quality_tier_badge(format!("job-quality-badge-{job_id}"), dec, policy, k))
    {
        top = top.child(badge);
    }
    if has_tracked_unread {
        top = top.child(status_dot(orange, 5.0).key(format!("job-track-unread-{job_id}")));
    }
    if show_stop_reason && let Some(reason) = tracked.and_then(|t| t.stop_reason) {
        top = top.child(
            Badge::new(reason.display_name())
                .variant(BadgeVariant::Subtle)
                .build(k)
                .key(format!("track-stop-reason-{job_id}")),
        );
    }
    if item.job.project_type == Some(ProjectType::Recurring) {
        top = top.child(
            Badge::new("Recurring")
                .variant(BadgeVariant::Subtle)
                .build(k)
                .key(format!("job-recurring-badge-{job_id}")),
        );
    }
    if item.notes.is_some() {
        top = top.child(
            status_dot(amber, 5.0)
                .key(format!("job-note-indicator-{job_id}"))
                .role("img")
                .label("Has private note"),
        );
    }
    top = top.child(spacer()).child(
        text(posted.to_string())
            .font(k.ty.small.mono())
            .color(k.c.text_faint)
            .single_line(),
    );

    let acts = row()
        .gap(2.0)
        .center_y()
        .group_opacity(if selected { 1.0 } else { 0.0 }, 1.0)
        .child(card_action_btn(
            CardActionSpec {
                key: format!("job-read-{job_id}"),
                glyph: if unread {
                    &ic::OUTLINE_EYE
                } else {
                    &ic::OUTLINE_EYE_SLASH
                },
                label: if unread { "Mark read" } else { "Mark unread" },
                tint: unread.then_some(blue),
                bright: unread || selected,
                danger: false,
            },
            k,
            move |st: &mut AppState| st.toggle_job_read(job_id),
        ))
        .child(card_action_btn(
            CardActionSpec {
                key: format!("job-bookmark-{job_id}"),
                glyph: bookmark_icon(bookmarked),
                label: if bookmarked {
                    "Remove bookmark"
                } else {
                    "Bookmark"
                },
                tint: bookmarked.then_some(amber),
                bright: bookmarked || selected,
                danger: false,
            },
            k,
            move |st: &mut AppState| st.toggle_job_bookmarked(job_id),
        ))
        .child(card_action_btn(
            CardActionSpec {
                key: format!("job-track-{job_id}"),
                glyph: track_icon(is_tracked),
                label: if is_tracked {
                    "Stop tracking"
                } else {
                    "Track project"
                },
                tint: is_tracked.then_some(orange),
                bright: is_tracked || selected,
                danger: false,
            },
            k,
            move |st: &mut AppState| st.toggle_job_tracked(job_id),
        ))
        .child(card_action_btn(
            CardActionSpec {
                key: format!("job-trash-{job_id}"),
                glyph: &ic::TRASH,
                label: "Delete",
                tint: None,
                bright: selected,
                danger: true,
            },
            k,
            move |st: &mut AppState| st.hide_job(job_id),
        ));

    let foot = row()
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .center_y()
        .child(
            text(budget_short)
                .font(k.ty.small.mono())
                .color(if unread || selected {
                    k.c.text_base
                } else {
                    k.c.text_muted
                })
                .single_line(),
        )
        .child(spacer())
        .child(acts)
        .child(
            text(offers_short)
                .font(k.ty.small.mono())
                .color(k.c.text_faint)
                .single_line()
                .shrink_by(0.0),
        );

    let mut card = col()
        .key(format!("job-row-{job_id}"))
        .px(12.0)
        .pt(10.0)
        .pb(8.0)
        .gap(6.0)
        .on_press(move |s: &mut AppState| {
            s.select_job(job_id);
        })
        .child(top)
        .child(
            text(item.job.title.clone())
                .font(title_style)
                .color(title_color)
                .w_full()
                .wrap()
                .max_lines(2)
                .dir(Direction::Auto),
        );
    if let Some(stage) = ai_prefill_stage {
        card = card.child(
            row().w_full().center_y().child(
                Badge::new(stage.label())
                    .icon(&ic::PROMPT)
                    .variant(BadgeVariant::Neutral)
                    .build(k)
                    .key(format!("job-ai-prefill-status-{job_id}")),
            ),
        );
    }
    list_card_shell(card.child(foot), selected, k)
}

pub fn view(
    s: &AppState,
    cx: &mut Cx<AppState>,
    k: &Kit,
    compact: bool,
    integrated: bool,
    layer: &mut Vec<El>,
) -> El {
    let job_source = s.search_results.as_deref().unwrap_or(&s.jobs);
    let visible_indices = s.visible_job_indices();
    let visible_is_empty = visible_indices.is_empty();
    let selected = s.selected_job();
    let list_w = if compact { 280.0 } else { 324.0 };
    let now_ms = cx.unix_ms();
    let mut next_wake_ms: Option<i64> = None;

    let search_trailing = if s.search_query.text.is_empty() {
        el().key("cmd-palette-trigger")
            .role("button")
            .label("Command palette")
            .cursor(rune::Cursor::Pointer)
            .on_press(|st: &mut AppState| {
                st.cmd_query = rune::TextEdit::new("");
                st.cmd_palette_open = true;
            })
            .child(Keybind::new(crate::ui::SHORTCUT_CMD_K).build(k))
    } else {
        IconButton::new(&ic::CLOSE_SMALL)
            .variant(IconButtonVariant::Ghost)
            .control_size(ControlSize::Mini)
            .side(20.0)
            .label("Clear search")
            .help("Clear search")
            .on_press(|st: &mut AppState| st.clear_search())
            .build(k)
            .key("job-search-clear")
    };

    let search_input = TextInput::new(&s.search_query)
        .label("Filter jobs")
        .placeholder("Search jobs")
        .leading_icon(&ic::MAGNIFYING_GLASS)
        .width(None)
        .trailing(search_trailing)
        .on_edit(|st: &mut AppState| &mut st.search_query)
        .on_change(|st: &mut AppState, _| {
            st.flush_pending_new_jobs();
        })
        .build(k)
        .key("job-search-input");

    let mut search_row = row()
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .center_y()
        // Reserve room for SplitView's floating reopen toggle when collapsed in fallback mode.
        .pl(if !integrated && !s.sidebar.is_open() {
            36.0
        } else {
            0.0
        })
        .child(el().grow(1.0).min_w(0.0).child(search_input));

    if matches!(
        s.sidebar_view,
        SidebarView::Inbox | SidebarView::Bookmarked | SidebarView::Tracked
    ) {
        let active_count = s.list_active_filter_count();
        let popover_label = match s.sidebar_view {
            SidebarView::Inbox => "Filter inbox",
            SidebarView::Bookmarked => "Filter bookmarked",
            SidebarView::Tracked => "Filter tracked",
            SidebarView::Notes | SidebarView::Applications | SidebarView::Analytics => {
                unreachable!()
            }
        };
        let filter_btn = filter_menu_trigger(
            "inbox-project-type-trigger",
            "inbox-type-menu",
            popover_label,
            active_count,
            s.list_filter_menu_open,
            296.0,
            k,
            layer,
            |st: &mut AppState| st.toggle_list_filter_menu(),
            |st: &mut AppState| st.list_filter_menu_open = false,
            || {
                let inner_body = match s.sidebar_view {
                    SidebarView::Inbox => {
                        let pt_idx = match s.project_type_filter {
                            ProjectTypeFilter::All => 0,
                            ProjectTypeFilter::Fixed => 1,
                            ProjectTypeFilter::Recurring => 2,
                        };
                        let tier_idx = match s.inbox_quality_filter {
                            QualityTierFilter::All => 0,
                            QualityTierFilter::High => 1,
                            QualityTierFilter::Mid => 2,
                            QualityTierFilter::Low => 3,
                        };
                        let sort_idx = match s.inbox_sort_order {
                            InboxSortOrder::Newest => 0,
                            InboxSortOrder::QualityHighFirst => 1,
                            InboxSortOrder::QualityLowFirst => 2,
                        };
                        col()
                            .child(
                                col()
                                    .w_full()
                                    .gap(5.0)
                                    .child(filter_section_label("QUALITY TIER", false, k))
                                    .child(filter_segmented(
                                        "inbox-tier-seg",
                                        &["All", "High", "Mid", "Low"],
                                        &[
                                            "inbox-tier-all",
                                            "inbox-tier-high",
                                            "inbox-tier-mid",
                                            "inbox-tier-low",
                                        ],
                                        tier_idx,
                                        k,
                                        |st: &mut AppState, idx| {
                                            let next = match idx {
                                                1 => QualityTierFilter::High,
                                                2 => QualityTierFilter::Mid,
                                                3 => QualityTierFilter::Low,
                                                _ => QualityTierFilter::All,
                                            };
                                            st.set_inbox_quality_filter(next);
                                        },
                                    )),
                            )
                            .child(
                                col()
                                    .w_full()
                                    .gap(5.0)
                                    .child(filter_section_label("SORT BY", false, k))
                                    .child(filter_segmented(
                                        "inbox-sort-seg",
                                        &["Newest", "High → Low", "Low → High"],
                                        &["inbox-sort-newest", "inbox-sort-high", "inbox-sort-low"],
                                        sort_idx,
                                        k,
                                        |st: &mut AppState, idx| {
                                            let next = match idx {
                                                1 => InboxSortOrder::QualityHighFirst,
                                                2 => InboxSortOrder::QualityLowFirst,
                                                _ => InboxSortOrder::Newest,
                                            };
                                            st.set_inbox_sort_order(next);
                                        },
                                    )),
                            )
                            .child(
                                col()
                                    .w_full()
                                    .gap(5.0)
                                    .child(filter_section_label("PROJECT TYPE", false, k))
                                    .child(filter_segmented(
                                        "inbox-pt-seg",
                                        &["All", "Fixed", "Recurring"],
                                        &["inbox-pt-all", "inbox-pt-fixed", "inbox-pt-recurring"],
                                        pt_idx,
                                        k,
                                        |st: &mut AppState, idx| {
                                            let next = match idx {
                                                1 => ProjectTypeFilter::Fixed,
                                                2 => ProjectTypeFilter::Recurring,
                                                _ => ProjectTypeFilter::All,
                                            };
                                            st.set_project_type_filter(next);
                                        },
                                    )),
                            )
                            .child(filter_switch_card(
                                "inbox-filter-has-note",
                                "Has private note",
                                None,
                                s.inbox_has_note_only,
                                k,
                                |st: &mut AppState| st.toggle_inbox_has_note_only(),
                            ))
                            .child(filter_switch_card(
                                "inbox-filter-tracked-only",
                                "Tracked only",
                                None,
                                s.inbox_tracked_only,
                                k,
                                |st: &mut AppState| st.toggle_inbox_tracked_only(),
                            ))
                    }
                    SidebarView::Bookmarked => col()
                        .child(filter_switch_card(
                            "bookmarked-filter-has-note",
                            "Has private note",
                            None,
                            s.bookmarked_has_note_only,
                            k,
                            |st: &mut AppState| st.toggle_bookmarked_has_note_only(),
                        ))
                        .child(filter_switch_card(
                            "bookmarked-filter-not-proposed",
                            "Not yet proposed",
                            None,
                            s.bookmarked_not_proposed_only,
                            k,
                            |st: &mut AppState| st.toggle_bookmarked_not_proposed_only(),
                        )),
                    SidebarView::Tracked => col()
                        .child(filter_switch_card(
                            "tracked-filter-with-changes",
                            "With changes only",
                            None,
                            s.tracked_with_changes_only,
                            k,
                            |st: &mut AppState| st.toggle_tracked_with_changes_only(),
                        ))
                        .child(filter_switch_card(
                            "tracked-filter-unread-updates",
                            "Unread updates",
                            None,
                            s.tracked_unread_only,
                            k,
                            |st: &mut AppState| st.toggle_tracked_unread_only(),
                        )),
                    SidebarView::Notes | SidebarView::Applications | SidebarView::Analytics => {
                        unreachable!()
                    }
                };
                filter_popover_shell(
                    inner_body,
                    active_count,
                    "list-filter-clear-btn",
                    k,
                    |st: &mut AppState| st.clear_list_filters_for_current_view(),
                )
            },
        );
        search_row = search_row.child(filter_btn);
    }

    let mut list_top = col()
        .key("inbox-list-top")
        .w_full()
        .px(12.0)
        .pt(12.0)
        .pb(10.0)
        .gap(12.0)
        .child(search_row);

    if s.sidebar_view == SidebarView::Inbox {
        let (all_count, unread_count) = s.inbox_tab_counts();
        let pills = row()
            .key("inbox-pills")
            .w_full()
            .gap(6.0)
            .center_y()
            .child(tab_pill(
                "tab-inbox",
                "Inbox",
                Some(all_count.to_string()),
                s.inbox_tab == InboxTab::Inbox,
                k,
                |st: &mut AppState| st.set_inbox_tab(InboxTab::Inbox),
            ))
            .child(tab_pill(
                "tab-unread",
                "Unread",
                Some(unread_count.to_string()),
                s.inbox_tab == InboxTab::Unread,
                k,
                |st: &mut AppState| st.set_inbox_tab(InboxTab::Unread),
            ));
        list_top = list_top.child(pills);
    } else if s.sidebar_view == SidebarView::Tracked {
        let active_badge = format!(
            "{}/{}",
            s.active_tracked_count(),
            s.tuning.server.tracked_active_cap
        );
        let stopped_badge = s.stopped_tracked_count().to_string();
        list_top = list_top.child(
            row()
                .key("tracked-pills")
                .w_full()
                .gap(6.0)
                .center_y()
                .child(tab_pill(
                    "tracked-tab-active",
                    "Active",
                    Some(active_badge),
                    s.tracked_tab == TrackedTab::Active,
                    k,
                    |st: &mut AppState| st.set_tracked_tab(TrackedTab::Active),
                ))
                .child(tab_pill(
                    "tracked-tab-stopped",
                    "Stopped",
                    Some(stopped_badge),
                    s.tracked_tab == TrackedTab::Stopped,
                    k,
                    |st: &mut AppState| st.set_tracked_tab(TrackedTab::Stopped),
                )),
        );
    }

    let list_body = if let Some(err) = &s.search_error {
        search_error_callout(
            "inbox-search-error",
            "inbox-search-error-clear",
            err,
            k,
            |st: &mut AppState| st.clear_search(),
        )
    } else if visible_is_empty {
        let is_searching = s.search_results.is_some();
        let (glyph, title, desc) = if is_searching {
            (
                &ic::MAGNIFYING_GLASS,
                "No matching jobs",
                "Try a different keyword or clear the search filter.",
            )
        } else {
            match s.sidebar_view {
                SidebarView::Bookmarked => (
                    bookmark_icon(false),
                    "No bookmarked jobs",
                    "Bookmark a listing to save it here.",
                ),
                SidebarView::Tracked => match s.tracked_tab {
                    TrackedTab::Active => (
                        track_icon(false),
                        "No active tracked jobs",
                        "Click Track on any job to monitor client activity and status changes.",
                    ),
                    TrackedTab::Stopped => (
                        track_icon(false),
                        "No stopped tracked jobs",
                        "Untracked, closed, or completed tracked jobs will appear here.",
                    ),
                },
                SidebarView::Notes | SidebarView::Applications | SidebarView::Analytics => {
                    unreachable!("Notes, Applications, and Analytics routed to dedicated views")
                }
                SidebarView::Inbox => match s.inbox_tab {
                    InboxTab::Unread => (
                        &ic::CIRCLE_CHECK,
                        "All caught up",
                        "No unread jobs right now.",
                    ),
                    InboxTab::Inbox => {
                        if !s.platform_filters.is_empty()
                            || s.active_profile_filter.is_some()
                            || s.list_active_filter_count() > 0
                        {
                            (
                                &ic::MAGNIFYING_GLASS,
                                "No jobs match this view",
                                "Adjust search, source, type, or filter profile.",
                            )
                        } else {
                            (
                                &ic::MAGNIFYING_GLASS,
                                "No jobs yet",
                                "Scraped listings will appear here.",
                            )
                        }
                    }
                },
            }
        };
        col()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .child(empty_state("inbox-empty", glyph, title, desc, k))
    } else {
        for &idx in &visible_indices {
            if let Some(item) = job_source.get(idx)
                && let Some(deadline) = next_job_wake_ms(&item.job, now_ms)
            {
                next_wake_ms = Some(next_wake_ms.map_or(deadline, |cur| cur.min(deadline)));
            }
        }
        let indices = Arc::new(visible_indices);
        let count = indices.len();
        let show_load_more = s.jobs_has_more && s.search_results.is_none();
        let total_rows = count + usize::from(show_load_more);
        let dark = k.dark;
        let key_indices = Arc::clone(&indices);
        let build_indices = Arc::clone(&indices);
        let rows = col()
            .key("inbox-list")
            .w_full()
            .min_w(0.0)
            .padding(8.0)
            .gap(4.0)
            .growth(STILL_GROWTH)
            .virtual_overscan(1.0, 0.5)
            .virtual_rows_key_with(
                total_rows,
                88.0,
                move |st: &AppState, i, emit| {
                    if i == count {
                        emit("inbox-load-more-row");
                        return;
                    }
                    let src = st.search_results.as_deref().unwrap_or(&st.jobs);
                    if let Some(&idx) = key_indices.get(i)
                        && let Some(item) = src.get(idx)
                    {
                        emit_row_key("job-row-", item.id, emit);
                    }
                },
                move |st: &AppState, i| {
                    let kit_ref = crate::ui::theme::kit(dark);
                    if i == count {
                        return col()
                            .key("inbox-load-more-row")
                            .w_full()
                            .px(4.0)
                            .py(6.0)
                            .child(
                                Button::new("Load more")
                                    .variant(ButtonVariant::GhostMuted)
                                    .control_size(ControlSize::Small)
                                    .on_press(|app: &mut AppState| {
                                        app.load_next_jobs_page();
                                    })
                                    .build(kit_ref)
                                    .key("inbox-load-more-btn")
                                    .w_full(),
                            );
                    }
                    let src = st.search_results.as_deref().unwrap_or(&st.jobs);
                    let Some(&idx) = build_indices.get(i) else {
                        return el().size(0.0, 0.0);
                    };
                    let Some(item) = src.get(idx) else {
                        return el().size(0.0, 0.0);
                    };
                    let (posted, _) = format_job_timestamp(&item.job, now_ms);
                    job_card(
                        item,
                        JobCardCtx {
                            selected: st.selected_job_id == Some(item.id),
                            posted: &posted,
                            tracked: st.tracked_for_job(item),
                            show_stop_reason: st.sidebar_view == SidebarView::Tracked,
                            decision: st.apply_decisions.get(&item.id),
                            policy: &st.apply_policy,
                            ai_prefill_stage: st.ai_prefill_in_flight.get(&item.id),
                        },
                        kit_ref,
                    )
                },
            );
        col()
            .key("inbox-list-scroll")
            .w_full()
            .grow(1.0)
            .min_w(0.0)
            .min_h(0.0)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .on_scroll_offset_state(|st: &mut AppState, pos: ScrollPos, tx: &mut Tx| {
                st.list_at_top = pos.offset[1] <= LIST_AT_TOP_THRESHOLD_PX;
                if st.jobs_has_more
                    && st.search_results.is_none()
                    && pos.max[1] > 0.0
                    && pos.max[1] - pos.offset[1] <= 320.0
                    && st.load_next_jobs_page()
                {
                    return;
                }
                tx.live_only();
            })
            .child(rows)
            .scroll_bar(k)
    };

    let mut list_pane = col()
        .key("inbox-list-pane")
        .w(list_w)
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .child(list_top)
        .child(Divider::horizontal().build(k));
    if s.inbox_show_deferred_banner && !s.pending_new_job_ids.is_empty() {
        list_pane = list_pane.child(new_jobs_banner(s.pending_new_job_ids.len(), k));
    }
    list_pane = list_pane.child(list_body);

    let detail_pane = if let Some(item) = selected {
        let item_id = item.id;
        let open_url = item.job.url.clone();
        let (posted, _) = format_job_timestamp(&item.job, now_ms);
        let source_label = item.source.display_name();
        let matched_profile = s
            .profiles
            .iter()
            .find(|pr| item.matched_profile_ids.contains(&pr.id));

        let draft_count = s.draft_count_for_job(item_id);
        let is_refreshing = s.refreshing_job_ids.contains(&item_id);
        let tracked_row = s.tracked_for_job(item);
        let is_tracked = tracked_row.is_some_and(TrackedJob::is_active_watch);
        let tracked_events = s.tracked_events_for_job(item);
        let orange = accent_orange(k);
        let track_btn = if is_tracked {
            IconButton::from_el(icon(track_icon(true), 15.0).color(k.c.white))
                .variant(IconButtonVariant::Ghost)
                .control_size(ControlSize::Regular)
                .label("Tracked")
                .help("Tracked — click to stop tracking (T)")
                .on_press(move |st: &mut AppState| st.toggle_job_tracked(item_id))
                .build(k)
                .key("track-job-btn")
                .fill(orange)
                .radius(k.radius.md)
        } else {
            IconButton::from_el(icon(track_icon(false), 15.0).color(k.c.icon_muted))
                .variant(IconButtonVariant::Ghost)
                .control_size(ControlSize::Regular)
                .label("Track")
                .help("Track project activity (T)")
                .on_press(move |st: &mut AppState| st.toggle_job_tracked(item_id))
                .build(k)
                .key("track-job-btn")
        };

        // Reading pane top bar: [tile] Platform · age on left;
        // [Note] [Track] [Refresh] [Estimate] [Apply ▾] [Open] [Right Sidebar] on right.
        let mut detail_top = row()
            .key("detail-top-bar")
            .w_full()
            .h(48.0)
            .px(if compact { 12.0 } else { 20.0 })
            .gap(if compact { 4.0 } else { 6.0 })
            .center_y()
            .child(
                platform_tile(item.job.platform, 16.0, k).label(item.job.platform.display_name()),
            );
        if !compact {
            detail_top = detail_top
                .child(
                    text(item.job.platform.display_name())
                        .font(k.ty.ui_medium)
                        .color(k.c.text_base)
                        .single_line(),
                )
                .child(
                    text(posted.clone())
                        .font(k.ty.small.mono())
                        .color(k.c.text_faint)
                        .single_line(),
                );
        }
        detail_top = detail_top.child(spacer());

        let has_note = item.notes.is_some();
        let note_btn = note_icon_button(
            "detail-note-btn",
            has_note,
            s.note_popover_open,
            k,
            |st: &mut AppState| st.toggle_note_popover(),
        );
        build_note_popover(s, item_id, k, layer);

        let refresh_btn = if is_refreshing {
            IconButton::new(&ic::REFRESH)
                .variant(IconButtonVariant::Ghost)
                .control_size(ControlSize::Regular)
                .label("Refreshing details")
                .help("Refreshing details…")
                .disabled(true)
                .build(k)
                .key("refresh-detail-btn")
        } else {
            IconButton::new(&ic::REFRESH)
                .variant(IconButtonVariant::Ghost)
                .control_size(ControlSize::Regular)
                .label("Refresh details")
                .help("Refresh details")
                .on_press(move |st: &mut AppState| st.refresh_job_detail(item_id))
                .build(k)
                .key("refresh-detail-btn")
        };
        let is_estimating = s.estimating_job_id == Some(item_id);
        let saved_estimate = s.job_estimates.get(&item_id);
        let estimate_btn = IconButton::new(&ic::PROMPT)
            .variant(IconButtonVariant::Ghost)
            .control_size(ControlSize::Regular)
            .label(if is_estimating {
                "Estimating budget & duration"
            } else if saved_estimate.is_some() {
                "Re-estimate budget & duration with AI"
            } else {
                "Estimate budget & duration with AI"
            })
            .help(if is_estimating {
                "Estimating with AI…"
            } else if saved_estimate.is_some() {
                "Re-estimate budget & delivery days with AI"
            } else {
                "Estimate budget & delivery days with AI"
            })
            .disabled(is_estimating)
            .on_press(move |st: &mut AppState| st.request_job_offer_ai_estimate(item_id))
            .build(k)
            .key("detail-estimate-btn");

        let mut detail_top = detail_top
            .child(note_btn)
            .child(track_btn)
            .child(refresh_btn)
            .child(estimate_btn)
            .child(crate::ui::prefill::split_button(s, item, k, layer))
            .child(
                IconButton::new(&ic::SQUARE_ARROW_TOP_RIGHT)
                    .variant(IconButtonVariant::Ghost)
                    .control_size(ControlSize::Regular)
                    .label("Open in browser")
                    .help("Open in browser (O)")
                    .on_press(move |st: &mut AppState| st.open_url_with_toast(&open_url))
                    .build(k)
                    .key("open-in-browser"),
            );
        if !integrated {
            let inspector_toggle_btn = IconButton::new(&rune_kit::shell::INSPECTOR)
                .variant(IconButtonVariant::Ghost)
                .control_size(ControlSize::Regular)
                .label("Toggle details panel")
                .help(if s.inspector_open {
                    "Hide details panel"
                } else {
                    "Show details panel"
                })
                .on_press(|st: &mut AppState| st.toggle_inspector())
                .build(k)
                .key("detail-inspector-toggle-btn")
                .expanded(s.inspector_open);
            detail_top = detail_top.child(inspector_toggle_btn);
        }

        let mut sub_row = row().w_full().min_w(0.0).gap(6.0).center_y().flex_wrap();
        if compact {
            sub_row = sub_row.child(
                text(posted.clone())
                    .font(k.ty.small.mono())
                    .color(k.c.text_faint)
                    .single_line(),
            );
        }
        if let Some(prof) = matched_profile {
            let pid = prof.id;
            let pname = prof.name.clone();
            sub_row = sub_row.child(
                el().key(format!("detail-match-badge-{pid}"))
                    .role("button")
                    .label(format!("Filter by profile {pname}"))
                    .cursor(rune::Cursor::Pointer)
                    .on_press(move |st: &mut AppState| st.toggle_profile_filter(pid))
                    .child(
                        Badge::new(pname)
                            .icon(&ic::CHECK)
                            .variant(BadgeVariant::Success)
                            .build(k),
                    ),
            );
        }
        if let Some(dec) = s.apply_decisions.get(&item_id) {
            let variant = match dec.decision {
                ApplyDecisionKind::Apply => BadgeVariant::Success,
                ApplyDecisionKind::Review => BadgeVariant::Warning,
                ApplyDecisionKind::Skip => BadgeVariant::Danger,
            };
            let tier = dec.effective_tier(&s.apply_policy);
            let tier_part = tier
                .map(|t| format!(" · {}", t.display_name()))
                .unwrap_or_default();
            let label = dec
                .score
                .map(|sc| format!("{}{} · {sc}", dec.decision.display_name(), tier_part))
                .unwrap_or_else(|| format!("{}{}", dec.decision.display_name(), tier_part));
            let mut badge = Badge::new(label).variant(variant);
            if dec.llm_refined {
                badge = badge.icon(&ic::PROMPT);
            }
            let badge_el = badge.build(k).key("detail-header-score-badge");
            let badge_el = match tier {
                Some(t) => attach_quality_tooltip(badge_el, dec, t),
                None => badge_el,
            };
            sub_row = sub_row.child(badge_el);
        }
        let detail_ai_prefill = s.ai_prefill_in_flight.get(&item_id);
        if let Some(stage) = detail_ai_prefill {
            sub_row = sub_row.child(
                Badge::new(stage.detail_label())
                    .icon(&ic::PROMPT)
                    .variant(BadgeVariant::Neutral)
                    .build(k)
                    .key("detail-ai-prefill-status"),
            );
        }
        // Compact Stage 2 detail status chip (#29): Failed / Deferred / Unsupported or Ready age.
        match item.detail_status {
            DetailFetchStatus::Unsupported => {
                sub_row = sub_row.child(
                    el().key("detail-status-chip")
                        .role("status")
                        .label("Unsupported: Detail refresh is not supported in this mode")
                        .child(
                            Badge::new("Unsupported")
                                .variant(BadgeVariant::Subtle)
                                .build(k),
                        ),
                );
            }
            DetailFetchStatus::Failed => {
                let tip = item
                    .detail_error
                    .as_deref()
                    .unwrap_or("Initial detail fetch failed");
                sub_row = sub_row.child(
                    el().key("detail-status-chip")
                        .role("status")
                        .label(format!("Details failed: {tip}"))
                        .child(
                            Badge::new("Details failed")
                                .variant(BadgeVariant::Danger)
                                .build(k),
                        ),
                );
            }
            DetailFetchStatus::Deferred => {
                let tip = item
                    .detail_error
                    .as_deref()
                    .unwrap_or("Detail refresh deferred");
                sub_row = sub_row.child(
                    el().key("detail-status-chip")
                        .role("status")
                        .label(format!("Deferred: {tip}"))
                        .child(
                            Badge::new("Deferred")
                                .variant(BadgeVariant::Warning)
                                .build(k),
                        ),
                );
            }
            DetailFetchStatus::Ready => {
                if let Some(fetched_at) = item.detail_fetched_at {
                    let (age, wake_at) = format_relative_time(fetched_at, now_ms);
                    if let Some(deadline) = wake_at {
                        next_wake_ms = Some(next_wake_ms.map_or(deadline, |cur| cur.min(deadline)));
                    }
                    sub_row = sub_row.child(
                        text(format!("Details {age}"))
                            .key("detail-fetched-age")
                            .font(k.ty.small.mono())
                            .color(k.c.text_faint)
                            .single_line(),
                    );
                }
            }
        }

        let (schedule_label, schedule_main, schedule_sub) =
            if item.job.project_type == Some(ProjectType::Recurring) {
                let val = item
                    .job
                    .renew_every
                    .map(|p| p.display_name().to_string())
                    .or_else(|| item.job.renew_raw.clone())
                    .unwrap_or_else(|| "—".into());
                ("Renewal", val, "Recurring".to_string())
            } else if let Some(ai_days) = saved_estimate.and_then(|e| e.delivery_days) {
                let sub = match item.job.duration_days {
                    Some(orig) => format!("AI estimate · listed {orig}d"),
                    None => "AI estimate".to_string(),
                };
                ("Duration", format!("~{ai_days}d"), sub)
            } else if let Some(d) = item.job.duration_days {
                ("Duration", format!("{d}d"), String::new())
            } else if let Some(ref raw) = item.job.duration_raw {
                ("Duration", raw.clone(), String::new())
            } else if let Some(hist) = s.historical_duration_stats_for_job(&item.job) {
                (
                    "Duration",
                    format!("~{}d", hist.median_days),
                    format!("Median ({} jobs)", hist.sample_count),
                )
            } else {
                ("Duration", "—".to_string(), String::new())
            };

        let (budget_main, budget_sub) = if item.job.budget_min.is_none()
            && item.job.budget_max.is_none()
            && let Some(ai_range) = saved_estimate.and_then(|e| e.bid_range_label())
        {
            (ai_range, "AI estimate · USD")
        } else {
            let sub = match item.job.project_type {
                Some(ProjectType::Recurring) => "Recurring · USD",
                _ => "Fixed · USD",
            };
            (format_budget_full(item), sub)
        };
        let offers_val = item.job.offers_count_label().unwrap_or_else(|| "—".into());
        let offers_sub = match item.job.offers_count {
            Some(0) => "Fresh",
            Some(1..=5) => "Low comp",
            Some(6..=15) => "Moderate",
            Some(_) => "High comp",
            None => "Unknown",
        };

        let metrics_parsed = item
            .job
            .client_metrics_json
            .as_deref()
            .and_then(ClientMetrics::from_json_str);
        let job_snap = TrackedSnapshot::from_job(&item.job);
        let merged_snap = tracked_row
            .and_then(|t| t.latest_snapshot.as_ref())
            .map(|sn| sn.merge_over(&job_snap))
            .unwrap_or(job_snap);
        let hire_pct = metrics_parsed
            .as_ref()
            .and_then(|m| match m.hiring_rate {
                MetricValue::Value(v) => Some(v),
                _ => None,
            })
            .or(merged_snap.client_hiring_rate);
        let hire_cell_value = hire_pct.map(|v| format!("{v:.0}%")).unwrap_or_else(|| {
            match metrics_parsed.as_ref().map(|m| &m.hiring_rate) {
                Some(MetricValue::NotCalculated) => "—".to_string(),
                _ => "N/A".to_string(),
            }
        });

        let hire_meter = if let Some(v) = hire_pct {
            let bar_color = if v >= 50.0 {
                success_color(k)
            } else {
                warning_color(k)
            };
            meter_bar((v / 100.0) as f32, bar_color, k)
        } else {
            text("Client history")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .single_line()
        };

        let meta_strip = kpi_strip(
            "inbox-meta-strip",
            vec![
                kpi_cell(
                    "Budget",
                    budget_main,
                    text(budget_sub)
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .single_line(),
                    compact,
                    k,
                ),
                kpi_cell(
                    schedule_label,
                    schedule_main,
                    text(schedule_sub)
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .single_line()
                        .dir(Direction::Auto),
                    compact,
                    k,
                ),
                kpi_cell(
                    "Offers",
                    offers_val,
                    text(offers_sub)
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .single_line(),
                    compact,
                    k,
                ),
                kpi_cell("Hire rate", hire_cell_value, hire_meter, compact, k),
            ],
            k,
        );

        let desc_body = if item.job.description.is_empty() {
            col().key("inbox-detail-desc").w_full().min_w(0.0).child(
                text("No full description available for this listing.")
                    .font(k.ty.body)
                    .color(k.c.text_muted)
                    .w_full()
                    .wrap(),
            )
        } else {
            paragraph_prose(&item.job.description, "inbox-detail-desc", "desc", false, k)
        };

        let skills_row = item.job.skills.iter().fold(
            row()
                .key("inbox-tags-row")
                .w_full()
                .gap(6.0)
                .center_y()
                .flex_wrap(),
            |r, skill| {
                r.child(
                    Badge::new(skill.clone())
                        .variant(BadgeVariant::Subtle)
                        .build(k),
                )
            },
        );

        let rail_content = s.inspector_open.then(|| {
            let category_label = format_category_display(item.job.category.as_deref());
            let fetched_age = item
                .detail_fetched_at
                .map(|dt| format_relative_time(dt, now_ms).0)
                .unwrap_or_else(|| posted.clone());
            let tracking_history_section = tracked_row.map(|t| {
                let now_utc = DateTime::from_timestamp_millis(now_ms).unwrap_or_else(Utc::now);
                let cooldown = s.tracked_cooldown_secs(item, now_utc);
                let checking = s.checking_tracked_keys.contains(&item.job.composite_key());
                build_tracking_history_section(
                    item_id,
                    t,
                    tracked_events,
                    cooldown,
                    checking,
                    now_ms,
                    k,
                )
            });
            build_inspector_rail(
                item,
                &merged_snap,
                metrics_parsed.as_ref(),
                s.selected_client_history(),
                now_ms,
                draft_count,
                &category_label,
                source_label,
                &fetched_age,
                s.apply_decisions.get(&item_id),
                &s.apply_policy,
                s.scoring_in_flight_jobs.contains(&item_id),
                s.ai_settings.scoring.enabled,
                tracking_history_section,
                k,
            )
        });

        let has_sub_chips = compact
            || matched_profile.is_some()
            || s.apply_decisions.contains_key(&item_id)
            || detail_ai_prefill.is_some()
            || item.detail_status != DetailFetchStatus::Ready
            || item.detail_fetched_at.is_some();

        let mut reading_col = col().w_full().min_w(0.0).gap(16.0);
        if has_sub_chips {
            reading_col = reading_col.child(
                col().w_full().min_w(0.0).gap(6.0).child(sub_row).child(
                    text(item.job.title.clone())
                        .font(DETAIL_TITLE)
                        .color(k.c.text_base)
                        .w_full()
                        .wrap()
                        .dir(Direction::Auto),
                ),
            );
        } else {
            reading_col = reading_col.child(
                text(item.job.title.clone())
                    .font(DETAIL_TITLE)
                    .color(k.c.text_base)
                    .w_full()
                    .wrap()
                    .dir(Direction::Auto),
            );
        }
        reading_col = reading_col.child(meta_strip);
        if let Some(history) = s.selected_client_history() {
            if history.repost_count > 0 {
                reading_col = reading_col.child(repost_warning_banner(history, now_ms, k));
            } else {
                reading_col =
                    reading_col.child(compact_client_history_line(history, !s.inspector_open, k));
            }
        }
        if let Some(est) = saved_estimate {
            let conf_variant = match est.confidence {
                radar_core::DeliveryEstimateConfidence::High => BadgeVariant::Success,
                radar_core::DeliveryEstimateConfidence::Medium => BadgeVariant::Subtle,
                radar_core::DeliveryEstimateConfidence::Low => BadgeVariant::Warning,
            };
            let banner = row()
                .key("inbox-ai-estimate-banner")
                .w_full()
                .min_w(0.0)
                .px(12.0)
                .py(8.0)
                .gap(8.0)
                .center_y()
                .radius(k.radius.md)
                .fill(k.c.bg_base)
                .border(0.5, k.c.border_muted)
                .child(
                    Badge::new("AI estimate")
                        .variant(BadgeVariant::Neutral)
                        .build(k),
                )
                .child(
                    Badge::new(est.confidence_display_label())
                        .variant(conf_variant)
                        .build(k),
                )
                .child(
                    text(est.rationale.clone())
                        .font(k.ty.small)
                        .color(k.c.text_muted)
                        .grow(1.0)
                        .min_w(0.0)
                        .wrap()
                        .key("inbox-ai-estimate-rationale"),
                )
                .child(
                    Button::new("Clear")
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Mini)
                        .on_press(move |st: &mut AppState| st.clear_job_offer_estimate(item_id))
                        .build(k)
                        .key("detail-clear-estimate-btn"),
                );
            reading_col = reading_col.child(banner);
        }
        reading_col = reading_col.child(desc_body).child(skills_row);

        let body_scroll = split_inspector_body(
            format!("inbox-detail-scroll-{item_id}"),
            format!("inbox-inspector-rail-{item_id}"),
            reading_col,
            rail_content,
            compact,
            k,
        );

        let shortcut_hint = row()
            .gap(12.0)
            .center_y()
            .child(
                row()
                    .gap(6.0)
                    .center_y()
                    .child(Keybind::new(&["J", "K"]).build(k))
                    .child(text("move").font(k.ty.small).color(k.c.text_faint)),
            )
            .child(
                row()
                    .gap(6.0)
                    .center_y()
                    .child(Keybind::new(&["N"]).build(k))
                    .child(text("note").font(k.ty.small).color(k.c.text_faint)),
            )
            .child(
                row()
                    .gap(6.0)
                    .center_y()
                    .child(Keybind::new(&["B"]).build(k))
                    .child(text("bookmark").font(k.ty.small).color(k.c.text_faint)),
            )
            .child(
                row()
                    .gap(6.0)
                    .center_y()
                    .child(Keybind::new(&["T"]).build(k))
                    .child(text("track").font(k.ty.small).color(k.c.text_faint)),
            )
            .child(
                row()
                    .gap(6.0)
                    .center_y()
                    .child(Keybind::new(&["O"]).build(k))
                    .child(text("open").font(k.ty.small).color(k.c.text_faint)),
            );

        let detail_foot = row()
            .key("detail-footer")
            .w_full()
            .h(32.0)
            .px(if compact { 16.0 } else { 24.0 })
            .fill(k.c.layer_01)
            .gap(12.0)
            .center_y()
            .child(shortcut_hint)
            .child(spacer())
            .child(
                text(if item.is_read { "Read" } else { "Unread" })
                    .key("detail-read-state")
                    .font(k.ty.small)
                    .color(k.c.text_faint),
            );

        col()
            .key("inbox-detail")
            .grow(1.0)
            .min_w(0.0)
            .h_full()
            .min_h(0.0)
            .child(detail_top)
            .child(Divider::horizontal().build(k))
            .child(body_scroll)
            .child(Divider::horizontal().build(k))
            .child(detail_foot)
    } else {
        col()
            .key("inbox-detail")
            .grow(1.0)
            .min_w(0.0)
            .h_full()
            .min_h(0.0)
            .child(empty_state(
                "inbox-detail-empty",
                &ic::MAGNIFYING_GLASS,
                if s.search_error.is_some() {
                    "Search unavailable"
                } else if visible_is_empty {
                    "No job selected"
                } else {
                    "Select a job to read details"
                },
                if s.search_error.is_some() {
                    "Clear search to view listings again."
                } else if visible_is_empty {
                    "There are no matching listings in this view."
                } else {
                    "Pick a listing from the list to read its full description."
                },
                k,
            ))
    };

    if let Some(deadline_ms) = next_wake_ms {
        cx.wake_at_unix(deadline_ms);
    }

    row()
        .key("view-inbox")
        .w_full()
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .child(list_pane)
        .child(Divider::vertical().build(k))
        .child(detail_pane)
}

fn three_state_u32_chip(val: &MetricValue<u32>, fallback: Option<u32>, k: &Kit) -> El {
    match val {
        MetricValue::Value(v) => text(v.to_string())
            .font(k.ty.caption().mono())
            .color(k.c.text_base)
            .single_line(),
        MetricValue::NotCalculated => Badge::new("Not calculated")
            .variant(BadgeVariant::Warning)
            .build(k),
        MetricValue::Missing => match fallback {
            Some(v) => text(v.to_string())
                .font(k.ty.caption().mono())
                .color(k.c.text_base)
                .single_line(),
            None => text("N/A")
                .font(k.ty.caption().mono())
                .color(k.c.text_faint)
                .single_line(),
        },
    }
}

/// Renders the static / Stage 2a decision score, rationale, and gate-failure strip in the Inbox detail pane (#23, #92).
fn build_decision_score_section(
    job_id: i64,
    decision: Option<&ApplyDecisionRecord>,
    policy: &ApplyPolicy,
    scoring: bool,
    refinement_enabled: bool,
    k: &Kit,
) -> El {
    let btn_label = if scoring {
        "Scoring…"
    } else if let Some(dec) = decision {
        if dec.llm_refined || !refinement_enabled {
            "Re-score"
        } else {
            "Refine with AI"
        }
    } else {
        "Score"
    };
    let score_btn = Button::new(btn_label)
        .icon(&ic::PROMPT)
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Small)
        .disabled(scoring)
        .on_press(move |st: &mut AppState| st.score_job_now(job_id))
        .build(k)
        .key("detail-score-job-btn")
        .w_full();

    let Some(dec) = decision else {
        return col()
            .key("detail-decision-card")
            .w_full()
            .min_w(0.0)
            .gap(8.0)
            .child(rail_section_label("SCORE", k))
            .child(score_btn);
    };

    decision_score_section(
        ScoreSectionKeys {
            card: "detail-decision-card",
            decision_badge: "detail-decision-badge",
            score_badge: "detail-score-badge",
            tier_badge: "detail-tier-badge",
            provenance_badge: "detail-score-provenance-badge",
            rationale: Some("detail-decision-rationale"),
            baseline: Some("detail-baseline-score"),
        },
        dec,
        policy,
        true,
        Some(score_btn),
        k,
    )
}

/// Renders the vertical A1 Split Inspector right rail containing Client, Client history, Listing,
/// Score, and quiet Sync metadata (with no duplicated KPI strip metrics).
#[allow(clippy::too_many_arguments)]
fn build_inspector_rail(
    item: &DesktopJob,
    snap: &TrackedSnapshot,
    metrics: Option<&ClientMetrics>,
    client_history: Option<&ClientHistorySummary>,
    now_ms: i64,
    draft_count: usize,
    category_label: &str,
    source_label: &str,
    fetched_age: &str,
    decision: Option<&ApplyDecisionRecord>,
    policy: &ApplyPolicy,
    scoring: bool,
    refinement_enabled: bool,
    tracking_history: Option<El>,
    k: &Kit,
) -> El {
    let show_three_state_slots = item.job.platform == Platform::Mostaql;

    let mut client_group = col()
        .key("detail-client-meta")
        .w_full()
        .min_w(0.0)
        .gap(7.0)
        .child(rail_section_label("CLIENT", k));
    let mut has_client_row = false;
    if let Some(name) = snap
        .client_name
        .clone()
        .or_else(|| metrics.and_then(|m| m.client_name.clone()))
        .filter(|s| !s.trim().is_empty())
    {
        client_group = client_group.child(rail_kv_text("Name", name, false, k));
        has_client_row = true;
    }
    if let Some(client_id) = metrics
        .and_then(|m| m.client_id.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        client_group = client_group.child(rail_kv_text("ID", client_id.to_string(), true, k));
        has_client_row = true;
    }
    if let Some(client_type) = metrics
        .and_then(|m| m.client_type.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        client_group = client_group.child(rail_kv_text("Type", client_type.to_string(), false, k));
        has_client_row = true;
    }
    if let Some(country) = metrics
        .and_then(|m| m.client_country.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        client_group = client_group.child(rail_kv_text("Country", country.to_string(), false, k));
        has_client_row = true;
    }
    if let Some(joined) = snap
        .client_joined
        .clone()
        .or_else(|| metrics.and_then(|m| m.client_joined.clone()))
        .filter(|s| !s.trim().is_empty())
    {
        client_group = client_group.child(rail_kv_text("Joined", joined, true, k));
        has_client_row = true;
    }
    if let Some(profile_url) = metrics
        .and_then(|m| m.client_profile_url.as_deref())
        .and_then(|raw| validate_external_url(raw).ok())
    {
        let open_url = profile_url.clone();
        client_group = client_group.child(rail_kv(
            "Profile",
            Button::new("View profile")
                .icon(&ic::SQUARE_ARROW_TOP_RIGHT)
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Mini)
                .help(profile_url)
                .on_press(move |st: &mut AppState| st.open_url_with_toast(&open_url))
                .build(k)
                .key("detail-client-profile-btn"),
            k,
        ));
        has_client_row = true;
    }
    let m = metrics;
    let has_open =
        m.is_some_and(|x| !x.open_projects.is_missing()) || snap.client_open_projects.is_some();
    if show_three_state_slots || has_open {
        client_group = client_group.child(rail_kv(
            "Open",
            three_state_u32_chip(
                m.map(|x| &x.open_projects).unwrap_or(&MetricValue::Missing),
                snap.client_open_projects,
                k,
            ),
            k,
        ));
        has_client_row = true;
    }
    let has_inp = m.is_some_and(|x| !x.in_progress_projects.is_missing())
        || snap.client_in_progress_projects.is_some();
    if show_three_state_slots || has_inp {
        client_group = client_group.child(rail_kv(
            "In progress",
            three_state_u32_chip(
                m.map(|x| &x.in_progress_projects)
                    .unwrap_or(&MetricValue::Missing),
                snap.client_in_progress_projects,
                k,
            ),
            k,
        ));
        has_client_row = true;
    }
    let has_comms = m.is_some_and(|x| !x.ongoing_communications.is_missing())
        || snap.ongoing_communications.is_some();
    if show_three_state_slots || has_comms {
        client_group = client_group.child(rail_kv(
            "Ongoing",
            three_state_u32_chip(
                m.map(|x| &x.ongoing_communications)
                    .unwrap_or(&MetricValue::Missing),
                snap.ongoing_communications,
                k,
            ),
            k,
        ));
        has_client_row = true;
    }
    let avg_offer = snap
        .avg_offer_amount
        .or_else(|| metrics.and_then(|x| x.avg_offer_amount.as_value().copied()));
    if let Some(avg) = avg_offer {
        client_group =
            client_group.child(rail_kv_text("Avg offer", format_money_full(avg), true, k));
        has_client_row = true;
    }

    let mut listing_group = col()
        .w_full()
        .min_w(0.0)
        .gap(7.0)
        .child(rail_section_label("LISTING", k));
    if let Some(status) = snap.display_status() {
        listing_group = listing_group.child(rail_kv(
            "Status",
            Badge::new(status)
                .variant(BadgeVariant::Success)
                .build(k)
                .dir(Direction::Auto),
            k,
        ));
    }
    if draft_count > 0 {
        let draft_txt = if draft_count == 1 {
            "1 saved".to_string()
        } else {
            format!("{draft_count} saved")
        };
        let jid = item.id;
        listing_group = listing_group.child(rail_kv(
            "Draft",
            el().key("detail-draft-indicator")
                .role("button")
                .label(format!("Open latest draft ({draft_count})"))
                .cursor(rune::Cursor::Pointer)
                .on_press(move |st: &mut AppState| st.open_composer_for_job(jid))
                .child(
                    text(draft_txt)
                        .font(k.ty.small_medium)
                        .color(k.c.text_base)
                        .single_line(),
                ),
            k,
        ));
    }
    listing_group = listing_group.child(rail_kv_text(
        "Category",
        category_label.to_string(),
        false,
        k,
    ));

    let scoring_section =
        build_decision_score_section(item.id, decision, policy, scoring, refinement_enabled, k);

    let sync_group = col()
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .child(rail_kv_text("Origin", source_label.to_string(), false, k))
        .child(rail_kv_text("Synced", fetched_age.to_string(), true, k));

    let mut rail = col().w_full().min_w(0.0).gap(14.0);
    if let Some(history) = client_history {
        rail = rail
            .child(build_client_history_section(history, now_ms, k))
            .child(Divider::horizontal().build(k));
    }
    if has_client_row {
        rail = rail
            .child(client_group)
            .child(Divider::horizontal().build(k));
    }
    rail = rail
        .child(listing_group)
        .child(Divider::horizontal().build(k))
        .child(scoring_section);
    if let Some(sec) = tracking_history {
        rail = rail.child(Divider::horizontal().build(k)).child(sec);
    }
    rail.child(Divider::horizontal().build(k)).child(sync_group)
}

/// Compact warning banner shown directly below the reading-pane KPI strip when the same client
/// posted a very similar listing earlier without hiring (#7).
fn repost_warning_banner(history: &ClientHistorySummary, now_ms: i64, k: &Kit) -> El {
    let reposts: Vec<&ClientHistoryItem> = history.reposts().collect();
    let headline = if reposts.len() == 1 {
        let reason = reposts[0].hire_state.repost_reason_label();
        format!("Similar earlier listing from this client ({reason}).")
    } else {
        format!(
            "{} similar earlier listings from this client without hiring.",
            reposts.len()
        )
    };

    let mut banner = col()
        .key("inbox-repost-banner")
        .role("status")
        .w_full()
        .min_w(0.0)
        .px(12.0)
        .py(10.0)
        .gap(8.0)
        .radius(k.radius.md)
        .fill(k.c.warning.bg)
        .border(0.75, k.c.warning.border)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .center_y()
                .flex_wrap()
                .child(
                    Badge::new("Likely repost")
                        .icon(&ic::OUTLINE_ROTATE_CLOCKWISE)
                        .variant(BadgeVariant::Warning)
                        .build(k)
                        .key("inbox-repost-badge"),
                )
                .child(
                    text(headline)
                        .font(k.ty.small_medium)
                        .color(k.c.warning.fg)
                        .grow(1.0)
                        .min_w(0.0)
                        .wrap(),
                ),
        );

    let max_shown = 3;
    for prev in reposts.iter().take(max_shown) {
        let prev_id = prev.job_id;
        let (age, _) = format_relative_time(prev.posted_at, now_ms);
        let sim_label = prev.repost_similarity.map(|sim| {
            if sim >= 0.995 {
                "Exact title".to_string()
            } else {
                format!("{}% similar", (sim * 100.0).round() as u32)
            }
        });
        let mut meta_parts = vec![age, prev.hire_state.repost_reason_label().to_string()];
        if let Some(sim_txt) = sim_label {
            meta_parts.push(sim_txt);
        }
        if prev.is_hidden {
            meta_parts.push("Hidden".to_string());
        }

        let mut actions = row().gap(4.0).center_y().shrink_by(0.0);
        if !prev.is_hidden {
            actions = actions.child(
                Button::new("View")
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Mini)
                    .on_press(move |st: &mut AppState| st.open_client_history_job(prev_id))
                    .build(k)
                    .key(format!("repost-open-in-app-{prev_id}")),
            );
        }
        if let Ok(valid_url) = validate_external_url(&prev.url) {
            let open_url = valid_url.clone();
            actions = actions.child(
                IconButton::new(&ic::SQUARE_ARROW_TOP_RIGHT)
                    .variant(IconButtonVariant::Ghost)
                    .control_size(ControlSize::Mini)
                    .side(22.0)
                    .label("Open earlier listing")
                    .help(valid_url)
                    .on_press(move |st: &mut AppState| st.open_url_with_toast(&open_url))
                    .build(k)
                    .key(format!("repost-open-url-{prev_id}")),
            );
        }

        banner = banner.child(
            row()
                .key(format!("repost-item-{prev_id}"))
                .w_full()
                .min_w(0.0)
                .px(8.0)
                .py(6.0)
                .gap(8.0)
                .center_y()
                .radius(k.radius.sm)
                .fill(k.c.bg_base)
                .border(0.5, k.c.warning.border)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text(prev.title.clone())
                                .font(k.ty.small_medium)
                                .color(k.c.text_base)
                                .w_full()
                                .wrap()
                                .max_lines(2)
                                .dir(Direction::Auto),
                        )
                        .child(
                            text(meta_parts.join(" · "))
                                .font(k.ty.small.mono())
                                .color(k.c.text_muted)
                                .w_full()
                                .wrap(),
                        ),
                )
                .child(actions),
        );
    }

    if reposts.len() > max_shown {
        banner = banner.child(
            text(format!(
                "+{} more earlier similar listings",
                reposts.len() - max_shown
            ))
            .font(k.ty.small)
            .color(k.c.text_muted)
            .single_line(),
        );
    }

    banner = banner.child(
        text(format!(
            "Client history: {}",
            history.compact_summary_line()
        ))
        .key("inbox-repost-history-summary")
        .font(k.ty.small)
        .color(k.c.text_muted)
        .w_full()
        .wrap(),
    );

    banner
}

/// Compact one-line repeat-client history summary shown directly below the KPI strip (#7).
fn compact_client_history_line(history: &ClientHistorySummary, show_toggle: bool, k: &Kit) -> El {
    let mut line = row()
        .key("inbox-client-history-line")
        .w_full()
        .min_w(0.0)
        .px(10.0)
        .py(7.0)
        .gap(8.0)
        .center_y()
        .radius(k.radius.md)
        .fill(k.c.layer_01)
        .border(0.5, k.c.border_muted)
        .child(
            Badge::new("Repeat client")
                .variant(BadgeVariant::Subtle)
                .build(k),
        )
        .child(
            text(history.compact_summary_line())
                .font(k.ty.small)
                .color(k.c.text_muted)
                .grow(1.0)
                .min_w(0.0)
                .wrap(),
        );
    if show_toggle {
        line = line.child(
            Button::new("Show")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Mini)
                .on_press(|st: &mut AppState| st.toggle_inspector())
                .build(k)
                .key("inbox-client-history-show-btn"),
        );
    }
    line
}

/// Right-inspector section listing repeat-client summary counts plus prior jobs, bids, outcomes,
/// and notes matching the same `(platform, client_id)` (#7).
fn build_client_history_section(history: &ClientHistorySummary, now_ms: i64, k: &Kit) -> El {
    let mut header = row()
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .center_y()
        .child(rail_section_label("CLIENT HISTORY", k))
        .child(spacer());
    header = if history.repost_count > 0 {
        header.child(
            Badge::new("Repost")
                .variant(BadgeVariant::Warning)
                .build(k)
                .key("detail-client-repost-badge"),
        )
    } else {
        header.child(
            Badge::new("Repeat")
                .variant(BadgeVariant::Subtle)
                .build(k)
                .key("detail-client-repeat-badge"),
        )
    };

    let mut sec = col()
        .key("detail-client-history")
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .child(header)
        .child(
            text(history.compact_summary_line())
                .key("detail-client-history-summary")
                .font(k.ty.small)
                .color(k.c.text_muted)
                .w_full()
                .wrap(),
        );

    let mut ordered: Vec<&ClientHistoryItem> = history.prior_jobs.iter().collect();
    ordered.sort_by(|a, b| {
        b.is_repost
            .cmp(&a.is_repost)
            .then_with(|| b.bid.is_some().cmp(&a.bid.is_some()))
            .then_with(|| b.notes.is_some().cmp(&a.notes.is_some()))
            .then_with(|| b.posted_at.cmp(&a.posted_at))
            .then_with(|| b.job_id.cmp(&a.job_id))
    });

    let max_shown = 4;
    for prev in ordered.iter().take(max_shown) {
        let prev_id = prev.job_id;
        let (age, _) = format_relative_time(prev.posted_at, now_ms);
        let title_el = text(prev.title.clone())
            .font(k.ty.small_medium)
            .color(k.c.text_base)
            .w_full()
            .wrap()
            .max_lines(2)
            .dir(Direction::Auto);
        let title_part = if !prev.is_hidden {
            el().key(format!("client-history-open-{prev_id}"))
                .role("button")
                .label(format!("View prior listing: {}", prev.title))
                .grow(1.0)
                .min_w(0.0)
                .cursor(rune::Cursor::Pointer)
                .on_press(move |st: &mut AppState| st.open_client_history_job(prev_id))
                .child(title_el)
        } else {
            el().grow(1.0).min_w(0.0).child(title_el)
        };

        let mut top_row = row().w_full().min_w(0.0).gap(4.0).child(title_part);
        if let Ok(valid_url) = validate_external_url(&prev.url) {
            let open_url = valid_url.clone();
            top_row = top_row.child(
                IconButton::new(&ic::SQUARE_ARROW_TOP_RIGHT)
                    .variant(IconButtonVariant::Ghost)
                    .control_size(ControlSize::Mini)
                    .side(20.0)
                    .label("Open prior listing")
                    .help(valid_url)
                    .on_press(move |st: &mut AppState| st.open_url_with_toast(&open_url))
                    .build(k)
                    .key(format!("client-history-url-{prev_id}")),
            );
        }

        let mut badges = row()
            .w_full()
            .min_w(0.0)
            .gap(4.0)
            .center_y()
            .flex_wrap()
            .child(
                text(age)
                    .font(k.ty.small.mono())
                    .color(k.c.text_faint)
                    .single_line(),
            )
            .child(
                Badge::new(prev.hire_state.short_label())
                    .variant(BadgeVariant::Subtle)
                    .build(k),
            );

        if prev.is_repost {
            badges = badges.child(Badge::new("Repost").variant(BadgeVariant::Warning).build(k));
        }
        if let Some(bid) = &prev.bid {
            let variant = if bid.is_won() {
                BadgeVariant::Success
            } else if bid.is_lost() {
                BadgeVariant::Danger
            } else if bid.is_withdrawn() || bid.is_pending() {
                BadgeVariant::Warning
            } else {
                BadgeVariant::Neutral
            };
            let label = match bid.formatted_amount() {
                Some(amt) => format!("{} · {amt}", bid.effective_label()),
                None => bid.effective_label().to_string(),
            };
            let mut badge = Badge::new(label)
                .variant(variant)
                .build(k)
                .key(format!("client-history-bid-{prev_id}"));
            if bid.outcome_is_manual
                && let Some(o) = bid.outcome
            {
                badge = badge.label(format!("Outcome (manual override): {}", o.display_name()));
            } else if bid.outcome == Some(ProposalOutcome::Won) {
                badge = badge.label("Bid outcome: Won");
            }
            badges = badges.child(badge);
        }
        if prev.is_hidden {
            badges = badges.child(
                text("Hidden")
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .single_line(),
            );
        }

        let mut card = col()
            .key(format!("client-history-item-{prev_id}"))
            .w_full()
            .min_w(0.0)
            .px(8.0)
            .py(7.0)
            .gap(4.0)
            .radius(k.radius.md)
            .fill(k.c.bg_base)
            .border(
                0.5,
                if prev.is_repost {
                    k.c.warning.border
                } else {
                    k.c.border_muted
                },
            )
            .child(top_row)
            .child(badges);

        if let Some(notes) = &prev.notes {
            card = card.child(
                row()
                    .key(format!("client-history-note-{prev_id}"))
                    .w_full()
                    .min_w(0.0)
                    .gap(5.0)
                    .center_y()
                    .child(status_dot(accent_amber(k), 5.0))
                    .child(
                        text(notes.clone())
                            .font(k.ty.small)
                            .color(k.c.text_muted)
                            .grow(1.0)
                            .min_w(0.0)
                            .wrap()
                            .max_lines(2)
                            .dir(Direction::Auto),
                    ),
            );
        }

        sec = sec.child(card);
    }

    if ordered.len() > max_shown {
        sec = sec.child(
            text(format!(
                "+{} more prior listings",
                ordered.len() - max_shown
            ))
            .font(k.ty.small)
            .color(k.c.text_faint)
            .single_line(),
        );
    }

    sec
}

/// Renders the Check now control (with 60s cooldown) and Change history timeline inside the right inspector rail (#18).
fn build_tracking_history_section(
    job_id: i64,
    tracked: &TrackedJob,
    events: &[TrackedEvent],
    cooldown_secs: Option<u64>,
    checking: bool,
    now_ms: i64,
    k: &Kit,
) -> El {
    let state_badge = match (tracked.tracking_state, tracked.stop_reason) {
        (TrackingState::Active, _) => Badge::new("Tracking · active")
            .variant(BadgeVariant::Warning)
            .build(k),
        (TrackingState::SlowPoll, _) => Badge::new("Tracking · slow poll")
            .variant(BadgeVariant::Subtle)
            .build(k),
        (TrackingState::Stopped, Some(reason)) => {
            Badge::new(format!("Stopped · {}", reason.display_name()))
                .variant(BadgeVariant::Subtle)
                .build(k)
        }
        (TrackingState::Stopped, None) => {
            Badge::new("Stopped").variant(BadgeVariant::Subtle).build(k)
        }
    };

    let check_btn = if checking {
        Button::new("Checking…")
            .variant(ButtonVariant::Neutral)
            .control_size(ControlSize::Small)
            .disabled(true)
            .build(k)
            .key("tracked-check-now-btn")
    } else if let Some(secs) = cooldown_secs {
        Button::new(format!("Check now ({secs}s)"))
            .variant(ButtonVariant::Neutral)
            .control_size(ControlSize::Small)
            .disabled(true)
            .build(k)
            .key("tracked-check-now-btn")
    } else {
        Button::new("Check now")
            .icon(&ic::REFRESH)
            .variant(ButtonVariant::Neutral)
            .control_size(ControlSize::Small)
            .on_press(move |st: &mut AppState| st.check_tracked_now(job_id))
            .build(k)
            .key("tracked-check-now-btn")
    };

    let last_poll_label = tracked
        .last_poll_at
        .map(|ts| format_relative_time(ts, now_ms).0);

    let mut status_row = row()
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .center_y()
        .child(state_badge);
    if let Some(when) = last_poll_label {
        status_row = status_row.child(spacer()).child(
            text(when)
                .font(k.ty.small.mono())
                .color(k.c.text_faint)
                .single_line(),
        );
    }

    let mut sec = col()
        .key("tracked-change-history")
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .child(rail_section_label("CHANGE HISTORY", k))
        .child(status_row);

    let visible_events: Vec<&TrackedEvent> = events.iter().take(20).collect();
    if visible_events.is_empty() {
        sec = sec.child(
            text("No recorded changes yet.")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .w_full()
                .wrap(),
        );
    } else {
        let mut timeline = col().key("tracked-timeline").w_full().min_w(0.0).pt(2.0);
        let total = visible_events.len();
        for (idx, ev) in visible_events.into_iter().enumerate() {
            let is_last = idx + 1 == total;
            let is_baseline = ev.event_kind == radar_core::TrackedEventKind::Baseline;
            let (when, _) = format_relative_time(ev.recorded_at, now_ms);
            let line_color = if ev.is_high_signal {
                accent_orange(k)
            } else {
                k.c.text_base
            };
            let dot = if ev.is_high_signal {
                status_dot(accent_orange(k), 7.0)
            } else if is_baseline {
                el().size(7.0, 7.0)
                    .radius(3.5)
                    .border(1.5, k.c.icon_faint)
                    .a11y_hidden()
            } else {
                status_dot(k.c.icon_faint, 7.0)
            };

            let mut rail_col = col()
                .w(11.0)
                .shrink_by(0.0)
                .items_center()
                .child(el().h(5.0))
                .child(dot);
            if !is_last {
                rail_col = rail_col.child(
                    el().w(1.0)
                        .grow(1.0)
                        .min_h(10.0)
                        .mt(3.0)
                        .fill(k.c.border_muted)
                        .a11y_hidden(),
                );
            }

            let content_col = col()
                .grow(1.0)
                .min_w(0.0)
                .pb(if is_last { 0.0 } else { 10.0 })
                .gap(2.0)
                .child(
                    text(ev.summary_line())
                        .font(k.ty.small)
                        .color(line_color)
                        .w_full()
                        .wrap()
                        .dir(Direction::Auto),
                )
                .child(
                    text(when)
                        .font(k.ty.small.mono())
                        .color(k.c.text_faint)
                        .single_line(),
                );

            timeline = timeline.child(
                row()
                    .key(format!("tracked-ev-row-{idx}"))
                    .w_full()
                    .min_w(0.0)
                    .gap(8.0)
                    .child(rail_col)
                    .child(content_col),
            );
        }
        sec = sec.child(timeline);
    }

    if tracked.is_tracked && tracked.tracking_state != TrackingState::Stopped {
        sec = sec.child(check_btn.w_full());
    }
    sec
}

/// Lightweight floating sticky-note popover anchored to `detail-note-btn` (A2).
fn build_note_popover(s: &AppState, job_id: i64, k: &Kit, layer: &mut Vec<El>) {
    if !s.note_popover_open {
        return;
    }
    sticky_note_popover(
        StickyNotePopoverSpec {
            popover_key: "detail-note-popover",
            anchor_key: "detail-note-btn",
            body_key: "detail-private-notes",
            input_key: "detail-private-notes-input",
            input_label: "Private note",
            placeholder: "Write a private note for this job…",
            clean_label: "Saved locally",
            status_prefix: "note-status",
            retry_key: "note-retry-btn",
            error_key: Some("note-save-error-detail"),
            view_all_key: "detail-view-all-notes-btn",
        },
        &s.note_editor,
        s.note_save_state,
        s.note_save_error.as_deref(),
        k,
        layer,
        |st: &mut AppState| &mut st.note_editor,
        |st: &mut AppState| st.on_note_editor_changed(),
        |st: &mut AppState| {
            st.flush_active_note();
        },
        |st: &mut AppState, focused| st.inline_editor_focused = focused,
        move |st: &mut AppState| st.open_notes_for_job(job_id),
        |st: &mut AppState| st.close_note_popover(),
    );
}

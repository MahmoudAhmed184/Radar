use crate::engine::DetailRefreshRoute;
use crate::ui::state::{AppState, InboxTab, LIST_AT_TOP_THRESHOLD_PX, NoteSaveState, SidebarView};
use crate::ui::theme::{
    DETAIL_TITLE, FILTER_LINES, accent_amber, accent_blue, accent_orange, bookmark_icon,
    danger_color, empty_state, platform_tile, status_dot, success_color, track_icon, warning_color,
};
use chrono::{DateTime, Utc};
use radar_core::{
    ApplyDecisionKind, ApplyDecisionRecord, ClientMetrics, DesktopJob, DetailFetchStatus,
    MetricValue, Platform, ProjectType, ProjectTypeFilter, ScrapedJob, TrackedEvent, TrackedJob,
    TrackedSnapshot, TrackingState,
};
use rune::{Cx, Direction, El, ScrollPos, ScrollSpec, Tx, col, el, icon, row, spacer, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Divider, IconButton,
    IconButtonVariant, Keybind, Kit, Placement, Popover, ScrollBar, Spinner, TextArea, TextInput,
};
use rune_theme_opencode::icons as ic;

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

/// Resolves the Inbox timestamp label for a job (#24, ADR 0001 C6):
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
/// deferred behind reading, modal, or inline-editor/note-save states (#34, ADR 0001).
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

fn inbox_pill_btn(
    key: &'static str,
    label: &'static str,
    active: bool,
    target: InboxTab,
    k: &Kit,
) -> El {
    col()
        .key(key)
        .role("tab")
        .label(label)
        .cursor(rune::Cursor::Pointer)
        .on_press(move |st: &mut AppState| st.set_inbox_tab(target))
        .gap(3.0)
        .child(
            text(label)
                .font(if active {
                    k.ty.small_medium
                } else {
                    k.ty.small
                })
                .color(if active {
                    k.c.text_base
                } else {
                    k.c.text_muted
                })
                .single_line(),
        )
        .child(el().w_full().h(1.5).radius(1.0).fill(if active {
            k.c.text_base
        } else {
            rune::Color::TRANSPARENT
        }))
}

struct CardActionSpec {
    key: String,
    glyph: &'static rune::Icon,
    label: &'static str,
    tint: Option<rune::Color>,
    bright: bool,
    danger: bool,
}

fn card_action_btn(
    spec: CardActionSpec,
    k: &Kit,
    on_press: impl Fn(&mut AppState) + 'static,
) -> El {
    let variant = if spec.danger {
        IconButtonVariant::GhostDanger
    } else {
        IconButtonVariant::Ghost
    };
    let color = spec.tint.unwrap_or(k.c.icon_muted);
    IconButton::from_el(icon(spec.glyph, 13.0).color(color))
        .variant(variant)
        .control_size(ControlSize::Small)
        .side(22.0)
        .label(spec.label)
        .help(spec.label)
        .on_press(on_press)
        .build(k)
        .key(spec.key)
        .opacity(if spec.bright { 1.0 } else { 0.56 })
}

fn job_card(
    item: &DesktopJob,
    selected: bool,
    posted: &str,
    tracked: Option<&TrackedJob>,
    show_stop_reason: bool,
    k: &Kit,
) -> El {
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
            if n == 1 {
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

    let bg = if selected {
        k.c.layer_03
    } else {
        rune::Color::TRANSPARENT
    };
    let border_color = if selected {
        k.c.border_muted
    } else {
        rune::Color::TRANSPARENT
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

    let card = col()
        .key(format!("job-row-{job_id}"))
        .w_full()
        .min_w(0.0)
        .px(12.0)
        .pt(10.0)
        .pb(8.0)
        .gap(6.0)
        .radius(k.radius.lg)
        .fill(bg)
        .border(0.5, border_color)
        .hover_group()
        .cursor(rune::Cursor::Pointer)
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
        )
        .child(foot);

    if selected {
        card
    } else {
        k.hover_surface(card, bg, k.c.hover, false, true)
    }
}

pub fn view(
    s: &AppState,
    cx: &mut Cx<AppState>,
    k: &Kit,
    compact: bool,
    integrated: bool,
    layer: &mut Vec<El>,
) -> El {
    let visible = s.visible_jobs();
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
            .child(Keybind::new(&["⌘K"]).build(k))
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

    if s.sidebar_view == SidebarView::Inbox {
        let is_filtered = s.project_type_filter != ProjectTypeFilter::All;
        let filter_icon_el = if is_filtered {
            row()
                .gap(2.0)
                .center_y()
                .child(icon(&FILTER_LINES, 14.0).color(k.c.text_base))
                .child(status_dot(accent_blue(k), 4.0))
        } else {
            row().child(icon(&FILTER_LINES, 15.0).color(k.c.icon_muted))
        };
        let filter_btn = IconButton::from_el(filter_icon_el)
            .variant(IconButtonVariant::Ghost)
            .control_size(ControlSize::Regular)
            .label("Filter by project type")
            .help("Filter by project type")
            .on_press(|st: &mut AppState| st.toggle_inbox_type_menu())
            .build(k)
            .key("inbox-project-type-trigger")
            .fill(if s.inbox_type_menu_open || is_filtered {
                k.c.layer_03
            } else {
                rune::Color::TRANSPARENT
            })
            .radius(k.radius.md);

        if s.inbox_type_menu_open {
            let menu_row = |key: &'static str, label: &'static str, target: ProjectTypeFilter| {
                let active = s.project_type_filter == target;
                let item = row()
                    .key(key)
                    .role("menuitemradio")
                    .label(label)
                    .w_full()
                    .px(10.0)
                    .py(7.0)
                    .gap(8.0)
                    .center_y()
                    .radius(k.radius.sm)
                    .cursor(rune::Cursor::Pointer)
                    .on_press(move |st: &mut AppState| {
                        st.inbox_type_menu_open = false;
                        st.set_project_type_filter(target);
                    })
                    .child(
                        text(label)
                            .font(if active {
                                k.ty.small_medium
                            } else {
                                k.ty.small
                            })
                            .color(k.c.text_base)
                            .grow(1.0)
                            .single_line(),
                    )
                    .child(if active {
                        icon(&ic::CHECK, 13.0).color(k.c.text_base)
                    } else {
                        el().size(13.0, 13.0).a11y_hidden()
                    });
                k.hover_surface(
                    item,
                    if active {
                        k.c.layer_03
                    } else {
                        rune::Color::TRANSPARENT
                    },
                    k.c.hover,
                    false,
                    true,
                )
            };
            let menu_body = col()
                .w_full()
                .gap(2.0)
                .child(menu_row(
                    "inbox-pt-all",
                    "All types",
                    ProjectTypeFilter::All,
                ))
                .child(menu_row(
                    "inbox-pt-fixed",
                    "Fixed",
                    ProjectTypeFilter::Fixed,
                ))
                .child(menu_row(
                    "inbox-pt-recurring",
                    "Recurring",
                    ProjectTypeFilter::Recurring,
                ));
            Popover::new("inbox-type-menu")
                .open(true)
                .anchor_key("inbox-project-type-trigger")
                .placement(Placement::BottomEnd)
                .gutter(4.0)
                .padding(4.0)
                .min_width(148.0)
                .max_width(196.0)
                .label("Project type filter")
                .close_on_escape(true)
                .exclude_dismiss_key("inbox-project-type-trigger")
                .on_close(|st: &mut AppState| st.inbox_type_menu_open = false)
                .child(menu_body)
                .build_overlay(k, layer);
        }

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
        let pills = row()
            .key("inbox-pills")
            .w_full()
            .gap(12.0)
            .center_y()
            .child(inbox_pill_btn(
                "tab-inbox",
                "Inbox",
                s.inbox_tab == InboxTab::Inbox,
                InboxTab::Inbox,
                k,
            ))
            .child(inbox_pill_btn(
                "tab-unread",
                "Unread",
                s.inbox_tab == InboxTab::Unread,
                InboxTab::Unread,
                k,
            ))
            .child(inbox_pill_btn(
                "tab-all",
                "All",
                s.inbox_tab == InboxTab::All,
                InboxTab::All,
                k,
            ));
        list_top = list_top.child(pills);
    } else if s.sidebar_view == SidebarView::Tracked {
        let stopped_toggle = Button::new(if s.tracked_show_stopped {
            "Hide stopped"
        } else {
            "Show stopped"
        })
        .variant(if s.tracked_show_stopped {
            ButtonVariant::Neutral
        } else {
            ButtonVariant::GhostMuted
        })
        .control_size(ControlSize::Small)
        .pressed(s.tracked_show_stopped)
        .on_press(|st: &mut AppState| st.toggle_tracked_show_stopped())
        .build(k)
        .key("tracked-show-stopped");
        let count_lbl = format!(
            "{}/{} active",
            s.active_tracked_count(),
            radar_core::TRACKED_ACTIVE_HARD_CAP
        );
        list_top = list_top.child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(stopped_toggle)
                .child(spacer())
                .child(
                    text(count_lbl)
                        .font(k.ty.small.mono())
                        .color(k.c.text_faint)
                        .single_line(),
                ),
        );
    }

    let coverage_warnings = s.unacknowledged_coverage_warnings(s.platform_filter);
    if !coverage_warnings.is_empty() {
        let count = coverage_warnings.len();
        let summary = if count == 1 {
            "1 coverage warning".to_string()
        } else {
            format!("{count} coverage warnings")
        };
        let toggle_label = if s.coverage_strip_expanded {
            "Hide details"
        } else {
            "Show details"
        };
        let header = row()
            .w_full()
            .min_w(0.0)
            .gap(8.0)
            .center_y()
            .child(
                text(summary)
                    .font(k.ty.small_medium)
                    .color(k.c.warning.fg)
                    .grow(1.0)
                    .min_w(0.0)
                    .single_line(),
            )
            .child(
                Button::new(toggle_label)
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .on_press(|st: &mut AppState| {
                        st.coverage_strip_expanded = !st.coverage_strip_expanded;
                    })
                    .build(k)
                    .key("coverage-warning-toggle"),
            );
        let mut body = col().w_full().min_w(0.0).gap(6.0).child(header);
        if s.coverage_strip_expanded {
            for cw in coverage_warnings {
                let plat = cw.platform;
                body = body.child(
                    row()
                        .w_full()
                        .min_w(0.0)
                        .gap(8.0)
                        .center_y()
                        .child(
                            text(cw.message)
                                .font(k.ty.caption())
                                .color(k.c.warning.fg)
                                .grow(1.0)
                                .min_w(0.0)
                                .wrap(),
                        )
                        .child(
                            Button::new("Dismiss")
                                .variant(ButtonVariant::Neutral)
                                .control_size(ControlSize::Small)
                                .on_press(move |st: &mut AppState| {
                                    st.dismiss_coverage_warning(plat);
                                })
                                .build(k)
                                .key(format!("coverage-warning-dismiss-{}", plat.as_str())),
                        ),
                );
            }
        }
        list_top = list_top.child(
            col()
                .w_full()
                .px(12.0)
                .py(8.0)
                .child(body)
                .key("coverage-warning-strip"),
        );
    }

    let list_body = if let Some(err) = &s.search_error {
        col()
            .key("inbox-search-error")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .padding(12.0)
            .gap(10.0)
            .child(
                text(format!("Search failed: {err}"))
                    .font(k.ty.small)
                    .color(k.c.text_muted)
                    .w_full()
                    .wrap(),
            )
            .child(
                row().w_full().gap(8.0).child(
                    Button::new("Clear search")
                        .variant(ButtonVariant::Neutral)
                        .control_size(ControlSize::Small)
                        .on_press(|st: &mut AppState| st.clear_search())
                        .build(k)
                        .key("inbox-search-error-clear"),
                ),
            )
    } else if visible.is_empty() {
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
                SidebarView::Tracked => (
                    track_icon(false),
                    "No tracked projects",
                    "Click Track on any job to monitor client activity and status changes.",
                ),
                SidebarView::Notes | SidebarView::Applications | SidebarView::Analytics => {
                    unreachable!("Notes, Applications, and Analytics routed to dedicated views")
                }
                SidebarView::Inbox => match s.inbox_tab {
                    InboxTab::Unread => (
                        &ic::CIRCLE_CHECK,
                        "All caught up",
                        "No unread jobs right now.",
                    ),
                    InboxTab::All => (
                        &ic::MAGNIFYING_GLASS,
                        "No jobs yet",
                        "Scraped listings will appear here.",
                    ),
                    InboxTab::Inbox => (
                        &ic::MAGNIFYING_GLASS,
                        "No jobs match this view",
                        "Adjust search, source, or filter profiles.",
                    ),
                },
            }
        };
        col()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .child(empty_state("inbox-empty", glyph, title, desc, k))
    } else {
        let rows = visible.iter().fold(
            col()
                .key("inbox-list")
                .w_full()
                .min_w(0.0)
                .padding(8.0)
                .gap(4.0),
            |c, item| {
                let (posted, wake_at) = format_job_timestamp(&item.job, now_ms);
                if let Some(deadline) = wake_at {
                    next_wake_ms = Some(next_wake_ms.map_or(deadline, |cur| cur.min(deadline)));
                }
                c.child(job_card(
                    item,
                    s.selected_job_id == Some(item.id),
                    &posted,
                    s.tracked_for_job(item),
                    s.sidebar_view == SidebarView::Tracked,
                    k,
                ))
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
    if !s.pending_new_job_ids.is_empty() {
        list_pane = list_pane.child(new_jobs_banner(s.pending_new_job_ids.len(), k));
    }
    list_pane = list_pane.child(list_body);

    let selected = s
        .selected_job_id
        .and_then(|id| visible.iter().copied().find(|v| v.id == id));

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
        let refresh_route = s.detail_refresh_route(item.job.platform);
        let is_refreshing = s.refreshing_job_ids.contains(&item_id);
        let unsupported_reason = match &refresh_route {
            DetailRefreshRoute::Unsupported(reason) => Some(reason.clone()),
            _ => None,
        };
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
        // [Note] [Track] [Refresh] [Prefill ▾] [Propose] [Open] [Right Sidebar] on right.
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
        let note_icon_el = if has_note {
            row()
                .gap(2.0)
                .center_y()
                .child(icon(&ic::FILE_DOCUMENT, 14.0).color(accent_amber(k)))
                .child(status_dot(accent_amber(k), 4.0))
        } else {
            row().child(icon(&ic::FILE_DOCUMENT, 15.0).color(k.c.icon_muted))
        };
        let note_btn = IconButton::from_el(note_icon_el)
            .variant(IconButtonVariant::Ghost)
            .control_size(ControlSize::Regular)
            .label("Private note")
            .help(if has_note {
                "Edit private note (N)"
            } else {
                "Add private note (N)"
            })
            .on_press(|st: &mut AppState| st.toggle_note_popover())
            .build(k)
            .key("detail-note-btn")
            .fill(if s.note_popover_open {
                k.c.layer_03
            } else {
                rune::Color::TRANSPARENT
            })
            .radius(k.radius.md);
        build_note_popover(s, item_id, k, layer);

        let refresh_btn = if is_refreshing {
            IconButton::from_el(Spinner::new().size(13.0).color(k.c.text_muted).build(k))
                .variant(IconButtonVariant::Ghost)
                .control_size(ControlSize::Regular)
                .label("Refreshing details")
                .help("Refreshing details…")
                .disabled(true)
                .build(k)
                .key("refresh-detail-btn")
        } else if let Some(ref reason) = unsupported_reason {
            IconButton::new(&ic::REFRESH)
                .variant(IconButtonVariant::Ghost)
                .control_size(ControlSize::Regular)
                .label("Refresh details (unsupported)")
                .help(reason.clone())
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
            .fill(if s.inspector_open {
                k.c.layer_03
            } else {
                rune::Color::TRANSPARENT
            })
            .radius(k.radius.md);

        let detail_top = detail_top
            .child(note_btn)
            .child(track_btn)
            .child(refresh_btn)
            .child(crate::ui::prefill::split_button(
                s,
                item_id,
                item.job.platform,
                k,
                layer,
            ))
            .child(
                Button::new("Propose")
                    .icon(&ic::PENCIL_LINE)
                    .variant(ButtonVariant::Contrast)
                    .control_size(ControlSize::Regular)
                    .help("Open proposal composer")
                    .on_press(move |st: &mut AppState| st.open_composer_for_job(item_id))
                    .build(k)
                    .key("propose-btn")
                    .label("Propose"),
            )
            .child(
                IconButton::new(&ic::SQUARE_ARROW_TOP_RIGHT)
                    .variant(IconButtonVariant::Ghost)
                    .control_size(ControlSize::Regular)
                    .label("Open in browser")
                    .help("Open in browser (O)")
                    .on_press(move |st: &mut AppState| {
                        if let Err(err) = st.url_launcher.open_url(&open_url) {
                            st.push_toast(err, None);
                        } else {
                            st.push_toast("Opened in browser", None);
                        }
                    })
                    .build(k)
                    .key("open-in-browser"),
            )
            .child(inspector_toggle_btn);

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
                    .label(format!("Edit filter profile {pname}"))
                    .cursor(rune::Cursor::Pointer)
                    .on_press(move |st: &mut AppState| st.open_edit_filter(pid))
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
            let label = dec
                .score
                .map(|sc| format!("{} · {sc}", dec.decision.display_name()))
                .unwrap_or_else(|| dec.decision.display_name().to_string());
            sub_row = sub_row.child(
                Badge::new(label)
                    .variant(variant)
                    .build(k)
                    .key("detail-header-score-badge"),
            );
        }
        // Compact Stage 2 detail status chip (#29): Failed / Deferred / Unsupported or Ready age.
        if unsupported_reason.is_some() || item.detail_status == DetailFetchStatus::Unsupported {
            let tip = unsupported_reason
                .as_deref()
                .unwrap_or("Detail refresh is not supported in this mode");
            sub_row = sub_row.child(
                el().key("detail-status-chip")
                    .role("status")
                    .label(format!("Unsupported: {tip}"))
                    .child(
                        Badge::new("Unsupported")
                            .variant(BadgeVariant::Subtle)
                            .build(k),
                    ),
            );
        } else {
            match item.detail_status {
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
                            next_wake_ms =
                                Some(next_wake_ms.map_or(deadline, |cur| cur.min(deadline)));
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
                DetailFetchStatus::Unsupported => {}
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
            } else {
                let main = item
                    .job
                    .duration_days
                    .map(|d| format!("{d}d"))
                    .or_else(|| item.job.duration_raw.clone())
                    .unwrap_or_else(|| "—".into());
                let sub = item.job.duration_raw.clone().unwrap_or_default();
                ("Duration", main, sub)
            };

        let budget_sub = match item.job.project_type {
            Some(ProjectType::Recurring) => "Recurring · USD",
            _ => "Fixed · USD",
        };
        let offers_val = item
            .job
            .offers_count
            .map(|n| n.to_string())
            .unwrap_or_else(|| "—".into());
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

        let kpi_px = if compact { 8.0 } else { 12.0 };
        let kpi_cell = |label: &'static str, value: String, sub_el: El| -> El {
            col()
                .grow(1.0)
                .min_w(0.0)
                .px(kpi_px)
                .py(10.0)
                .gap(3.0)
                .child(
                    text(label)
                        .font(k.ty.small_medium)
                        .color(k.c.text_faint)
                        .single_line(),
                )
                .child(
                    text(value)
                        .font(if compact {
                            k.ty.small_medium.mono()
                        } else {
                            k.ty.ui_medium.mono()
                        })
                        .color(k.c.text_base)
                        .single_line()
                        .truncate()
                        .dir(Direction::Auto),
                )
                .child(sub_el)
        };

        let hire_meter = if let Some(v) = hire_pct {
            let pct = (v / 100.0).clamp(0.0, 1.0) as f32;
            let bar_color = if v >= 50.0 {
                success_color(k)
            } else {
                warning_color(k)
            };
            el().w_full()
                .h(4.0)
                .mt(3.0)
                .radius(2.0)
                .fill(k.c.layer_03)
                .child(
                    el().w(pct * 100.0)
                        .h(4.0)
                        .radius(2.0)
                        .fill(bar_color)
                        .a11y_hidden(),
                )
        } else {
            text("Client history")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .single_line()
        };

        let meta_strip = row()
            .key("inbox-meta-strip")
            .w_full()
            .min_w(0.0)
            .radius(k.radius.lg)
            .fill(k.c.layer_01)
            .border(0.5, k.c.border_muted)
            .clip_rounded(k.radius.lg)
            .child(kpi_cell(
                "Budget",
                format_budget_full(item),
                text(budget_sub)
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .single_line(),
            ))
            .child(Divider::vertical().build(k))
            .child(kpi_cell(
                schedule_label,
                schedule_main,
                text(schedule_sub)
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .single_line()
                    .dir(Direction::Auto),
            ))
            .child(Divider::vertical().build(k))
            .child(kpi_cell(
                "Offers",
                offers_val,
                text(offers_sub)
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .single_line(),
            ))
            .child(Divider::vertical().build(k))
            .child(kpi_cell("Hire rate", hire_cell_value, hire_meter));

        let desc_body = if item.job.description.is_empty() {
            col().key("inbox-detail-desc").w_full().min_w(0.0).child(
                text("No full description available for this listing.")
                    .font(k.ty.body)
                    .color(k.c.text_muted)
                    .w_full()
                    .wrap(),
            )
        } else {
            item.job.description.split('\n').enumerate().fold(
                col().key("inbox-detail-desc").w_full().min_w(0.0).gap(6.0),
                |c, (idx, line)| {
                    if line.trim().is_empty() {
                        c.child(el().key(format!("desc-sp-{idx}")).h(6.0))
                    } else {
                        c.child(
                            text(line.to_string())
                                .key(format!("desc-ln-{idx}"))
                                .font(k.ty.body)
                                .color(k.c.text_base)
                                .w_full()
                                .wrap()
                                .dir(Direction::Auto),
                        )
                    }
                },
            )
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

        let category_label = format_category_display(item.job.category.as_deref());
        let fetched_age = item
            .detail_fetched_at
            .map(|dt| format_relative_time(dt, now_ms).0)
            .unwrap_or_else(|| posted.clone());
        let rail_content = build_inspector_rail(
            item,
            tracked_row,
            draft_count,
            &category_label,
            source_label,
            &fetched_age,
            s.apply_decisions.get(&item_id),
            s.scoring_in_flight_jobs.contains(&item_id),
            k,
        );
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

        let has_sub_chips = compact
            || matched_profile.is_some()
            || s.apply_decisions.contains_key(&item_id)
            || unsupported_reason.is_some()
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
        reading_col = reading_col
            .child(meta_strip)
            .child(desc_body)
            .child(skills_row);
        if let Some(sec) = tracking_history_section {
            reading_col = reading_col.child(sec);
        }

        let body_scroll = if compact {
            let mut stack = col()
                .w_full()
                .min_w(0.0)
                .px(18.0)
                .py(18.0)
                .gap(16.0)
                .child(reading_col);
            if s.inspector_open {
                stack = stack
                    .child(Divider::horizontal().build(k))
                    .child(rail_content);
            }
            col()
                .key(format!("inbox-detail-scroll-{item_id}"))
                .w_full()
                .grow(1.0)
                .min_w(0.0)
                .min_h(0.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(stack)
                .scroll_bar(k)
        } else {
            let read_scroll = col()
                .key(format!("inbox-detail-scroll-{item_id}"))
                .grow(1.0)
                .min_w(0.0)
                .h_full()
                .min_h(0.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(reading_col.px(24.0).py(20.0))
                .scroll_bar(k);
            let mut split = row()
                .w_full()
                .grow(1.0)
                .min_w(0.0)
                .min_h(0.0)
                .child(read_scroll);
            if s.inspector_open {
                let rail_scroll = col()
                    .key(format!("inbox-inspector-rail-{item_id}"))
                    .w(232.0)
                    .h_full()
                    .min_w(0.0)
                    .min_h(0.0)
                    .fill(k.c.layer_01)
                    .scroll(ScrollSpec {
                        stick_bottom: false,
                    })
                    .child(rail_content.px(16.0).py(16.0))
                    .scroll_bar(k);
                split = split.child(Divider::vertical().build(k)).child(rail_scroll);
            }
            split
        };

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
                } else if visible.is_empty() {
                    "No job selected"
                } else {
                    "Select a job to read details"
                },
                if s.search_error.is_some() {
                    "Clear search to view listings again."
                } else if visible.is_empty() {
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

/// Renders the Stage 2a decision score, rationale, and gate-failure strip in the Inbox detail pane (#23).
fn build_decision_score_section(
    job_id: i64,
    decision: Option<&ApplyDecisionRecord>,
    scoring: bool,
    k: &Kit,
) -> El {
    let score_btn = Button::new(if scoring { "Scoring…" } else { "Score" })
        .icon(&ic::PROMPT)
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Small)
        .disabled(scoring)
        .on_press(move |st: &mut AppState| st.score_job_now(job_id))
        .build(k)
        .key("detail-score-job-btn");

    let Some(dec) = decision else {
        return col()
            .key("detail-decision-card")
            .w_full()
            .min_w(0.0)
            .gap(8.0)
            .child(
                text("SCORE")
                    .font(k.ty.small_medium)
                    .color(k.c.text_faint)
                    .single_line(),
            )
            .child(score_btn.w_full());
    };

    let (dec_label, dec_variant) = match dec.decision {
        ApplyDecisionKind::Apply => ("Apply", BadgeVariant::Success),
        ApplyDecisionKind::Review => ("Review", BadgeVariant::Warning),
        ApplyDecisionKind::Skip => ("Skip", BadgeVariant::Danger),
    };
    let mut header = row()
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .center_y()
        .flex_wrap()
        .child(
            text("SCORE")
                .font(k.ty.small_medium)
                .color(k.c.text_faint)
                .single_line(),
        )
        .child(spacer())
        .child(
            Badge::new(dec_label)
                .variant(dec_variant)
                .build(k)
                .key("detail-decision-badge"),
        );
    if let Some(sc) = dec.score {
        header = header.child(
            Badge::new(format!("{sc}/100"))
                .variant(if sc >= 80 {
                    BadgeVariant::Success
                } else if sc >= 65 {
                    BadgeVariant::Warning
                } else {
                    BadgeVariant::Subtle
                })
                .build(k)
                .key("detail-score-badge"),
        );
    }

    let mut card = col()
        .key("detail-decision-card")
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .child(header);
    if let Some(sub) = &dec.sub_scores {
        card = card.child(
            text(format!(
                "Client {} · Fit {} · Budget {}",
                sub.client_trust, sub.fit, sub.budget
            ))
            .font(k.ty.small.mono())
            .color(k.c.text_faint)
            .w_full()
            .wrap(),
        );
    }

    if let Some(rat) = dec
        .rationale
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        card = card.child(
            text(rat.to_string())
                .key("detail-decision-rationale")
                .font(k.ty.small)
                .color(k.c.text_base)
                .w_full()
                .wrap()
                .dir(Direction::Auto),
        );
    }
    if !dec.gate_failures.is_empty() {
        let mut gates_row = row().w_full().min_w(0.0).gap(6.0).flex_wrap();
        for f in &dec.gate_failures {
            gates_row = gates_row.child(
                Badge::new(f.summary())
                    .variant(BadgeVariant::Danger)
                    .build(k),
            );
        }
        card = card.child(gates_row);
    } else if !dec.risk_flags.is_empty() {
        let mut flags_row = row().w_full().min_w(0.0).gap(6.0).flex_wrap();
        for f in &dec.risk_flags {
            flags_row = flags_row.child(
                Badge::new(f.clone())
                    .variant(BadgeVariant::Warning)
                    .build(k),
            );
        }
        card = card.child(flags_row);
    }
    card = card.child(score_btn.w_full());

    card
}

fn rail_kv(label: &'static str, value_el: El, k: &Kit) -> El {
    row()
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .center_y()
        .child(
            text(label)
                .font(k.ty.small)
                .color(k.c.text_faint)
                .single_line(),
        )
        .child(spacer())
        .child(value_el)
}

fn rail_kv_text(label: &'static str, value: String, mono: bool, k: &Kit) -> El {
    rail_kv(
        label,
        text(value)
            .font(if mono {
                k.ty.small.mono()
            } else {
                k.ty.small_medium
            })
            .color(k.c.text_base)
            .single_line()
            .truncate()
            .dir(Direction::Auto),
        k,
    )
}

/// Renders the vertical A1 Split Inspector right rail containing Client, Listing, Score,
/// and quiet Sync metadata (with no duplicated KPI strip metrics).
#[allow(clippy::too_many_arguments)]
fn build_inspector_rail(
    item: &DesktopJob,
    tracked: Option<&TrackedJob>,
    draft_count: usize,
    category_label: &str,
    source_label: &str,
    fetched_age: &str,
    decision: Option<&ApplyDecisionRecord>,
    scoring: bool,
    k: &Kit,
) -> El {
    let job_snap = TrackedSnapshot::from_job(&item.job);
    let snap = tracked
        .and_then(|t| t.latest_snapshot.as_ref())
        .map(|s| s.merge_over(&job_snap))
        .unwrap_or(job_snap);
    let metrics = item
        .job
        .client_metrics_json
        .as_deref()
        .and_then(ClientMetrics::from_json_str);
    let show_three_state_slots =
        item.job.platform == Platform::Mostaql || metrics.as_ref().is_some_and(|m| !m.is_empty());

    let mut client_group = col()
        .key("detail-client-meta")
        .w_full()
        .min_w(0.0)
        .gap(7.0)
        .child(
            text("CLIENT")
                .font(k.ty.small_medium)
                .color(k.c.text_faint)
                .single_line(),
        );
    let mut has_client_row = false;
    if let Some(name) = snap
        .client_name
        .clone()
        .or_else(|| metrics.as_ref().and_then(|m| m.client_name.clone()))
        .filter(|s| !s.trim().is_empty())
    {
        client_group = client_group.child(rail_kv_text("Name", name, false, k));
        has_client_row = true;
    }
    if let Some(joined) = snap
        .client_joined
        .clone()
        .or_else(|| metrics.as_ref().and_then(|m| m.client_joined.clone()))
        .filter(|s| !s.trim().is_empty())
    {
        client_group = client_group.child(rail_kv_text("Joined", joined, true, k));
        has_client_row = true;
    }
    let m = metrics.as_ref();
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
    if let Some(avg) = snap.avg_offer_amount {
        client_group =
            client_group.child(rail_kv_text("Avg offer", format_money_full(avg), true, k));
        has_client_row = true;
    }

    let mut listing_group = col().w_full().min_w(0.0).gap(7.0).child(
        text("LISTING")
            .font(k.ty.small_medium)
            .color(k.c.text_faint)
            .single_line(),
    );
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

    let scoring_section = build_decision_score_section(item.id, decision, scoring, k);

    let sync_group = col()
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .child(rail_kv_text("Origin", source_label.to_string(), false, k))
        .child(rail_kv_text("Synced", fetched_age.to_string(), true, k));

    let mut rail = col().w_full().min_w(0.0).gap(14.0);
    if has_client_row {
        rail = rail
            .child(client_group)
            .child(Divider::horizontal().build(k));
    }
    rail.child(listing_group)
        .child(Divider::horizontal().build(k))
        .child(scoring_section)
        .child(Divider::horizontal().build(k))
        .child(sync_group)
}

/// Renders the Check now control (with 60s cooldown) and Change history timeline on tracked jobs (#18).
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

    let mut header = row()
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .center_y()
        .child(
            text("Change history")
                .font(k.ty.small_medium)
                .color(k.c.text_muted),
        )
        .child(state_badge)
        .child(spacer());
    if tracked.is_tracked && tracked.tracking_state != TrackingState::Stopped {
        header = header.child(check_btn);
    }

    let mut sec = col()
        .key("tracked-change-history")
        .w_full()
        .min_w(0.0)
        .padding(12.0)
        .gap(8.0)
        .radius(k.radius.lg)
        .fill(k.c.layer_01)
        .border(0.5, k.c.border_muted)
        .child(header);

    if events.is_empty() {
        sec = sec.child(
            text("No recorded changes yet. Radar will append diffs as metrics move.")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .wrap(),
        );
    } else {
        for (idx, ev) in events.iter().take(20).enumerate() {
            let (when, _) = format_relative_time(ev.recorded_at, now_ms);
            let line_color = if ev.is_high_signal {
                accent_orange(k)
            } else {
                k.c.text_base
            };
            sec = sec.child(
                row()
                    .key(format!("tracked-ev-row-{idx}"))
                    .w_full()
                    .min_w(0.0)
                    .gap(8.0)
                    .center_y()
                    .child(
                        text(when)
                            .font(k.ty.small.mono())
                            .color(k.c.text_faint)
                            .single_line(),
                    )
                    .child(
                        text(ev.summary_line())
                            .font(k.ty.small)
                            .color(line_color)
                            .grow(1.0)
                            .min_w(0.0)
                            .wrap()
                            .dir(Direction::Auto),
                    ),
            );
        }
    }
    sec
}

/// Lightweight floating sticky-note popover anchored to `detail-note-btn` (A2).
fn build_note_popover(s: &AppState, job_id: i64, k: &Kit, layer: &mut Vec<El>) {
    if !s.note_popover_open {
        return;
    }
    let mut header_status = row().gap(6.0).center_y();
    match s.note_save_state {
        NoteSaveState::Clean => {
            header_status = header_status.child(
                text("Saved locally")
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .single_line(),
            );
        }
        NoteSaveState::Unsaved => {
            header_status = header_status.child(
                row()
                    .key("note-status-unsaved")
                    .role("status")
                    .label("Unsaved")
                    .gap(5.0)
                    .center_y()
                    .child(status_dot(warning_color(k), 6.0))
                    .child(
                        text("Unsaved")
                            .font(k.ty.small_medium)
                            .color(warning_color(k))
                            .single_line(),
                    ),
            );
        }
        NoteSaveState::Saving => {
            header_status = header_status.child(
                row()
                    .key("note-status-saving")
                    .role("status")
                    .label("Saving…")
                    .gap(5.0)
                    .center_y()
                    .child(Spinner::new().size(10.0).color(k.c.text_muted).build(k))
                    .child(
                        text("Saving…")
                            .font(k.ty.small_medium)
                            .color(k.c.text_muted)
                            .single_line(),
                    ),
            );
        }
        NoteSaveState::Saved => {
            header_status = header_status.child(
                row()
                    .key("note-status-saved")
                    .role("status")
                    .label("Saved")
                    .gap(4.0)
                    .center_y()
                    .child(icon(&ic::CHECK, 11.0).color(success_color(k)))
                    .child(
                        text("Saved")
                            .font(k.ty.small_medium)
                            .color(success_color(k))
                            .single_line(),
                    ),
            );
        }
        NoteSaveState::SaveFailed => {
            header_status = header_status
                .child(
                    row()
                        .key("note-status-failed")
                        .role("status")
                        .label("Save failed")
                        .gap(5.0)
                        .center_y()
                        .child(status_dot(danger_color(k), 6.0))
                        .child(
                            text("Save failed")
                                .font(k.ty.small_medium)
                                .color(danger_color(k))
                                .single_line(),
                        ),
                )
                .child(
                    Button::new("Retry")
                        .variant(ButtonVariant::Neutral)
                        .control_size(ControlSize::Mini)
                        .on_press(|st: &mut AppState| {
                            st.flush_active_note();
                        })
                        .build(k)
                        .key("note-retry-btn"),
                );
        }
    }

    let editor = TextArea::new(&s.note_editor)
        .label("Private note")
        .placeholder("Write a private note for this job…")
        .width(None)
        .rows(5)
        .max_height(200.0)
        .scroll_bar(true)
        .return_inserts_newline(true)
        .on_edit(|st: &mut AppState| &mut st.note_editor)
        .on_change(|st: &mut AppState, tx: &mut Tx| {
            st.on_note_editor_changed();
            tx.request_poll();
        })
        .on_submit(|st: &mut AppState, _| {
            st.flush_active_note();
        })
        .on_blur(|st: &mut AppState, _| {
            st.flush_active_note();
        })
        .on_focus_change(|st: &mut AppState, focused, _| {
            st.inline_editor_focused = focused;
        })
        .build(k)
        .dir(Direction::Auto)
        .key("detail-private-notes-input");

    let mut body = col()
        .key("detail-private-notes")
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .child(
            row()
                .w_full()
                .center_y()
                .child(
                    text("Note")
                        .font(k.ty.ui_medium)
                        .color(k.c.text_base)
                        .single_line(),
                )
                .child(spacer())
                .child(header_status),
        )
        .child(editor);

    if s.note_save_state == NoteSaveState::SaveFailed
        && let Some(ref err) = s.note_save_error
    {
        body = body.child(
            text(format!("Could not save note: {err}"))
                .key("note-save-error-detail")
                .font(k.ty.small)
                .color(danger_color(k))
                .w_full()
                .wrap(),
        );
    }

    body = body.child(
        row()
            .w_full()
            .center_y()
            .child(
                text("Auto-saves on close")
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .single_line(),
            )
            .child(spacer())
            .child(
                Button::new("View all notes")
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Mini)
                    .on_press(move |st: &mut AppState| st.open_notes_for_job(job_id))
                    .build(k)
                    .key("detail-view-all-notes-btn"),
            ),
    );

    Popover::new("detail-note-popover")
        .open(true)
        .anchor_key("detail-note-btn")
        .placement(Placement::BottomEnd)
        .gutter(6.0)
        .padding(12.0)
        .min_width(300.0)
        .max_width(340.0)
        .label("Private note")
        .close_on_escape(true)
        .exclude_dismiss_key("detail-note-btn")
        .on_close(|st: &mut AppState| st.close_note_popover())
        .child(body)
        .build_overlay(k, layer);
}

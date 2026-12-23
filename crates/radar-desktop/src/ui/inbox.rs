use crate::ui::state::AppState;
use crate::ui::theme::{DETAIL_TITLE, platform_tile, status_dot, triage_badge_variant};
use chrono::{DateTime, Utc};
use radar_core::{DesktopJob, JobSource, NotificationState, TriageStatus};
use radar_storage::JobListFilter;
use rune::{Cx, Direction, El, ScrollSpec, Tx, col, el, row, spacer, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Callout, ControlSize, Divider, Kit, ListRow,
    ScrollBar, SegmentedControl,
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
        // Future timestamp (clock skew): show "just now" and wake once wall clock catches up.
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

fn filter_tab_btn(
    key: &'static str,
    label: &'static str,
    active: bool,
    target: JobListFilter,
    k: &Kit,
) -> El {
    Button::new(label)
        .variant(if active {
            ButtonVariant::Neutral
        } else {
            ButtonVariant::GhostMuted
        })
        .control_size(ControlSize::Small)
        .pressed(active)
        .on_press(move |s: &mut AppState| {
            s.inbox_filter = target;
            if let Some(eng) = &s.engine
                && let Ok(jobs) = eng.store.list_jobs(target, s.platform_filter, 500)
            {
                s.jobs = jobs;
            }
            s.selected_job_id = s.visible_jobs().first().map(|j| j.id);
        })
        .build(k)
        .key(key)
}

fn format_budget(job: &DesktopJob) -> String {
    match (job.job.budget_min, job.job.budget_max) {
        (Some(lo), Some(hi)) if (lo - hi).abs() < 0.01 => format!("${lo:.0}"),
        (Some(lo), Some(hi)) => format!("${lo:.0}–${hi:.0}"),
        _ => "Unlisted".to_string(),
    }
}

fn meta_field(label: &'static str, value: String, mono: bool, k: &Kit) -> El {
    col()
        .gap(2.0)
        .min_w(0.0)
        .child(text(label).font(k.ty.small).color(k.c.text_faint))
        .child(
            text(value)
                .font(if mono { k.ty.mono } else { k.ty.ui_medium })
                .color(k.c.text_base)
                .single_line(),
        )
}

fn job_row(item: &DesktopJob, selected: bool, posted: &str, k: &Kit) -> El {
    let job_id = item.id;
    let budget = format_budget(item);
    let offers = item
        .job
        .offers_count
        .map(|n| format!("{n} offers"))
        .unwrap_or_else(|| "—".to_string());
    let unread_matched = item.triage_status == TriageStatus::Unread && item.is_matched;

    let status_badge = match item.triage_status {
        TriageStatus::Unread if item.is_matched => Some(
            Badge::new("Matched")
                .variant(BadgeVariant::Success)
                .build(k),
        ),
        TriageStatus::Unread => None,
        other => Some(
            Badge::new(other.display_name())
                .variant(triage_badge_variant(other))
                .build(k),
        ),
    };

    let title = item.job.title.clone();
    let mut row_builder = ListRow::new(item.job.title.clone())
        .key(format!("job-row-{job_id}"))
        .control_size(ControlSize::Large)
        .selected(selected)
        .leading(platform_tile(item.job.platform, 20.0, k))
        .title_with(move |font, ink| {
            text(title)
                .font(font)
                .color(ink)
                .w_full()
                .wrap()
                .max_lines(2)
                .dir(Direction::Auto)
        })
        .description(format!(
            "{} · {budget} · {offers} · {posted}",
            item.job.platform.display_name()
        ))
        .on_press(move |s: &mut AppState| {
            s.selected_job_id = Some(job_id);
        });

    if unread_matched {
        row_builder = row_builder.trailing_accessory(status_dot(
            rune_theme_opencode::scale("blue", k.dark, 9),
            6.0,
        ));
    }
    if let Some(badge) = status_badge {
        row_builder = row_builder.trailing_accessory(badge);
    }

    row_builder.build(k)
}

pub fn view(s: &AppState, cx: &mut Cx<AppState>, k: &Kit, compact: bool) -> El {
    let visible = s.visible_jobs();
    let list_w = if compact { 286.0 } else { 408.0 };
    let mono_meta = k.ty.caption().mono();
    let now_ms = cx.unix_ms();
    let mut next_wake_ms: Option<i64> = None;

    let tabs = row()
        .key("inbox-tabs")
        .w_full()
        .px(10.0)
        .py(10.0)
        .gap(2.0)
        .center_y()
        .flex_wrap()
        .child(filter_tab_btn(
            "tab-all",
            "All",
            s.inbox_filter == JobListFilter::All,
            JobListFilter::All,
            k,
        ))
        .child(filter_tab_btn(
            "tab-matched",
            "Matched",
            s.inbox_filter == JobListFilter::Matched,
            JobListFilter::Matched,
            k,
        ))
        .child(filter_tab_btn(
            "tab-unread",
            "Unread",
            s.inbox_filter == JobListFilter::Unread,
            JobListFilter::Unread,
            k,
        ))
        .child(filter_tab_btn(
            "tab-saved",
            "Saved",
            s.inbox_filter == JobListFilter::Saved,
            JobListFilter::Saved,
            k,
        ))
        .child(filter_tab_btn(
            "tab-applied",
            "Applied",
            s.inbox_filter == JobListFilter::Applied,
            JobListFilter::Applied,
            k,
        ))
        .child(filter_tab_btn(
            "tab-dismissed",
            "Dismissed",
            s.inbox_filter == JobListFilter::Dismissed,
            JobListFilter::Dismissed,
            k,
        ));

    let list_body = if visible.is_empty() {
        col()
            .key("inbox-empty")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .px(24.0)
            .center()
            .child(
                el().w_full().max_w(300.0).child(
                    Callout::neutral()
                        .icon(&ic::MAGNIFYING_GLASS)
                        .title("No jobs match this view")
                        .description("Switch tabs or choose another source from the sidebar.")
                        .build(k),
                ),
            )
    } else {
        let rows = visible.iter().fold(
            col()
                .key("inbox-list")
                .w_full()
                .min_w(0.0)
                .padding(8.0)
                .gap(2.0),
            |c, item| {
                let ts = item.job.posted_at.unwrap_or(item.job.scraped_at);
                let (posted, wake_at) = format_relative_time(ts, now_ms);
                if let Some(deadline) = wake_at {
                    next_wake_ms = Some(next_wake_ms.map_or(deadline, |cur| cur.min(deadline)));
                }
                c.child(job_row(
                    item,
                    s.selected_job_id == Some(item.id),
                    &posted,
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
            .child(rows)
            .scroll_bar(k)
    };

    if let Some(deadline_ms) = next_wake_ms {
        cx.wake_at_unix(deadline_ms);
    }

    let list_pane = col()
        .key("inbox-list-pane")
        .w(list_w)
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .child(tabs)
        .child(Divider::horizontal().build(k))
        .child(list_body);

    // Only display a detail record when it belongs to the currently visible list.
    let selected = s
        .selected_job()
        .filter(|sel| visible.iter().any(|v| v.id == sel.id));

    let detail_pane = if let Some(item) = selected {
        let item_id = item.id;
        let open_url = item.job.url.clone();
        let source_label = match item.source {
            JobSource::Server => "Server sync",
            JobSource::LocalFallback => "Local IP fallback",
        };
        let notif_label = match item.notification_state {
            NotificationState::Dispatched => "Alert sent",
            NotificationState::SuppressedQuietHours => "Silent · Quiet Hours",
            NotificationState::SuppressedPaused => "Silent · Alerts Paused",
            NotificationState::NotMatched => "No active match",
        };
        let matched_names: Vec<String> = s
            .profiles
            .iter()
            .filter(|pr| item.matched_profile_ids.contains(&pr.id))
            .map(|pr| pr.name.clone())
            .collect();

        let mut tags_row = item.job.skills.iter().fold(
            row()
                .key("inbox-tags-row")
                .w_full()
                .gap(6.0)
                .center_y()
                .flex_wrap(),
            |r, skill| {
                r.child(
                    Badge::new(skill.clone())
                        .variant(BadgeVariant::Neutral)
                        .build(k),
                )
            },
        );
        if matched_names.is_empty() {
            tags_row = tags_row.child(
                Badge::new("No profile match")
                    .variant(BadgeVariant::Subtle)
                    .build(k),
            );
        } else {
            tags_row = tags_row.child(
                Badge::new(format!("Matched: {}", matched_names.join(", ")))
                    .icon(&ic::CHECK)
                    .variant(BadgeVariant::Success)
                    .build(k),
            );
        }

        let header = col()
            .w_full()
            .min_w(0.0)
            .px(if compact { 16.0 } else { 24.0 })
            .pt(16.0)
            .pb(14.0)
            .gap(10.0)
            .child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .center_y()
                    .gap(8.0)
                    .child(platform_tile(item.job.platform, 18.0, k))
                    .child(
                        text(item.job.platform.display_name())
                            .font(k.ty.ui_medium)
                            .color(k.c.text_muted),
                    )
                    .child(text("/").font(k.ty.ui).color(k.c.text_faint))
                    .child(
                        text(format!("#{}", item.job.external_id))
                            .font(mono_meta)
                            .color(k.c.text_faint),
                    )
                    .child(
                        Badge::new(item.triage_status.display_name())
                            .variant(triage_badge_variant(item.triage_status))
                            .build(k),
                    )
                    .child(spacer())
                    .child(
                        Button::new("Open in Browser")
                            .icon(&ic::SQUARE_ARROW_TOP_RIGHT)
                            .variant(ButtonVariant::Contrast)
                            .control_size(ControlSize::Large)
                            .on_press(move |st: &mut AppState| {
                                if !rune::is_headless() {
                                    let _ = open::that_detached(&open_url);
                                }
                                st.set_transient_status(format!("Opened {open_url} in browser"));
                            })
                            .build(k)
                            .key("open-in-browser"),
                    ),
            )
            .child(
                text(item.job.title.clone())
                    .font(DETAIL_TITLE)
                    .color(k.c.text_base)
                    .w_full()
                    .wrap()
                    .dir(Direction::Auto),
            );

        let meta_strip = row()
            .key("inbox-meta-strip")
            .w_full()
            .min_w(0.0)
            .px(if compact { 16.0 } else { 24.0 })
            .py(12.0)
            .gap(20.0)
            .flex_wrap()
            .child(meta_field("Budget", format_budget(item), true, k))
            .child(meta_field(
                "Offers",
                item.job
                    .offers_count
                    .map(|n| n.to_string())
                    .unwrap_or_else(|| "—".into()),
                true,
                k,
            ))
            .child(meta_field(
                "Category",
                item.job
                    .category
                    .as_deref()
                    .unwrap_or("Uncategorized")
                    .to_string(),
                false,
                k,
            ))
            .child(meta_field("Origin", source_label.to_string(), false, k));

        let desc_body = if item.job.description.is_empty() {
            col()
                .key("inbox-detail-desc")
                .w_full()
                .min_w(0.0)
                .padding(16.0)
                .child(
                    text("No full description available for this listing.")
                        .font(k.ty.body)
                        .color(k.c.text_muted)
                        .w_full()
                        .wrap(),
                )
        } else {
            item.job.description.split('\n').enumerate().fold(
                col()
                    .key("inbox-detail-desc")
                    .w_full()
                    .min_w(0.0)
                    .padding(16.0)
                    .gap(4.0),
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

        let desc_scroll = col()
            .key(format!("inbox-detail-scroll-{item_id}"))
            .w_full()
            .grow(1.0)
            .min_w(0.0)
            .min_h(0.0)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .child(desc_body)
            .scroll_bar(k);

        let desc_card = col()
            .key("inbox-detail-card")
            .w_full()
            .grow(1.0)
            .min_w(0.0)
            .min_h(0.0)
            .radius(k.radius.lg)
            .fill(k.c.layer_01)
            .border(0.5, k.c.border_muted)
            .clip_soft(k.radius.lg)
            .child(desc_scroll);

        let body = col()
            .grow(1.0)
            .w_full()
            .min_w(0.0)
            .min_h(0.0)
            .px(if compact { 16.0 } else { 24.0 })
            .py(16.0)
            .gap(12.0)
            .child(tags_row)
            .child(desc_card);

        let triage_idx = match item.triage_status {
            TriageStatus::Unread => 0,
            TriageStatus::Saved => 1,
            TriageStatus::Applied => 2,
            TriageStatus::Dismissed => 3,
        };
        let triage_control = SegmentedControl::new(
            &["Unread", "Saved", "Applied", "Dismissed"],
            Some(triage_idx),
        )
        .key("triage-segmented")
        .label("Triage")
        .segment_key(0, "triage-unread")
        .segment_key(1, "triage-saved")
        .segment_key(2, "triage-applied")
        .segment_key(3, "triage-dismissed")
        .fit()
        .on_pick(move |st: &mut AppState, i: usize, _: &mut Tx| {
            let status = match i {
                0 => TriageStatus::Unread,
                1 => TriageStatus::Saved,
                2 => TriageStatus::Applied,
                _ => TriageStatus::Dismissed,
            };
            st.set_triage(item_id, status);
        })
        .build(k);

        let triage_footer = row()
            .key("inbox-triage-footer")
            .w_full()
            .min_w(0.0)
            .px(if compact { 16.0 } else { 24.0 })
            .py(12.0)
            .gap(8.0)
            .center_y()
            .flex_wrap()
            .child(text("Triage").font(k.ty.small_medium).color(k.c.text_faint))
            .child(triage_control)
            .child(spacer())
            .child(
                Badge::new(notif_label)
                    .variant(BadgeVariant::Subtle)
                    .build(k),
            );

        col()
            .key("inbox-detail")
            .grow(1.0)
            .min_w(0.0)
            .h_full()
            .min_h(0.0)
            .child(
                col()
                    .key("inbox-detail-filled")
                    .w_full()
                    .h_full()
                    .min_w(0.0)
                    .min_h(0.0)
                    .child(header)
                    .child(Divider::horizontal().build(k))
                    .child(meta_strip)
                    .child(Divider::horizontal().build(k))
                    .child(body)
                    .child(Divider::horizontal().build(k))
                    .child(triage_footer),
            )
    } else {
        col()
            .key("inbox-detail")
            .grow(1.0)
            .min_w(0.0)
            .h_full()
            .min_h(0.0)
            .child(
                col()
                    .key("inbox-detail-empty")
                    .w_full()
                    .h_full()
                    .px(24.0)
                    .center()
                    .child(
                        el().w_full().max_w(300.0).child(
                            Callout::neutral()
                                .icon(&ic::FILE_DOCUMENT)
                                .title(if visible.is_empty() {
                                    "Nothing to display"
                                } else {
                                    "Select a job to inspect details"
                                })
                                .description(if visible.is_empty() {
                                    "Jobs matching the active filter will appear here."
                                } else {
                                    "Pick a listing from the list on the left."
                                })
                                .build(k),
                        ),
                    ),
            )
    };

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

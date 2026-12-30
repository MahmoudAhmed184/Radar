use crate::ui::analytics_applications::view_applications_tab;
use crate::ui::state::{AnalyticsTab, AppState};
use crate::ui::theme::{
    empty_state, filter_menu_trigger, filter_platform_tile_grid, filter_popover_shell,
    filter_section_label, filter_segmented, filter_switch_card, kpi_cell, kpi_strip, meter_bar,
    platform_meta, platform_tile, success_color, tab_pill,
};
use radar_core::Platform;
use radar_storage::{
    AnalyticsReport, AnalyticsScope, AnalyticsTimeRange, PostingTimeMode, TrendMode,
};
use rune::{Align, Cursor, El, ScrollSpec, TextStyle, col, el, icon, row, spacer, text};
use rune_kit::{
    Badge, BadgeVariant, BarChart, Button, ButtonVariant, Cell, Checkbox, ControlSize, Divider,
    IconButton, IconButtonVariant, Kit, LineChart, ScrollBar, Table, TableColumn, TableStyle,
    TextInput,
};
use rune_theme_opencode::icons as ic;
use std::borrow::Cow;

const WEEKDAY_LABELS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const HOUR_LABELS: [&str; 24] = [
    "00", "01", "02", "03", "04", "05", "06", "07", "08", "09", "10", "11", "12", "13", "14", "15",
    "16", "17", "18", "19", "20", "21", "22", "23",
];

pub(crate) fn fmt_count(v: f32) -> String {
    format!("{v:.0}")
}

pub(crate) fn fmt_usd(v: f64) -> String {
    if v >= 1_000.0 {
        format!("${v:.0}")
            .chars()
            .rev()
            .enumerate()
            .fold(String::new(), |mut acc, (i, ch)| {
                if i > 0 && ch.is_ascii_digit() && i % 3 == 0 {
                    acc.push(',');
                }
                acc.push(ch);
                acc
            })
            .chars()
            .rev()
            .collect()
    } else if (v - v.round()).abs() < 0.05 {
        format!("${v:.0}")
    } else {
        format!("${v:.1}")
    }
}

pub(crate) fn fmt_pct(v: Option<f64>) -> String {
    match v {
        Some(pct) => format!("{pct:.1}%"),
        None => "—".to_string(),
    }
}

pub(crate) fn panel_card(key: &'static str, k: &Kit, content: El) -> El {
    col()
        .key(key)
        .w_full()
        .min_w(0.0)
        .radius(k.radius.lg)
        .fill(k.c.layer_01)
        .border(0.5, k.c.border_muted)
        .padding(16.0)
        .gap(12.0)
        .child(content)
}

pub(crate) fn card_header(
    title: &'static str,
    subtitle: Option<String>,
    trailing: Option<El>,
    k: &Kit,
) -> El {
    let mut left = col().gap(2.0).min_w(0.0).child(
        text(title)
            .font(k.ty.ui_medium)
            .color(k.c.text_base)
            .single_line(),
    );
    if let Some(sub) = subtitle {
        left = left.child(
            text(sub)
                .font(k.ty.small)
                .color(k.c.text_faint)
                .single_line(),
        );
    }
    let mut header = row().w_full().min_w(0.0).gap(10.0).center_y().child(left);
    if let Some(t) = trailing {
        header = header.child(spacer()).child(t);
    }
    header
}

pub(crate) fn panel_empty(
    key: &'static str,
    glyph: &'static rune::Icon,
    title: &'static str,
    description: &'static str,
    height: f32,
    k: &Kit,
) -> El {
    el().w_full()
        .h(height)
        .min_w(0.0)
        .child(empty_state(key, glyph, title, description, k))
}

fn build_filter_menu(s: &AppState, k: &Kit, layer: &mut Vec<El>) -> El {
    let active_count = s.analytics_active_filter_count();
    filter_menu_trigger(
        "analytics-filter-trigger",
        "analytics-filter-menu",
        "Filter analytics",
        active_count,
        s.analytics.filter_menu_open,
        304.0,
        k,
        layer,
        |st: &mut AppState| st.toggle_analytics_filter_menu(),
        |st: &mut AppState| {
            st.analytics.filter_menu_open = false;
            st.analytics.profiles_dropdown_open = false;
        },
        || {
            let range_idx = match s.analytics.time_range {
                AnalyticsTimeRange::Days7 => 0,
                AnalyticsTimeRange::Days30 => 1,
                AnalyticsTimeRange::Days90 => 2,
                AnalyticsTimeRange::All => 3,
            };

            let mut inner = col()
                .child(
                    col()
                        .w_full()
                        .gap(5.0)
                        .child(filter_section_label("TIME RANGE", false, k))
                        .child(filter_segmented(
                            "analytics-range-seg",
                            &["7d", "30d", "90d", "All"],
                            &[
                                "analytics-range-7d",
                                "analytics-range-30d",
                                "analytics-range-90d",
                                "analytics-range-all",
                            ],
                            range_idx,
                            k,
                            |st: &mut AppState, idx| {
                                let next = match idx {
                                    0 => AnalyticsTimeRange::Days7,
                                    1 => AnalyticsTimeRange::Days30,
                                    2 => AnalyticsTimeRange::Days90,
                                    _ => AnalyticsTimeRange::All,
                                };
                                st.set_analytics_time_range(next);
                            },
                        )),
                )
                .child(
                    col()
                        .w_full()
                        .gap(5.0)
                        .child(filter_section_label("MARKETPLACES", true, k))
                        .child(filter_platform_tile_grid(
                            &s.analytics.platforms,
                            "analytics-platform",
                            k,
                            |st: &mut AppState, plat| st.toggle_analytics_platform(plat),
                        )),
                )
                .child(filter_switch_card(
                    "analytics-matched-only-toggle",
                    "Matched jobs only",
                    None,
                    s.analytics.scope == AnalyticsScope::Matched,
                    k,
                    |st: &mut AppState| {
                        let next = if st.analytics.scope == AnalyticsScope::Matched {
                            AnalyticsScope::All
                        } else {
                            AnalyticsScope::Matched
                        };
                        st.set_analytics_scope(next);
                    },
                ));

            let enabled_profiles: Vec<_> = s.profiles.iter().filter(|p| p.enabled).collect();
            if !enabled_profiles.is_empty() {
                let selected_names: Vec<_> = enabled_profiles
                    .iter()
                    .filter(|p| s.analytics.profile_ids.contains(&p.id))
                    .collect();
                let trigger_content = if selected_names.is_empty() {
                    row().grow(1.0).min_w(0.0).child(
                        text("All profiles")
                            .font(k.ty.small)
                            .color(k.c.text_muted)
                            .single_line(),
                    )
                } else {
                    selected_names.iter().fold(
                        row().grow(1.0).min_w(0.0).gap(4.0).flex_wrap().center_y(),
                        |r, p| {
                            let pid = p.id;
                            r.child(
                                row()
                                    .key(format!("analytics-prof-tok-{pid}"))
                                    .px(6.0)
                                    .py(2.0)
                                    .gap(4.0)
                                    .center_y()
                                    .radius(k.radius.sm)
                                    .fill(k.c.layer_03)
                                    .border(0.5, k.c.border_base)
                                    .cursor(Cursor::Pointer)
                                    .on_press(move |st: &mut AppState| {
                                        st.toggle_analytics_profile(pid)
                                    })
                                    .child(
                                        text(p.name.clone())
                                            .font(TextStyle::new(10.0, 500.0).lh(13.0))
                                            .color(k.c.text_base)
                                            .single_line(),
                                    )
                                    .child(icon(&ic::CLOSE_SMALL, 10.0).color(k.c.icon_muted)),
                            )
                        },
                    )
                };

                let profiles_trigger = row()
                    .key("analytics-profiles-trigger")
                    .role("button")
                    .label("Select profiles")
                    .w_full()
                    .min_w(0.0)
                    .min_h(30.0)
                    .px(8.0)
                    .py(4.0)
                    .gap(6.0)
                    .center_y()
                    .radius(k.radius.md)
                    .fill(k.c.layer_01)
                    .border(
                        0.5,
                        if s.analytics.profiles_dropdown_open {
                            k.c.border_base
                        } else {
                            k.c.border_muted
                        },
                    )
                    .cursor(Cursor::Pointer)
                    .on_press(|st: &mut AppState| st.toggle_analytics_profiles_dropdown())
                    .child(trigger_content)
                    .child(icon(&ic::CHEVRON_DOWN, 12.0).color(k.c.icon_muted));

                let mut prof_col = col()
                    .w_full()
                    .min_w(0.0)
                    .gap(5.0)
                    .child(filter_section_label("PROFILES", true, k))
                    .child(profiles_trigger);

                if s.analytics.profiles_dropdown_open {
                    let show_search = enabled_profiles.len() > 5;
                    let q = s.analytics.profiles_search.text.trim().to_lowercase();
                    let mut dd = col()
                        .key("analytics-profiles-dropdown")
                        .w_full()
                        .min_w(0.0)
                        .radius(k.radius.md)
                        .fill(k.c.layer_01)
                        .border(0.5, k.c.border_base);

                    if show_search {
                        dd = dd
                            .child(
                                el().w_full().padding(6.0).child(
                                    TextInput::new(&s.analytics.profiles_search)
                                        .placeholder(format!(
                                            "Search {} profiles…",
                                            enabled_profiles.len()
                                        ))
                                        .on_edit(|st: &mut AppState| {
                                            &mut st.analytics.profiles_search
                                        })
                                        .build(k)
                                        .key("analytics-profiles-search-input"),
                                ),
                            )
                            .child(Divider::horizontal().build(k));
                    }

                    let mut list = col().w_full().min_w(0.0).padding(4.0).gap(1.0);
                    for p in &enabled_profiles {
                        if !q.is_empty() && !p.name.to_lowercase().contains(&q) {
                            continue;
                        }
                        let pid = p.id;
                        let checked = s.analytics.profile_ids.contains(&pid);
                        let matched_cnt = s
                            .analytics
                            .report
                            .as_ref()
                            .and_then(|r| r.profiles.iter().find(|row| row.profile_id == pid))
                            .map(|row| row.matched);
                        let row_el = row()
                            .key(format!("analytics-profile-{pid}"))
                            .w_full()
                            .min_w(0.0)
                            .px(6.0)
                            .py(5.0)
                            .gap(8.0)
                            .center_y()
                            .radius(k.radius.sm)
                            .cursor(Cursor::Pointer)
                            .on_press(move |st: &mut AppState| st.toggle_analytics_profile(pid))
                            .child(
                                Checkbox::new(checked)
                                    .label(p.name.clone())
                                    .hide_label()
                                    .on_toggle(move |st: &mut AppState| {
                                        st.toggle_analytics_profile(pid)
                                    })
                                    .build(k)
                                    .key(format!("analytics-profile-cb-{pid}")),
                            )
                            .child(
                                text(p.name.clone())
                                    .font(if checked {
                                        k.ty.small_medium
                                    } else {
                                        k.ty.small
                                    })
                                    .color(k.c.text_base)
                                    .grow(1.0)
                                    .single_line()
                                    .truncate(),
                            )
                            .child(if let Some(cnt) = matched_cnt {
                                text(cnt.to_string())
                                    .font(TextStyle::new(10.0, 450.0).lh(13.0).mono())
                                    .color(k.c.text_faint)
                                    .single_line()
                            } else {
                                el().size(0.0, 0.0).a11y_hidden()
                            });
                        list = list.child(k.hover_surface(
                            row_el,
                            rune::Color::TRANSPARENT,
                            k.c.hover,
                            false,
                            true,
                        ));
                    }

                    if show_search {
                        dd = dd.child(
                            col()
                                .w_full()
                                .max_h(168.0)
                                .scroll(ScrollSpec {
                                    stick_bottom: false,
                                })
                                .child(list)
                                .scroll_bar(k),
                        );
                    } else {
                        dd = dd.child(list);
                    }

                    let sel_count = s.analytics.profile_ids.len();
                    dd = dd.child(Divider::horizontal().build(k)).child(
                        row()
                            .w_full()
                            .px(8.0)
                            .py(4.0)
                            .center_y()
                            .child(
                                text(if sel_count == 0 {
                                    "All shown".to_string()
                                } else {
                                    format!("{sel_count} selected")
                                })
                                .font(TextStyle::new(10.0, 450.0).lh(13.0).mono())
                                .color(k.c.text_faint)
                                .single_line(),
                            )
                            .child(spacer())
                            .child(
                                Button::new("Clear")
                                    .variant(ButtonVariant::GhostMuted)
                                    .control_size(ControlSize::Mini)
                                    .disabled(sel_count == 0)
                                    .on_press(|st: &mut AppState| st.clear_analytics_profiles())
                                    .build(k)
                                    .key("analytics-profiles-clear-btn"),
                            ),
                    );
                    prof_col = prof_col.child(dd);
                }

                inner = inner.child(prof_col);
            }

            filter_popover_shell(
                inner,
                active_count,
                "analytics-filter-clear",
                k,
                |st: &mut AppState| st.clear_analytics_filters(),
            )
        },
    )
}

fn build_top_bar(
    s: &AppState,
    report: Option<&AnalyticsReport>,
    compact: bool,
    k: &Kit,
    layer: &mut Vec<El>,
) -> El {
    let profile_count = report.map(|r| r.profiles.len().to_string());
    let apps_count = report.map(|r| r.applications.kpi.total_proposals.to_string());
    let tabs = row()
        .gap(6.0)
        .center_y()
        .child(tab_pill(
            "analytics-tab-overview",
            "Overview",
            None,
            s.analytics.tab == AnalyticsTab::Overview,
            k,
            |st: &mut AppState| st.set_analytics_tab(AnalyticsTab::Overview),
        ))
        .child(tab_pill(
            "analytics-tab-market",
            "Market",
            None,
            s.analytics.tab == AnalyticsTab::Market,
            k,
            |st: &mut AppState| st.set_analytics_tab(AnalyticsTab::Market),
        ))
        .child(tab_pill(
            "analytics-tab-profiles",
            "Profiles",
            profile_count,
            s.analytics.tab == AnalyticsTab::Profiles,
            k,
            |st: &mut AppState| st.set_analytics_tab(AnalyticsTab::Profiles),
        ))
        .child(tab_pill(
            "analytics-tab-applications",
            "Applications",
            apps_count,
            s.analytics.tab == AnalyticsTab::Applications,
            k,
            |st: &mut AppState| st.set_analytics_tab(AnalyticsTab::Applications),
        ));

    let filter_btn = build_filter_menu(s, k, layer);

    let updated_label = match report {
        Some(r) => format!("{} {}", r.updated_hm, r.query.timezone.short_label()),
        None if s.analytics.loading => "Updating…".to_string(),
        None => "—".to_string(),
    };

    let refresh_btn = IconButton::new(&ic::REFRESH)
        .variant(IconButtonVariant::Ghost)
        .control_size(ControlSize::Regular)
        .label("Refresh analytics")
        .help("Refresh analytics")
        .on_press(|st: &mut AppState| st.refresh_analytics())
        .build(k)
        .key("analytics-refresh-btn");

    let mut bar = row()
        .key("analytics-filter-bar")
        .w_full()
        .h(48.0)
        .min_w(0.0)
        .px(if compact { 12.0 } else { 20.0 })
        .gap(8.0)
        .center_y()
        .fill(k.c.page)
        .child(tabs)
        .child(spacer())
        .child(filter_btn);

    if !compact {
        bar = bar.child(
            text(updated_label)
                .key("analytics-updated-at")
                .font(k.ty.small.mono())
                .color(k.c.text_faint)
                .single_line(),
        );
    }
    bar.child(refresh_btn)
}

fn build_overview_kpis(report: &AnalyticsReport, compact: bool, k: &Kit) -> El {
    let kpi = &report.kpi;
    let match_sub = kpi
        .match_rate_pct
        .map(|pct| format!("{pct:.1}% rate"))
        .unwrap_or_else(|| "—".to_string());
    let median_val = kpi
        .median_usd_budget
        .map(fmt_usd)
        .unwrap_or_else(|| "—".to_string());
    let sub_text = |s: String| {
        text(s)
            .font(k.ty.small.mono())
            .color(k.c.text_faint)
            .single_line()
    };
    kpi_strip(
        "analytics-panel-kpis",
        vec![
            kpi_cell(
                "Total jobs",
                kpi.total_jobs.to_string(),
                sub_text("Incl. hidden".to_string()),
                compact,
                k,
            ),
            kpi_cell(
                "Matched",
                kpi.matched_jobs.to_string(),
                sub_text(match_sub),
                compact,
                k,
            ),
            kpi_cell(
                "Median USD",
                median_val,
                sub_text(format!("{} valid", report.budget.valid_count)),
                compact,
                k,
            ),
            kpi_cell(
                "Bookmarked",
                kpi.bookmarked_count.to_string(),
                sub_text("Saved".to_string()),
                compact,
                k,
            ),
            kpi_cell(
                "Proposals",
                kpi.proposals_count.to_string(),
                sub_text(if kpi.proposals_count > 0 {
                    format!(
                        "{} won · {} pending",
                        kpi.proposals_won, kpi.proposals_pending
                    )
                } else {
                    "No bids".to_string()
                }),
                compact,
                k,
            ),
        ],
        k,
    )
}

fn build_volume_trend_panel(s: &AppState, report: &AnalyticsReport, compact: bool, k: &Kit) -> El {
    let mode_toggle = row()
        .gap(4.0)
        .center_y()
        .child(tab_pill(
            "analytics-trend-total-matched",
            if compact { "Total" } else { "Total & Matched" },
            None,
            s.analytics.trend_mode == TrendMode::TotalVsMatched,
            k,
            |st: &mut AppState| st.set_analytics_trend_mode(TrendMode::TotalVsMatched),
        ))
        .child(tab_pill(
            "analytics-trend-by-platform",
            if compact { "Platform" } else { "By platform" },
            None,
            s.analytics.trend_mode == TrendMode::ByPlatform,
            k,
            |st: &mut AppState| st.set_analytics_trend_mode(TrendMode::ByPlatform),
        ));

    let trailing = row()
        .gap(8.0)
        .center_y()
        .child(
            Badge::new(format!(
                "{} · {}",
                report.granularity.label(),
                report.query.timezone.short_label()
            ))
            .variant(BadgeVariant::Subtle)
            .mono()
            .build(k),
        )
        .child(mode_toggle);

    let header = card_header(
        "Job volume trend",
        Some(format!(
            "Posted date · {}",
            report.query.timezone.short_label()
        )),
        Some(trailing),
        k,
    );

    let chart_h = if compact { 156.0 } else { 184.0 };
    let body = if report.kpi.total_jobs == 0 || report.trend.is_empty() {
        panel_empty(
            "analytics-trend-empty",
            &ic::WINDOW_ANALYTICS,
            "No jobs in this time range",
            "Expand the time range or clear filters to inspect posting volume.",
            chart_h,
            k,
        )
    } else {
        let labels: Vec<String> = report.trend.iter().map(|b| b.label.clone()).collect();
        let mut chart = LineChart::new("analytics-trend-chart")
            .label("Job volume trend")
            .labels(labels)
            .max_x_labels(if compact { 5 } else { 6 })
            .height(chart_h)
            .format(fmt_count)
            .hovered(s.analytics.trend_hover)
            .on_hover(|st: &mut AppState, i| st.analytics.trend_hover = i);

        let single_filtered =
            report.query.scope == AnalyticsScope::Matched || !report.query.profile_ids.is_empty();

        match s.analytics.trend_mode {
            TrendMode::TotalVsMatched => {
                if single_filtered {
                    let series_name = if report.query.profile_ids.len() == 1 {
                        let pid = report.query.profile_ids[0];
                        report
                            .profiles
                            .iter()
                            .find(|p| p.profile_id == pid)
                            .map(|p| p.name.clone())
                            .unwrap_or_else(|| "Matched".to_string())
                    } else if report.query.profile_ids.len() > 1 {
                        format!("{} profiles", report.query.profile_ids.len())
                    } else {
                        "Matched".to_string()
                    };
                    let values: Vec<f32> = report.trend.iter().map(|b| b.total as f32).collect();
                    chart = chart.series_colored(series_name, values, k.c.icon_accent);
                } else {
                    let total_vals: Vec<f32> =
                        report.trend.iter().map(|b| b.total as f32).collect();
                    let matched_vals: Vec<f32> =
                        report.trend.iter().map(|b| b.matched as f32).collect();
                    chart = chart
                        .series_colored("Total", total_vals, k.c.icon_accent)
                        .series_colored("Matched", matched_vals, success_color(k));
                }
            }
            TrendMode::ByPlatform => {
                let plats: Vec<Platform> = if report.query.platforms.is_empty() {
                    Platform::ALL.to_vec()
                } else {
                    report.query.platforms.clone()
                };
                for plat in plats {
                    let idx = Platform::ALL.iter().position(|p| *p == plat).unwrap_or(0);
                    let (_, color, _) = platform_meta(plat, k);
                    let vals: Vec<f32> = report
                        .trend
                        .iter()
                        .map(|b| b.by_platform[idx] as f32)
                        .collect();
                    chart = chart.series_colored(plat.display_name(), vals, color);
                }
            }
        }
        chart.build(k)
    };

    panel_card(
        "analytics-panel-trend",
        k,
        col()
            .w_full()
            .min_w(0.0)
            .gap(12.0)
            .child(header)
            .child(body),
    )
}

fn build_platform_share_panel(report: &AnalyticsReport, k: &Kit) -> El {
    let header = card_header(
        "Platform share",
        Some("Job counts across marketplaces".to_string()),
        Some(
            Badge::new(format!("{} total", report.kpi.total_jobs))
                .variant(BadgeVariant::Subtle)
                .mono()
                .build(k),
        ),
        k,
    );

    let body = if report.kpi.total_jobs == 0 {
        panel_empty(
            "analytics-platform-empty",
            &ic::OUTLINE_GLOBE,
            "No platform data",
            "No stored jobs match the active filters.",
            128.0,
            k,
        )
    } else {
        let max_count = report
            .platform_share
            .iter()
            .map(|r| r.count)
            .max()
            .unwrap_or(1)
            .max(1) as f32;
        let mut rows = col().w_full().min_w(0.0).gap(10.0).pt(4.0);
        for item in &report.platform_share {
            let (_, color, _) = platform_meta(item.platform, k);
            let frac = (item.count as f32 / max_count).clamp(0.0, 1.0);
            rows = rows.child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .gap(8.0)
                    .center_y()
                    .child(platform_tile(item.platform, 16.0, k))
                    .child(
                        text(item.platform.display_name())
                            .w(60.0)
                            .font(k.ty.small_medium)
                            .color(k.c.text_base)
                            .single_line(),
                    )
                    .child(el().grow(1.0).min_w(0.0).child(meter_bar(frac, color, k)))
                    .child(
                        text(item.count.to_string())
                            .w(34.0)
                            .font(k.ty.small.mono())
                            .color(k.c.text_muted)
                            .align(Align::End)
                            .single_line(),
                    ),
            );
        }
        rows
    };

    panel_card(
        "analytics-panel-platform-share",
        k,
        col()
            .w_full()
            .min_w(0.0)
            .gap(12.0)
            .child(header)
            .child(body),
    )
}

fn build_posting_time_panel(s: &AppState, report: &AnalyticsReport, k: &Kit) -> El {
    let toggle = row()
        .gap(4.0)
        .center_y()
        .child(tab_pill(
            "analytics-posting-hour",
            "Hour",
            None,
            s.analytics.posting_time_mode == PostingTimeMode::HourOfDay,
            k,
            |st: &mut AppState| st.set_analytics_posting_time_mode(PostingTimeMode::HourOfDay),
        ))
        .child(tab_pill(
            "analytics-posting-weekday",
            "Day",
            None,
            s.analytics.posting_time_mode == PostingTimeMode::DayOfWeek,
            k,
            |st: &mut AppState| st.set_analytics_posting_time_mode(PostingTimeMode::DayOfWeek),
        ));

    let header = card_header(
        "Posting time",
        Some(format!(
            "Grouped in {}",
            report.query.timezone.short_label()
        )),
        Some(toggle),
        k,
    );

    let body = if report.kpi.total_jobs == 0 {
        panel_empty(
            "analytics-posting-empty",
            &ic::OUTLINE_ROTATE_CLOCKWISE,
            "No posting timestamps",
            "No stored jobs match the active filters.",
            128.0,
            k,
        )
    } else {
        let mut chart = BarChart::new("analytics-posting-chart")
            .label("Posting time pattern")
            .height(142.0)
            .format(fmt_count)
            .hovered(s.analytics.posting_hover)
            .on_hover(|st: &mut AppState, i| st.analytics.posting_hover = i);
        match s.analytics.posting_time_mode {
            PostingTimeMode::HourOfDay => {
                for (h, &count) in report.posting_time.by_hour.iter().enumerate() {
                    chart = chart.bar(HOUR_LABELS[h], count as f32);
                }
            }
            PostingTimeMode::DayOfWeek => {
                for (d, &count) in report.posting_time.by_weekday.iter().enumerate() {
                    chart = chart.bar(WEEKDAY_LABELS[d], count as f32);
                }
            }
        }
        chart.build(k)
    };

    panel_card(
        "analytics-panel-posting-time",
        k,
        col()
            .w_full()
            .min_w(0.0)
            .gap(12.0)
            .child(header)
            .child(body),
    )
}

fn build_budget_panel(s: &AppState, report: &AnalyticsReport, compact: bool, k: &Kit) -> El {
    let dist = &report.budget;
    let header = card_header(
        "Budget distribution (USD)",
        Some("Midpoint of min/max or single bound · half-open buckets".to_string()),
        None,
        k,
    );

    let chart_el = if dist.valid_count == 0 {
        panel_empty(
            "analytics-budget-empty",
            &ic::STATUS,
            "No valid USD budgets",
            "Jobs in this slice either omit budgets or use non-USD/invalid ranges.",
            156.0,
            k,
        )
    } else {
        let mut chart = BarChart::new("analytics-budget-chart")
            .label("USD budget distribution")
            .height(168.0)
            .format(fmt_count)
            .hovered(s.analytics.budget_hover)
            .on_hover(|st: &mut AppState, i| st.analytics.budget_hover = i);
        for bucket in &dist.buckets {
            chart = chart.bar(bucket.label, bucket.count as f32);
        }
        chart.build(k)
    };

    let sub = |s: &'static str| text(s).font(k.ty.small).color(k.c.text_faint).single_line();
    let stats_el = dist.stats.as_ref().map(|st| {
        kpi_strip(
            "analytics-budget-stats",
            vec![
                kpi_cell("Min", fmt_usd(st.min), sub("Lowest"), compact, k),
                kpi_cell("P25", fmt_usd(st.p25), sub("25th pct"), compact, k),
                kpi_cell("Median", fmt_usd(st.median), sub("Middle"), compact, k),
                kpi_cell("P75", fmt_usd(st.p75), sub("75th pct"), compact, k),
                kpi_cell("Max", fmt_usd(st.max), sub("Highest"), compact, k),
            ],
            k,
        )
    });

    let mut excluded_parts = vec![
        format!("Khamsat (no budgets): {}", dist.khamsat_no_budget),
        format!("Other (no budget listed): {}", dist.other_no_budget),
    ];
    if dist.non_usd_or_invalid > 0 {
        excluded_parts.push(format!("Non-USD / invalid: {}", dist.non_usd_or_invalid));
    }
    let excluded_note = text(excluded_parts.join("  ·  "))
        .key("analytics-budget-excluded")
        .font(k.ty.small.mono())
        .color(k.c.text_faint)
        .w_full()
        .wrap();

    let mut inner = col()
        .w_full()
        .min_w(0.0)
        .gap(12.0)
        .child(header)
        .child(chart_el);
    if let Some(st_strip) = stats_el {
        inner = inner.child(st_strip);
    }
    inner = inner.child(excluded_note);

    panel_card("analytics-panel-budget", k, inner)
}

fn build_categories_panel(s: &AppState, report: &AnalyticsReport, k: &Kit) -> El {
    let header = card_header(
        "Top categories",
        Some(if report.query.platforms.len() != 1 {
            "Top 10 · Platform · Category".to_string()
        } else {
            "Top 10 categories".to_string()
        }),
        Some(
            Badge::new(report.top_categories.len().to_string())
                .variant(BadgeVariant::Subtle)
                .mono()
                .build(k),
        ),
        k,
    );

    let body = if report.top_categories.is_empty() {
        panel_empty(
            "analytics-categories-empty",
            &ic::CUBE,
            "No categorized jobs",
            "Jobs matching the active filters have no category metadata.",
            156.0,
            k,
        )
    } else {
        let hovered_readout = s
            .analytics
            .category_hover
            .and_then(|i| report.top_categories.get(i))
            .map(|item| format!("{} · {}", item.display_label, item.count));
        let mut chart = BarChart::new("analytics-categories-chart")
            .label("Top categories")
            .horizontal()
            .format(fmt_count)
            .hovered(s.analytics.category_hover)
            .on_hover(|st: &mut AppState, i| st.analytics.category_hover = i);
        for item in &report.top_categories {
            chart = chart.bar(item.axis_label.clone(), item.count as f32);
        }
        let mut content = col().w_full().min_w(0.0).gap(6.0);
        if let Some(full) = hovered_readout {
            content = content.child(
                text(full)
                    .key("analytics-categories-readout")
                    .font(k.ty.small.mono())
                    .color(k.c.text_muted)
                    .w_full()
                    .wrap(),
            );
        }
        content.child(chart.build(k))
    };

    panel_card(
        "analytics-panel-categories",
        k,
        col()
            .w_full()
            .min_w(0.0)
            .gap(12.0)
            .child(header)
            .child(body),
    )
}

fn build_skills_panel(s: &AppState, report: &AnalyticsReport, k: &Kit) -> El {
    let header = card_header(
        "Top skills",
        Some("Top 15 · merged by normalized Arabic/English text".to_string()),
        Some(
            Badge::new(report.top_skills.len().to_string())
                .variant(BadgeVariant::Subtle)
                .mono()
                .build(k),
        ),
        k,
    );

    let body = if report.top_skills.is_empty() {
        panel_empty(
            "analytics-skills-empty",
            &ic::CODE_SLASH,
            "No skill tags",
            "Jobs matching the active filters contain no skill tags.",
            156.0,
            k,
        )
    } else {
        let mut chart = BarChart::new("analytics-skills-chart")
            .label("Top skills")
            .horizontal()
            .format(fmt_count)
            .hovered(s.analytics.skill_hover)
            .on_hover(|st: &mut AppState, i| st.analytics.skill_hover = i);
        for item in &report.top_skills {
            chart = chart.bar(item.display_name.clone(), item.count as f32);
        }
        chart.build(k)
    };

    let show_khamsat_note =
        report.query.platforms.is_empty() || report.query.platforms.contains(&Platform::Khamsat);
    let mut inner = col()
        .w_full()
        .min_w(0.0)
        .gap(12.0)
        .child(header)
        .child(body);
    if show_khamsat_note {
        inner = inner.child(
            text("Note: Khamsat listings do not include skill tags.")
                .key("analytics-khamsat-skills-note")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .w_full()
                .wrap(),
        );
    }

    panel_card("analytics-panel-skills", k, inner)
}

fn build_profiles_table_panel(s: &AppState, report: &AnalyticsReport, k: &Kit) -> El {
    let header = card_header(
        "Filter profile and pipeline summary",
        Some("Match % uses total jobs in the active time range and platform filter".to_string()),
        Some(
            Badge::new(format!("{} profiles", s.analytics.sorted_profiles.len()))
                .variant(BadgeVariant::Subtle)
                .mono()
                .build(k),
        ),
        k,
    );

    let body = if s.analytics.sorted_profiles.is_empty() {
        panel_empty(
            "analytics-profiles-empty",
            &ic::SLIDERS,
            "No filter profiles",
            "Create a filter profile in the sidebar to track match rates and pipeline progress.",
            156.0,
            k,
        )
    } else {
        let style = TableStyle::from_kit(k);
        let row_count = s.analytics.sorted_profiles.len();
        let table_height = style.header_height + (row_count as f32 * style.row_height) + 4.0;
        let selected_ids = report.query.profile_ids.clone();
        let k_badge = crate::ui::theme::kit(k.dark);

        let table = Table::new(
            |st: &AppState| &st.analytics.profile_table_state,
            |st: &mut AppState| &mut st.analytics.profile_table_state,
            |st: &AppState| st.analytics.sorted_profiles.len(),
            |st: &AppState, i| Cow::Owned(st.analytics.sorted_profiles[i].profile_id.to_string()),
        )
        .name("Filter profile and pipeline summary")
        .column(
            TableColumn::new("profile", "Profile")
                .flex(2.2)
                .min(160.0)
                .sortable(),
        )
        .column(
            TableColumn::new("matched", "Matched")
                .width(106.0)
                .min(92.0)
                .align(Align::End)
                .sortable(),
        )
        .column(
            TableColumn::new("match_pct", "Match %")
                .width(92.0)
                .min(76.0)
                .align(Align::End)
                .sortable(),
        )
        .column(
            TableColumn::new("read", "Read")
                .width(76.0)
                .min(64.0)
                .align(Align::End)
                .sortable(),
        )
        .column(
            TableColumn::new("bookmarked", "Bookmarked")
                .width(104.0)
                .min(84.0)
                .align(Align::End)
                .sortable(),
        )
        .column(
            TableColumn::new("proposals", "Proposals")
                .width(96.0)
                .min(76.0)
                .align(Align::End)
                .sortable(),
        )
        .cell(move |st: &AppState, i, col_id| {
            let p = &st.analytics.sorted_profiles[i];
            match col_id {
                "profile" => {
                    let is_sel = selected_ids.contains(&p.profile_id);
                    let mut r = row().gap(8.0).center_y().min_w(0.0).child(
                        text(p.name.clone())
                            .font(if is_sel {
                                k_badge.ty.ui_medium
                            } else {
                                k_badge.ty.ui
                            })
                            .color(if p.enabled {
                                k_badge.c.text_base
                            } else {
                                k_badge.c.text_faint
                            })
                            .single_line(),
                    );
                    if !p.enabled {
                        r = r.child(
                            Badge::new("Disabled")
                                .variant(BadgeVariant::Subtle)
                                .build(k_badge),
                        );
                    }
                    Cell::el(r)
                }
                "matched" => Cell::text(p.matched.to_string()).mono(),
                "match_pct" => Cell::text(if p.enabled {
                    fmt_pct(p.match_rate_pct)
                } else {
                    "—".to_string()
                })
                .mono(),
                "read" => Cell::text(p.read.to_string()).mono(),
                "bookmarked" => Cell::text(p.bookmarked.to_string()).mono(),
                _ => Cell::text(p.proposals.to_string()).mono(),
            }
        })
        .on_sort(|st: &mut AppState, col_id, dir, _| st.sort_analytics_profiles(col_id, dir))
        .zebra(true)
        .build(s, k)
        .key("analytics-profiles-table")
        .w_full()
        .h(table_height);

        el().w_full()
            .min_w(0.0)
            .radius(k.radius.md)
            .border(0.5, k.c.border_weak)
            .clip_rounded(k.radius.md)
            .child(table)
    };

    panel_card(
        "analytics-panel-profiles",
        k,
        col()
            .w_full()
            .min_w(0.0)
            .gap(12.0)
            .child(header)
            .child(body),
    )
}

pub(crate) fn two_up(left: El, right: El, compact: bool) -> El {
    if compact {
        col().w_full().min_w(0.0).gap(14.0).child(left).child(right)
    } else {
        row()
            .w_full()
            .min_w(0.0)
            .gap(14.0)
            .items_start()
            .child(el().grow(1.0).flex_basis(0.0).min_w(0.0).child(left))
            .child(el().grow(1.0).flex_basis(0.0).min_w(0.0).child(right))
    }
}

/// Renders the read-only **Analytics** page using Concept A (**Tabbed Command Deck**):
/// shared `48px` `tab_pill` top bar (`Overview | Market | Profiles`), inline range picker,
/// T3 Code–style filter popover, unified `kpi_strip`, and color-coded `meter_bar` platform share.
pub fn view(s: &AppState, k: &Kit, compact: bool, layer: &mut Vec<El>) -> El {
    let report = s.analytics.report.as_ref();
    let top_bar = build_top_bar(s, report, compact, k, layer);

    let scroll_body = if let Some(err) = &s.analytics.error {
        col()
            .w_full()
            .padding(20.0)
            .gap(12.0)
            .child(
                text(format!("Analytics query failed: {err}"))
                    .font(k.ty.small)
                    .color(k.c.text_muted)
                    .wrap()
                    .key("analytics-error-text"),
            )
            .child(
                row().child(
                    Button::new("Retry")
                        .icon(&ic::REFRESH)
                        .variant(ButtonVariant::Neutral)
                        .control_size(ControlSize::Small)
                        .on_press(|st: &mut AppState| st.refresh_analytics())
                        .build(k)
                        .key("analytics-retry-btn"),
                ),
            )
    } else if let Some(r) = report {
        let mut page = col()
            .key("analytics-scroll-content")
            .w_full()
            .min_w(0.0)
            .px(if compact { 14.0 } else { 20.0 })
            .py(16.0)
            .gap(14.0);

        page = match s.analytics.tab {
            AnalyticsTab::Overview => page
                .child(build_overview_kpis(r, compact, k))
                .child(build_volume_trend_panel(s, r, compact, k))
                .child(two_up(
                    build_platform_share_panel(r, k),
                    build_posting_time_panel(s, r, k),
                    compact,
                )),
            AnalyticsTab::Market => page
                .child(build_overview_kpis(r, compact, k))
                .child(build_budget_panel(s, r, compact, k))
                .child(two_up(
                    build_categories_panel(s, r, k),
                    build_skills_panel(s, r, k),
                    compact,
                )),
            AnalyticsTab::Profiles => page
                .child(build_overview_kpis(r, compact, k))
                .child(build_profiles_table_panel(s, r, k)),
            AnalyticsTab::Applications => page.child(view_applications_tab(s, r, compact, k)),
        };
        page
    } else {
        empty_state(
            "analytics-loading-empty",
            &ic::WINDOW_ANALYTICS,
            if s.analytics.loading {
                "Loading analytics…"
            } else {
                "Analytics ready"
            },
            "Market aggregates load off the UI thread over your full local archive.",
            k,
        )
    };

    col()
        .key("view-analytics")
        .w_full()
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .fill(k.c.page)
        .child(top_bar)
        .child(Divider::horizontal().build(k))
        .child(
            col()
                .key("analytics-scroll-area")
                .w_full()
                .grow(1.0)
                .min_w(0.0)
                .min_h(0.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(scroll_body)
                .scroll_bar(k),
        )
}

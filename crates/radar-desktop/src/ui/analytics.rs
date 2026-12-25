use crate::ui::state::AppState;
use crate::ui::theme::{empty_state, pill_kit, platform_meta, success_color};
use radar_core::Platform;
use radar_storage::{
    ANALYTICS_TZ_LABEL, AnalyticsReport, AnalyticsScope, AnalyticsTimeRange, PostingTimeMode,
    TrendMode,
};
use rune::{Align, El, ScrollSpec, Tx, col, el, row, spacer, text};
use rune_kit::{
    Badge, BadgeVariant, BarChart, Button, ButtonVariant, Callout, Cell, ControlSize, Divider, Kit,
    LineChart, ScrollBar, SegmentedControl, Select, SelectAppearance, SelectOption, Table,
    TableColumn, TableStyle,
};
use rune_theme_opencode::icons as ic;
use std::borrow::Cow;
use std::str::FromStr;

const WEEKDAY_LABELS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const HOUR_LABELS: [&str; 24] = [
    "00", "01", "02", "03", "04", "05", "06", "07", "08", "09", "10", "11", "12", "13", "14", "15",
    "16", "17", "18", "19", "20", "21", "22", "23",
];

fn fmt_count(v: f32) -> String {
    format!("{v:.0}")
}

fn fmt_usd(v: f64) -> String {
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

fn fmt_pct(v: Option<f64>) -> String {
    match v {
        Some(pct) => format!("{pct:.1}%"),
        None => "—".to_string(),
    }
}

fn panel_card(key: &'static str, k: &Kit, content: El) -> El {
    col()
        .key(key)
        .w_full()
        .min_w(0.0)
        .radius(k.radius.lg)
        .fill(k.c.bg_base)
        .border(0.5, k.c.border_muted)
        .padding(16.0)
        .gap(12.0)
        .child(content)
}

fn panel_header(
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
    let mut header = row().w_full().min_w(0.0).gap(12.0).center_y().child(left);
    if let Some(t) = trailing {
        header = header.child(spacer()).child(t);
    }
    header
}

fn panel_empty(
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

fn kpi_card(
    key: &'static str,
    label: &'static str,
    value: String,
    sub: Option<String>,
    k: &Kit,
) -> El {
    let mut card = col()
        .key(key)
        .grow(1.0)
        .flex_basis(0.0)
        .min_w(0.0)
        .radius(k.radius.lg)
        .fill(k.c.bg_base)
        .border(0.5, k.c.border_muted)
        .px(14.0)
        .py(12.0)
        .gap(4.0)
        .child(
            text(label)
                .font(k.ty.small_medium)
                .color(k.c.text_muted)
                .single_line(),
        )
        .child(
            text(value)
                .font(rune::TextStyle::new(22.0, 600.0).lh(28.0).mono())
                .color(k.c.text_base)
                .single_line(),
        );
    if let Some(s) = sub {
        card = card.child(
            text(s)
                .font(k.ty.small.mono())
                .color(k.c.text_faint)
                .single_line(),
        );
    }
    card
}

fn stat_cell(label: &'static str, value: String, k: &Kit) -> El {
    col()
        .gap(2.0)
        .min_w(0.0)
        .child(
            text(label)
                .font(k.ty.small_medium)
                .color(k.c.text_faint)
                .single_line(),
        )
        .child(
            text(value)
                .font(k.ty.ui_medium.mono())
                .color(k.c.text_base)
                .single_line(),
        )
}

fn build_filter_bar(
    s: &AppState,
    report: Option<&AnalyticsReport>,
    k: &Kit,
    layer: &mut Vec<El>,
) -> El {
    let seg_k = pill_kit(k, 28.0, 10.0);

    let range_idx = match s.analytics.time_range {
        AnalyticsTimeRange::Days7 => 0,
        AnalyticsTimeRange::Days30 => 1,
        AnalyticsTimeRange::Days90 => 2,
        AnalyticsTimeRange::All => 3,
    };
    let range_seg = SegmentedControl::new(&["7d", "30d", "90d", "All"], Some(range_idx))
        .key("analytics-range-seg")
        .label("Time range")
        .segment_key(0, "analytics-range-7d")
        .segment_key(1, "analytics-range-30d")
        .segment_key(2, "analytics-range-90d")
        .segment_key(3, "analytics-range-all")
        .fit()
        .on_pick(|st: &mut AppState, i: usize, _: &mut Tx| {
            let next = match i {
                0 => AnalyticsTimeRange::Days7,
                1 => AnalyticsTimeRange::Days30,
                2 => AnalyticsTimeRange::Days90,
                _ => AnalyticsTimeRange::All,
            };
            st.set_analytics_time_range(next);
        })
        .build(&seg_k);

    let scope_idx = match s.analytics.scope {
        AnalyticsScope::All => 0,
        AnalyticsScope::Matched => 1,
    };
    let scope_seg = SegmentedControl::new(&["All", "Matched"], Some(scope_idx))
        .key("analytics-scope-seg")
        .label("Scope")
        .segment_key(0, "analytics-scope-all")
        .segment_key(1, "analytics-scope-matched")
        .fit()
        .on_pick(|st: &mut AppState, i: usize, _: &mut Tx| {
            let next = if i == 1 {
                AnalyticsScope::Matched
            } else {
                AnalyticsScope::All
            };
            st.set_analytics_scope(next);
        })
        .build(&seg_k);

    // Filter profile dropdown lists ONLY enabled profiles (#17).
    let mut profile_opts = vec![SelectOption::new("all", "All profiles")];
    for p in s.profiles.iter().filter(|p| p.enabled) {
        profile_opts.push(SelectOption::new(p.id.to_string(), p.name.clone()));
    }
    let current_profile_val = s
        .analytics
        .profile_id
        .map(|id| id.to_string())
        .unwrap_or_else(|| "all".to_string());
    let profile_select = Select::options("analytics-profile-select", profile_opts)
        .label("Filter profile")
        .appearance(SelectAppearance::Field)
        .control_size(ControlSize::Small)
        .width(164.0)
        .current(Some(current_profile_val.as_str()))
        .open_state(&s.analytics.profile_select, |st: &mut AppState| {
            &mut st.analytics.profile_select
        })
        .on_choose(|st: &mut AppState, id, _: &mut Tx| {
            let next = if id == "all" {
                None
            } else {
                id.parse::<i64>().ok()
            };
            st.set_analytics_profile(next);
        })
        .build(k, layer);

    let mut platform_opts = vec![SelectOption::new("all", "All platforms")];
    for plat in Platform::ALL {
        platform_opts.push(SelectOption::new(plat.as_str(), plat.display_name()));
    }
    let current_platform_val = s.analytics.platform.map(|p| p.as_str()).unwrap_or("all");
    let platform_select = Select::options("analytics-platform-select", platform_opts)
        .label("Platform")
        .appearance(SelectAppearance::Field)
        .control_size(ControlSize::Small)
        .width(136.0)
        .current(Some(current_platform_val))
        .open_state(&s.analytics.platform_select, |st: &mut AppState| {
            &mut st.analytics.platform_select
        })
        .on_choose(|st: &mut AppState, id, _: &mut Tx| {
            let next = if id == "all" {
                None
            } else {
                Platform::from_str(id).ok()
            };
            st.set_analytics_platform(next);
        })
        .build(k, layer);

    let updated_label = match report {
        Some(r) => format!("Updated {} {ANALYTICS_TZ_LABEL}", r.updated_hm_utc2),
        None if s.analytics.loading => "Updating…".to_string(),
        None => "Not loaded".to_string(),
    };

    let refresh_btn = Button::new("Refresh")
        .icon(&ic::REFRESH)
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Small)
        .on_press(|st: &mut AppState| st.refresh_analytics())
        .build(k)
        .key("analytics-refresh-btn");

    row()
        .key("analytics-filter-bar")
        .w_full()
        .min_w(0.0)
        .px(20.0)
        .py(10.0)
        .gap(10.0)
        .center_y()
        .flex_wrap()
        .fill(k.c.page)
        .child(row().gap(8.0).center_y().child(range_seg).child(scope_seg))
        .child(profile_select)
        .child(platform_select)
        .child(spacer())
        .child(
            row()
                .gap(8.0)
                .center_y()
                .child(
                    text(updated_label)
                        .key("analytics-updated-at")
                        .font(k.ty.small.mono())
                        .color(k.c.text_faint)
                        .single_line(),
                )
                .child(refresh_btn),
        )
}

fn build_kpi_strip(report: &AnalyticsReport, k: &Kit) -> El {
    let kpi = &report.kpi;
    let match_sub = kpi
        .match_rate_pct
        .map(|pct| format!("{pct:.1}% match rate"))
        .unwrap_or_else(|| "—".to_string());
    let median_val = kpi
        .median_usd_budget
        .map(fmt_usd)
        .unwrap_or_else(|| "—".to_string());
    row()
        .key("analytics-panel-kpis")
        .w_full()
        .min_w(0.0)
        .gap(12.0)
        .child(kpi_card(
            "analytics-kpi-total",
            "Total jobs",
            kpi.total_jobs.to_string(),
            Some("Includes hidden".to_string()),
            k,
        ))
        .child(kpi_card(
            "analytics-kpi-matched",
            "Matched",
            kpi.matched_jobs.to_string(),
            Some(match_sub),
            k,
        ))
        .child(kpi_card(
            "analytics-kpi-median-budget",
            "Median USD budget",
            median_val,
            Some(format!("{} valid USD", report.budget.valid_count)),
            k,
        ))
        .child(kpi_card(
            "analytics-kpi-bookmarked",
            "Bookmarked",
            kpi.bookmarked_count.to_string(),
            Some("Saved jobs".to_string()),
            k,
        ))
        .child(kpi_card(
            "analytics-kpi-proposals",
            "Proposals",
            kpi.proposals_count.to_string(),
            Some("Applied jobs".to_string()),
            k,
        ))
}

fn build_volume_trend_panel(s: &AppState, report: &AnalyticsReport, k: &Kit) -> El {
    let seg_k = pill_kit(k, 24.0, 8.0);
    let trend_idx = match s.analytics.trend_mode {
        TrendMode::TotalVsMatched => 0,
        TrendMode::ByPlatform => 1,
    };
    let mode_toggle = SegmentedControl::new(&["Total & Matched", "By platform"], Some(trend_idx))
        .key("analytics-trend-mode-seg")
        .label("Trend series mode")
        .segment_key(0, "analytics-trend-total-matched")
        .segment_key(1, "analytics-trend-by-platform")
        .fit()
        .on_pick(|st: &mut AppState, i: usize, _: &mut Tx| {
            let next = if i == 1 {
                TrendMode::ByPlatform
            } else {
                TrendMode::TotalVsMatched
            };
            st.set_analytics_trend_mode(next);
        })
        .build(&seg_k);

    let trailing = row()
        .gap(8.0)
        .center_y()
        .child(
            Badge::new(format!(
                "{} · {ANALYTICS_TZ_LABEL}",
                report.granularity.label()
            ))
            .variant(BadgeVariant::Subtle)
            .mono()
            .build(k),
        )
        .child(mode_toggle);

    let header = panel_header(
        "Job volume trend",
        Some(format!(
            "Posted date in fixed {ANALYTICS_TZ_LABEL} (falls back to scrape date)"
        )),
        Some(trailing),
        k,
    );

    let body = if report.kpi.total_jobs == 0 || report.trend.is_empty() {
        panel_empty(
            "analytics-trend-empty",
            &ic::WINDOW_ANALYTICS,
            "No jobs in this time range",
            "Expand the time range or clear filters to inspect posting volume.",
            190.0,
            k,
        )
    } else {
        let labels: Vec<String> = report.trend.iter().map(|b| b.label.clone()).collect();
        let mut chart = LineChart::new("analytics-trend-chart")
            .label("Job volume trend")
            .labels(labels)
            .height(190.0)
            .format(fmt_count)
            .hovered(s.analytics.trend_hover)
            .on_hover(|st: &mut AppState, i| st.analytics.trend_hover = i);

        let single_filtered =
            report.query.scope == AnalyticsScope::Matched || report.query.profile_id.is_some();

        match s.analytics.trend_mode {
            TrendMode::TotalVsMatched => {
                if single_filtered {
                    let series_name = report
                        .query
                        .profile_id
                        .and_then(|pid| {
                            report
                                .profiles
                                .iter()
                                .find(|p| p.profile_id == pid)
                                .map(|p| p.name.clone())
                        })
                        .unwrap_or_else(|| "Matched".to_string());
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
                if let Some(selected_plat) = report.query.platform {
                    let idx = Platform::ALL
                        .iter()
                        .position(|p| *p == selected_plat)
                        .unwrap_or(0);
                    let (_, color, _) = platform_meta(selected_plat, k);
                    let vals: Vec<f32> = report
                        .trend
                        .iter()
                        .map(|b| b.by_platform[idx] as f32)
                        .collect();
                    chart = chart.series_colored(selected_plat.display_name(), vals, color);
                } else {
                    for (idx, plat) in Platform::ALL.into_iter().enumerate() {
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

fn build_platform_share_panel(s: &AppState, report: &AnalyticsReport, k: &Kit) -> El {
    let header = panel_header(
        "Platform share",
        Some("Job counts across marketplaces".to_string()),
        None,
        k,
    );

    let body = if report.kpi.total_jobs == 0 {
        panel_empty(
            "analytics-platform-empty",
            &ic::OUTLINE_GLOBE,
            "No platform data",
            "No stored jobs match the active filters.",
            140.0,
            k,
        )
    } else {
        let mut chart = BarChart::new("analytics-platform-chart")
            .label("Platform share")
            .horizontal()
            .format(fmt_count)
            .hovered(s.analytics.platform_hover)
            .on_hover(|st: &mut AppState, i| st.analytics.platform_hover = i);
        for row_item in &report.platform_share {
            chart = chart.bar(row_item.platform.display_name(), row_item.count as f32);
        }
        chart.build(k)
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

fn build_budget_panel(s: &AppState, report: &AnalyticsReport, k: &Kit) -> El {
    let dist = &report.budget;
    let header = panel_header(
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
            160.0,
            k,
        )
    } else {
        let mut chart = BarChart::new("analytics-budget-chart")
            .label("USD budget distribution")
            .height(170.0)
            .format(fmt_count)
            .hovered(s.analytics.budget_hover)
            .on_hover(|st: &mut AppState, i| st.analytics.budget_hover = i);
        for bucket in &dist.buckets {
            chart = chart.bar(bucket.label, bucket.count as f32);
        }
        chart.build(k)
    };

    let stats_el = dist.stats.as_ref().map(|st| {
        row()
            .key("analytics-budget-stats")
            .w_full()
            .min_w(0.0)
            .gap(20.0)
            .flex_wrap()
            .child(stat_cell("Min", fmt_usd(st.min), k))
            .child(stat_cell("P25", fmt_usd(st.p25), k))
            .child(stat_cell("Median", fmt_usd(st.median), k))
            .child(stat_cell("P75", fmt_usd(st.p75), k))
            .child(stat_cell("Max", fmt_usd(st.max), k))
    });

    let mut excluded_parts = vec![
        format!("Khamsat (no budgets): {}", dist.khamsat_no_budget),
        format!(
            "Other platforms (no budget listed): {}",
            dist.other_no_budget
        ),
    ];
    if dist.non_usd_or_invalid > 0 {
        excluded_parts.push(format!(
            "Non-USD or invalid budget: {}",
            dist.non_usd_or_invalid
        ));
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
    if let Some(st_row) = stats_el {
        inner = inner.child(Divider::horizontal().build(k)).child(st_row);
    }
    inner = inner.child(excluded_note);

    panel_card("analytics-panel-budget", k, inner)
}

fn build_posting_time_panel(s: &AppState, report: &AnalyticsReport, k: &Kit) -> El {
    let seg_k = pill_kit(k, 24.0, 8.0);
    let mode_idx = match s.analytics.posting_time_mode {
        PostingTimeMode::HourOfDay => 0,
        PostingTimeMode::DayOfWeek => 1,
    };
    let toggle = SegmentedControl::new(&["Hour of day", "Day of week"], Some(mode_idx))
        .key("analytics-posting-mode-seg")
        .label("Posting time grouping")
        .segment_key(0, "analytics-posting-hour")
        .segment_key(1, "analytics-posting-weekday")
        .fit()
        .on_pick(|st: &mut AppState, i: usize, _: &mut Tx| {
            let next = if i == 1 {
                PostingTimeMode::DayOfWeek
            } else {
                PostingTimeMode::HourOfDay
            };
            st.set_analytics_posting_time_mode(next);
        })
        .build(&seg_k);

    let header = panel_header(
        "Posting time pattern",
        Some(format!("Grouped in fixed {ANALYTICS_TZ_LABEL}")),
        Some(toggle),
        k,
    );

    let body = if report.kpi.total_jobs == 0 {
        panel_empty(
            "analytics-posting-empty",
            &ic::OUTLINE_ROTATE_CLOCKWISE,
            "No posting timestamps",
            "No stored jobs match the active filters.",
            160.0,
            k,
        )
    } else {
        let mut chart = BarChart::new("analytics-posting-chart")
            .label("Posting time pattern")
            .height(170.0)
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

fn build_categories_panel(s: &AppState, report: &AnalyticsReport, k: &Kit) -> El {
    let header = panel_header(
        "Top categories",
        Some(if report.query.platform.is_none() {
            "Top 10 · Platform · Category".to_string()
        } else {
            "Top 10 categories".to_string()
        }),
        None,
        k,
    );

    let body = if report.top_categories.is_empty() {
        panel_empty(
            "analytics-categories-empty",
            &ic::CUBE,
            "No categorized jobs",
            "Jobs matching the active filters have no category metadata.",
            160.0,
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
    let header = panel_header(
        "Top skills",
        Some("Top 15 · merged by normalized Arabic/English text".to_string()),
        None,
        k,
    );

    let body = if report.top_skills.is_empty() {
        panel_empty(
            "analytics-skills-empty",
            &ic::CODE_SLASH,
            "No skill tags",
            "Jobs matching the active filters contain no skill tags.",
            160.0,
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

    let show_khamsat_note = matches!(report.query.platform, None | Some(Platform::Khamsat));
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
    let header = panel_header(
        "Filter profile and pipeline summary",
        Some("Match % uses total jobs in the active time range and platform filter".to_string()),
        None,
        k,
    );

    let body = if s.analytics.sorted_profiles.is_empty() {
        panel_empty(
            "analytics-profiles-empty",
            &ic::SLIDERS,
            "No filter profiles",
            "Create a filter profile in the sidebar to track match rates and pipeline progress.",
            140.0,
            k,
        )
    } else {
        let style = TableStyle::from_kit(k);
        let row_count = s.analytics.sorted_profiles.len();
        let table_height = style.header_height + (row_count as f32 * style.row_height) + 4.0;
        let selected_id = report.query.profile_id;
        let k_badge = k.clone();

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
                .width(88.0)
                .min(72.0)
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
                    let is_sel = selected_id == Some(p.profile_id);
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
                                .build(&k_badge),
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

/// Renders the read-only Analytics view with sticky filter bar, KPI strip, and six chart/table panels.
pub fn view(s: &AppState, k: &Kit, compact: bool, layer: &mut Vec<El>) -> El {
    let report = s.analytics.report.as_ref();
    let filter_bar = build_filter_bar(s, report, k, layer);

    let scroll_body = if let Some(err) = &s.analytics.error {
        col()
            .w_full()
            .padding(20.0)
            .gap(12.0)
            .child(
                Callout::danger()
                    .title("Analytics query failed")
                    .description(err.clone())
                    .build(k)
                    .key("analytics-error-callout"),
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
        let mid_row = if compact {
            col()
                .w_full()
                .min_w(0.0)
                .gap(16.0)
                .child(build_platform_share_panel(s, r, k))
                .child(build_posting_time_panel(s, r, k))
        } else {
            row()
                .w_full()
                .min_w(0.0)
                .gap(16.0)
                .child(
                    el().grow(1.0)
                        .flex_basis(0.0)
                        .min_w(0.0)
                        .child(build_platform_share_panel(s, r, k).h_full()),
                )
                .child(
                    el().grow(1.0)
                        .flex_basis(0.0)
                        .min_w(0.0)
                        .child(build_posting_time_panel(s, r, k).h_full()),
                )
        };

        let cat_skills_row = if compact {
            col()
                .w_full()
                .min_w(0.0)
                .gap(16.0)
                .child(build_categories_panel(s, r, k))
                .child(build_skills_panel(s, r, k))
        } else {
            row()
                .w_full()
                .min_w(0.0)
                .gap(16.0)
                .child(
                    el().grow(1.0)
                        .flex_basis(0.0)
                        .min_w(0.0)
                        .child(build_categories_panel(s, r, k).h_full()),
                )
                .child(
                    el().grow(1.0)
                        .flex_basis(0.0)
                        .min_w(0.0)
                        .child(build_skills_panel(s, r, k).h_full()),
                )
        };

        col()
            .key("analytics-scroll-content")
            .w_full()
            .min_w(0.0)
            .px(20.0)
            .py(16.0)
            .gap(16.0)
            .child(build_kpi_strip(r, k))
            .child(build_volume_trend_panel(s, r, k))
            .child(mid_row)
            .child(build_budget_panel(s, r, k))
            .child(cat_skills_row)
            .child(build_profiles_table_panel(s, r, k))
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
        .child(filter_bar)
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

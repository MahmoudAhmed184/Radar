use crate::ui::state::{AnalyticsTab, AppState};
use crate::ui::theme::{
    empty_state, filter_menu_item, filter_menu_trigger, kpi_cell, kpi_strip, meter_bar,
    platform_meta, platform_tile, rail_section_label, success_color, tab_pill,
};
use radar_core::Platform;
use radar_storage::{
    ANALYTICS_TZ_LABEL, AnalyticsReport, AnalyticsScope, AnalyticsTimeRange, PostingTimeMode,
    TrendMode,
};
use rune::{Align, El, ScrollSpec, Tx, col, el, row, spacer, text};
use rune_kit::{
    Badge, BadgeVariant, BarChart, Button, ButtonVariant, Cell, ControlSize, Divider, IconButton,
    IconButtonVariant, Kit, LineChart, Placement, ScrollBar, Select, SelectAppearance,
    SelectOption, Table, TableColumn, TableStyle,
};
use rune_theme_opencode::icons as ic;
use std::borrow::Cow;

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
        .fill(k.c.layer_01)
        .border(0.5, k.c.border_muted)
        .padding(16.0)
        .gap(12.0)
        .child(content)
}

fn card_header(title: &'static str, subtitle: Option<String>, trailing: Option<El>, k: &Kit) -> El {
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

fn build_filter_menu(s: &AppState, k: &Kit, layer: &mut Vec<El>) -> El {
    let is_filtered = s.analytics.scope != AnalyticsScope::All
        || s.analytics.platform.is_some()
        || s.analytics.profile_id.is_some();

    let mut body = col()
        .w_full()
        .gap(2.0)
        .child(
            el().px(8.0)
                .pt(4.0)
                .pb(2.0)
                .child(rail_section_label("SCOPE", k)),
        )
        .child(filter_menu_item(
            "analytics-scope-all".to_string(),
            "All jobs",
            s.analytics.scope == AnalyticsScope::All,
            k,
            |st: &mut AppState| {
                st.analytics.filter_menu_open = false;
                st.set_analytics_scope(AnalyticsScope::All);
            },
        ))
        .child(filter_menu_item(
            "analytics-scope-matched".to_string(),
            "Matched only",
            s.analytics.scope == AnalyticsScope::Matched,
            k,
            |st: &mut AppState| {
                st.analytics.filter_menu_open = false;
                st.set_analytics_scope(AnalyticsScope::Matched);
            },
        ))
        .child(el().py(4.0).child(Divider::horizontal().build(k)))
        .child(
            el().px(8.0)
                .pt(2.0)
                .pb(2.0)
                .child(rail_section_label("PLATFORM", k)),
        )
        .child(filter_menu_item(
            "analytics-platform-all".to_string(),
            "All platforms",
            s.analytics.platform.is_none(),
            k,
            |st: &mut AppState| {
                st.analytics.filter_menu_open = false;
                st.set_analytics_platform(None);
            },
        ));
    for plat in Platform::ALL {
        let active = s.analytics.platform == Some(plat);
        body = body.child(filter_menu_item(
            format!("analytics-platform-{}", plat.as_str()),
            plat.display_name(),
            active,
            k,
            move |st: &mut AppState| {
                st.analytics.filter_menu_open = false;
                st.set_analytics_platform(Some(plat));
            },
        ));
    }

    let enabled_profiles: Vec<_> = s.profiles.iter().filter(|p| p.enabled).collect();
    if !enabled_profiles.is_empty() {
        body = body
            .child(el().py(4.0).child(Divider::horizontal().build(k)))
            .child(
                el().px(8.0)
                    .pt(2.0)
                    .pb(2.0)
                    .child(rail_section_label("PROFILE", k)),
            )
            .child(filter_menu_item(
                "analytics-profile-all".to_string(),
                "All profiles",
                s.analytics.profile_id.is_none(),
                k,
                |st: &mut AppState| {
                    st.analytics.filter_menu_open = false;
                    st.set_analytics_profile(None);
                },
            ));
        for p in enabled_profiles {
            let pid = p.id;
            let active = s.analytics.profile_id == Some(pid);
            body = body.child(filter_menu_item(
                format!("analytics-profile-{pid}"),
                p.name.clone(),
                active,
                k,
                move |st: &mut AppState| {
                    st.analytics.filter_menu_open = false;
                    st.set_analytics_profile(Some(pid));
                },
            ));
        }
    }

    filter_menu_trigger(
        "analytics-filter-trigger",
        "analytics-filter-menu",
        "Filter analytics",
        is_filtered,
        s.analytics.filter_menu_open,
        196.0,
        k,
        layer,
        |st: &mut AppState| st.toggle_analytics_filter_menu(),
        |st: &mut AppState| st.analytics.filter_menu_open = false,
        body,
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
        ));

    let range_val = match s.analytics.time_range {
        AnalyticsTimeRange::Days7 => "7d",
        AnalyticsTimeRange::Days30 => "30d",
        AnalyticsTimeRange::Days90 => "90d",
        AnalyticsTimeRange::All => "all",
    };
    let range_opts = vec![
        SelectOption::new("7d", "7d"),
        SelectOption::new("30d", "30d"),
        SelectOption::new("90d", "90d"),
        SelectOption::new("all", "All"),
    ];
    let range_select = Select::options("analytics-range-select", range_opts)
        .label("Time range")
        .appearance(SelectAppearance::Inline)
        .control_size(ControlSize::Small)
        .placement(Placement::BottomEnd)
        .current(Some(range_val))
        .open_state(&s.analytics.range_select, |st: &mut AppState| {
            &mut st.analytics.range_select
        })
        .on_choose(|st: &mut AppState, id, _: &mut Tx| {
            let next = match id {
                "7d" => AnalyticsTimeRange::Days7,
                "30d" => AnalyticsTimeRange::Days30,
                "90d" => AnalyticsTimeRange::Days90,
                _ => AnalyticsTimeRange::All,
            };
            st.set_analytics_time_range(next);
        })
        .build(k, layer);

    let filter_btn = build_filter_menu(s, k, layer);

    let updated_label = match report {
        Some(r) => format!("{} {ANALYTICS_TZ_LABEL}", r.updated_hm_utc2),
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
        .child(range_select)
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
                sub_text("Applied".to_string()),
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
                "{} · {ANALYTICS_TZ_LABEL}",
                report.granularity.label()
            ))
            .variant(BadgeVariant::Subtle)
            .mono()
            .build(k),
        )
        .child(mode_toggle);

    let header = card_header(
        "Job volume trend",
        Some(format!("Posted date · {ANALYTICS_TZ_LABEL}")),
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
        Some(format!("Grouped in {ANALYTICS_TZ_LABEL}")),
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
        Some(if report.query.platform.is_none() {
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

fn two_up(left: El, right: El, compact: bool) -> El {
    if compact {
        col().w_full().min_w(0.0).gap(14.0).child(left).child(right)
    } else {
        row()
            .w_full()
            .min_w(0.0)
            .gap(14.0)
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
            .gap(14.0)
            .child(build_overview_kpis(r, compact, k));

        page = match s.analytics.tab {
            AnalyticsTab::Overview => page
                .child(build_volume_trend_panel(s, r, compact, k))
                .child(two_up(
                    build_platform_share_panel(r, k).h_full(),
                    build_posting_time_panel(s, r, k).h_full(),
                    compact,
                )),
            AnalyticsTab::Market => page
                .child(build_budget_panel(s, r, compact, k))
                .child(two_up(
                    build_categories_panel(s, r, k).h_full(),
                    build_skills_panel(s, r, k).h_full(),
                    compact,
                )),
            AnalyticsTab::Profiles => page.child(build_profiles_table_panel(s, r, k)),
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

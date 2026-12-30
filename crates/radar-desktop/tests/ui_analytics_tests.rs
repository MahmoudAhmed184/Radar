use chrono::{Duration, Utc};
use radar_core::{Platform, ThemeMode};
use radar_desktop::ui::state::{AppState, SidebarView};
use radar_desktop::ui::{poll, view};
use radar_storage::{AnalyticsQuery, AnalyticsScope, TrendMode, build_analytics_report_in_memory};
use rune::{Env, Runtime};

fn init_analytics_demo() -> AppState {
    let mut s = AppState::empty();
    s.seed_analytics_demo_data();
    s
}

fn tap(rt: &mut Runtime<AppState>, key: &str) {
    let (x, y) = rt
        .find(key)
        .unwrap_or_else(|| panic!("missing element with key '{key}'"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }
}

fn has_elem(rt: &Runtime<AppState>, key: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| !e.exiting && e.key.as_deref() == Some(key))
}

#[test]
fn analytics_navigation_sidebar_and_command_palette() {
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut state = AppState::empty();
    state.seed_demo_data();
    let mut rt = Runtime::new(state, view, (1280.0, 800.0), env);
    rt.poll = Some(poll);
    rt.frame(0.0);

    // Sidebar row opens Analytics on the Overview tab.
    tap(&mut rt, "nav-analytics");
    assert_eq!(rt.state.sidebar_view, SidebarView::Analytics);
    for panel_key in [
        "view-analytics",
        "analytics-filter-bar",
        "analytics-panel-kpis",
        "analytics-panel-trend",
        "analytics-panel-platform-share",
        "analytics-panel-posting-time",
    ] {
        assert!(has_elem(&rt, panel_key), "missing panel '{panel_key}'");
    }

    // Market tab renders Budget, Categories, and Skills panels.
    tap(&mut rt, "analytics-tab-market");
    for panel_key in [
        "analytics-panel-budget",
        "analytics-panel-categories",
        "analytics-panel-skills",
    ] {
        assert!(has_elem(&rt, panel_key), "missing panel '{panel_key}'");
    }

    // Profiles tab renders the sortable Filter profiles table.
    tap(&mut rt, "analytics-tab-profiles");
    assert!(has_elem(&rt, "analytics-panel-profiles"));

    // Applications tab renders real outcome, funnel, breakdowns, speed, and platform-scoped panels.
    tap(&mut rt, "analytics-tab-applications");
    for panel_key in [
        "analytics-apps-tab-body",
        "analytics-apps-panel-kpis",
        "analytics-apps-panel-outcomes",
        "analytics-apps-panel-funnel-quota",
        "analytics-apps-panel-breakdowns",
        "analytics-apps-panel-response-speed",
        "analytics-apps-panel-avg-offer",
        "analytics-apps-panel-kafiil-agreed",
        "analytics-apps-panel-mostaql-comms",
    ] {
        assert!(has_elem(&rt, panel_key), "missing panel '{panel_key}'");
    }

    // Command palette G A navigates to Analytics on the same Runtime.
    rt.update(|st, _| {
        st.sidebar_view = SidebarView::Inbox;
        st.cmd_palette_open = true;
    });
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }
    assert!(has_elem(&rt, "cmd-go-analytics"));
    tap(&mut rt, "cmd-go-analytics");
    assert_eq!(rt.state.sidebar_view, SidebarView::Analytics);
}

#[test]
fn analytics_platform_filter_independent_of_inbox_sources() {
    let mut state = init_analytics_demo();
    state.platform_filters = vec![Platform::Mostaql];
    state.toggle_analytics_platform(Platform::Nafezly);
    state.toggle_analytics_platform(Platform::Khamsat);

    assert_eq!(state.platform_filters, vec![Platform::Mostaql]);
    assert_eq!(
        state.analytics.platforms,
        vec![Platform::Nafezly, Platform::Khamsat]
    );

    state.platform_filters = vec![Platform::Kafiil, Platform::Mostaql];
    assert_eq!(
        state.analytics.platforms,
        vec![Platform::Nafezly, Platform::Khamsat]
    );
}

#[test]
fn analytics_resets_selected_profile_when_disabled_or_deleted() {
    let mut state = init_analytics_demo();
    state.toggle_analytics_profile(1);
    assert_eq!(state.analytics.profile_ids, vec![1]);

    // Disable profile 1 -> must drop from selected profiles.
    state.toggle_filter_enabled(1);
    assert!(state.analytics.profile_ids.is_empty());

    // Select profile 2, then delete it -> must drop from selected profiles.
    state.toggle_analytics_profile(2);
    assert_eq!(state.analytics.profile_ids, vec![2]);
    state.confirm_delete_filter = Some((2, "SQL & DB".to_string()));
    state.confirm_delete_filter_now();
    assert!(state.analytics.profile_ids.is_empty());
}

#[test]
fn analytics_trend_modes_empty_states_and_khamsat_skills_note() {
    let env = Env {
        system_dark: false,
        scale: 1.0,
    };

    // Empty state renders explicit empty panels for time range and USD budgets.
    let mut state = AppState::empty();
    state.theme_mode = ThemeMode::Light;
    state.open_analytics();
    let mut rt = Runtime::new(state, view, (1280.0, 800.0), env);
    rt.poll = Some(poll);
    rt.frame(0.0);
    assert!(has_elem(&rt, "analytics-trend-empty"));
    tap(&mut rt, "analytics-tab-market");
    assert!(has_elem(&rt, "analytics-budget-empty"));
    assert!(has_elem(&rt, "analytics-khamsat-skills-note"));

    // Populated state on the same Runtime: Khamsat note visible on Market tab for All and Khamsat, hidden for Mostaql.
    rt.update(|st, _| {
        *st = init_analytics_demo();
    });
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }
    tap(&mut rt, "analytics-tab-market");
    assert!(has_elem(&rt, "analytics-khamsat-skills-note"));

    // Select Khamsat via unified multi-select filter popover (stays open across clicks).
    assert!(!has_elem(&rt, "analytics-range-select"));
    tap(&mut rt, "analytics-filter-trigger");
    assert!(has_elem(&rt, "analytics-range-seg"));
    tap(&mut rt, "analytics-platform-khamsat");
    assert_eq!(rt.state.analytics.platforms, vec![Platform::Khamsat]);
    assert!(rt.state.analytics.filter_menu_open);
    assert!(has_elem(&rt, "analytics-khamsat-skills-note"));

    // Toggle Mostaql as well (multi-select), then unselect Khamsat -> Khamsat note hides.
    tap(&mut rt, "analytics-platform-mostaql");
    assert_eq!(
        rt.state.analytics.platforms,
        vec![Platform::Khamsat, Platform::Mostaql]
    );
    assert!(has_elem(&rt, "analytics-khamsat-skills-note"));
    tap(&mut rt, "analytics-platform-khamsat");
    assert_eq!(rt.state.analytics.platforms, vec![Platform::Mostaql]);
    assert!(!has_elem(&rt, "analytics-khamsat-skills-note"));

    // Clear all resets platforms, scope, range, and profiles.
    tap(&mut rt, "analytics-filter-clear");
    assert!(rt.state.analytics.platforms.is_empty());
    tap(&mut rt, "analytics-filter-trigger");

    // Switch to Overview for trend mode assertions.
    tap(&mut rt, "analytics-tab-overview");

    // Single-series trend mode when scope = Matched.
    tap(&mut rt, "analytics-filter-trigger");
    tap(&mut rt, "analytics-matched-only-toggle");
    assert_eq!(rt.state.analytics.scope, AnalyticsScope::Matched);
    assert!(has_elem(&rt, "analytics-trend-chart"));

    // Single-platform line in By platform mode.
    tap(&mut rt, "analytics-matched-only-toggle");
    tap(&mut rt, "analytics-platform-mostaql");
    tap(&mut rt, "analytics-filter-trigger");
    tap(&mut rt, "analytics-trend-by-platform");
    assert_eq!(rt.state.analytics.trend_mode, TrendMode::ByPlatform);
    assert!(has_elem(&rt, "analytics-trend-chart"));

    // Disabled profile remains pinned at the bottom even when sorting ascending by name.
    rt.state
        .sort_analytics_profiles("profile", rune_kit::SortDir::Ascending);
    assert!(!rt.state.analytics.sorted_profiles.last().unwrap().enabled);
}

#[test]
fn analytics_discards_stale_async_query_results() {
    let mut state = init_analytics_demo();
    state.analytics.generation_id = 5;
    let initial_updated = state.analytics.report.as_ref().unwrap().updated_hm.clone();

    let stale_now = Utc::now() - Duration::hours(5);
    let stale_report = build_analytics_report_in_memory(
        &state.jobs,
        &state.profiles,
        None,
        &AnalyticsQuery::new(stale_now),
    )
    .unwrap();
    let stale_hm = stale_report.updated_hm.clone();
    assert_ne!(initial_updated, stale_hm);

    // Inject stale generation 4 result -> must be discarded!
    *state.analytics.async_result.lock().unwrap() = Some((4, Ok(stale_report)));
    assert!(!state.drain_analytics_async_result());
    assert_eq!(
        state.analytics.report.as_ref().unwrap().updated_hm,
        initial_updated
    );

    // Inject matching generation 5 result -> must be applied!
    let fresh_now = Utc::now() - Duration::hours(3);
    let fresh_report = build_analytics_report_in_memory(
        &state.jobs,
        &state.profiles,
        None,
        &AnalyticsQuery::new(fresh_now),
    )
    .unwrap();
    let fresh_hm = fresh_report.updated_hm.clone();
    *state.analytics.async_result.lock().unwrap() = Some((5, Ok(fresh_report)));
    assert!(state.drain_analytics_async_result());
    assert_eq!(
        state.analytics.report.as_ref().unwrap().updated_hm,
        fresh_hm
    );
}

#[test]
fn analytics_applications_breakdowns_and_platform_limited_labels() {
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let state = init_analytics_demo();
    let mut rt = Runtime::new(state, view, (1280.0, 800.0), env);
    rt.poll = Some(poll);
    rt.frame(0.0);

    tap(&mut rt, "analytics-tab-applications");
    assert!(has_elem(&rt, "analytics-apps-panel-outcomes"));
    assert!(has_elem(&rt, "analytics-apps-avg-offer-chart"));
    assert!(has_elem(&rt, "analytics-apps-kafiil-price-chart"));
    assert!(has_elem(&rt, "analytics-apps-comms-chart"));

    // Walk every breakdown dimension pill; Rule shows the empty state.
    for dim in radar_storage::BreakdownDimension::ALL {
        rt.update(|st, _| st.set_analytics_breakdown_dimension(dim));
        for _ in 0..2 {
            rt.frame(1.0 / 60.0);
        }
    }
    assert!(has_elem(&rt, "analytics-apps-rule-pending"));
    assert!(has_elem(&rt, "analytics-apps-panel-breakdowns"));
    rt.update(|st, _| {
        st.set_analytics_breakdown_dimension(radar_storage::BreakdownDimension::Platform)
    });
    for _ in 0..2 {
        rt.frame(1.0 / 60.0);
    }

    // Test wide-mode equal card heights at 1600x900 (main-pane > 840pt).
    let rect_of = |rt: &Runtime<AppState>, key: &str| {
        rt.elements()
            .iter()
            .find(|e| !e.exiting && e.key.as_deref() == Some(key))
            .map(|e| e.rect)
            .unwrap_or_else(|| panic!("missing {key}"))
    };
    let assert_same_height = |rt: &Runtime<AppState>, a: &str, b: &str| {
        let ha = rect_of(rt, a)[3];
        let hb = rect_of(rt, b)[3];
        assert!(
            (ha - hb).abs() < 1.0,
            "height mismatch: {a}={ha:.1} vs {b}={hb:.1}"
        );
    };
    let mut wide_state = init_analytics_demo();
    wide_state.set_analytics_tab(radar_desktop::ui::state::AnalyticsTab::Applications);
    let mut wide_rt = Runtime::new(wide_state, view, (1600.0, 900.0), env);
    wide_rt.poll = Some(poll);
    for _ in 0..4 {
        wide_rt.frame(1.0 / 60.0);
    }
    assert_same_height(
        &wide_rt,
        "analytics-apps-panel-outcomes",
        "analytics-apps-panel-funnel-quota",
    );
    let outcomes_card = rect_of(&wide_rt, "analytics-apps-panel-outcomes");
    let outcomes_footer = rect_of(&wide_rt, "analytics-apps-outcomes-footer");
    let footer_gap =
        (outcomes_card[1] + outcomes_card[3]) - (outcomes_footer[1] + outcomes_footer[3]);
    assert!(
        (footer_gap - 20.0).abs() < 2.0,
        "outcomes footer not pinned to card padding: gap={footer_gap:.1}"
    );
    assert_same_height(
        &wide_rt,
        "analytics-apps-panel-kafiil-agreed",
        "analytics-apps-panel-mostaql-comms",
    );
    let comms_card = rect_of(&wide_rt, "analytics-apps-panel-mostaql-comms");
    let comms_chart = rect_of(&wide_rt, "analytics-apps-comms-events-chart");
    let comms_gap = (comms_card[1] + comms_card[3]) - (comms_chart[1] + comms_chart[3]);
    assert!(
        (comms_gap - 20.0).abs() < 2.0,
        "comms chart not pinned to card padding: gap={comms_gap:.1}"
    );

    // Empty Proposal outcomes beside populated Draft funnel & quota must match heights cleanly.
    wide_rt.update(|st, _| {
        st.sent_applications.clear();
        st.refresh_analytics();
    });
    for _ in 0..4 {
        wide_rt.frame(1.0 / 60.0);
    }
    assert!(has_elem(&wide_rt, "analytics-apps-outcomes-empty"));
    assert_same_height(
        &wide_rt,
        "analytics-apps-panel-outcomes",
        "analytics-apps-panel-funnel-quota",
    );
    let outcomes_card = rect_of(&wide_rt, "analytics-apps-panel-outcomes");
    let outcomes_empty = rect_of(&wide_rt, "analytics-apps-outcomes-empty");
    let empty_center_y = outcomes_empty[1] + outcomes_empty[3] * 0.5;
    let card_center_y = outcomes_card[1] + outcomes_card[3] * 0.5;
    assert!(
        empty_center_y > card_center_y - 10.0,
        "empty outcomes state stuck near top: empty={outcomes_empty:?}, card={outcomes_card:?}"
    );

    // Overview and Market two-up rows also match heights in wide mode.
    tap(&mut wide_rt, "analytics-tab-overview");
    assert_same_height(
        &wide_rt,
        "analytics-panel-platform-share",
        "analytics-panel-posting-time",
    );
    tap(&mut wide_rt, "analytics-tab-market");
    assert_same_height(
        &wide_rt,
        "analytics-panel-categories",
        "analytics-panel-skills",
    );

    // Khamsat excludes platform-limited metrics.
    tap(&mut rt, "analytics-filter-trigger");
    tap(&mut rt, "analytics-platform-khamsat");
    tap(&mut rt, "analytics-filter-trigger");
    assert!(has_elem(&rt, "analytics-apps-avg-offer-unsupported"));
    assert!(has_elem(&rt, "analytics-apps-kafiil-unsupported"));
    assert!(has_elem(&rt, "analytics-apps-comms-unsupported"));

    // Kafiil enables avg_offer and agreed price/duration, disables comms.
    tap(&mut rt, "analytics-filter-trigger");
    tap(&mut rt, "analytics-platform-khamsat");
    tap(&mut rt, "analytics-platform-kafiil");
    tap(&mut rt, "analytics-filter-trigger");
    assert!(has_elem(&rt, "analytics-apps-avg-offer-chart"));
    assert!(has_elem(&rt, "analytics-apps-kafiil-price-chart"));
    assert!(has_elem(&rt, "analytics-apps-comms-unsupported"));

    // Mostaql enables avg_offer and comms, disables Kafiil agreed.
    tap(&mut rt, "analytics-filter-trigger");
    tap(&mut rt, "analytics-platform-kafiil");
    tap(&mut rt, "analytics-platform-mostaql");
    tap(&mut rt, "analytics-filter-trigger");
    assert!(has_elem(&rt, "analytics-apps-avg-offer-chart"));
    assert!(has_elem(&rt, "analytics-apps-kafiil-unsupported"));
    assert!(has_elem(&rt, "analytics-apps-comms-chart"));

    // Compact stacked mode must keep cards non-overlapping with non-zero heights.
    let mut compact_state = init_analytics_demo();
    compact_state.sent_applications.clear();
    compact_state.set_analytics_tab(radar_desktop::ui::state::AnalyticsTab::Applications);
    let mut compact_rt = Runtime::new(compact_state, view, (920.0, 900.0), env);
    compact_rt.poll = Some(poll);
    for _ in 0..4 {
        compact_rt.frame(1.0 / 60.0);
    }
    let out_rect = rect_of(&compact_rt, "analytics-apps-panel-outcomes");
    let quota_rect = rect_of(&compact_rt, "analytics-apps-panel-funnel-quota");
    assert!(
        out_rect[3] >= 160.0,
        "empty outcomes collapsed in compact mode: {out_rect:?}"
    );
    assert!(
        quota_rect[1] >= out_rect[1] + out_rect[3] - 0.5,
        "stacked compact cards overlapped: outcomes={out_rect:?}, quota={quota_rect:?}"
    );
}

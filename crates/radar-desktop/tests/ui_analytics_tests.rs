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

    // Command palette G A navigates to Analytics.
    let mut cmd_state = AppState::empty();
    cmd_state.seed_demo_data();
    cmd_state.cmd_palette_open = true;
    let mut rt_cmd = Runtime::new(cmd_state, view, (1280.0, 800.0), env);
    rt_cmd.poll = Some(poll);
    for _ in 0..4 {
        rt_cmd.frame(1.0 / 60.0);
    }
    assert!(has_elem(&rt_cmd, "cmd-go-analytics"));
    tap(&mut rt_cmd, "cmd-go-analytics");
    assert_eq!(rt_cmd.state.sidebar_view, SidebarView::Analytics);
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
    let mut empty_state = AppState::empty();
    empty_state.theme_mode = ThemeMode::Light;
    empty_state.open_analytics();
    let mut rt_empty = Runtime::new(empty_state, view, (1280.0, 800.0), env);
    rt_empty.poll = Some(poll);
    rt_empty.frame(0.0);
    assert!(has_elem(&rt_empty, "analytics-trend-empty"));
    tap(&mut rt_empty, "analytics-tab-market");
    assert!(has_elem(&rt_empty, "analytics-budget-empty"));
    assert!(has_elem(&rt_empty, "analytics-khamsat-skills-note"));

    // Populated state: Khamsat note visible on Market tab for All and Khamsat, hidden for Mostaql.
    let state = init_analytics_demo();
    let mut rt = Runtime::new(state, view, (1280.0, 800.0), env);
    rt.poll = Some(poll);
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
    let initial_updated = state
        .analytics
        .report
        .as_ref()
        .unwrap()
        .updated_hm_utc2
        .clone();

    let stale_now = Utc::now() - Duration::hours(5);
    let stale_report = build_analytics_report_in_memory(
        &state.jobs,
        &state.profiles,
        &AnalyticsQuery::new(stale_now),
    )
    .unwrap();
    let stale_hm = stale_report.updated_hm_utc2.clone();
    assert_ne!(initial_updated, stale_hm);

    // Inject stale generation 4 result -> must be discarded!
    *state.analytics.async_result.lock().unwrap() = Some((4, Ok(stale_report)));
    assert!(!state.drain_analytics_async_result());
    assert_eq!(
        state.analytics.report.as_ref().unwrap().updated_hm_utc2,
        initial_updated
    );

    // Inject matching generation 5 result -> must be applied!
    let fresh_now = Utc::now() - Duration::hours(3);
    let fresh_report = build_analytics_report_in_memory(
        &state.jobs,
        &state.profiles,
        &AnalyticsQuery::new(fresh_now),
    )
    .unwrap();
    let fresh_hm = fresh_report.updated_hm_utc2.clone();
    *state.analytics.async_result.lock().unwrap() = Some((5, Ok(fresh_report)));
    assert!(state.drain_analytics_async_result());
    assert_eq!(
        state.analytics.report.as_ref().unwrap().updated_hm_utc2,
        fresh_hm
    );
}

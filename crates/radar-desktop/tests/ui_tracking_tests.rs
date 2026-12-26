use chrono::Utc;
use radar_core::{ProjectStatus, TrackStopReason, TrackingState};
use radar_desktop::ui::state::{AppState, SidebarView};
use radar_desktop::ui::{UI_ZOOM, view};
use rune::{Env, Runtime};

fn init_tracked_demo() -> AppState {
    let mut state = AppState::empty();
    state.seed_demo_data();
    state.sidebar_view = SidebarView::Tracked;
    state.ensure_valid_selection();
    state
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

#[test]
fn tracked_sidebar_button_metadata_history_and_stop_reasons() {
    let env = Env::default();
    let mut rt = Runtime::new(
        init_tracked_demo(),
        view,
        (1220.0 * UI_ZOOM, 760.0 * UI_ZOOM),
        env,
    );
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }

    assert_eq!(rt.state.unread_tracked_count(), 1);
    assert!(rt.find("nav-tracked").is_some());
    assert!(rt.find("tracked-unread-badge").is_some());
    assert!(rt.find("track-job-btn").is_some());
    assert!(rt.find("tracked-tab-active").is_some());
    assert!(rt.find("tracked-tab-stopped").is_some());
    assert!(rt.find("detail-client-meta").is_some());
    assert!(rt.find("tracked-change-history").is_some());
    assert!(rt.find("tracked-check-now-btn").is_some());
    let first_id = rt.state.selected_job_id.unwrap();
    let rail_key = format!("inbox-inspector-rail-{first_id}");
    let scroll_key = format!("inbox-detail-scroll-{first_id}");
    let rail = rt.presented(&rail_key).expect("inspector rail present").0;
    let scroll = rt.presented(&scroll_key).expect("detail scroll present").0;
    let hist = rt
        .presented("tracked-change-history")
        .expect("change history present")
        .0;
    assert!(
        hist[0] >= rail[0] - 1.0 && hist[0] + hist[2] <= rail[0] + rail[2] + 1.0,
        "change history should live inside right inspector rail: hist={hist:?} rail={rail:?}"
    );
    assert!(
        hist[0] >= scroll[0] + scroll[2] - 1.0,
        "change history must not live in main reading column: hist={hist:?} scroll={scroll:?}"
    );

    // Clicking Check now enters the 60s cooldown state.
    tap(&mut rt, "tracked-check-now-btn");
    assert!(
        rt.state
            .tracked_cooldown_secs(rt.state.selected_job().unwrap(), Utc::now())
            .is_some()
    );

    // Selecting the job clears its high-signal unread badge.
    rt.state.select_job(first_id);
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.unread_tracked_count(), 0);

    // Clicking the Track button in the reading pane top bar stops tracking and hides it.
    tap(&mut rt, "track-job-btn");
    rt.state.ensure_valid_selection();
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.active_tracked_count(), 0);
    assert!(rt.state.visible_jobs().is_empty());

    // Switching to Stopped tab reveals the stopped watch with its stop reason badge.
    tap(&mut rt, "tracked-tab-stopped");
    rt.state.ensure_valid_selection();
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.visible_jobs().len(), 1);
    assert!(rt.find(&format!("track-stop-reason-{first_id}")).is_some());
    let tracked = rt
        .state
        .tracked_for_job(rt.state.selected_job().unwrap())
        .unwrap();
    assert_eq!(tracked.tracking_state, TrackingState::Stopped);
    assert_eq!(tracked.stop_reason, Some(TrackStopReason::UserUntracked));
    assert_eq!(
        tracked.latest_snapshot.as_ref().unwrap().project_status,
        Some(ProjectStatus::Open)
    );
}

#[test]
fn tracked_top_bar_controls_fit_at_960x620_compact_layout() {
    let env = Env::default();
    let mut rt = Runtime::new(init_tracked_demo(), view, (960.0, 620.0), env);
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    for key in [
        "detail-top-bar",
        "track-job-btn",
        "refresh-detail-btn",
        "prefill-split",
        "prefill-btn",
        "prefill-split-divider",
        "prefill-menu-btn",
        "propose-btn",
        "open-in-browser",
    ] {
        assert!(rt.find(key).is_some(), "missing {key} at 960x620");
    }
}

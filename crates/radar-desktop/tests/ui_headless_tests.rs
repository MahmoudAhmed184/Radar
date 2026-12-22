use radar_desktop::ui::state::{ActiveView, AppState};
use radar_desktop::ui::view;
use radar_storage::JobListFilter;
use rune::{Env, Runtime};

fn init_demo() -> AppState {
    let mut s = AppState::empty();
    s.seed_demo_data();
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

#[test]
fn desktop_ui_navigates_three_views_triages_job_and_toggles_local_fallback() {
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(init_demo(), view, (1280.0, 800.0), env);
    rt.frame(0.0);

    // Default Inbox view shows seeded jobs and triages selected job to Saved.
    assert_eq!(rt.state.active_view, ActiveView::Inbox);
    assert_eq!(rt.state.unread_matched_count, 2);
    tap(&mut rt, "triage-saved");
    assert_eq!(rt.state.unread_matched_count, 1);

    tap(&mut rt, "tab-saved");
    assert_eq!(rt.state.inbox_filter, JobListFilter::Saved);

    // Filters view shows live dry-run preview count and allows creating a new profile.
    tap(&mut rt, "nav-filters");
    assert_eq!(rt.state.active_view, ActiveView::Filters);
    assert!(rt.state.dry_run.matched_count > 0);
    tap(&mut rt, "new-profile-btn");
    assert!(rt.state.selected_profile_id.is_none());

    // Settings & Health view toggles local fallback for Mostaql cleanly.
    tap(&mut rt, "nav-settings");
    assert_eq!(rt.state.active_view, ActiveView::Settings);
    tap(&mut rt, "fb-mostaql");
    let mostaql_fb = rt
        .state
        .local_fallbacks
        .iter()
        .find(|e| e.platform == radar_core::Platform::Mostaql)
        .unwrap();
    assert!(mostaql_fb.enabled);
}

use chrono::Utc;
use radar_core::{CommsAlertConfidence, ProjectStatus, TrackStopReason, TrackingState};
use radar_desktop::build_tracked_event_notification;
use radar_desktop::ui::state::{AppState, SidebarView};
use radar_desktop::ui::{UI_ZOOM, view};
use rune::{Env, Runtime};

fn all_text(rt: &Runtime<AppState>) -> String {
    let mut parts = Vec::new();
    for e in rt.elements() {
        if e.exiting {
            continue;
        }
        if let Some(t) = &e.text {
            parts.push(t.as_str().to_string());
        }
        if let Some(l) = &e.label {
            parts.push(l.as_str().to_string());
        }
    }
    parts.join(" ")
}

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

    // Ensure the button is scrolled into view inside the inspector rail regardless of OS font metrics.
    rt.update(move |_, tx| tx.scroll_to_y(&rail_key, 200.0));
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }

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

fn render_text(state: AppState) -> String {
    let mut rt = Runtime::new(
        state,
        view,
        (1220.0 * UI_ZOOM, 760.0 * UI_ZOOM),
        Env::default(),
    );
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    all_text(&rt)
}

#[test]
fn tracked_timeline_and_notifications_reflect_mostaql_comms_confidence() {
    let uncertain_state = init_tracked_demo();
    let first_job = uncertain_state.selected_job().unwrap().clone();
    let key = first_job.job.composite_key();
    let uncertain_ev = uncertain_state.tracked_events[&key][0].clone();
    assert_eq!(
        uncertain_ev.comms_alert_confidence(),
        Some(CommsAlertConfidence::Uncertain)
    );
    assert!(uncertain_ev.is_high_signal);

    // Demo Mostaql event has open = 1, in_progress = 2 -> timeline and notification include note.
    let rendered_uncertain = render_text(uncertain_state);
    assert!(
        rendered_uncertain
            .contains("Client has other active projects; chat may belong to another listing"),
        "expected uncertain note in timeline: {rendered_uncertain}"
    );
    let uncertain_note = format!(
        "{:?}",
        build_tracked_event_notification(&uncertain_ev, &first_job.job.title, true)
            .expect("uncertain CommsIncreased remains high-signal")
    );
    assert!(
        uncertain_note
            .contains("Client has other active projects; chat may belong to another listing"),
        "expected uncertain note in notification: {uncertain_note}"
    );

    // Switching to open = 1, in_progress = 0, Open removes the note in both timeline and notification.
    let mut confident_ev = uncertain_ev;
    confident_ev.snapshot.project_status = Some(ProjectStatus::Open);
    confident_ev.snapshot.project_status_raw = Some("مفتوح".into());
    confident_ev.snapshot.client_open_projects = Some(1);
    confident_ev.snapshot.client_in_progress_projects = Some(0);
    assert_eq!(
        confident_ev.comms_alert_confidence(),
        Some(CommsAlertConfidence::Confident)
    );
    let mut confident_state = init_tracked_demo();
    confident_state.tracked_events.get_mut(&key).unwrap()[0] = confident_ev.clone();
    let rendered_confident = render_text(confident_state);
    assert!(
        rendered_confident.contains("Ongoing comms: 0 to 2 · Offers: 10 to 14"),
        "expected plain summary in timeline: {rendered_confident}"
    );
    assert!(
        !rendered_confident.contains("chat may belong to another listing"),
        "unexpected uncertainty note in confident timeline: {rendered_confident}"
    );
    let confident_note = format!(
        "{:?}",
        build_tracked_event_notification(&confident_ev, &first_job.job.title, true)
            .expect("confident CommsIncreased remains high-signal")
    );
    assert!(
        confident_note.contains("Ongoing comms: 0 to 2 · Offers: 10 to 14"),
        "expected plain summary in notification: {confident_note}"
    );
    assert!(
        !confident_note.contains("chat may belong to another listing"),
        "unexpected uncertainty note in confident notification: {confident_note}"
    );

    // Missing counts also keep high-signal eligibility and surface the uncertainty note.
    let mut missing_ev = confident_ev;
    missing_ev.snapshot.client_open_projects = None;
    assert_eq!(
        missing_ev.comms_alert_confidence(),
        Some(CommsAlertConfidence::Uncertain)
    );
    let mut missing_state = init_tracked_demo();
    missing_state.tracked_events.get_mut(&key).unwrap()[0] = missing_ev.clone();
    let rendered_missing = render_text(missing_state);
    assert!(
        rendered_missing
            .contains("Client may have other active projects; chat may belong to another listing"),
        "expected missing-count note in timeline: {rendered_missing}"
    );
    let missing_note = format!(
        "{:?}",
        build_tracked_event_notification(&missing_ev, &first_job.job.title, true)
            .expect("missing-count CommsIncreased remains high-signal")
    );
    assert!(
        missing_note
            .contains("Client may have other active projects; chat may belong to another listing"),
        "expected missing-count note in notification: {missing_note}"
    );

    // Non-high-signal event still produces no notification.
    let mut silent_ev = missing_ev;
    silent_ev.is_high_signal = false;
    assert!(build_tracked_event_notification(&silent_ev, &first_job.job.title, true).is_none());
}

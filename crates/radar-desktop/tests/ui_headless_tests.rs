use chrono::{Duration as ChronoDuration, TimeZone, Utc};
use radar_core::{
    DesktopJob, JobSource, NotificationState, Platform, PlatformHealth, ScrapedJob, TriageStatus,
    parser_for,
};
use radar_desktop::ServerConnectionState;
use radar_desktop::ui::state::{ActiveView, AppState, STATUS_MESSAGE_TIMEOUT_SECS};
use radar_desktop::ui::{poll, view};
use radar_storage::JobListFilter;
use rune::{ClockChangeKind, Env, Runtime, TextEdit};
use std::time::{Duration, UNIX_EPOCH};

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

fn rect_of(rt: &Runtime<AppState>, key: &str) -> [f32; 4] {
    rt.presented(key)
        .unwrap_or_else(|| panic!("missing presented rect for key '{key}'"))
        .0
}

fn assert_close(label: &str, a: f32, b: f32) {
    assert!(
        (a - b).abs() <= 0.01,
        "{label} mismatch: left={a:.3}, right={b:.3} (diff={:.3})",
        (a - b).abs()
    );
}

fn assert_settings_top_cards_aligned(rt: &Runtime<AppState>, ctx: &str) {
    let q_head = rect_of(rt, "section-quiet-head");
    let r_head = rect_of(rt, "section-remote-head");
    assert_close(&format!("{ctx} head.y"), q_head[1], r_head[1]);
    assert_close(&format!("{ctx} head.h"), q_head[3], r_head[3]);
    assert_close(&format!("{ctx} head.h == 24"), q_head[3], 24.0);

    let q_card = rect_of(rt, "section-quiet-card");
    let r_card = rect_of(rt, "section-remote-card");
    assert!(
        r_card[0] > q_card[0],
        "{ctx} cards should sit side-by-side in one row: q={q_card:?}, r={r_card:?}"
    );
    assert_close(&format!("{ctx} card.y"), q_card[1], r_card[1]);
    assert_close(&format!("{ctx} card.w"), q_card[2], r_card[2]);
    assert_close(&format!("{ctx} card.h"), q_card[3], r_card[3]);

    let q_sep = rect_of(rt, "section-quiet-sep-0");
    let r_sep = rect_of(rt, "section-remote-sep-0");
    assert_close(&format!("{ctx} sep.y"), q_sep[1], r_sep[1]);

    let q_row = rect_of(rt, "quiet-window-row");
    let r_row = rect_of(rt, "server-window-row");
    assert_close(&format!("{ctx} window_row.y"), q_row[1], r_row[1]);
    assert_close(&format!("{ctx} window_row.h"), q_row[3], r_row[3]);

    let q_lbl = rect_of(rt, "quiet-window-label");
    let r_lbl = rect_of(rt, "server-window-label");
    assert_close(&format!("{ctx} window_label.y"), q_lbl[1], r_lbl[1]);
    assert_close(&format!("{ctx} window_label.h"), q_lbl[3], r_lbl[3]);

    let q_start = rect_of(rt, "quiet-start");
    let q_end = rect_of(rt, "quiet-end");
    let r_start = rect_of(rt, "server-start");
    let r_end = rect_of(rt, "server-end");
    for (name, r) in [
        ("quiet-end", q_end),
        ("server-start", r_start),
        ("server-end", r_end),
    ] {
        assert_close(&format!("{ctx} {name}.y vs quiet-start"), q_start[1], r[1]);
        assert_close(&format!("{ctx} {name}.h vs quiet-start"), q_start[3], r[3]);
    }

    let q_save = rect_of(rt, "quiet-save");
    let r_save = rect_of(rt, "server-schedule-save");
    assert_close(&format!("{ctx} bottom_btn.y"), q_save[1], r_save[1]);
    assert_close(&format!("{ctx} bottom_btn.h"), q_save[3], r_save[3]);

    assert!(
        q_save[0] + q_save[2] <= q_card[0] + q_card[2] + 0.01,
        "{ctx} quiet-save overflows quiet card: btn={q_save:?}, card={q_card:?}"
    );
    assert!(
        r_save[0] + r_save[2] <= r_card[0] + r_card[2] + 0.01,
        "{ctx} server-schedule-save overflows remote card: btn={r_save:?}, card={r_card:?}"
    );

    let settings_rect = rect_of(rt, "view-settings");
    let status_bar = rect_of(rt, "status-bar");
    assert!(
        settings_rect[1] + settings_rect[3] <= status_bar[1] + 0.01,
        "{ctx} view-settings overlaps status-bar: settings={settings_rect:?}, status={status_bar:?}"
    );
}

#[test]
fn settings_top_cards_share_grid_row_header_height_card_height_and_bottom_baseline() {
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    for size in [(1280.0, 800.0), (960.0, 620.0)] {
        let mut rt = Runtime::new(init_demo(), view, size, env);
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);
        tap(&mut rt, "nav-settings");
        for _ in 0..3 {
            rt.frame(1.0 / 60.0);
        }
        let tag = format!("{}x{} default", size.0, size.1);
        assert_settings_top_cards_aligned(&rt, &tag);

        tap(&mut rt, "server-pause-toggle");
        for _ in 0..3 {
            rt.frame(1.0 / 60.0);
        }
        let tag_paused = format!("{}x{} paused", size.0, size.1);
        assert_settings_top_cards_aligned(&rt, &tag_paused);
    }
}

fn is_within(
    all: &[rune::ElementInfo],
    parent_idx: usize,
    mut idx: usize,
    include_self: bool,
) -> bool {
    if include_self && idx == parent_idx {
        return true;
    }
    while let Some(up) = all[idx].parent {
        if up == parent_idx {
            return true;
        }
        idx = up;
    }
    false
}

fn child_rect(rt: &Runtime<AppState>, parent_key: &str, child_key: &str) -> [f32; 4] {
    let all = rt.elements();
    let p = all
        .iter()
        .position(|e| e.key.as_deref() == Some(parent_key) && !e.exiting)
        .unwrap_or_else(|| panic!("missing parent element '{parent_key}'"));
    let i = (0..all.len())
        .find(|&i| {
            !all[i].exiting
                && all[i].key.as_deref() == Some(child_key)
                && is_within(&all, p, i, false)
        })
        .unwrap_or_else(|| panic!("missing child '{child_key}' inside '{parent_key}'"));
    all[i].rect
}

#[test]
fn sidebar_trailing_indicators_align_on_one_vertical_axis() {
    const ROWS: [&str; 8] = [
        "nav-inbox",
        "nav-filters",
        "nav-settings",
        "plat-all",
        "plat-mostaql",
        "plat-khamsat",
        "plat-nafezly",
        "plat-kafiil",
    ];
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    for size in [(1280.0, 800.0), (960.0, 620.0)] {
        let mut rt = Runtime::new(init_demo(), view, size, env);
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);
        tap(&mut rt, "nav-settings");
        for _ in 0..3 {
            rt.frame(1.0 / 60.0);
        }

        let ctx = format!("{}x{}", size.0, size.1);
        let first_slot = child_rect(&rt, ROWS[0], "status");
        assert_close(&format!("{ctx} first slot.w"), first_slot[2], 20.0);
        let axis_x = first_slot[0] + first_slot[2] * 0.5;

        for row_key in ROWS {
            let row = rect_of(&rt, row_key);
            let slot = child_rect(&rt, row_key, "status");
            let mark = child_rect(&rt, row_key, "status-mark");

            assert_close(&format!("{ctx} {row_key} slot.x"), slot[0], first_slot[0]);
            assert_close(&format!("{ctx} {row_key} slot.w"), slot[2], 20.0);
            assert!(
                slot[0] + slot[2] <= row[0] + row[2] + 0.01,
                "{ctx} {row_key} slot overflows row: slot={slot:?}, row={row:?}"
            );

            let mark_cx = mark[0] + mark[2] * 0.5;
            let mark_cy = mark[1] + mark[3] * 0.5;
            let row_cy = row[1] + row[3] * 0.5;
            assert_close(&format!("{ctx} {row_key} status-mark.cx"), mark_cx, axis_x);
            assert_close(&format!("{ctx} {row_key} status-mark.cy"), mark_cy, row_cy);
            assert!(
                mark[0] >= slot[0] - 0.01 && mark[0] + mark[2] <= slot[0] + slot[2] + 0.01,
                "{ctx} {row_key} status-mark overflows slot: mark={mark:?}, slot={slot:?}"
            );
        }
    }
}

struct StubTransport;
impl radar_core::HttpTransport for StubTransport {
    fn get(
        &self,
        req: radar_core::HttpRequest,
    ) -> radar_core::BoxFuture<'_, Result<radar_core::HttpResponse, radar_core::TransportError>>
    {
        Box::pin(async move {
            Ok(radar_core::HttpResponse {
                status: 404,
                url: req.url,
                headers: std::collections::BTreeMap::new(),
                body: String::new(),
            })
        })
    }
}

struct StubSink;
impl radar_core::NotificationTraySink for StubSink {
    fn notify_job(&self, _: &radar_core::ScrapedJob, _: &[String]) {}
    fn notify_health_warning(&self, _: &radar_core::HealthWarning) {}
    fn set_unread_badge(&self, _: u32) {}
}

fn state_from_db(db_path: &std::path::Path, handle: tokio::runtime::Handle) -> AppState {
    let store = radar_storage::DesktopStore::open(db_path).unwrap();
    let engine = radar_desktop::DesktopEngine::new(
        store,
        std::sync::Arc::new(StubTransport),
        std::sync::Arc::new(radar_core::SystemClock),
        std::sync::Arc::new(StubSink),
    );
    let mut s = AppState::from_engine(engine, handle, true, false);
    s.seed_demo_data();
    // Re-sync sidebar from persisted store because seed_demo_data leaves sidebar untouched.
    s
}

fn assert_near(label: &str, a: f32, b: f32, tol: f32) {
    assert!(
        (a - b).abs() <= tol,
        "{label} mismatch: actual={a:.3}, expected={b:.3} (diff={:.3}, tol={tol})",
        (a - b).abs()
    );
}

#[test]
fn sidebar_collapses_to_zero_animates_reopens_and_persists_across_reload() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("desktop.db");
    let tokio_rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };

    // Session 1: starts open, animates smoothly to 0px, expands main-pane, persists collapsed=true.
    {
        let mut rt = Runtime::new(
            state_from_db(&db_path, tokio_rt.handle().clone()),
            view,
            (1280.0, 800.0),
            env,
        );
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);

        let sb = rect_of(&rt, "sidebar-pane");
        let main = rect_of(&rt, "main-pane");
        let toggle = rect_of(&rt, "sidebar-toggle");
        assert_near("open sidebar.w", sb[2], 216.0, 0.5);
        assert_near("open main.x", main[0], 216.0, 0.5);
        assert_near("open main.w", main[2], 1056.0, 0.5);
        assert_near("open toggle.x", toggle[0], 178.0, 0.5);
        assert_near("open toggle.y", toggle[1], 18.0, 0.5);
        assert_near("open toggle.w", toggle[2], 28.0, 0.5);
        assert_near("open toggle.h", toggle[3], 28.0, 0.5);

        let (tx, ty) = rt.find("sidebar-toggle").unwrap();
        rt.pointer_down(tx, ty);
        rt.pointer_up(tx, ty);
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }
        let mid_sb = rect_of(&rt, "sidebar-pane");
        assert!(
            mid_sb[2] > 1.0 && mid_sb[2] < 215.0,
            "sidebar should animate mid-collapse, got width={}",
            mid_sb[2]
        );

        for _ in 0..60 {
            rt.frame(1.0 / 60.0);
        }
        let closed_sb = rect_of(&rt, "sidebar-pane");
        let closed_main = rect_of(&rt, "main-pane");
        let closed_toggle = rect_of(&rt, "sidebar-toggle");
        assert!(
            closed_sb[2] <= 0.5,
            "sidebar should collapse to 0px, got {}",
            closed_sb[2]
        );
        assert_near("closed main.x", closed_main[0], 8.0, 0.5);
        assert_near("closed main.w", closed_main[2], 1264.0, 0.5);
        assert_near("closed toggle.x", closed_toggle[0], 18.0, 0.5);
        assert_near("closed toggle.y", closed_toggle[1], 18.0, 0.5);
        assert_near("closed toggle.w", closed_toggle[2], 28.0, 0.5);
        assert_near("closed toggle.h", closed_toggle[3], 28.0, 0.5);

        assert!(
            radar_storage::DesktopStore::open(&db_path)
                .unwrap()
                .get_sync_state()
                .unwrap()
                .sidebar_collapsed
        );
    }

    // Session 2: reload from SQLite restores collapsed state; clicking reopen restores 216px & persists false.
    {
        let mut rt = Runtime::new(
            state_from_db(&db_path, tokio_rt.handle().clone()),
            view,
            (1280.0, 800.0),
            env,
        );
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);

        assert!(!rt.state.sidebar.is_open());
        let sb = rect_of(&rt, "sidebar-pane");
        let main = rect_of(&rt, "main-pane");
        let toggle = rect_of(&rt, "sidebar-toggle");
        assert!(
            sb[2] <= 0.5,
            "reloaded sidebar should stay collapsed at 0px, got {}",
            sb[2]
        );
        assert_near("reloaded main.w", main[2], 1264.0, 0.5);
        assert_near("reloaded toggle.x", toggle[0], 18.0, 0.5);

        let (tx, ty) = rt.find("sidebar-toggle").unwrap();
        rt.pointer_down(tx, ty);
        rt.pointer_up(tx, ty);
        for _ in 0..60 {
            rt.frame(1.0 / 60.0);
        }
        assert!(rt.state.sidebar.is_open());
        let reopened_sb = rect_of(&rt, "sidebar-pane");
        let reopened_main = rect_of(&rt, "main-pane");
        assert_near("reopened sidebar.w", reopened_sb[2], 216.0, 0.5);
        assert_near("reopened main.w", reopened_main[2], 1056.0, 0.5);
        assert!(
            !radar_storage::DesktopStore::open(&db_path)
                .unwrap()
                .get_sync_state()
                .unwrap()
                .sidebar_collapsed
        );
    }
}

fn elem_of(rt: &Runtime<AppState>, key: &str) -> rune::ElementInfo {
    rt.elements()
        .into_iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("missing element with key '{key}'"))
}

fn has_elem(rt: &Runtime<AppState>, key: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| !e.exiting && e.key.as_deref() == Some(key))
}

fn has_elem_inside(rt: &Runtime<AppState>, parent_key: &str, child_key: &str) -> bool {
    let all = rt.elements();
    let Some(p) = all
        .iter()
        .position(|e| e.key.as_deref() == Some(parent_key) && !e.exiting)
    else {
        return false;
    };
    all.iter().enumerate().any(|(i, e)| {
        !e.exiting && e.key.as_deref() == Some(child_key) && is_within(&all, p, i, true)
    })
}

fn text_inside(rt: &Runtime<AppState>, parent_key: &str) -> String {
    let all = rt.elements();
    let p = all
        .iter()
        .position(|e| e.key.as_deref() == Some(parent_key) && !e.exiting)
        .unwrap_or_else(|| panic!("missing parent element '{parent_key}'"));
    let mut parts = Vec::new();
    for (i, e) in all.iter().enumerate() {
        if e.exiting || !is_within(&all, p, i, true) {
            continue;
        }
        if let Some(t) = &e.text {
            parts.push(t.as_str());
        }
        if let Some(l) = &e.label {
            parts.push(l.as_str());
        }
    }
    parts.join(" ")
}

fn render_settings(s: AppState) -> Runtime<AppState> {
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(s, view, (1280.0, 800.0), env);
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    rt
}

#[test]
fn settings_connection_badge_states_callout_and_invalid_url_rejection() {
    let mut rt = render_settings({
        let mut s = init_demo();
        s.active_view = ActiveView::Settings;
        s
    });

    // Connected state from demo seed.
    let badge = elem_of(&rt, "server-conn-badge");
    assert_eq!(badge.role, "status");
    assert_eq!(badge.label.as_deref(), Some("Connected"));
    assert!(
        elem_of(&rt, "sidebar-conn-status")
            .text
            .as_deref()
            .is_some_and(|t| t.contains("Live SSE"))
    );
    assert!(!elem_of(&rt, "server-url-save").disabled);

    // Invalid URL rejection surfaces alert callout and keeps status error.
    rt.state.server_url_input = TextEdit::new("ftp://bad.example");
    tap(&mut rt, "server-url-save");
    assert!(rt.state.server_url_error.is_some());
    assert_eq!(elem_of(&rt, "server-url-error-callout").role, "alert");
    assert!(rt.state.status_message.contains("http:// or https://"));

    // Connecting state shows subtle badge, disables Connect button, and keeps cards aligned.
    let mut connecting_state = init_demo();
    connecting_state.active_view = ActiveView::Settings;
    connecting_state.server_url_error = None;
    connecting_state.server_health = None;
    connecting_state.connection_state = ServerConnectionState::Connecting {
        url: "http://100.64.0.1:8787".into(),
    };
    let rt = render_settings(connecting_state);
    let connecting_badge = elem_of(&rt, "server-conn-badge");
    assert_eq!(connecting_badge.role, "status");
    assert_eq!(connecting_badge.label.as_deref(), Some("Connecting…"));
    assert!(elem_of(&rt, "server-url-save").disabled);
    assert!(
        elem_of(&rt, "sidebar-conn-status")
            .text
            .as_deref()
            .is_some_and(|t| t.contains("Connecting…"))
    );
    assert_settings_top_cards_aligned(&rt, "1280x800 connecting");

    // Error state shows Disconnected badge, alert callout with Retry button, and unreachable copy.
    let mut error_state = init_demo();
    error_state.active_view = ActiveView::Settings;
    error_state.server_health = None;
    error_state.connection_state = ServerConnectionState::Error {
        url: "http://100.64.0.1:8787".into(),
        message: "connection refused".into(),
    };
    let rt = render_settings(error_state);
    let err_badge = elem_of(&rt, "server-conn-badge");
    assert_eq!(err_badge.role, "status");
    assert_eq!(err_badge.label.as_deref(), Some("Disconnected"));
    assert_eq!(elem_of(&rt, "server-error-callout").role, "alert");
    assert!(has_elem(&rt, "server-retry-btn"));
    assert!(
        elem_of(&rt, "sidebar-conn-status")
            .text
            .as_deref()
            .is_some_and(|t| t.contains("Unreachable"))
    );
    let err_row = text_inside(&rt, "health-row-mostaql");
    assert!(err_row.contains("Unreachable"));
    assert!(!err_row.contains("Operating normally"));
    assert_settings_top_cards_aligned(&rt, "1280x800 error");

    // Disconnected state avoids claiming "Operating normally".
    let mut disc_state = init_demo();
    disc_state.active_view = ActiveView::Settings;
    disc_state.server_health = None;
    disc_state.connection_state = ServerConnectionState::Disconnected;
    let rt = render_settings(disc_state);
    assert_eq!(
        elem_of(&rt, "server-conn-badge").label.as_deref(),
        Some("Disconnected")
    );
    assert!(
        elem_of(&rt, "sidebar-conn-status")
            .text
            .as_deref()
            .is_some_and(|t| t.contains("Disconnected"))
    );
    let disc_row = text_inside(&rt, "health-row-mostaql");
    assert!(disc_row.contains("Not connected to a Radar server"));
    assert!(!disc_row.contains("Operating normally"));
}

#[test]
fn settings_idle_window_callout_and_accurate_idle_reasons() {
    let base_idle_state = |hour_utc: u32, global_paused: bool| {
        let mut s = init_demo();
        s.active_view = ActiveView::Settings;
        s.connection_state = ServerConnectionState::Connected {
            url: "http://127.0.0.1:8787".into(),
            sse_live: true,
        };
        let snap = s.server_health.as_mut().unwrap();
        snap.config.window_start_eet = "09:00".into();
        snap.config.window_end_eet = "21:00".into();
        snap.config.global_paused = global_paused;
        snap.config.enabled_platforms = vec![Platform::Mostaql, Platform::Kafiil];
        snap.server_time = Utc.with_ymd_and_hms(2026, 12, 23, hour_utc, 0, 0).unwrap();
        snap.platforms = Platform::ALL.into_iter().map(PlatformHealth::new).collect();
        for entry in &mut s.local_fallbacks {
            entry.enabled = entry.platform == Platform::Nafezly;
            entry.health = PlatformHealth::new(entry.platform);
        }
        s
    };

    // 01:00 UTC == 03:00 EET (outside 09:00–21:00 EET).
    let rt = render_settings(base_idle_state(1, false));
    assert_eq!(elem_of(&rt, "server-window-callout").role, "status");
    assert!(text_inside(&rt, "server-window-callout").contains("09:00–21:00 EET"));

    let mostaql_text = text_inside(&rt, "health-row-mostaql");
    let khamsat_text = text_inside(&rt, "health-row-khamsat");
    let nafezly_text = text_inside(&rt, "health-row-nafezly");
    assert!(mostaql_text.contains("Waiting for 09:00–21:00 EET window"));
    assert!(khamsat_text.contains("Disabled on server"));
    assert!(nafezly_text.contains("Queued — awaiting first local probe"));
    for txt in [&mostaql_text, &khamsat_text, &nafezly_text] {
        assert!(!txt.contains("Operating normally"));
    }

    // 10:00 UTC == 12:00 EET (inside 09:00–21:00 EET).
    let rt = render_settings(base_idle_state(10, false));
    assert!(!has_elem(&rt, "server-window-callout"));
    let queued_text = text_inside(&rt, "health-row-mostaql");
    assert!(queued_text.contains("Awaiting first probe"));
    assert!(!queued_text.contains("Operating normally"));

    // Global scraping paused state.
    let rt = render_settings(base_idle_state(10, true));
    assert!(text_inside(&rt, "health-row-mostaql").contains("Global scraping paused"));
}

#[test]
fn inbox_job_list_scrolls_inside_pane_with_full_row_visibility() {
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    for size in [(1280.0, 800.0), (960.0, 620.0)] {
        let mut s = init_demo();
        let template = s.jobs[0].clone();
        for idx in 10..34_i64 {
            let mut item = template.clone();
            item.id = idx;
            item.server_seq_id = Some(idx);
            item.job.external_id = format!("scroll-{idx}");
            item.job.title = format!("Job listing #{idx}: verify scrollable Rune Inbox pane");
            s.jobs.push(item);
        }
        let first_key = format!("job-row-{}", s.jobs.first().unwrap().id);
        let last_key = format!("job-row-{}", s.jobs.last().unwrap().id);
        let ctx = format!("{}x{}", size.0, size.1);

        let mut rt = Runtime::new(s, view, size, env);
        rt.set_system_scroll_bars(rune::ScrollBars::Always);
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }

        let tabs = elem_of(&rt, "inbox-tabs").rect;
        let content = elem_of(&rt, "workspace-content").rect;
        let viewport = elem_of(&rt, "inbox-list-scroll").rect;
        let list = elem_of(&rt, "inbox-list").rect;
        let divider = elem_of(&rt, "status-bar-divider").rect;
        let status_bar_el = elem_of(&rt, "status-bar");
        let status_bar = status_bar_el.rect;
        let first_initial = elem_of(&rt, &first_key).rect;
        let last_initial = elem_of(&rt, &last_key).rect;
        let expected_fill = rune_theme_opencode::kit(env.system_dark).c.layer_01;

        assert!(
            status_bar_el.fill.a >= 0.999,
            "{ctx} status-bar fill must be opaque: fill={:?}",
            status_bar_el.fill
        );
        assert_close(
            &format!("{ctx} status-bar fill.r"),
            status_bar_el.fill.r,
            expected_fill.r,
        );
        assert_close(
            &format!("{ctx} status-bar fill.g"),
            status_bar_el.fill.g,
            expected_fill.g,
        );
        assert_close(
            &format!("{ctx} status-bar fill.b"),
            status_bar_el.fill.b,
            expected_fill.b,
        );
        assert!(
            content[1] + content[3] <= divider[1] + 0.01,
            "{ctx} workspace-content overlaps status-bar-divider: content={content:?}, divider={divider:?}"
        );
        assert!(
            divider[1] + divider[3] <= status_bar[1] + 0.01,
            "{ctx} status-bar-divider overlaps status-bar: divider={divider:?}, status={status_bar:?}"
        );
        assert!(
            viewport[1] >= tabs[1] + tabs[3] - 0.5,
            "{ctx} inbox-list-scroll overlaps tabs: viewport={viewport:?}, tabs={tabs:?}"
        );
        assert!(
            viewport[1] + viewport[3] <= divider[1] + 0.01,
            "{ctx} inbox-list-scroll overlaps status-bar-divider: viewport={viewport:?}, divider={divider:?}"
        );
        assert!(
            list[3] > viewport[3],
            "{ctx} test list must overflow viewport: list={list:?}, viewport={viewport:?}"
        );
        assert!(
            first_initial[1] >= viewport[1] - 0.01
                && first_initial[1] + first_initial[3] <= viewport[1] + viewport[3] + 0.01,
            "{ctx} first row should be fully visible initially: row={first_initial:?}, viewport={viewport:?}"
        );
        assert!(
            last_initial[1] + last_initial[3] > viewport[1] + viewport[3],
            "{ctx} last row should start below viewport: row={last_initial:?}, viewport={viewport:?}"
        );

        let wx = viewport[0] + viewport[2] * 0.5;
        let wy = viewport[1] + viewport[3] * 0.5;
        rt.wheel(wx, wy, -160.0);
        for _ in 0..6 {
            rt.frame(1.0 / 60.0);
        }
        let first_after_step = elem_of(&rt, &first_key).rect;
        assert!(
            first_after_step[1] < first_initial[1] - 1.0,
            "{ctx} mouse wheel should scroll rows upward: before={first_initial:?}, after={first_after_step:?}"
        );
        assert_close(
            &format!("{ctx} tabs stay pinned on scroll"),
            elem_of(&rt, "inbox-tabs").rect[1],
            tabs[1],
        );
        assert_close(
            &format!("{ctx} status-bar stays pinned on scroll"),
            elem_of(&rt, "status-bar").rect[1],
            status_bar[1],
        );

        // Scroll all the way to the bottom and verify the last row is completely visible inside the pane.
        let scroll_dist = list[3];
        rt.wheel(wx, wy, -scroll_dist);
        for _ in 0..20 {
            rt.frame(1.0 / 60.0);
        }
        let last_bottom = elem_of(&rt, &last_key).rect;
        assert!(
            last_bottom[1] >= viewport[1] - 0.01
                && last_bottom[1] + last_bottom[3] <= viewport[1] + viewport[3] + 0.01,
            "{ctx} last row should be fully visible at scroll bottom: row={last_bottom:?}, viewport={viewport:?}"
        );
        assert!(
            last_bottom[1] + last_bottom[3] <= status_bar[1] - 0.5,
            "{ctx} last row must not be clipped by status-bar: row={last_bottom:?}, status={status_bar:?}"
        );
        assert!(
            has_elem_inside(&rt, "inbox-list-scroll-scroll-area", "scroll-bar"),
            "{ctx} ScrollBar track should mount for overflowing Inbox list"
        );

        // Scroll back to the top and verify the first row returns to full visibility.
        rt.wheel(wx, wy, scroll_dist);
        for _ in 0..20 {
            rt.frame(1.0 / 60.0);
        }
        let first_top = elem_of(&rt, &first_key).rect;
        assert_close(
            &format!("{ctx} first row returns to top"),
            first_top[1],
            first_initial[1],
        );
    }
}

#[test]
fn status_bar_is_opaque_in_light_and_dark_themes() {
    for dark in [true, false] {
        let env = Env {
            system_dark: dark,
            scale: 1.0,
        };
        let mut rt = Runtime::new(init_demo(), view, (1280.0, 800.0), env);
        rt.poll = Some(poll);
        for _ in 0..3 {
            rt.frame(1.0 / 60.0);
        }
        let bar = elem_of(&rt, "status-bar");
        let expected = rune_theme_opencode::kit(dark).c.layer_01;
        assert!(
            bar.fill.a >= 0.999,
            "dark={dark} status-bar must be opaque: {:?}",
            bar.fill
        );
        assert_close(&format!("dark={dark} fill.r"), bar.fill.r, expected.r);
        assert_close(&format!("dark={dark} fill.g"), bar.fill.g, expected.g);
        assert_close(&format!("dark={dark} fill.b"), bar.fill.b, expected.b);
    }
}

#[test]
fn status_bar_truncates_long_messages_without_pushing_meta_offscreen() {
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut s = init_demo();
    let long_msg = format!("Opened https://example.com/{}", "segment-".repeat(40));
    s.set_persistent_status(long_msg);
    let mut rt = Runtime::new(s, view, (960.0, 620.0), env);
    rt.poll = Some(poll);
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    let bar = elem_of(&rt, "status-bar").rect;
    let msg = elem_of(&rt, "status-bar-message").rect;
    let meta = elem_of(&rt, "status-bar-meta").rect;
    assert!(
        msg[0] + msg[2] <= meta[0] + 0.5,
        "long status message overlaps status-bar-meta: msg={msg:?}, meta={meta:?}"
    );
    assert!(
        meta[0] + meta[2] <= bar[0] + bar[2] + 0.5,
        "status-bar-meta pushed outside status-bar: meta={meta:?}, bar={bar:?}"
    );
}

#[test]
fn transient_status_message_auto_clears_and_resets_on_new_action() {
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(init_demo(), view, (1280.0, 800.0), env);
    rt.poll = Some(poll);
    rt.frame(0.0);

    let base_msg = rt.state.base_status_message.clone();
    assert_eq!(
        elem_of(&rt, "status-bar-message").text.as_deref(),
        Some(base_msg.as_str())
    );
    // Move to Settings (where Inbox's wall-clock timestamp wake is not armed) and verify no wake.
    tap(&mut rt, "nav-settings");
    assert_eq!(rt.wake_deadline(), None);

    // Toggle Mostaql to local fallback, then restore it to remote Azure server scraping.
    tap(&mut rt, "fb-mostaql");
    assert_eq!(
        elem_of(&rt, "status-bar-message").text.as_deref(),
        Some("Mostaql switched to local residential-IP scraping")
    );
    tap(&mut rt, "fb-mostaql");
    let restored_msg = "Mostaql restored to remote Azure server scraping";
    assert_eq!(rt.state.status_message, restored_msg);
    assert_eq!(
        elem_of(&rt, "status-bar-message").text.as_deref(),
        Some(restored_msg)
    );
    assert!(
        rt.wake_deadline().is_some(),
        "transient status message must arm a Rune wake deadline"
    );

    // Still visible just before the timeout elapses.
    rt.frame(STATUS_MESSAGE_TIMEOUT_SECS - 0.5);
    assert_eq!(
        elem_of(&rt, "status-bar-message").text.as_deref(),
        Some(restored_msg)
    );

    // Clears back to the persistent base status once the timeout elapses.
    rt.frame(0.6);
    assert_eq!(rt.state.status_message, base_msg);
    assert_eq!(
        elem_of(&rt, "status-bar-message").text.as_deref(),
        Some(base_msg.as_str())
    );
    assert_eq!(
        rt.wake_deadline(),
        None,
        "expired transient status message must leave no wake armed"
    );

    // A second action before expiry replaces the first wake so the new message gets a full timeout.
    tap(&mut rt, "fb-mostaql");
    assert_eq!(
        elem_of(&rt, "status-bar-message").text.as_deref(),
        Some("Mostaql switched to local residential-IP scraping")
    );
    rt.frame(STATUS_MESSAGE_TIMEOUT_SECS * 0.6);
    tap(&mut rt, "server-pause-toggle");
    assert_eq!(
        elem_of(&rt, "status-bar-message").text.as_deref(),
        Some("Paused remote server scraping")
    );
    // Past the first message's original expiry, the second message must still be visible.
    rt.frame(STATUS_MESSAGE_TIMEOUT_SECS * 0.6);
    assert_eq!(
        elem_of(&rt, "status-bar-message").text.as_deref(),
        Some("Paused remote server scraping")
    );
    // After the second message's remaining timeout, it clears back to base status.
    rt.frame(STATUS_MESSAGE_TIMEOUT_SECS * 0.5);
    assert_eq!(
        elem_of(&rt, "status-bar-message").text.as_deref(),
        Some(base_msg.as_str())
    );
    assert_eq!(rt.wake_deadline(), None);

    // Inbox triage messages also auto-clear.
    tap(&mut rt, "nav-inbox");
    tap(&mut rt, "triage-saved");
    assert_eq!(
        elem_of(&rt, "status-bar-message").text.as_deref(),
        Some("Marked job as Saved")
    );
    rt.frame(STATUS_MESSAGE_TIMEOUT_SECS + 0.1);
    assert_eq!(
        elem_of(&rt, "status-bar-message").text.as_deref(),
        Some(base_msg.as_str())
    );
    assert!(
        !rt.state.has_active_transient_status(),
        "expired transient status message must clear timer state"
    );
    // Leaving Inbox clears its timestamp wall-clock wake too, leaving zero wakes armed.
    tap(&mut rt, "nav-settings");
    assert_eq!(rt.wake_deadline(), None);
}

#[test]
fn inbox_job_detail_scrolls_inside_card_without_overlapping_footer() {
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let long_lines: Vec<String> = (0..40)
        .map(|i| {
            format!("المهمة رقم {i}: تصميم وتطوير واجهات احترافية للمنتج مع تسليم كامل الملفات.")
        })
        .collect();
    let long_desc = long_lines.join("\n");
    let last_line_key = format!("desc-ln-{}", long_lines.len() - 1);

    for size in [(1280.0, 800.0), (960.0, 620.0)] {
        let mut s = init_demo();
        let first_id = s.jobs[0].id;
        let second_id = s.jobs[1].id;
        s.jobs[0].job.description = long_desc.clone();
        s.jobs[1].job.description = long_desc.clone();
        s.selected_job_id = Some(first_id);
        let scroll_key = format!("inbox-detail-scroll-{first_id}");
        let area_key = format!("{scroll_key}-scroll-area");
        let ctx = format!("{}x{}", size.0, size.1);

        let mut rt = Runtime::new(s, view, size, env);
        rt.set_system_scroll_bars(rune::ScrollBars::Always);
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }

        let meta = elem_of(&rt, "inbox-meta-strip").rect;
        let tags = elem_of(&rt, "inbox-tags-row").rect;
        let card = elem_of(&rt, "inbox-detail-card").rect;
        let viewport = elem_of(&rt, &scroll_key).rect;
        let desc = elem_of(&rt, "inbox-detail-desc").rect;
        let footer = elem_of(&rt, "inbox-triage-footer").rect;
        let status_bar = elem_of(&rt, "status-bar").rect;
        let first_initial = elem_of(&rt, "desc-ln-0").rect;
        let last_initial = elem_of(&rt, &last_line_key).rect;

        assert!(
            card[1] >= tags[1] + tags[3] - 0.5,
            "{ctx} detail card overlaps tags row: card={card:?}, tags={tags:?}"
        );
        assert!(
            card[1] + card[3] <= footer[1] + 0.5,
            "{ctx} detail card overlaps triage footer: card={card:?}, footer={footer:?}"
        );
        assert!(
            footer[1] + footer[3] <= status_bar[1] + 0.5,
            "{ctx} triage footer overlaps status-bar: footer={footer:?}, status={status_bar:?}"
        );
        assert!(
            desc[3] > viewport[3],
            "{ctx} test description must overflow viewport: desc={desc:?}, viewport={viewport:?}"
        );
        assert!(
            first_initial[1] >= viewport[1] - 0.01
                && first_initial[1] + first_initial[3] <= viewport[1] + viewport[3] + 0.01,
            "{ctx} first line should be fully visible initially: line={first_initial:?}, viewport={viewport:?}"
        );
        assert!(
            last_initial[1] + last_initial[3] > viewport[1] + viewport[3],
            "{ctx} last line should start below viewport: line={last_initial:?}, viewport={viewport:?}"
        );

        let wx = viewport[0] + viewport[2] * 0.5;
        let wy = viewport[1] + viewport[3] * 0.5;
        rt.wheel(wx, wy, -180.0);
        for _ in 0..6 {
            rt.frame(1.0 / 60.0);
        }
        let first_after_step = elem_of(&rt, "desc-ln-0").rect;
        assert!(
            first_after_step[1] < first_initial[1] - 1.0,
            "{ctx} mouse wheel should scroll description upward: before={first_initial:?}, after={first_after_step:?}"
        );
        assert_close(
            &format!("{ctx} meta strip stays pinned on detail scroll"),
            elem_of(&rt, "inbox-meta-strip").rect[1],
            meta[1],
        );
        assert_close(
            &format!("{ctx} tags stay pinned on detail scroll"),
            elem_of(&rt, "inbox-tags-row").rect[1],
            tags[1],
        );
        assert_close(
            &format!("{ctx} triage footer stays pinned on detail scroll"),
            elem_of(&rt, "inbox-triage-footer").rect[1],
            footer[1],
        );
        assert_close(
            &format!("{ctx} status-bar stays pinned on detail scroll"),
            elem_of(&rt, "status-bar").rect[1],
            status_bar[1],
        );

        // Scroll to the bottom and verify the last description line sits cleanly inside the card.
        let scroll_dist = desc[3];
        rt.wheel(wx, wy, -scroll_dist);
        for _ in 0..20 {
            rt.frame(1.0 / 60.0);
        }
        let last_bottom = elem_of(&rt, &last_line_key).rect;
        assert!(
            last_bottom[1] >= viewport[1] - 0.01
                && last_bottom[1] + last_bottom[3] <= viewport[1] + viewport[3] + 0.01,
            "{ctx} last line should be fully visible at bottom: line={last_bottom:?}, viewport={viewport:?}"
        );
        assert!(
            last_bottom[1] + last_bottom[3] <= footer[1] - 0.5,
            "{ctx} last line must not bleed into triage footer: line={last_bottom:?}, footer={footer:?}"
        );
        assert!(
            has_elem_inside(&rt, &area_key, "scroll-bar"),
            "{ctx} ScrollBar track should mount inside detail scroll area '{area_key}'"
        );

        // Switching jobs resets the detail scroll viewport back to the top.
        tap(&mut rt, &format!("job-row-{second_id}"));
        let second_scroll = elem_of(&rt, &format!("inbox-detail-scroll-{second_id}")).rect;
        let second_first = elem_of(&rt, "desc-ln-0").rect;
        assert!(
            second_first[1] >= second_scroll[1] - 0.01
                && second_first[1] + second_first[3] <= second_scroll[1] + second_scroll[3] + 0.01,
            "{ctx} switching jobs should reset detail scroll to top: line={second_first:?}, viewport={second_scroll:?}"
        );
    }
}

#[test]
fn inbox_rows_format_live_timestamps_for_nafezly_and_mostaql_and_refresh_on_wall_wake() {
    let base = Utc.with_ymd_and_hms(2026, 12, 23, 15, 0, 0).unwrap();
    let base_wall = UNIX_EPOCH + Duration::from_secs(base.timestamp() as u64);

    // Build Nafezly job via real parser + ingest merge from a relative Arabic label.
    let nafezly_html = r#"<!doctype html><html lang="ar" dir="rtl"><body>
      <section class="project-box">
        <a class="text-truncate" href="/project/910-gmail">مطلوب إنشاء 1000 حساب جيميل</a>
        <span class="kufi">10 - 25 $</span>
        <span class="kufi">0 عروض</span>
        <span class="kufi">منذ 24 ثانية</span>
      </section>
    </body></html>"#;
    let nafezly_stub = parser_for(Platform::Nafezly)
        .parse_listing(nafezly_html)
        .into_iter()
        .next()
        .unwrap();
    let nafezly_job = ScrapedJob::merge(nafezly_stub, None, base);

    // Legacy Nafezly row already in SQLite without posted_at falls back to scraped_at.
    let legacy_nafezly = ScrapedJob {
        platform: Platform::Nafezly,
        external_id: "911".into(),
        title: "مشروع نفذلي قديم بدون طابع زمني".into(),
        description: String::new(),
        url: "https://nafezly.com/project/911".into(),
        budget_min: Some(25.0),
        budget_max: Some(50.0),
        currency: Some("USD".into()),
        category: None,
        skills: Vec::new(),
        offers_count: Some(2),
        posted_at: None,
        posted_raw: Some("منذ 24 ثانية".into()),
        scraped_at: base - ChronoDuration::seconds(10),
    };

    // Build Mostaql job via real parser + ingest merge from an absolute UTC datetime attribute.
    let mostaql_html = r#"<table><tr class="project-row"><td>
      <h2><a href="https://mostaql.com/project/912-inv">مستقل لانشاء برنامج ادارة مخزون</a></h2>
      <ul class="list-meta-items">
        <li><time datetime="2026-12-23 14:42:00">منذ 18 دقيقة</time></li>
        <li>4 عروض</li>
      </ul>
    </td></tr></table>"#;
    let mostaql_stub = parser_for(Platform::Mostaql)
        .parse_listing(mostaql_html)
        .into_iter()
        .next()
        .unwrap();
    let mostaql_job = ScrapedJob::merge(mostaql_stub, None, base);

    let mut state = AppState::empty();
    state.active_view = ActiveView::Inbox;
    state.jobs = vec![
        DesktopJob {
            id: 1,
            server_seq_id: Some(1),
            source: JobSource::Server,
            job: nafezly_job,
            triage_status: TriageStatus::Unread,
            is_matched: false,
            matched_profile_ids: Vec::new(),
            notification_state: NotificationState::NotMatched,
        },
        DesktopJob {
            id: 2,
            server_seq_id: Some(2),
            source: JobSource::Server,
            job: legacy_nafezly,
            triage_status: TriageStatus::Unread,
            is_matched: false,
            matched_profile_ids: Vec::new(),
            notification_state: NotificationState::NotMatched,
        },
        DesktopJob {
            id: 3,
            server_seq_id: Some(3),
            source: JobSource::Server,
            job: mostaql_job,
            triage_status: TriageStatus::Unread,
            is_matched: false,
            matched_profile_ids: Vec::new(),
            notification_state: NotificationState::NotMatched,
        },
    ];
    state.selected_job_id = Some(1);

    let mut rt = Runtime::new(
        state,
        view,
        (1280.0, 800.0),
        Env {
            system_dark: true,
            scale: 1.0,
        },
    );
    rt.set_wall_time(base_wall);
    rt.frame(0.0);

    // Initial labels render live relative times from stored UTC timestamps (never raw strings).
    let nafezly_txt = text_inside(&rt, "job-row-1");
    let legacy_txt = text_inside(&rt, "job-row-2");
    let mostaql_txt = text_inside(&rt, "job-row-3");
    assert!(nafezly_txt.contains("24s ago"), "got: {nafezly_txt}");
    assert!(!nafezly_txt.contains("منذ 24 ثانية"), "got: {nafezly_txt}");
    assert!(legacy_txt.contains("10s ago"), "got: {legacy_txt}");
    assert!(!legacy_txt.contains("منذ 24 ثانية"), "got: {legacy_txt}");
    assert!(mostaql_txt.contains("18 min ago"), "got: {mostaql_txt}");
    assert!(
        !mostaql_txt.contains("2026-12-23 14:42:00"),
        "got: {mostaql_txt}"
    );
    assert_eq!(rt.wake_deadline(), Some(1.0));

    // +1s advances second-level labels live.
    rt.frame(1.0);
    assert!(text_inside(&rt, "job-row-1").contains("25s ago"));
    assert!(text_inside(&rt, "job-row-2").contains("11s ago"));
    assert_eq!(rt.wake_deadline(), Some(2.0));

    // +35s (total +36s): Nafezly reaches 60s -> "1 min ago".
    rt.frame(35.0);
    assert!(text_inside(&rt, "job-row-1").contains("1 min ago"));
    assert!(text_inside(&rt, "job-row-2").contains("46s ago"));

    // +14s (total +50s): Legacy Nafezly reaches 60s -> next wake is Mostaql crossing 19 min at +60s
    // (no longer ticking every second).
    rt.frame(14.0);
    assert!(text_inside(&rt, "job-row-2").contains("1 min ago"));
    assert_eq!(rt.wake_deadline(), Some(60.0));

    // +10s (total +60s): Mostaql advances to "19 min ago"; next wake is Nafezly crossing 2 min at +96s.
    rt.frame(10.0);
    assert!(text_inside(&rt, "job-row-3").contains("19 min ago"));
    assert_eq!(rt.wake_deadline(), Some(96.0));

    // Forward wall-clock jump (sleep/wake or NTP) re-arms immediate wake and updates labels.
    rt.advance_wall_time(Duration::from_secs(3_600));
    rt.notify_clock_change(ClockChangeKind::SystemClockAdjusted);
    assert_eq!(rt.next_wake(), Some(Duration::ZERO));
    rt.frame(0.0);
    assert!(text_inside(&rt, "job-row-1").contains("1 hr ago"));
    assert!(text_inside(&rt, "job-row-2").contains("1 hr ago"));
    assert!(text_inside(&rt, "job-row-3").contains("1 hr ago"));

    // Leaving Inbox clears the view-owned wall-clock wake automatically.
    tap(&mut rt, "nav-settings");
    assert_eq!(rt.wake_deadline(), None);
}

#[test]
fn inbox_old_job_shows_date_without_arming_wall_wake() {
    let base = Utc.with_ymd_and_hms(2026, 12, 23, 15, 0, 0).unwrap();
    let base_wall = UNIX_EPOCH + Duration::from_secs(base.timestamp() as u64);

    let mut state = AppState::empty();
    state.active_view = ActiveView::Inbox;
    state.jobs = vec![DesktopJob {
        id: 1,
        server_seq_id: Some(1),
        source: JobSource::Server,
        job: ScrapedJob {
            platform: Platform::Mostaql,
            external_id: "500".into(),
            title: "مشروع قديم".into(),
            description: String::new(),
            url: "https://mostaql.com/project/500".into(),
            budget_min: Some(100.0),
            budget_max: Some(100.0),
            currency: Some("USD".into()),
            category: None,
            skills: Vec::new(),
            offers_count: Some(5),
            posted_at: Some(base - ChronoDuration::days(45)),
            posted_raw: Some("2026-11-08 15:00:00".into()),
            scraped_at: base - ChronoDuration::days(45),
        },
        triage_status: TriageStatus::Unread,
        is_matched: false,
        matched_profile_ids: Vec::new(),
        notification_state: NotificationState::NotMatched,
    }];

    let mut rt = Runtime::new(
        state,
        view,
        (1280.0, 800.0),
        Env {
            system_dark: true,
            scale: 1.0,
        },
    );
    rt.set_wall_time(base_wall);
    rt.frame(0.0);

    let txt = text_inside(&rt, "job-row-1");
    assert!(txt.contains("2026-11-08"), "got: {txt}");
    assert_eq!(rt.wake_deadline(), None);
}

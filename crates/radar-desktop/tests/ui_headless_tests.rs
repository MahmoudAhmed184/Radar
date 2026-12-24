use chrono::{Duration as ChronoDuration, TimeZone, Utc};
use radar_core::{
    DesktopJob, JobSource, NotificationState, Platform, PlatformHealth, ScrapedJob, ThemeMode,
    parser_for,
};
use radar_desktop::ServerConnectionState;
use radar_desktop::ui::state::{AppState, InboxTab, SettingsTab, SidebarView, TOAST_TIMEOUT_SECS};
use radar_desktop::ui::{poll, view};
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

fn rect_of(rt: &Runtime<AppState>, key: &str) -> [f32; 4] {
    rt.presented(key)
        .unwrap_or_else(|| panic!("missing presented rect for key '{key}'"))
        .0
}

fn assert_near(label: &str, a: f32, b: f32, tol: f32) {
    assert!(
        (a - b).abs() <= tol,
        "{label} mismatch: actual={a:.3}, expected={b:.3} (diff={:.3}, tol={tol})",
        (a - b).abs()
    );
}

#[test]
fn inbox_pills_auto_read_card_actions_undo_and_views() {
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(init_demo(), view, (1220.0, 760.0), env);
    rt.poll = Some(poll);
    rt.frame(0.0);

    // Default Inbox tab shows only matched jobs (3 of 4 demo jobs); job 2 is unread.
    assert_eq!(rt.state.sidebar_view, SidebarView::Inbox);
    assert_eq!(rt.state.inbox_tab, InboxTab::Inbox);
    assert_eq!(rt.state.unread_inbox_count, 1);
    assert!(has_elem(&rt, "job-row-1"));
    assert!(has_elem(&rt, "job-row-2"));
    assert!(has_elem(&rt, "job-row-3"));
    assert!(!has_elem(&rt, "job-row-4"));

    // Unread pill shows only job 2.
    tap(&mut rt, "tab-unread");
    assert!(has_elem(&rt, "job-row-2"));
    assert!(!has_elem(&rt, "job-row-1"));

    // All pill shows all 4 non-hidden jobs regardless of match/read state.
    tap(&mut rt, "tab-all");
    assert!(has_elem(&rt, "job-row-1"));
    assert!(has_elem(&rt, "job-row-2"));
    assert!(has_elem(&rt, "job-row-3"));
    assert!(has_elem(&rt, "job-row-4"));

    // Back to Inbox: clicking unread job 2 automatically marks it read and decrements badge.
    tap(&mut rt, "tab-inbox");
    tap(&mut rt, "job-row-2");
    assert_eq!(rt.state.selected_job_id, Some(2));
    assert_eq!(rt.state.unread_inbox_count, 0);
    assert!(!has_elem(&rt, "job-unread-dot-2"));

    // Card eye toggle marks job 2 unread again.
    tap(&mut rt, "job-read-2");
    assert_eq!(rt.state.unread_inbox_count, 1);

    // Detail header stays clean (only Open button, no duplicate action buttons inside detail-top-bar).
    assert!(has_elem_inside(&rt, "detail-top-bar", "open-in-browser"));
    assert!(!has_elem_inside(&rt, "detail-top-bar", "job-bookmark-2"));
    assert!(!has_elem_inside(&rt, "detail-top-bar", "job-proposal-2"));
    assert!(!has_elem_inside(&rt, "detail-top-bar", "job-trash-2"));

    // Bookmark & Proposal toggles update sidebar views.
    tap(&mut rt, "job-bookmark-1");
    tap(&mut rt, "job-proposal-1");
    assert_eq!(rt.state.bookmarked_count(), 2);
    assert_eq!(rt.state.proposals_count(), 1);

    tap(&mut rt, "nav-bookmarked");
    assert!(!has_elem(&rt, "inbox-pills"));
    assert!(has_elem(&rt, "job-row-1"));
    assert!(has_elem(&rt, "job-row-3"));

    tap(&mut rt, "nav-proposals");
    assert!(!has_elem(&rt, "inbox-pills"));
    assert!(has_elem(&rt, "job-row-1"));

    // Trash soft-hides job 1 and shows Undo toast; clicking Undo restores it.
    tap(&mut rt, "nav-inbox");
    tap(&mut rt, "job-trash-1");
    assert!(!has_elem(&rt, "job-row-1"));
    assert_eq!(rt.state.toasts.entries().len(), 1);
    let undo_id = rt.state.toasts.entries()[0].id;
    assert_eq!(rt.state.toasts.entries()[0].options.undo_job_id, Some(1));
    assert!(has_elem_inside(&rt, &format!("toast-{undo_id}"), "actions"));
    let (ux, uy) = rt
        .elements()
        .into_iter()
        .find(|e| !e.exiting && e.label.as_deref() == Some("Undo"))
        .map(|e| (e.rect[0] + e.rect[2] * 0.5, e.rect[1] + e.rect[3] * 0.5))
        .expect("Undo toast button should be mounted");
    rt.pointer_down(ux, uy);
    rt.pointer_up(ux, uy);
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }
    assert!(has_elem(&rt, "job-row-1"));
}

#[test]
fn collapsible_filters_menu_disable_edit_and_delete_alert_confirm() {
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(init_demo(), view, (1220.0, 760.0), env);
    rt.poll = Some(poll);
    rt.frame(0.0);

    // Filters start expanded with both seeded profiles.
    assert!(has_elem(&rt, "filter-row-1"));
    assert!(has_elem(&rt, "filter-row-2"));

    // Open Filter 1's ⋯ menu and disable it.
    tap(&mut rt, "filter-more-1");
    assert_eq!(rt.state.filter_menu_id, Some(1));
    assert!(has_elem(&rt, "fm-toggle-1"));
    assert!(has_elem(&rt, "fm-edit-1"));
    assert!(has_elem(&rt, "fm-delete-1"));
    tap(&mut rt, "fm-toggle-1");
    assert!(!rt.state.profiles[0].enabled);

    // Open Filter 1's ⋯ menu -> Edit opens modal form (NO Delete button inside form!).
    tap(&mut rt, "filter-more-1");
    tap(&mut rt, "fm-edit-1");
    assert!(rt.state.filter_form_open);
    assert!(has_elem(&rt, "ff-save-btn"));
    assert!(has_elem(&rt, "ff-cancel-btn"));
    assert!(has_elem(&rt, "ff-match-indicator"));
    assert!(!has_elem(&rt, "fp-delete-btn"));
    assert!(!has_elem(&rt, "ff-delete-btn"));
    tap(&mut rt, "ff-cancel-btn");
    assert!(!rt.state.filter_form_open);

    // Open Filter 1's ⋯ menu -> Delete opens Dialog::alert confirmation.
    tap(&mut rt, "filter-more-1");
    tap(&mut rt, "fm-delete-1");
    assert!(rt.state.confirm_delete_filter.is_some());
    assert_eq!(
        elem_of(&rt, "confirm-delete-filter-dialog").role,
        "alertdialog"
    );
    tap(&mut rt, "confirm-delete-ok");
    assert!(rt.state.confirm_delete_filter.is_none());
    assert!(!rt.state.profiles.iter().any(|p| p.id == 1));

    // '+' button opens a blank New Filter Profile dialog.
    tap(&mut rt, "btn-new-filter");
    assert!(rt.state.filter_form_open);
    assert_eq!(rt.state.draft.id, 0);
}

#[test]
fn settings_modal_theme_modes_server_errors_and_local_fallback() {
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(init_demo(), view, (1220.0, 760.0), env);
    rt.poll = Some(poll);
    rt.frame(0.0);

    tap(&mut rt, "btn-settings");
    assert!(rt.state.settings_open);
    assert_eq!(rt.state.settings_tab, SettingsTab::Appearance);
    assert_eq!(rt.state.theme_mode, ThemeMode::Auto);

    // Switch theme via native pill SegmentedControl.
    tap(&mut rt, "theme-light");
    assert_eq!(rt.state.theme_mode, ThemeMode::Light);
    tap(&mut rt, "theme-dark");
    assert_eq!(rt.state.theme_mode, ThemeMode::Dark);
    tap(&mut rt, "theme-auto");
    assert_eq!(rt.state.theme_mode, ThemeMode::Auto);

    // Notifications tab has quiet hours controls.
    tap(&mut rt, "settings-tab-notifications");
    assert!(has_elem(&rt, "quiet-toggle"));
    assert!(has_elem(&rt, "quiet-start"));
    assert!(has_elem(&rt, "quiet-end"));

    // Server & Sync tab rejects invalid URL with inline alert callout.
    tap(&mut rt, "settings-tab-server");
    rt.state.server_url_input = TextEdit::new("ftp://bad.example");
    tap(&mut rt, "server-url-save");
    assert!(rt.state.server_url_error.is_some());
    assert_eq!(elem_of(&rt, "server-url-error-callout").role, "alert");

    // Sources tab toggles local fallback cleanly.
    tap(&mut rt, "settings-tab-sources");
    tap(&mut rt, "fb-mostaql");
    assert!(
        rt.state
            .local_fallbacks
            .iter()
            .find(|e| e.platform == Platform::Mostaql)
            .unwrap()
            .enabled
    );

    // Storage tab avoids dumping internal dev table names.
    tap(&mut rt, "settings-tab-storage");
    let storage_txt = text_inside(&rt, "settings-modal-body");
    assert!(storage_txt.contains("SQLite WAL"));
    assert!(storage_txt.contains("KWallet"));
    assert!(!storage_txt.contains("past_proposals"));
    assert!(!storage_txt.contains("system_prompts"));

    // Close button dismisses Settings modal.
    tap(&mut rt, "settings-close-btn");
    assert!(!rt.state.settings_open);

    // Error state shows Retry callout in Server & Sync tab.
    let mut err_state = init_demo();
    err_state.server_url_error = None;
    err_state.server_health = None;
    err_state.connection_state = ServerConnectionState::Error {
        url: "http://100.64.0.1:8787".into(),
        message: "connection refused".into(),
    };
    err_state.open_settings(SettingsTab::Server);
    let mut rt_err = Runtime::new(err_state, view, (1220.0, 760.0), env);
    for _ in 0..3 {
        rt_err.frame(1.0 / 60.0);
    }
    assert_eq!(elem_of(&rt_err, "server-error-callout").role, "alert");
    assert!(has_elem(&rt_err, "server-retry-btn"));
}

#[test]
fn toast_auto_dismisses_after_timeout() {
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(init_demo(), view, (1220.0, 760.0), env);
    rt.poll = Some(poll);
    rt.frame(0.0);

    tap(&mut rt, "job-bookmark-1");
    assert_eq!(rt.state.toasts.entries().len(), 1);
    rt.frame(TOAST_TIMEOUT_SECS - 0.5);
    assert_eq!(rt.state.toasts.entries().len(), 1);
    rt.frame(0.7);
    assert!(rt.state.toasts.entries().is_empty());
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
    fn notify_job(&self, _: &radar_core::ScrapedJob, _: &[String]) -> Result<(), String> {
        Ok(())
    }
    fn notify_job_summary(&self, _: Platform, _: usize) -> Result<(), String> {
        Ok(())
    }
    fn notify_health_warning(&self, _: &radar_core::HealthWarning) -> Result<(), String> {
        Ok(())
    }
    fn notify_test(&self) -> Result<(), String> {
        Ok(())
    }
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
    let mut s = AppState::from_engine(engine, handle, true);
    s.seed_demo_data();
    s
}

#[test]
fn sidebar_collapses_and_persists_across_reload() {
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

    {
        let mut rt = Runtime::new(
            state_from_db(&db_path, tokio_rt.handle().clone()),
            view,
            (1220.0, 760.0),
            env,
        );
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);
        assert_near(
            "open sidebar.w",
            rect_of(&rt, "sidebar-pane")[2],
            204.0,
            0.5,
        );

        tap(&mut rt, "sidebar-toggle");
        for _ in 0..60 {
            rt.frame(1.0 / 60.0);
        }
        assert!(rect_of(&rt, "sidebar-pane")[2] <= 0.5);
        assert!(
            radar_storage::DesktopStore::open(&db_path)
                .unwrap()
                .get_sync_state()
                .unwrap()
                .sidebar_collapsed
        );
    }

    {
        let mut rt = Runtime::new(
            state_from_db(&db_path, tokio_rt.handle().clone()),
            view,
            (1220.0, 760.0),
            env,
        );
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);
        assert!(!rt.state.sidebar.is_open());
        assert!(rect_of(&rt, "sidebar-pane")[2] <= 0.5);

        tap(&mut rt, "sidebar-toggle");
        for _ in 0..60 {
            rt.frame(1.0 / 60.0);
        }
        assert!(rt.state.sidebar.is_open());
        assert_near(
            "reopened sidebar.w",
            rect_of(&rt, "sidebar-pane")[2],
            204.0,
            0.5,
        );
    }
}

#[test]
fn inbox_rows_format_live_timestamps_for_nafezly_and_mostaql_and_refresh_on_wall_wake() {
    let base = Utc.with_ymd_and_hms(2026, 12, 23, 15, 0, 0).unwrap();
    let base_wall = UNIX_EPOCH + Duration::from_secs(base.timestamp() as u64);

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
    state.jobs = vec![
        DesktopJob {
            id: 1,
            server_seq_id: Some(1),
            source: JobSource::Server,
            job: nafezly_job,
            is_read: false,
            is_bookmarked: false,
            is_applied: false,
            is_hidden: false,
            is_matched: true,
            matched_profile_ids: Vec::new(),
            notification_state: NotificationState::NotMatched,
        },
        DesktopJob {
            id: 2,
            server_seq_id: Some(2),
            source: JobSource::Server,
            job: legacy_nafezly,
            is_read: false,
            is_bookmarked: false,
            is_applied: false,
            is_hidden: false,
            is_matched: true,
            matched_profile_ids: Vec::new(),
            notification_state: NotificationState::NotMatched,
        },
        DesktopJob {
            id: 3,
            server_seq_id: Some(3),
            source: JobSource::Server,
            job: mostaql_job,
            is_read: false,
            is_bookmarked: false,
            is_applied: false,
            is_hidden: false,
            is_matched: true,
            matched_profile_ids: Vec::new(),
            notification_state: NotificationState::NotMatched,
        },
    ];
    state.selected_job_id = Some(1);

    let mut rt = Runtime::new(
        state,
        view,
        (1220.0, 760.0),
        Env {
            system_dark: true,
            scale: 1.0,
        },
    );
    rt.set_wall_time(base_wall);
    rt.frame(0.0);

    let nafezly_txt = text_inside(&rt, "job-row-1");
    let legacy_txt = text_inside(&rt, "job-row-2");
    let mostaql_txt = text_inside(&rt, "job-row-3");
    assert!(nafezly_txt.contains("24s ago"), "got: {nafezly_txt}");
    assert!(legacy_txt.contains("10s ago"), "got: {legacy_txt}");
    assert!(mostaql_txt.contains("18 min ago"), "got: {mostaql_txt}");
    assert_eq!(rt.wake_deadline(), Some(1.0));

    rt.frame(1.0);
    assert!(text_inside(&rt, "job-row-1").contains("25s ago"));
    assert!(text_inside(&rt, "job-row-2").contains("11s ago"));

    rt.advance_wall_time(Duration::from_secs(3_600));
    rt.notify_clock_change(ClockChangeKind::SystemClockAdjusted);
    assert_eq!(rt.next_wake(), Some(Duration::ZERO));
    rt.frame(0.0);
    assert!(text_inside(&rt, "job-row-1").contains("1 hr ago"));
    assert!(text_inside(&rt, "job-row-2").contains("1 hr ago"));
    assert!(text_inside(&rt, "job-row-3").contains("1 hr ago"));
}

#[test]
fn settings_sources_idle_window_callout_and_accurate_status() {
    let base_idle_state = |hour_utc: u32, global_paused: bool| {
        let mut s = init_demo();
        s.open_settings(SettingsTab::Server);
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
        s
    };

    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(base_idle_state(1, false), view, (1220.0, 760.0), env);
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(elem_of(&rt, "server-window-callout").role, "status");
    assert!(text_inside(&rt, "server-window-callout").contains("09:00–21:00 EET"));

    let mut rt = Runtime::new(base_idle_state(10, false), view, (1220.0, 760.0), env);
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    assert!(!has_elem(&rt, "server-window-callout"));
}

#[test]
fn sidebar_right_axis_alignment_search_spacing_and_dialog_sizing() {
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(init_demo(), view, (1280.0, 800.0), env);
    rt.poll = Some(poll);
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);

    // Search bar -> pills gap is at least 12px.
    let search_rect = rect_of(&rt, "job-search-input");
    let pills_rect = rect_of(&rt, "inbox-pills");
    let gap = pills_rect[1] - (search_rect[1] + search_rect[3]);
    assert!(
        gap >= 12.0,
        "expected >=12px gap under search bar, got {gap:.2}px"
    );

    // Trailing +, filter ⋯, primary nav counts, and source health dots share one exact vertical axis.
    let center_x = |r: [f32; 4]| r[0] + r[2] * 0.5;
    let right_x = |r: [f32; 4]| r[0] + r[2];
    let add_btn = rect_of(&rt, "btn-new-filter");
    let dots1 = rect_of(&rt, "filter-more-1");
    let dots2 = rect_of(&rt, "filter-more-2");
    assert_near(
        "filter-more-1 center_x",
        center_x(dots1),
        center_x(add_btn),
        0.5,
    );
    assert_near(
        "filter-more-1 right_x",
        right_x(dots1),
        right_x(add_btn),
        0.5,
    );
    assert_near(
        "filter-more-2 center_x",
        center_x(dots2),
        center_x(add_btn),
        0.5,
    );
    assert_near(
        "filter-more-2 right_x",
        right_x(dots2),
        right_x(add_btn),
        0.5,
    );

    let all = rt.elements();
    for row_key in [
        "nav-inbox",
        "nav-bookmarked",
        "nav-proposals",
        "plat-mostaql",
        "plat-khamsat",
        "plat-nafezly",
        "plat-kafiil",
    ] {
        let p_idx = all
            .iter()
            .position(|e| !e.exiting && e.key.as_deref() == Some(row_key))
            .unwrap_or_else(|| panic!("missing {row_key}"));
        let status_el = all
            .iter()
            .enumerate()
            .find(|(i, e)| {
                !e.exiting
                    && e.key.as_deref() == Some("status")
                    && is_within(&all, p_idx, *i, false)
            })
            .map(|(_, e)| e)
            .unwrap_or_else(|| panic!("missing status slot in {row_key}"));
        assert_near(
            &format!("{row_key} status center_x"),
            center_x(status_el.rect),
            center_x(add_btn),
            0.5,
        );
        assert_near(
            &format!("{row_key} status right_x"),
            right_x(status_el.rect),
            right_x(add_btn),
            0.5,
        );
    }

    // Settings and Filter Profile dialogs fit comfortably at 960x620 without clipping.
    let mut s_settings = init_demo();
    s_settings.open_settings(SettingsTab::Appearance);
    let mut rt_settings = Runtime::new(s_settings, view, (960.0, 620.0), env);
    rt_settings.frame(0.0);
    let sd = rect_of(&rt_settings, "settings-dialog");
    assert_near("settings width", sd[2], 780.0, 1.0);
    assert_near("settings height", sd[3], 540.0, 1.0);
    assert!(sd[0] >= 16.0 && sd[0] + sd[2] <= 944.5);
    assert!(sd[1] >= 16.0 && sd[1] + sd[3] <= 604.5);

    let mut s_filter = init_demo();
    s_filter.open_edit_filter(1);
    let mut rt_filter = Runtime::new(s_filter, view, (960.0, 620.0), env);
    rt_filter.frame(0.0);
    let fd = rect_of(&rt_filter, "filter-form-dialog");
    assert_near("filter-form width", fd[2], 660.0, 1.0);
    assert!(fd[0] >= 16.0 && fd[0] + fd[2] <= 944.5);
    assert!(fd[1] >= 16.0 && fd[1] + fd[3] <= 604.5);
}

#[test]
fn zero_active_filters_shows_all_jobs_and_unread_and_updates_tray_badge() {
    use std::sync::{Arc, Mutex};
    struct BadgeSink(Arc<Mutex<Vec<u32>>>);
    impl radar_core::NotificationTraySink for BadgeSink {
        fn notify_job(&self, _: &ScrapedJob, _: &[String]) -> Result<(), String> {
            Ok(())
        }
        fn notify_job_summary(&self, _: Platform, _: usize) -> Result<(), String> {
            Ok(())
        }
        fn notify_health_warning(&self, _: &radar_core::HealthWarning) -> Result<(), String> {
            Ok(())
        }
        fn notify_test(&self) -> Result<(), String> {
            Ok(())
        }
        fn set_unread_badge(&self, c: u32) {
            self.0.lock().unwrap().push(c);
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("desktop.db");
    let tokio_rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let badges = Arc::new(Mutex::new(Vec::new()));
    let store = radar_storage::DesktopStore::open(&db_path).unwrap();
    let engine = radar_desktop::DesktopEngine::new(
        store.clone(),
        Arc::new(StubTransport),
        Arc::new(radar_core::SystemClock),
        Arc::new(BadgeSink(Arc::clone(&badges))),
    );

    // Seed 2 unread jobs with NO filter profiles in DB.
    let now = Utc::now();
    for (id, title) in [("101", "Rust backend"), ("102", "Arabic copywriting")] {
        store
            .insert_incoming_job(
                &ScrapedJob {
                    platform: Platform::Mostaql,
                    external_id: id.into(),
                    title: title.into(),
                    description: String::new(),
                    url: format!("https://mostaql.com/project/{id}"),
                    budget_min: Some(100.0),
                    budget_max: Some(200.0),
                    currency: Some("USD".into()),
                    category: None,
                    skills: Vec::new(),
                    offers_count: Some(1),
                    posted_at: Some(now),
                    posted_raw: None,
                    scraped_at: now,
                },
                JobSource::Server,
                None,
                &[],
                NotificationState::NotMatched,
            )
            .unwrap();
    }

    let s = AppState::from_engine(engine.clone(), tokio_rt.handle().clone(), true);
    let mut rt = Runtime::new(
        s,
        view,
        (1280.0, 800.0),
        Env {
            system_dark: true,
            scale: 1.0,
        },
    );
    rt.poll = Some(poll);
    rt.frame(0.0);

    // Zero active filters -> Inbox & Unread show BOTH unread jobs and badge is 2.
    assert_eq!(rt.state.visible_jobs().len(), 2);
    assert_eq!(rt.state.unread_inbox_count, 2);
    tap(&mut rt, "tab-unread");
    assert_eq!(rt.state.visible_jobs().len(), 2);

    // Create an active filter matching only "Rust" -> existing jobs re-evaluate, Unread & badge drop to 1!
    rt.state.open_new_filter();
    rt.state.draft.name = TextEdit::new("Rust");
    rt.state.draft.include_keywords = TextEdit::new("rust");
    rt.state.save_draft_profile();
    rt.frame(0.0);
    assert_eq!(rt.state.unread_inbox_count, 1);
    assert_eq!(rt.state.visible_jobs().len(), 1);
    assert_eq!(badges.lock().unwrap().last().copied(), Some(1));

    // Disable the only active profile -> Inbox/Unread/tray badge immediately return to 2!
    let pid = rt.state.profiles[0].id;
    rt.state.toggle_filter_enabled(pid);
    rt.frame(0.0);
    assert_eq!(rt.state.unread_inbox_count, 2);
    assert_eq!(rt.state.visible_jobs().len(), 2);
    assert_eq!(badges.lock().unwrap().last().copied(), Some(2));
}

#[test]
fn settings_notifications_callout_and_sidebar_button_cover_all_four_alert_states() {
    let day_utc = Utc.with_ymd_and_hms(2026, 12, 23, 10, 0, 0).unwrap(); // 12:00 EET (active)
    let night_utc = Utc.with_ymd_and_hms(2026, 12, 23, 23, 0, 0).unwrap(); // 01:00 EET (quiet)
    let to_wall =
        |dt: chrono::DateTime<Utc>| UNIX_EPOCH + Duration::from_secs(dt.timestamp() as u64);

    let env = Env {
        system_dark: true,
        scale: 1.0,
    };

    let mut s = init_demo();
    s.open_settings(SettingsTab::Notifications);
    s.alerts_paused = false;
    s.quiet_hours = radar_core::QuietHoursConfig {
        enabled: true,
        start_eet: "23:00".into(),
        end_eet: "07:00".into(),
    };
    let mut rt = Runtime::new(s, view, (1220.0, 760.0), env);
    rt.poll = Some(poll);
    rt.set_wall_time(to_wall(day_utc));
    rt.frame(0.0);

    // 1. Active
    let active_callout = text_inside(&rt, "notifications-status-callout");
    assert!(
        active_callout.contains("Live job alerts active"),
        "{active_callout}"
    );
    let active_btn = elem_of(&rt, "alerts-mute-btn");
    assert_eq!(active_btn.label.as_deref(), Some("Mute alerts"));

    // 2. Paused (outside quiet hours)
    rt.state.toggle_alerts_paused();
    rt.frame(0.0);
    let paused_callout = text_inside(&rt, "notifications-status-callout");
    assert!(
        paused_callout.contains("Live job alerts paused"),
        "{paused_callout}"
    );
    let paused_btn = elem_of(&rt, "alerts-mute-btn");
    assert_eq!(paused_btn.label.as_deref(), Some("Enable alerts"));

    // 3. Both paused and quiet hours active
    rt.set_wall_time(to_wall(night_utc));
    rt.notify_clock_change(ClockChangeKind::SystemClockAdjusted);
    rt.frame(0.0);
    let both_callout = text_inside(&rt, "notifications-status-callout");
    assert!(
        both_callout.contains("Paused and inside quiet hours"),
        "{both_callout}"
    );
    let both_btn = elem_of(&rt, "alerts-mute-btn");
    assert_eq!(
        both_btn.label.as_deref(),
        Some("Enable alerts (quiet hours active)")
    );

    // 4. Toggling alerts_paused during quiet hours visibly switches to QuietHours state
    rt.state.toggle_alerts_paused();
    rt.frame(0.0);
    let quiet_callout = text_inside(&rt, "notifications-status-callout");
    assert!(
        quiet_callout.contains("Silenced by quiet hours"),
        "{quiet_callout}"
    );
    let quiet_btn = elem_of(&rt, "alerts-mute-btn");
    assert_eq!(
        quiet_btn.label.as_deref(),
        Some("Mute alerts (quiet hours active)")
    );

    // Distinct labels across all four sidebar footer alert button states.
    let labels = [
        active_btn.label.as_deref().unwrap(),
        paused_btn.label.as_deref().unwrap(),
        quiet_btn.label.as_deref().unwrap(),
        both_btn.label.as_deref().unwrap(),
    ];
    let unique: std::collections::BTreeSet<_> = labels.iter().collect();
    assert_eq!(
        unique.len(),
        4,
        "expected 4 distinct labels, got {labels:?}"
    );
}

#[test]
fn send_test_notification_bypasses_pause_and_quiet_hours_and_reports_result_or_error() {
    use radar_desktop::ui::state::TestNotificationStatus;
    use std::sync::{Arc, Mutex};

    struct TestNotifySink {
        calls: Arc<Mutex<usize>>,
        result: Result<(), String>,
    }
    impl radar_core::NotificationTraySink for TestNotifySink {
        fn notify_job(&self, _: &ScrapedJob, _: &[String]) -> Result<(), String> {
            Ok(())
        }
        fn notify_job_summary(&self, _: Platform, _: usize) -> Result<(), String> {
            Ok(())
        }
        fn notify_health_warning(&self, _: &radar_core::HealthWarning) -> Result<(), String> {
            Ok(())
        }
        fn notify_test(&self) -> Result<(), String> {
            *self.calls.lock().unwrap() += 1;
            self.result.clone()
        }
        fn set_unread_badge(&self, _: u32) {}
    }

    let night_utc = Utc.with_ymd_and_hms(2026, 12, 23, 23, 0, 0).unwrap();
    let night_wall = UNIX_EPOCH + Duration::from_secs(night_utc.timestamp() as u64);
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };

    for expected in [
        Ok(()),
        Err("org.freedesktop.DBus.Error.ServiceUnknown".to_string()),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("desktop.db");
        let tokio_rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let calls = Arc::new(Mutex::new(0usize));
        let store = radar_storage::DesktopStore::open(&db_path).unwrap();
        store.set_alerts_paused(true).unwrap();
        store
            .update_quiet_hours(&radar_core::QuietHoursConfig {
                enabled: true,
                start_eet: "23:00".into(),
                end_eet: "07:00".into(),
            })
            .unwrap();

        let engine = radar_desktop::DesktopEngine::new(
            store,
            Arc::new(StubTransport),
            Arc::new(radar_core::SystemClock),
            Arc::new(TestNotifySink {
                calls: Arc::clone(&calls),
                result: expected.clone(),
            }),
        );
        let mut s = AppState::from_engine(engine, tokio_rt.handle().clone(), true);
        s.open_settings(SettingsTab::Notifications);
        let mut rt = Runtime::new(s, view, (1220.0, 760.0), env);
        rt.poll = Some(poll);
        rt.set_wall_time(night_wall);
        rt.frame(0.0);

        tap(&mut rt, "send-test-notification-btn");
        for _ in 0..50 {
            if rt.state.test_notification_status != TestNotificationStatus::Sending {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
            rt.frame(1.0 / 60.0);
        }

        assert_eq!(*calls.lock().unwrap(), 1);
        let feedback = elem_of(&rt, "test-notification-feedback");
        let feedback_txt = text_inside(&rt, "test-notification-feedback");
        match expected {
            Ok(()) => {
                assert_eq!(feedback.role, "status");
                assert!(
                    feedback_txt.contains("Test notification sent"),
                    "{feedback_txt}"
                );
            }
            Err(err) => {
                assert_eq!(feedback.role, "alert");
                assert!(feedback_txt.contains(&err), "{feedback_txt}");
            }
        }
    }
}

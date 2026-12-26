use chrono::{Duration as ChronoDuration, TimeZone, Utc};
use radar_core::{
    DesktopJob, JobCategory, JobSource, NotificationState, Platform, PlatformHealth, ScrapedJob,
    ThemeMode, parser_for,
};
use radar_desktop::ServerConnectionState;
use radar_desktop::ui::state::{AppState, InboxTab, SettingsTab, SidebarView, TOAST_TIMEOUT_SECS};
use radar_desktop::ui::theme;
use radar_desktop::ui::{UI_ZOOM, poll, view};
use rune::{ChromeInsets, ClockChangeKind, Env, Runtime, TextEdit};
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

    // Inbox shows Inbox | Unread pills only (no All pill) and lists all 4 non-hidden demo jobs.
    assert_eq!(rt.state.sidebar_view, SidebarView::Inbox);
    assert_eq!(rt.state.inbox_tab, InboxTab::Inbox);
    assert!(has_elem(&rt, "inbox-pills"));
    assert!(has_elem(&rt, "tab-inbox"));
    assert!(has_elem(&rt, "tab-unread"));
    assert!(!has_elem(&rt, "tab-all"));
    assert_eq!(rt.state.unread_inbox_count, 1);
    assert!(has_elem(&rt, "job-row-1"));
    assert!(has_elem(&rt, "job-row-2"));
    assert!(has_elem(&rt, "job-row-3"));
    assert!(has_elem(&rt, "job-row-4"));

    // Unread pill shows only unread job 2.
    tap(&mut rt, "tab-unread");
    assert!(has_elem(&rt, "job-row-2"));
    assert!(!has_elem(&rt, "job-row-1"));
    tap(&mut rt, "tab-inbox");

    // Clicking a sidebar filter profile filters Inbox without opening the edit modal.
    tap(&mut rt, "filter-row-toggle-1");
    assert!(!rt.state.filter_form_open);
    assert_eq!(rt.state.active_profile_filter, Some(1));
    assert!(has_elem(&rt, "job-row-1"));
    assert!(!has_elem(&rt, "job-row-2"));
    assert!(has_elem(&rt, "job-row-3"));
    assert!(!has_elem(&rt, "job-row-4"));

    // Clicking the active profile again clears the filter and restores all jobs.
    tap(&mut rt, "filter-row-toggle-1");
    assert_eq!(rt.state.active_profile_filter, None);
    assert!(has_elem(&rt, "job-row-2"));
    assert!(has_elem(&rt, "job-row-4"));

    // Clicking a sidebar profile filter also filters Applications and Notes without opening edit modal.
    tap(&mut rt, "nav-applications");
    tap(&mut rt, "filter-row-toggle-1");
    assert!(!rt.state.filter_form_open);
    assert_eq!(rt.state.active_profile_filter, Some(1));
    assert!(has_elem(&rt, "submitted-row-1"));
    tap(&mut rt, "filter-row-toggle-2");
    assert_eq!(rt.state.active_profile_filter, Some(2));
    assert!(!has_elem(&rt, "submitted-row-1"));
    tap(&mut rt, "filter-row-toggle-2");
    assert_eq!(rt.state.active_profile_filter, None);
    assert!(has_elem(&rt, "submitted-row-1"));
    tap(&mut rt, "nav-inbox");

    // Clicking unread job 2 automatically marks it read and decrements badge.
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
    assert!(!has_elem_inside(&rt, "detail-top-bar", "job-trash-2"));

    // Bookmark toggle updates sidebar views.
    tap(&mut rt, "job-bookmark-1");
    assert_eq!(rt.state.bookmarked_count(), 2);

    tap(&mut rt, "nav-bookmarked");
    assert!(!has_elem(&rt, "inbox-pills"));
    assert!(has_elem(&rt, "job-row-1"));
    assert!(has_elem(&rt, "job-row-3"));

    tap(&mut rt, "nav-applications");
    assert!(!has_elem(&rt, "inbox-pills"));
    assert!(has_elem(&rt, "view-applications"));
    assert!(has_elem(&rt, "applications-tab-sent"));
    assert!(has_elem(&rt, "applications-tab-drafts"));
    assert!(has_elem(&rt, "submitted-row-1"));
    tap(&mut rt, "applications-tab-drafts");
    assert!(has_elem(&rt, "draft-row-1"));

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

    // Server tab rejects invalid URL with toast and toggles Local IP fallback.
    tap(&mut rt, "settings-tab-server");
    rt.state.server_url_input = TextEdit::new("ftp://bad.example");
    tap(&mut rt, "server-url-save");
    assert!(rt.state.server_url_error.is_some());
    assert!(!has_elem(&rt, "server-url-error-callout"));
    tap(&mut rt, "fb-mostaql");
    assert!(
        rt.state
            .local_scrapers
            .iter()
            .find(|e| e.platform == Platform::Mostaql)
            .unwrap()
            .enabled
    );

    // Sources tab renders enabled controls cleanly.
    tap(&mut rt, "settings-tab-sources");
    assert!(has_elem(&rt, "src-enabled-mostaql"));
    assert!(!has_elem(&rt, "fb-mostaql"));
    assert!(!has_elem(&rt, "src-alerts-mostaql"));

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

    // Error state shows Retry callout in Server tab.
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
    assert!(!has_elem(&rt_err, "server-error-callout"));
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
    fn notify_admin_message(&self, _: &str, _: &str, _: Option<&str>) -> Result<(), String> {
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
        budget_raw: Some("$25 - $50".into()),
        category: None,
        skills: Vec::new(),
        offers_count: Some(2),
        project_type: None,
        renew_every: None,
        renew_raw: None,
        duration_raw: None,
        duration_days: None,
        project_status: None,
        client_metrics_json: None,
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
            detail_status: radar_core::DetailFetchStatus::Ready,
            detail_fetched_at: None,
            detail_last_attempt_at: None,
            detail_error: None,
            notes: None,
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
            detail_status: radar_core::DetailFetchStatus::Ready,
            detail_fetched_at: None,
            detail_last_attempt_at: None,
            detail_error: None,
            notes: None,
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
            detail_status: radar_core::DetailFetchStatus::Ready,
            detail_fetched_at: None,
            detail_last_attempt_at: None,
            detail_error: None,
            notes: None,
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
    // #24 / ADR 0001 C6: when posted_at is None and posted_raw is non-empty, display
    // posted_raw verbatim with no fabricated relative age from scraped_at.
    assert!(legacy_txt.contains("منذ 24 ثانية"), "got: {legacy_txt}");
    assert!(mostaql_txt.contains("18 min ago"), "got: {mostaql_txt}");
    assert_eq!(rt.wake_deadline(), Some(1.0));

    rt.frame(1.0);
    assert!(text_inside(&rt, "job-row-1").contains("25s ago"));
    assert!(text_inside(&rt, "job-row-2").contains("منذ 24 ثانية"));

    rt.advance_wall_time(Duration::from_secs(3_600));
    rt.notify_clock_change(ClockChangeKind::SystemClockAdjusted);
    assert_eq!(rt.next_wake(), Some(Duration::ZERO));
    rt.frame(0.0);
    assert!(text_inside(&rt, "job-row-1").contains("1 hr ago"));
    assert!(text_inside(&rt, "job-row-2").contains("منذ 24 ثانية"));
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
    assert!(!has_elem(&rt, "server-window-callout"));
    assert!(text_inside(&rt, "settings-pane-server").contains("Cairo time window"));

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

    // Search bar -> Inbox/Unread pills gap is at least 12px.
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
        "nav-applications",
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
    let mut rt_settings = Runtime::new(s_settings, view, (960.0 * UI_ZOOM, 620.0 * UI_ZOOM), env);
    rt_settings.frame(0.0);
    rt_settings.frame(1.0 / 60.0);
    let sd = rect_of(&rt_settings, "settings-dialog");
    assert_near("settings width", sd[2], 912.0, 1.0);
    assert_near("settings height", sd[3], 508.0, 1.0);
    assert!(sd[0] >= 12.0 && sd[0] + sd[2] <= 948.5);
    assert!(
        sd[1] >= 48.0 && sd[1] + sd[3] <= 572.5,
        "Settings dialog must clear titlebar: {sd:?}"
    );
    assert!(has_elem(&rt_settings, "settings-search-input"));

    let mut s_filter = init_demo();
    s_filter.open_edit_filter(1);
    let mut rt_filter = Runtime::new(s_filter, view, (960.0 * UI_ZOOM, 620.0 * UI_ZOOM), env);
    rt_filter.frame(0.0);
    rt_filter.frame(1.0 / 60.0);
    let fd = rect_of(&rt_filter, "filter-form-dialog");
    assert_near("filter-form width", fd[2], 640.0, 1.0);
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
        fn notify_admin_message(&self, _: &str, _: &str, _: Option<&str>) -> Result<(), String> {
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
                    budget_raw: Some("$100 - $200".into()),
                    category: None,
                    skills: Vec::new(),
                    offers_count: Some(1),
                    project_type: None,
                    renew_every: None,
                    renew_raw: None,
                    duration_raw: None,
                    duration_days: None,
                    project_status: None,
                    client_metrics_json: None,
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

    // Zero active filters -> Inbox shows BOTH unread jobs and badge is 2.
    assert_eq!(rt.state.visible_jobs().len(), 2);
    assert_eq!(rt.state.unread_inbox_count, 2);

    // Create an active filter matching only "Rust" -> badge drops to 1, while Inbox keeps all 2 jobs.
    rt.state.open_new_filter();
    rt.state.draft.name = TextEdit::new("Rust");
    rt.state.draft.include_keywords = TextEdit::new("rust");
    rt.state.save_draft_profile();
    rt.frame(0.0);
    assert_eq!(rt.state.unread_inbox_count, 1);
    assert_eq!(rt.state.visible_jobs().len(), 2);
    assert_eq!(badges.lock().unwrap().last().copied(), Some(1));

    // Selecting that profile filter narrows Inbox to only the 1 matching job.
    let pid = rt.state.profiles[0].id;
    rt.state.toggle_profile_filter(pid);
    rt.frame(0.0);
    assert_eq!(rt.state.visible_jobs().len(), 1);

    // Disable the active profile -> profile filter clears, Inbox & badge stay at 2!
    rt.state.toggle_filter_enabled(pid);
    rt.frame(0.0);
    assert_eq!(rt.state.active_profile_filter, None);
    assert_eq!(rt.state.unread_inbox_count, 2);
    assert_eq!(rt.state.visible_jobs().len(), 2);
    assert_eq!(badges.lock().unwrap().last().copied(), Some(2));
}

#[test]
fn sidebar_alert_button_covers_all_four_alert_states_and_settings_has_no_status_callout() {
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

    // No status callout banner in Settings -> Notifications.
    assert!(!has_elem(&rt, "notifications-status-callout"));

    // 1. Active
    let active_btn = elem_of(&rt, "alerts-mute-btn");
    assert_eq!(active_btn.label.as_deref(), Some("Mute alerts"));

    // 2. Paused (outside quiet hours)
    rt.state.toggle_alerts_paused();
    rt.frame(0.0);
    assert!(!has_elem(&rt, "notifications-status-callout"));
    let paused_btn = elem_of(&rt, "alerts-mute-btn");
    assert_eq!(paused_btn.label.as_deref(), Some("Enable alerts"));

    // 3. Both paused and quiet hours active
    rt.set_wall_time(to_wall(night_utc));
    rt.notify_clock_change(ClockChangeKind::SystemClockAdjusted);
    rt.frame(0.0);
    assert!(!has_elem(&rt, "notifications-status-callout"));
    let both_btn = elem_of(&rt, "alerts-mute-btn");
    assert_eq!(
        both_btn.label.as_deref(),
        Some("Enable alerts (quiet hours active)")
    );

    // 4. Toggling alerts_paused during quiet hours visibly switches to QuietHours state
    rt.state.toggle_alerts_paused();
    rt.frame(0.0);
    assert!(!has_elem(&rt, "notifications-status-callout"));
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
fn send_test_notification_bypasses_pause_and_quiet_hours_and_reports_via_toast() {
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
        fn notify_admin_message(&self, _: &str, _: &str, _: Option<&str>) -> Result<(), String> {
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
        let mut rt = Runtime::new(s, view, (1220.0 * UI_ZOOM, 760.0 * UI_ZOOM), env);
        rt.poll = Some(poll);
        rt.set_wall_time(night_wall);
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);

        tap(&mut rt, "send-test-notification-btn");
        for _ in 0..50 {
            if !rt.state.test_notification_sending {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
            rt.frame(1.0 / 60.0);
        }

        assert_eq!(*calls.lock().unwrap(), 1);
        assert!(!has_elem(&rt, "test-notification-feedback"));
        assert_eq!(rt.state.toasts.entries().len(), 1);
        let msg = &rt.state.toasts.entries()[0].options.message;
        match expected {
            Ok(()) => assert_eq!(msg, "Test notification sent"),
            Err(err) => assert!(
                msg.contains("Test notification failed") && msg.contains(&err),
                "unexpected toast: {msg}"
            ),
        }
    }
}

fn color_near(label: &str, actual: rune::Color, expected: rune::Color) {
    let eps = 0.002;
    assert!(
        (actual.r - expected.r).abs() <= eps
            && (actual.g - expected.g).abs() <= eps
            && (actual.b - expected.b).abs() <= eps
            && (actual.a - expected.a).abs() <= eps,
        "{label} color mismatch: actual={actual:?}, expected={expected:?}"
    );
}

#[test]
fn fallback_mode_hides_custom_titlebar_and_restores_sidebar_chrome() {
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(init_demo(), view, (1220.0, 760.0), env);
    rt.set_chrome_insets(ChromeInsets::default());
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);

    // No custom titlebar or divider when chrome_insets().height == 0.0.
    assert!(!has_elem(&rt, "titlebar"));
    assert!(!has_elem(&rt, "titlebar-divider"));
    assert!(!has_elem(&rt, "titlebar-brand"));

    // Fallback restores the sidebar brand row and SplitView's built-in toggle.
    assert!(has_elem(&rt, "sidebar-brand"));
    assert!(has_elem(&rt, "sidebar-toggle"));

    // Search row clears the floating reopen toggle by 36 pt when collapsed.
    let list_open = rect_of(&rt, "inbox-list-top");
    let search_open = rect_of(&rt, "job-search-input");
    assert_near(
        "fallback open search offset",
        search_open[0] - list_open[0],
        12.0,
        0.5,
    );

    tap(&mut rt, "sidebar-toggle");
    for _ in 0..60 {
        rt.frame(1.0 / 60.0);
    }
    assert!(!rt.state.sidebar.is_open());
    let list_closed = rect_of(&rt, "inbox-list-top");
    let search_closed = rect_of(&rt, "job-search-input");
    assert_near(
        "fallback collapsed search offset",
        search_closed[0] - list_closed[0],
        48.0,
        0.5,
    );
}

#[test]
fn integrated_mode_right_insets_layout_and_sidebar_toggle() {
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(init_demo(), view, (1220.0 * UI_ZOOM, 760.0 * UI_ZOOM), env);
    rt.set_chrome_insets(ChromeInsets::new(0.0, 114.0 * UI_ZOOM, 38.0 * UI_ZOOM));
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);

    let bar = rect_of(&rt, "titlebar");
    let div = rect_of(&rt, "titlebar-divider");
    let split = rect_of(&rt, "radar-root");

    // 38 pt titlebar, divider strictly below it, SplitView fills remainder with zero overflow.
    assert_near("titlebar.y", bar[1], 0.0, 0.5);
    assert_near("titlebar.h", bar[3], 38.0, 0.5);
    assert!(
        div[1] >= bar[1] + bar[3] - 0.1,
        "divider must sit outside 38 pt titlebar: bar={bar:?}, div={div:?}"
    );
    assert_near("split.y", split[1], div[1] + div[3], 0.5);
    assert_near("split bottom", split[1] + split[3], 760.0, 0.5);

    // No duplicate sidebar brand row; titlebar leading brand clears default 14 pt pad.
    assert!(!has_elem(&rt, "sidebar-brand"));
    assert!(has_elem_inside(&rt, "titlebar", "titlebar-brand"));
    assert!(has_elem_inside(&rt, "titlebar", "sidebar-toggle"));
    // Right inspector toggle lives in the integrated titlebar trailing slot (T3 Code style).
    assert!(has_elem_inside(
        &rt,
        "titlebar",
        "detail-inspector-toggle-btn"
    ));
    assert!(!has_elem_inside(
        &rt,
        "detail-top-bar",
        "detail-inspector-toggle-btn"
    ));
    let inspector_btn = rect_of(&rt, "detail-inspector-toggle-btn");
    assert!(
        inspector_btn[0] + inspector_btn[2] <= 1220.0 - 114.0 + 0.5,
        "inspector toggle must clear right window controls: {inspector_btn:?}"
    );
    let brand = rect_of(&rt, "titlebar-brand");
    assert_near("titlebar brand left pad", brand[0], 14.0, 0.5);
    let nav_inbox = rect_of(&rt, "nav-inbox");
    let search_open = rect_of(&rt, "job-search-input");
    assert_near(
        "nav-inbox aligns with search row",
        nav_inbox[1],
        search_open[1],
        0.5,
    );

    // Toggle starts open with "Hide sidebar", collapses to "Show sidebar", and drops 36 pt search clearance.
    let toggle_open = elem_of(&rt, "sidebar-toggle");
    assert_eq!(toggle_open.label.as_deref(), Some("Hide sidebar"));
    tap(&mut rt, "sidebar-toggle");
    for _ in 0..60 {
        rt.frame(1.0 / 60.0);
    }
    assert!(!rt.state.sidebar.is_open());
    let toggle_closed = elem_of(&rt, "sidebar-toggle");
    assert_eq!(toggle_closed.label.as_deref(), Some("Show sidebar"));
    let list_closed = rect_of(&rt, "inbox-list-top");
    let search_closed = rect_of(&rt, "job-search-input");
    assert_near(
        "integrated collapsed search offset",
        search_closed[0] - list_closed[0],
        12.0,
        0.5,
    );
}

#[test]
fn integrated_titlebar_unread_dot_only_when_collapsed_with_unread() {
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(init_demo(), view, (1220.0 * UI_ZOOM, 760.0 * UI_ZOOM), env);
    rt.set_chrome_insets(ChromeInsets::new(0.0, 114.0 * UI_ZOOM, 38.0 * UI_ZOOM));
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);

    // Seeded demo data has 1 unread inbox job, but sidebar is open -> no dot.
    assert!(rt.state.unread_inbox_count > 0);
    assert!(rt.state.sidebar.is_open());
    assert!(!has_elem(&rt, "sidebar-toggle-unread"));

    // Collapse while unread > 0 -> dot appears inside the titlebar toggle.
    tap(&mut rt, "sidebar-toggle");
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }
    assert!(!rt.state.sidebar.is_open());
    assert!(has_elem_inside(
        &rt,
        "sidebar-toggle",
        "sidebar-toggle-unread"
    ));

    // Zero unread while collapsed -> dot disappears.
    rt.update(|s, _| s.unread_inbox_count = 0);
    rt.frame(1.0 / 60.0);
    assert!(!has_elem(&rt, "sidebar-toggle-unread"));

    // Unread > 0 again while collapsed -> dot returns.
    rt.update(|s, _| s.unread_inbox_count = 2);
    rt.frame(1.0 / 60.0);
    assert!(has_elem_inside(
        &rt,
        "sidebar-toggle",
        "sidebar-toggle-unread"
    ));

    // Reopen while unread > 0 -> dot disappears.
    tap(&mut rt, "sidebar-toggle");
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.state.sidebar.is_open());
    assert!(!has_elem(&rt, "sidebar-toggle-unread"));
}

#[test]
fn integrated_mode_left_insets_clear_controls_at_min_size() {
    let leading = 114.0;
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(init_demo(), view, (920.0 * UI_ZOOM, 580.0 * UI_ZOOM), env);
    rt.set_chrome_insets(ChromeInsets::new(leading * UI_ZOOM, 0.0, 38.0 * UI_ZOOM));
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);

    let bar = rect_of(&rt, "titlebar");
    let brand = rect_of(&rt, "titlebar-brand");
    let label = rect_of(&rt, "titlebar-brand-label");
    let toggle = rect_of(&rt, "sidebar-toggle");

    assert_near("min-size titlebar.h", bar[3], 38.0, 0.5);
    assert!(
        brand[0] >= leading + 13.5,
        "brand must clear leading inset {leading}: brand={brand:?}"
    );
    assert!(
        label[0] >= leading + 13.5 && label[0] + label[2] <= toggle[0] + 0.1,
        "brand label overlaps toggle or inset: label={label:?}, toggle={toggle:?}"
    );
    assert!(
        toggle[0] >= brand[0] + brand[2] - 0.1 && toggle[0] + toggle[2] <= 920.0,
        "toggle overlaps brand or clips at 920px: brand={brand:?}, toggle={toggle:?}"
    );
    assert!(
        brand[1] >= bar[1] && brand[1] + brand[3] <= bar[1] + bar[3] + 0.1,
        "brand clipped vertically: bar={bar:?}, brand={brand:?}"
    );
    assert!(
        toggle[1] >= bar[1] && toggle[1] + toggle[3] <= bar[1] + bar[3] + 0.1,
        "toggle clipped vertically: bar={bar:?}, toggle={toggle:?}"
    );
}

#[test]
fn integrated_titlebar_fill_follows_dark_light_and_auto_theme_flips() {
    let dark_page = theme::kit(true).c.page;
    let light_page = theme::kit(false).c.page;

    let mut s = init_demo();
    s.theme_mode = ThemeMode::Dark;
    let mut rt = Runtime::new(
        s,
        view,
        (1220.0, 760.0),
        Env {
            system_dark: false,
            scale: 1.0,
        },
    );
    rt.set_chrome_insets(ChromeInsets::new(0.0, 114.0, 38.0));
    rt.frame(0.0);
    color_near("explicit dark", elem_of(&rt, "titlebar").fill, dark_page);

    rt.set_system_dark(true);
    rt.update(|s, _| s.theme_mode = ThemeMode::Light);
    rt.frame(0.0);
    color_near("explicit light", elem_of(&rt, "titlebar").fill, light_page);

    rt.update(|s, _| s.theme_mode = ThemeMode::Auto);
    rt.frame(0.0);
    color_near(
        "auto with system_dark=true",
        elem_of(&rt, "titlebar").fill,
        dark_page,
    );

    rt.set_system_dark(false);
    rt.frame(0.0);
    color_near(
        "auto with system_dark=false",
        elem_of(&rt, "titlebar").fill,
        light_page,
    );
}

#[test]
fn filter_dialog_categories_grid_conditional_controls_and_live_dry_run() {
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut s = init_demo();
    s.open_edit_filter(1);
    let mut rt = Runtime::new(s, view, (960.0 * UI_ZOOM, 620.0 * UI_ZOOM), env);
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);

    // Dialog uses compact 640px width and fits inside 960x620 logical viewport.
    let dialog = rect_of(&rt, "filter-form-dialog");
    assert_near("dialog width", dialog[2], 640.0, 1.0);
    assert!(dialog[0] >= 16.0 && dialog[0] + dialog[2] <= 944.5);
    assert!(dialog[1] >= 16.0 && dialog[1] + dialog[3] <= 604.5);

    // With no categories selected, Clear, Include uncategorized, and helper note are hidden.
    assert!(!has_elem(&rt, "ff-cat-clear"));
    assert!(!has_elem(&rt, "ff-allow-missing-category"));
    assert!(!has_elem(&rt, "ff-uncategorized-note"));

    // All 9 category buttons form a 3x3 grid inside the grid container without overflow or clipping.
    let grid = rect_of(&rt, "ff-categories-grid");
    let mut rows = Vec::new();
    let mut cols = Vec::new();
    let all_elems = rt.elements();
    for cat in JobCategory::ALL {
        let key = format!("ff-cat-{}", cat.as_str());
        let r = rect_of(&rt, &key);
        assert!(r[2] > 100.0 && r[3] > 20.0, "{key} has bad size: {r:?}");
        assert!(
            r[0] >= grid[0] - 0.5 && r[0] + r[2] <= grid[0] + grid[2] + 0.5,
            "{key} overflows horizontally: btn={r:?}, grid={grid:?}"
        );
        assert!(
            r[1] >= grid[1] - 0.5 && r[1] + r[3] <= grid[1] + grid[3] + 0.5,
            "{key} overflows vertically: btn={r:?}, grid={grid:?}"
        );
        let btn_idx = all_elems
            .iter()
            .position(|e| !e.exiting && e.key.as_deref() == Some(key.as_str()))
            .unwrap();
        for (i, child) in all_elems.iter().enumerate() {
            if !child.exiting && is_within(&all_elems, btn_idx, i, false) && child.text.is_some() {
                assert!(
                    child.rect[0] >= r[0] - 0.5
                        && child.rect[0] + child.rect[2] <= r[0] + r[2] + 0.5,
                    "{key} label '{}' clips horizontally: label={:?}, btn={r:?}",
                    child.text.as_deref().unwrap_or(""),
                    child.rect
                );
            }
        }
        if !rows.iter().any(|y: &f32| (*y - r[1]).abs() < 2.0) {
            rows.push(r[1]);
        }
        if !cols.iter().any(|x: &f32| (*x - r[0]).abs() < 2.0) {
            cols.push(r[0]);
        }
    }
    assert_eq!(rows.len(), 3, "expected 3 grid rows, got {rows:?}");
    assert_eq!(cols.len(), 3, "expected 3 grid columns, got {cols:?}");

    // Baseline dry-run for profile 1 (matches demo job 1 on Mostaql).
    assert!(
        text_inside(&rt, "ff-match-indicator").contains("1/4 local jobs match"),
        "unexpected baseline indicator: {}",
        text_inside(&rt, "ff-match-indicator")
    );

    // Selecting Writing & Translation reveals Clear, Include uncategorized, and helper note; drops match count to 0.
    tap(&mut rt, "ff-cat-writing_translation");
    assert!(has_elem(&rt, "ff-cat-clear"));
    assert!(has_elem(&rt, "ff-allow-missing-category"));
    assert!(has_elem(&rt, "ff-uncategorized-note"));
    let note = text_inside(&rt, "ff-uncategorized-note");
    assert_eq!(
        note,
        "Jobs without a matched category (such as 'Other' or legacy uncategorized posts) are excluded unless enabled."
    );
    assert!(!note.to_lowercase().contains("all khamsat"));
    assert!(
        text_inside(&rt, "ff-match-indicator").contains("0/4 local jobs match"),
        "got: {}",
        text_inside(&rt, "ff-match-indicator")
    );

    // Add an uncategorized Mostaql job so toggling Include uncategorized immediately bumps the counter.
    rt.update(|st, _| {
        let mut extra = st.jobs[0].job.clone();
        extra.external_id = "uncat-999".into();
        extra.category = None;
        st.all_jobs_archive.push(extra);
        st.recompute_dry_run();
    });
    rt.frame(0.0);
    assert!(
        text_inside(&rt, "ff-match-indicator").contains("0/5 local jobs match"),
        "got: {}",
        text_inside(&rt, "ff-match-indicator")
    );

    tap(&mut rt, "ff-allow-missing-category");
    assert!(rt.state.draft.allow_missing_category);
    assert!(
        text_inside(&rt, "ff-match-indicator").contains("1/5 local jobs match"),
        "got: {}",
        text_inside(&rt, "ff-match-indicator")
    );

    // Clear resets categories, hides conditional controls, and updates match count immediately.
    tap(&mut rt, "ff-cat-clear");
    assert!(rt.state.draft.categories.is_empty());
    assert!(!has_elem(&rt, "ff-cat-clear"));
    assert!(!has_elem(&rt, "ff-allow-missing-category"));
    assert!(!has_elem(&rt, "ff-uncategorized-note"));
    assert!(
        text_inside(&rt, "ff-match-indicator").contains("2/5 local jobs match"),
        "got: {}",
        text_inside(&rt, "ff-match-indicator")
    );
}

#[test]
fn filter_dialog_save_and_reopen_preserves_categories_and_allow_missing_category() {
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

    let mut s = state_from_db(&db_path, tokio_rt.handle().clone());
    s.profiles.clear();
    s.open_new_filter();
    let mut rt = Runtime::new(s, view, (1280.0, 800.0), env);
    rt.frame(0.0);

    rt.state.draft.name = TextEdit::new("Systems & AI");
    tap(&mut rt, "ff-cat-programming_development");
    tap(&mut rt, "ff-cat-ai_machine_learning");
    tap(&mut rt, "ff-allow-missing-category");
    tap(&mut rt, "ff-step-limits");
    tap(&mut rt, "ff-save-btn");

    let saved = radar_storage::DesktopStore::open(&db_path)
        .unwrap()
        .list_filter_profiles()
        .unwrap();
    assert_eq!(saved.len(), 1);
    assert_eq!(
        saved[0].categories,
        vec![
            JobCategory::ProgrammingDevelopment,
            JobCategory::AiMachineLearning
        ]
    );
    assert!(saved[0].allow_missing_category);

    // Reopen edit dialog and verify both fields are restored.
    rt.update(|st, _| st.open_edit_filter(saved[0].id));
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.state.filter_form_open);
    assert_eq!(
        rt.state.draft.categories,
        vec![
            JobCategory::ProgrammingDevelopment,
            JobCategory::AiMachineLearning
        ]
    );
    assert!(rt.state.draft.allow_missing_category);
    assert!(has_elem(&rt, "ff-cat-clear"));
    assert!(has_elem(&rt, "ff-allow-missing-category"));
    assert!(has_elem(&rt, "ff-uncategorized-note"));
}

#[test]
fn detail_pane_displays_raw_category_or_uncategorized_for_missing_blank_and_legacy() {
    let mut s = init_demo();
    let mut blank_job = s.jobs[0].clone();
    blank_job.id = 5;
    blank_job.job.external_id = "blank-1".into();
    blank_job.job.category = Some("   ".into());
    blank_job.is_matched = true;

    let mut none_job = s.jobs[0].clone();
    none_job.id = 6;
    none_job.job.external_id = "none-1".into();
    none_job.job.category = None;
    none_job.is_matched = true;

    s.jobs.push(blank_job);
    s.jobs.push(none_job);
    s.selected_job_id = Some(1);

    let mut rt = Runtime::new(
        s,
        view,
        (1280.0 * UI_ZOOM, 800.0 * UI_ZOOM),
        Env {
            system_dark: true,
            scale: 1.0,
        },
    );
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);

    // Categorized job displays raw platform string in the right inspector rail.
    assert!(
        text_inside(&rt, "inbox-inspector-rail-1").contains("برمجة، تطوير المواقع والتطبيقات"),
        "got: {}",
        text_inside(&rt, "inbox-inspector-rail-1")
    );

    // Legacy community_requests sentinel displays Uncategorized.
    rt.update(|st, _| st.select_job(2));
    rt.frame(0.0);
    let rail = text_inside(&rt, "inbox-inspector-rail-2");
    assert!(rail.contains("Uncategorized"), "got: {rail}");
    assert!(!rail.contains("community_requests"), "got: {rail}");

    // Blank category displays Uncategorized.
    rt.update(|st, _| st.select_job(5));
    rt.frame(0.0);
    assert!(text_inside(&rt, "inbox-inspector-rail-5").contains("Uncategorized"));

    // None category displays Uncategorized.
    rt.update(|st, _| st.select_job(6));
    rt.frame(0.0);
    assert!(text_inside(&rt, "inbox-inspector-rail-6").contains("Uncategorized"));
}

#[test]
fn sources_enabled_toggle_disabled_state_precedence_warnings_and_sidebar_hollow_ring() {
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut s = init_demo();
    // Demo data has:
    // - Mostaql: Warning ("AWS WAF challenge"), Local IP off
    // - Khamsat: Backoff ("Backoff 60s"), Local IP off
    // - Nafezly: Local IP on (Healthy locally)
    // - Kafiil: Healthy, Local IP off
    s.open_settings(SettingsTab::Sources);
    let mut rt = Runtime::new(s, view, (1280.0 * UI_ZOOM, 800.0 * UI_ZOOM), env);
    rt.poll = Some(poll);
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);

    // Sources tab initially shows warning dot because Mostaql is Warning and Khamsat is Backoff.
    assert!(has_elem(&rt, "settings-tab-sources-dot"));
    let initial_mostaql_txt = text_inside(&rt, "health-row-mostaql");
    assert!(
        initial_mostaql_txt.contains("HTTP 202") && initial_mostaql_txt.contains("3 blocks"),
        "expected warning status line on Mostaql, got: {initial_mostaql_txt}"
    );
    assert!(has_elem(&rt, "status-dot-mostaql"));
    assert!(has_elem(&rt, "sidebar-status-dot-mostaql"));

    // Disable Mostaql: warning text clears immediately, hollow ring appears, toast shown.
    tap(&mut rt, "src-enabled-mostaql");
    assert!(!rt.state.is_platform_enabled(Platform::Mostaql));
    assert!(has_elem(&rt, "status-ring-mostaql"));
    assert!(!has_elem(&rt, "status-dot-mostaql"));
    assert!(has_elem(&rt, "sidebar-status-ring-mostaql"));
    assert!(!has_elem(&rt, "sidebar-status-dot-mostaql"));
    let ring = elem_of(&rt, "status-ring-mostaql");
    assert_eq!(ring.fill.a, 0.0, "disabled ring must be hollow");
    let mostaql_txt = text_inside(&rt, "health-row-mostaql");
    assert!(mostaql_txt.contains("Disabled"), "got: {mostaql_txt}");
    assert!(!mostaql_txt.contains("HTTP 202") && !mostaql_txt.contains("3 blocks"));
    assert_eq!(
        rt.state.toasts.entries()[0].options.message,
        "Mostaql disabled"
    );

    // Disable Nafezly (which has Local IP saved ON): Local IP switch in Server becomes disabled
    // and ignores clicks, while preserving its saved true value across disable and re-enable.
    assert!(
        rt.state
            .local_scrapers
            .iter()
            .find(|e| e.platform == Platform::Nafezly)
            .unwrap()
            .enabled
    );
    tap(&mut rt, "src-enabled-nafezly");
    assert!(!rt.state.is_platform_enabled(Platform::Nafezly));
    assert!(text_inside(&rt, "health-row-nafezly").contains("Local IP saved"));
    tap(&mut rt, "settings-tab-server");
    assert!(elem_of(&rt, "fb-nafezly").disabled);
    tap(&mut rt, "fb-nafezly");
    assert!(
        rt.state
            .local_scrapers
            .iter()
            .find(|e| e.platform == Platform::Nafezly)
            .unwrap()
            .enabled,
        "clicking disabled Local IP switch must preserve saved value"
    );
    tap(&mut rt, "settings-tab-sources");

    // Disabled takes precedence over Paused when global_paused is active.
    rt.update(|st, _| {
        st.server_health.as_mut().unwrap().config.global_paused = true;
    });
    rt.frame(0.0);
    let mostaql_paused = text_inside(&rt, "health-row-mostaql");
    let kafiil_paused = text_inside(&rt, "health-row-kafiil");
    assert!(mostaql_paused.contains("Disabled"));
    assert!(!mostaql_paused.contains("Paused"));
    assert!(kafiil_paused.contains("Paused"));

    // Disable remaining platforms -> all four Disabled, neutral state, NO Sources tab warning dot.
    tap(&mut rt, "src-enabled-khamsat");
    tap(&mut rt, "src-enabled-kafiil");
    assert!(!has_elem(&rt, "settings-tab-sources-dot"));
    for plat in Platform::ALL {
        assert!(!rt.state.is_platform_enabled(plat));
        assert!(has_elem(&rt, &format!("status-ring-{}", plat.as_str())));
        assert!(has_elem(
            &rt,
            &format!("sidebar-status-ring-{}", plat.as_str())
        ));
    }

    // Re-enable Nafezly -> Local IP switch in Server is active again and still ON.
    tap(&mut rt, "src-enabled-nafezly");
    assert!(rt.state.is_platform_enabled(Platform::Nafezly));
    tap(&mut rt, "settings-tab-server");
    assert!(!elem_of(&rt, "fb-nafezly").disabled);
    assert!(
        rt.state
            .local_scrapers
            .iter()
            .find(|e| e.platform == Platform::Nafezly)
            .unwrap()
            .enabled
    );

    // Close Settings and verify clicking a disabled sidebar source still filters existing stored jobs.
    tap(&mut rt, "settings-close-btn");
    tap(&mut rt, "plat-mostaql");
    assert_eq!(rt.state.platform_filters, vec![Platform::Mostaql]);
    assert!(has_elem(&rt, "job-row-1"));
    assert!(!has_elem(&rt, "job-row-2"));
}

#[test]
fn monitoring_mode_selector_switches_between_radar_server_and_local() {
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut s = init_demo();
    s.open_settings(SettingsTab::Server);
    let mut rt = Runtime::new(s, view, (1280.0 * UI_ZOOM, 800.0 * UI_ZOOM), env);
    rt.poll = Some(poll);
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);

    // 2-way Monitoring mode control starts on Remote with Cairo time label and Local IP toggles.
    assert!(has_elem(&rt, "monitoring-mode-seg"));
    assert!(has_elem(&rt, "mode-radar"));
    assert!(has_elem(&rt, "mode-local"));
    assert!(has_elem(&rt, "fb-kafiil"));
    assert!(text_inside(&rt, "settings-pane-server").contains("Cairo time"));
    assert!(!text_inside(&rt, "settings-pane-server").contains("EET"));
    assert!(text_inside(&rt, "sidebar-conn-status").contains("Live · seq 42"));

    // Enable Local IP on Kafiil from Server tab -> Sources reflects local telemetry.
    tap(&mut rt, "fb-kafiil");
    tap(&mut rt, "settings-tab-sources");
    assert!(text_inside(&rt, "health-row-kafiil").contains("Local IP"));

    // Switch to Local -> shows local pause, Cairo time window, browser fallback status.
    tap(&mut rt, "settings-tab-server");
    tap(&mut rt, "mode-local");
    assert_eq!(rt.state.monitoring_mode, radar_core::MonitoringMode::Local);
    assert!(has_elem(&rt, "local-pause-toggle"));
    assert!(has_elem(&rt, "local-start"));
    assert!(has_elem(&rt, "local-end"));
    assert!(text_inside(&rt, "settings-pane-server").contains("00:00–00:00 spans all 24 hours"));
    assert!(text_inside(&rt, "sidebar-conn-status").contains("Local · Active"));

    tap(&mut rt, "local-pause-toggle");
    assert!(rt.state.local_paused);
    assert!(text_inside(&rt, "sidebar-conn-status").contains("Local · Paused"));
}

#[test]
fn settings_notifications_alert_mute_switches_fit_at_960x620_and_1280x800_and_update_desc() {
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };

    for (w, h) in [(960.0, 620.0), (1280.0, 800.0)] {
        let mut s = init_demo();
        s.open_settings(SettingsTab::Notifications);
        let mut rt = Runtime::new(s, view, (w, h), env);
        rt.poll = Some(poll);
        rt.frame(0.0);

        for plat in Platform::ALL {
            let key = format!("src-alerts-{}", plat.as_str());
            assert!(has_elem(&rt, &key), "missing {key} at {w}x{h}");
            let r = rect_of(&rt, &key);
            assert!(
                r[2] > 0.0 && r[3] > 0.0,
                "{key} zero-size at {w}x{h}: {r:?}"
            );
            assert!(
                r[0] >= 0.0 && r[0] + r[2] <= w + 0.5,
                "{key} overflows horizontally at {w}x{h}: {r:?}"
            );
        }
        assert!(
            rt.key_warnings().is_none_or(<[String]>::is_empty),
            "key warnings at {w}x{h}: {:?}",
            rt.key_warnings()
        );
    }

    let mut s = init_demo();
    s.open_settings(SettingsTab::Notifications);
    let mut rt = Runtime::new(s, view, (1280.0, 800.0), env);
    rt.poll = Some(poll);
    rt.frame(0.0);

    // Muting Khamsat shows toast, updates Notifications desc, marks Sources row, and keeps platform enabled.
    tap(&mut rt, "src-alerts-khamsat");
    assert!(rt.state.is_platform_alerts_muted(Platform::Khamsat));
    assert!(rt.state.is_platform_enabled(Platform::Khamsat));
    assert!(!has_elem(&rt, "notifications-status-callout"));
    assert!(
        text_inside(&rt, "settings-pane-notifications").contains("1 platform muted"),
        "{}",
        text_inside(&rt, "settings-pane-notifications")
    );
    assert!(
        rt.state
            .toasts
            .entries()
            .iter()
            .any(|t| t.options.message == "Khamsat alerts muted")
    );
    tap(&mut rt, "settings-tab-sources");
    assert!(
        text_inside(&rt, "health-row-khamsat").contains("Alerts muted"),
        "{}",
        text_inside(&rt, "health-row-khamsat")
    );

    // Muting Kafiil shows 2 platforms muted; disabling Kafiil in Sources drops enabled muted count to 1
    // while keeping Kafiil's saved alerts_muted flag intact and disabling its Alerts switch in Notifications.
    tap(&mut rt, "settings-tab-notifications");
    tap(&mut rt, "src-alerts-kafiil");
    assert!(
        text_inside(&rt, "settings-pane-notifications").contains("2 platforms muted"),
        "{}",
        text_inside(&rt, "settings-pane-notifications")
    );

    tap(&mut rt, "settings-tab-sources");
    tap(&mut rt, "src-enabled-kafiil");
    assert!(rt.state.is_platform_alerts_muted(Platform::Kafiil));
    tap(&mut rt, "settings-tab-notifications");
    assert!(elem_of(&rt, "src-alerts-kafiil").disabled);
    assert!(
        text_inside(&rt, "settings-pane-notifications").contains("1 platform muted"),
        "{}",
        text_inside(&rt, "settings-pane-notifications")
    );

    // Unmuting Khamsat shows toast and clears row marker in Sources.
    tap(&mut rt, "src-alerts-khamsat");
    assert!(!rt.state.is_platform_alerts_muted(Platform::Khamsat));
    assert!(
        rt.state
            .toasts
            .entries()
            .iter()
            .any(|t| t.options.message == "Khamsat alerts unmuted")
    );
    tap(&mut rt, "settings-tab-sources");
    assert!(!text_inside(&rt, "health-row-khamsat").contains("Alerts muted"));
}

#[test]
fn inbox_and_filter_dialog_render_recurring_badge_budget_raw_raw_timestamp_and_hint() {
    use radar_core::{ProjectType, RenewalPeriod};

    let now = Utc::now();
    let mut state = AppState::empty();
    state.jobs = vec![
        DesktopJob {
            id: 10,
            server_seq_id: Some(10),
            source: JobSource::Server,
            job: ScrapedJob {
                platform: Platform::Mostaql,
                external_id: "rec-10".into(),
                title: "Monthly Retainer Dev".into(),
                description: "Ongoing engineering support.".into(),
                url: "https://mostaql.com/project/rec-10".into(),
                budget_min: Some(100.0),
                budget_max: Some(100.0),
                currency: Some("USD".into()),
                budget_raw: Some("$100".into()),
                category: None,
                skills: vec!["Rust".into()],
                offers_count: Some(4),
                project_type: Some(ProjectType::Recurring),
                renew_every: Some(RenewalPeriod::Month),
                renew_raw: Some("شهرياً".into()),
                duration_raw: None,
                duration_days: None,
                project_status: None,
                client_metrics_json: None,
                posted_at: None,
                posted_raw: Some("تاريخ غير معروف".into()),
                scraped_at: now - ChronoDuration::hours(5),
            },
            is_read: false,
            is_bookmarked: false,
            is_applied: false,
            is_hidden: false,
            is_matched: true,
            matched_profile_ids: Vec::new(),
            notification_state: NotificationState::NotMatched,
            detail_status: radar_core::DetailFetchStatus::Ready,
            detail_fetched_at: None,
            detail_last_attempt_at: None,
            detail_error: None,
            notes: None,
        },
        DesktopJob {
            id: 11,
            server_seq_id: Some(11),
            source: JobSource::Server,
            job: ScrapedJob {
                platform: Platform::Mostaql,
                external_id: "sar-11".into(),
                title: "SAR Fixed Project".into(),
                description: "Fixed scope project.".into(),
                url: "https://mostaql.com/project/sar-11".into(),
                budget_min: None,
                budget_max: None,
                currency: Some("SAR".into()),
                budget_raw: Some("1500 ريال".into()),
                category: None,
                skills: vec![],
                offers_count: Some(2),
                project_type: Some(ProjectType::Fixed),
                renew_every: None,
                renew_raw: None,
                duration_raw: Some("10 أيام".into()),
                duration_days: Some(10),
                project_status: None,
                client_metrics_json: None,
                posted_at: Some(now - ChronoDuration::minutes(10)),
                posted_raw: Some("10 min ago".into()),
                scraped_at: now,
            },
            is_read: true,
            is_bookmarked: false,
            is_applied: false,
            is_hidden: false,
            is_matched: true,
            matched_profile_ids: Vec::new(),
            notification_state: NotificationState::NotMatched,
            detail_status: radar_core::DetailFetchStatus::Ready,
            detail_fetched_at: None,
            detail_last_attempt_at: None,
            detail_error: None,
            notes: None,
        },
    ];
    state.selected_job_id = Some(10);

    let mut rt = Runtime::new(
        state,
        view,
        (1280.0, 800.0),
        Env {
            system_dark: true,
            scale: 1.0,
        },
    );
    let _ = rt.frame(0.016);

    // Recurring badge, per-period budget suffix, Renewal label, and verbatim posted_raw.
    assert!(has_elem(&rt, "job-recurring-badge-10"));
    assert!(!has_elem(&rt, "job-recurring-badge-11"));
    assert!(text_inside(&rt, "job-row-10").contains("$100 / month"));
    assert!(text_inside(&rt, "job-row-10").contains("تاريخ غير معروف"));
    assert!(text_inside(&rt, "job-row-11").contains("1500 ريال"));
    assert!(text_inside(&rt, "inbox-meta-strip").contains("Renewal"));
    assert!(text_inside(&rt, "inbox-meta-strip").contains("Monthly"));

    // Selecting fixed job shows Duration in compact days without duplicate Arabic days, plus budget_raw.
    tap(&mut rt, "job-row-11");
    assert!(text_inside(&rt, "inbox-meta-strip").contains("Duration"));
    assert!(text_inside(&rt, "inbox-meta-strip").contains("10d"));
    assert!(!text_inside(&rt, "inbox-meta-strip").contains("10 أيام"));
    assert!(text_inside(&rt, "inbox-meta-strip").contains("1500 ريال"));

    // Inbox project-type funnel filter button sits right of Search and opens the type menu popover.
    assert!(has_elem(&rt, "inbox-project-type-trigger"));
    assert!(!has_elem(&rt, "inbox-pt-all"));
    let search_rect = rect_of(&rt, "job-search-input");
    let filter_rect = rect_of(&rt, "inbox-project-type-trigger");
    assert!(filter_rect[0] >= search_rect[0] + search_rect[2] - 1.0);
    tap(&mut rt, "inbox-project-type-trigger");
    assert!(rt.state.list_filter_menu_open);
    assert!(has_elem(&rt, "inbox-pt-all"));
    assert!(has_elem(&rt, "inbox-pt-fixed"));
    assert!(has_elem(&rt, "inbox-pt-recurring"));
    tap(&mut rt, "inbox-pt-recurring");
    assert!(has_elem(&rt, "job-row-10"));
    assert!(!has_elem(&rt, "job-row-11"));
    tap(&mut rt, "inbox-pt-fixed");
    assert!(!has_elem(&rt, "job-row-10"));
    assert!(has_elem(&rt, "job-row-11"));
    tap(&mut rt, "list-filter-clear-btn");
    tap(&mut rt, "inbox-project-type-trigger");

    // Filter profile dialog displays Project type selector and hint.
    tap(&mut rt, "btn-new-filter");
    assert!(has_elem(&rt, "ff-project-type-section"));
    assert!(has_elem(&rt, "ff-pt-all"));
    assert!(has_elem(&rt, "ff-pt-fixed"));
    assert!(has_elem(&rt, "ff-pt-recurring"));
    assert!(
        text_inside(&rt, "ff-project-type-hint")
            .contains("Fixed and Recurring match only Mostaql listings")
    );
}

#[test]
fn inbox_search_queries_full_archive_beyond_500_moves_selection_and_clears_cleanly() {
    use std::sync::Arc;

    struct NoopSink;
    impl radar_core::NotificationTraySink for NoopSink {
        fn notify_job(&self, _: &ScrapedJob, _: &[String]) -> Result<(), String> {
            Ok(())
        }
        fn notify_job_summary(&self, _: Platform, _: usize) -> Result<(), String> {
            Ok(())
        }
        fn notify_health_warning(&self, _: &radar_core::HealthWarning) -> Result<(), String> {
            Ok(())
        }
        fn notify_admin_message(&self, _: &str, _: &str, _: Option<&str>) -> Result<(), String> {
            Ok(())
        }
        fn notify_test(&self) -> Result<(), String> {
            Ok(())
        }
        fn set_unread_badge(&self, _: u32) {}
    }

    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("desktop.db");
    let tokio_rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let store = radar_storage::DesktopStore::open(&db_path).unwrap();
    let engine = radar_desktop::DesktopEngine::new(
        store.clone(),
        Arc::new(StubTransport),
        Arc::new(radar_core::SystemClock),
        Arc::new(NoopSink),
    );

    let now = Utc::now();
    // Oldest row (id 1) sits outside the 500-row in-memory slice after inserting 605 rows.
    let old_job = store
        .insert_incoming_job(
            &ScrapedJob {
                platform: Platform::Mostaql,
                external_id: "old-archive-1".into(),
                title: "تَطْـوِير مَنَصَّة deeparchive".into(),
                description: "Older than 500 rows with AI requirement".into(),
                url: "https://mostaql.com/project/old-archive-1".into(),
                budget_min: Some(300.0),
                budget_max: Some(600.0),
                currency: Some("USD".into()),
                budget_raw: Some("$300 - $600".into()),
                category: None,
                skills: vec!["AI".into()],
                offers_count: Some(2),
                project_type: None,
                renew_every: None,
                renew_raw: None,
                duration_raw: None,
                duration_days: None,
                project_status: None,
                client_metrics_json: None,
                posted_at: Some(now),
                posted_raw: None,
                scraped_at: now,
            },
            JobSource::Server,
            Some(1),
            &[],
            NotificationState::NotMatched,
        )
        .unwrap()
        .unwrap();

    for i in 2..=605 {
        store
            .insert_incoming_job(
                &ScrapedJob {
                    platform: Platform::Kafiil,
                    external_id: format!("fill-{i}"),
                    title: format!("Recent job {i}"),
                    description: "General listing".into(),
                    url: format!("https://kafiil.com/project/{i}"),
                    budget_min: None,
                    budget_max: None,
                    currency: None,
                    budget_raw: None,
                    category: None,
                    skills: Vec::new(),
                    offers_count: None,
                    project_type: None,
                    renew_every: None,
                    renew_raw: None,
                    duration_raw: None,
                    duration_days: None,
                    project_status: None,
                    client_metrics_json: None,
                    posted_at: Some(now),
                    posted_raw: None,
                    scraped_at: now,
                },
                JobSource::Server,
                Some(i),
                &[],
                NotificationState::NotMatched,
            )
            .unwrap();
    }

    let s = AppState::from_engine(engine, tokio_rt.handle().clone(), true);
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

    // Without search, only the newest 500 jobs are loaded in memory.
    assert_eq!(rt.state.jobs.len(), 500);
    assert!(!rt.state.jobs.iter().any(|j| j.id == old_job.id));
    let initial_selected = rt.state.selected_job_id;
    assert_ne!(initial_selected, Some(old_job.id));

    // Normalized mixed query with Arabic variants + short token finds the archived row!
    rt.state.search_query = TextEdit::new("تطوير منصه ai");
    rt.state.refresh_search();
    rt.notify_clock_change(ClockChangeKind::SystemClockAdjusted);
    rt.frame(0.0);
    assert_eq!(rt.state.visible_jobs().len(), 1);
    assert_eq!(rt.state.selected_job_id, Some(old_job.id));
    assert!(has_elem(&rt, "job-search-clear"));

    // Selecting/marking read works even for rows outside the 500-row slice.
    rt.state.select_job(old_job.id);
    rt.notify_clock_change(ClockChangeKind::SystemClockAdjusted);
    rt.frame(0.0);
    let reloaded = store
        .get_job_by_composite_key(Platform::Mostaql, "old-archive-1")
        .unwrap()
        .unwrap();
    assert!(reloaded.is_read);

    // Clearing via the clear button restores normal view ordering immediately.
    tap(&mut rt, "job-search-clear");
    assert_eq!(rt.state.search_query.text, "");
    assert!(rt.state.search_results.is_none());
    assert_eq!(rt.state.visible_jobs().len(), 500);
    assert_eq!(rt.state.selected_job_id, initial_selected);
}

#[test]
fn inbox_search_shows_error_callout_separately_from_empty_state_and_wires_applications() {
    let mut s = init_demo();
    s.search_query = TextEdit::new("no_such_listing_xyz");
    s.refresh_search();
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

    // Zero matches -> calm search empty state (no error callout).
    assert!(has_elem(&rt, "inbox-empty"));
    assert!(!has_elem(&rt, "inbox-search-error"));
    assert!(text_inside(&rt, "inbox-empty").contains("No matching jobs"));

    // Real SQLite error -> error callout shown instead of "No matching jobs".
    rt.state.search_error = Some("SQLite error: FTS5 failure".to_string());
    rt.notify_clock_change(ClockChangeKind::SystemClockAdjusted);
    rt.frame(0.0);
    assert!(has_elem(&rt, "inbox-search-error"));
    assert!(!has_elem(&rt, "inbox-empty"));
    assert!(text_inside(&rt, "inbox-search-error").contains("SQLite error: FTS5 failure"));

    tap(&mut rt, "inbox-search-error-clear");
    assert!(rt.state.search_error.is_none());
    assert_eq!(rt.state.search_query.text, "");

    // Applications view search filters Sent and Drafts and shows clear button.
    tap(&mut rt, "nav-applications");
    assert!(has_elem(&rt, "applications-search-input"));
    rt.state.applications_search_query = TextEdit::new("nonexistent");
    rt.state.refresh_applications_search();
    rt.notify_clock_change(ClockChangeKind::SystemClockAdjusted);
    rt.frame(0.0);
    assert!(has_elem(&rt, "applications-search-clear"));
    assert!(text_inside(&rt, "applications-sent-list-empty").contains("No matching applications"));
    tap(&mut rt, "applications-tab-drafts");
    assert!(text_inside(&rt, "applications-drafts-list-empty").contains("No matching drafts"));
    tap(&mut rt, "applications-search-clear");
    assert_eq!(rt.state.applications_search_query.text, "");
    assert!(has_elem(&rt, "applications-drafts-list"));
}

#[test]
fn inbox_detail_renders_refresh_button_and_status_chips_without_clipping() {
    use radar_core::DetailFetchStatus;

    let env = Env {
        system_dark: true,
        scale: 1.0,
    };

    for (status, expected_text) in [
        (DetailFetchStatus::Failed, "Details failed"),
        (DetailFetchStatus::Deferred, "Deferred"),
        (DetailFetchStatus::Unsupported, "Unsupported"),
    ] {
        let mut s = init_demo();
        if let Some(job) = s.jobs.iter_mut().find(|j| j.id == 1) {
            job.detail_status = status;
            job.detail_error = Some("test reason".to_string());
        }
        let mut rt = Runtime::new(s, view, (960.0, 620.0), env);
        rt.poll = Some(poll);
        rt.frame(0.0);

        assert!(has_elem_inside(&rt, "detail-top-bar", "refresh-detail-btn"));
        let btn = rect_of(&rt, "refresh-detail-btn");
        assert!(btn[2] > 0.0 && btn[3] > 0.0);
        assert!(btn[0] >= 0.0 && btn[0] + btn[2] <= 960.0);

        assert!(has_elem(&rt, "detail-status-chip"));
        let chip_text = text_inside(&rt, "detail-status-chip");
        assert!(
            chip_text.contains(expected_text),
            "expected {expected_text:?}, got {chip_text:?}"
        );
        let chip = rect_of(&rt, "detail-status-chip");
        assert!(chip[2] > 0.0 && chip[3] > 0.0);
        assert!(chip[0] >= 0.0 && chip[0] + chip[2] <= 960.0);
    }

    // Ready state renders compact last-fetched age and no failure/deferred chip.
    let s = init_demo();
    let mut rt = Runtime::new(s, view, (1280.0, 800.0), env);
    rt.poll = Some(poll);
    rt.frame(0.0);
    assert!(!has_elem(&rt, "detail-status-chip"));
    assert!(has_elem(&rt, "detail-fetched-age"));
    assert!(has_elem_inside(&rt, "detail-top-bar", "refresh-detail-btn"));
}

#[test]
fn coverage_warning_strip_sources_last_new_job_and_copy_health_report() {
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut s = init_demo();
    let mem = std::sync::Arc::new(radar_desktop::MemoryClipboard::default());
    s.clipboard = mem.clone();
    let now = Utc::now();
    if let Some(snap) = s.server_health.as_mut()
        && let Some(h) = snap
            .platforms
            .iter_mut()
            .find(|h| h.platform == Platform::Khamsat)
    {
        h.last_error = Some("Bearer super-secret-token https://khamsat.com/?k=1 100.64.0.9".into());
        h.coverage_warning = Some(radar_core::CoverageWarning {
            kind: radar_core::CoverageGapKind::OutageGap,
            platform: Platform::Khamsat,
            detected_at: now,
            previous_success_at: Some(now - chrono::Duration::minutes(12)),
            gap_secs: Some(720),
            message: "Possible gap on Khamsat: 12m elapsed between successful polls.".into(),
            acknowledged: false,
        });
    }

    let mut rt = Runtime::new(s, view, (1280.0 * UI_ZOOM, 800.0 * UI_ZOOM), env);
    rt.poll = Some(poll);
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);

    // Coverage warning launches as a persistent toast — never as an inline banner in Inbox.
    assert!(!has_elem(&rt, "coverage-warning-strip"));
    assert_eq!(rt.state.toasts.entries().len(), 1);
    assert_eq!(
        rt.state.toasts.entries()[0]
            .options
            .coverage_warning_platform,
        Some(Platform::Khamsat)
    );
    assert!(
        rt.state.toasts.entries()[0]
            .options
            .message
            .contains("Possible gap on Khamsat")
    );

    // Open Settings -> Sources: verify Last new job, warning callout, and Copy health report.
    tap(&mut rt, "btn-settings");
    tap(&mut rt, "settings-tab-sources");
    assert!(text_inside(&rt, "health-row-khamsat").contains("Last new job"));
    assert!(has_elem(&rt, "src-gap-row-khamsat"));
    assert!(has_elem(&rt, "sources-copy-health-report"));

    tap(&mut rt, "sources-copy-health-report");
    let copied = mem.snapshot();
    assert!(copied.contains("\"last_new_job_at\""));
    assert!(!copied.contains("super-secret-token"));
    assert!(!copied.contains("100.64.0.9"));
    assert!(!copied.contains("khamsat.com/?k=1"));
    assert_eq!(
        rt.state.toasts.entries()[0].options.message,
        "Sanitized health report copied"
    );

    // Dismissing from Sources clears both the row and the Inbox notice strip.
    tap(&mut rt, "src-dismiss-gap-khamsat");
    assert!(!has_elem(&rt, "src-gap-row-khamsat"));
    tap(&mut rt, "settings-close-btn");
    assert!(!has_elem(&rt, "coverage-warning-strip"));
}

fn make_live_job(
    id: i64,
    platform: Platform,
    title: &str,
    matched_profile_ids: Vec<i64>,
) -> DesktopJob {
    let now = Utc::now();
    DesktopJob {
        id,
        server_seq_id: Some(100 + id),
        source: JobSource::Server,
        job: ScrapedJob {
            platform,
            external_id: format!("ext-{id}"),
            title: title.to_string(),
            description: format!("Description for {title}"),
            url: format!("https://example.com/jobs/{id}"),
            budget_min: Some(250.0),
            budget_max: Some(500.0),
            currency: Some("USD".into()),
            budget_raw: Some("$250 - $500".into()),
            category: Some("برمجة، تطوير المواقع والتطبيقات".into()),
            skills: vec!["Rust".into()],
            offers_count: Some(2),
            project_type: Some(radar_core::ProjectType::Fixed),
            renew_every: None,
            renew_raw: None,
            duration_raw: Some("7 days".into()),
            duration_days: Some(7),
            project_status: None,
            client_metrics_json: None,
            posted_at: Some(now),
            posted_raw: Some("just now".into()),
            scraped_at: now,
        },
        is_read: false,
        is_bookmarked: false,
        is_applied: false,
        is_hidden: false,
        is_matched: !matched_profile_ids.is_empty(),
        matched_profile_ids,
        notification_state: NotificationState::Dispatched,
        detail_status: radar_core::DetailFetchStatus::Ready,
        detail_fetched_at: Some(now),
        detail_last_attempt_at: Some(now),
        detail_error: None,
        notes: None,
    }
}

#[test]
fn inbox_new_jobs_auto_insert_vs_defer_and_post_blur_note_states() {
    use radar_desktop::ui::state::{NoteSaveState, should_defer_new_arrivals};

    // At top and idle: auto-inserts immediately without raising banner.
    let mut s = init_demo();
    assert!(s.list_at_top);
    assert!(!should_defer_new_arrivals(&s));
    let inserted = s.ingest_ui_job(make_live_job(
        50,
        Platform::Mostaql,
        "Idle Rust job",
        vec![1],
    ));
    assert!(inserted);
    assert!(s.pending_new_job_ids.is_empty());
    assert_eq!(s.visible_jobs()[0].id, 50);

    // Scrolled down: defers behind pending_new_job_ids.
    s.list_at_top = false;
    assert!(should_defer_new_arrivals(&s));
    let deferred = s.ingest_ui_job(make_live_job(
        51,
        Platform::Mostaql,
        "Scrolled job",
        vec![1],
    ));
    assert!(!deferred);
    assert_eq!(s.pending_new_job_ids.len(), 1);
    assert!(s.pending_new_job_ids.contains(&51));
    assert_eq!(s.visible_jobs()[0].id, 50);
    s.flush_pending_new_jobs();
    s.list_at_top = true;

    // Open modals defer arrivals.
    s.settings_open = true;
    assert!(should_defer_new_arrivals(&s));
    s.settings_open = false;

    s.filter_form_open = true;
    assert!(should_defer_new_arrivals(&s));
    s.filter_form_open = false;

    s.cmd_palette_open = true;
    assert!(should_defer_new_arrivals(&s));
    s.cmd_palette_open = false;

    s.open_composer_for_job(50);
    assert!(should_defer_new_arrivals(&s));
    s.composer = None;

    // Focused inline editor defers arrivals.
    s.inline_editor_focused = true;
    assert!(should_defer_new_arrivals(&s));
    s.inline_editor_focused = false;

    // #35 post-blur note states keep arrivals deferred even after focus leaves the note field.
    for state in [
        NoteSaveState::Unsaved,
        NoteSaveState::Saving,
        NoteSaveState::SaveFailed,
    ] {
        s.note_save_state = state;
        assert!(
            should_defer_new_arrivals(&s),
            "expected deferral during post-blur state {state:?}"
        );
    }

    // Returning to Clean or Saved resumes live auto-insertion.
    for state in [NoteSaveState::Clean, NoteSaveState::Saved] {
        s.note_save_state = state;
        assert!(
            !should_defer_new_arrivals(&s),
            "expected no deferral during state {state:?}"
        );
    }
}

#[test]
fn inbox_new_jobs_filtering_dedup_and_in_place_update() {
    let mut s = init_demo();
    s.list_at_top = false;
    s.platform_filters = vec![Platform::Mostaql];

    // Non-matching platform must not raise banner count.
    assert!(!s.ingest_ui_job(make_live_job(
        60,
        Platform::Khamsat,
        "Khamsat Rust",
        vec![1]
    )));
    assert!(s.pending_new_job_ids.is_empty());

    // Unmatched job raises banner count on Inbox when no profile filter is selected,
    // and is filtered out when a specific profile filter is active.
    s.active_profile_filter = Some(1);
    assert!(!s.ingest_ui_job(make_live_job(61, Platform::Mostaql, "Unmatched", vec![])));
    assert!(s.pending_new_job_ids.is_empty());
    s.active_profile_filter = None;
    assert!(!s.ingest_ui_job(make_live_job(
        65,
        Platform::Mostaql,
        "Unmatched All",
        vec![]
    )));
    assert_eq!(s.pending_new_job_ids.len(), 1);
    s.flush_pending_new_jobs();
    assert!(s.pending_new_job_ids.is_empty());

    // Matching Mostaql job raises count to 1.
    let mut j62 = make_live_job(62, Platform::Mostaql, "First title", vec![1]);
    assert!(!s.ingest_ui_job(j62.clone()));
    assert_eq!(s.pending_new_job_ids.len(), 1);

    // Repeated Stage 2 event for same job.id deduplicates and keeps count at 1.
    j62.job.title = "Updated Stage 2 title".into();
    j62.job.offers_count = Some(9);
    assert!(!s.ingest_ui_job(j62));
    assert_eq!(s.pending_new_job_ids.len(), 1);

    // Stage 2 update to already-visible job updates in place without raising banner or reordering.
    let order_before: Vec<i64> = s.jobs.iter().map(|j| j.id).collect();
    let mut vis_update = s.jobs.iter().find(|j| j.id == 1).unwrap().clone();
    vis_update.job.description = "Stage 2 refreshed description".into();
    assert!(s.ingest_ui_job(vis_update));
    assert_eq!(s.pending_new_job_ids.len(), 1);
    assert_eq!(
        s.jobs.iter().map(|j| j.id).collect::<Vec<_>>(),
        order_before
    );
    assert_eq!(
        s.jobs.iter().find(|j| j.id == 1).unwrap().job.description,
        "Stage 2 refreshed description"
    );

    // Flushed payload reflects the latest Stage 2 update for job 62.
    s.flush_pending_new_jobs();
    let revealed = s.jobs.iter().find(|j| j.id == 62).unwrap();
    assert_eq!(revealed.job.title, "Updated Stage 2 title");
    assert_eq!(revealed.job.offers_count, Some(9));

    // Active search query excludes non-matching arrivals from the banner count.
    s.search_query = TextEdit::new("rust");
    s.refresh_search();
    let mut non_match = make_live_job(63, Platform::Mostaql, "Design brochure", vec![1]);
    non_match.job.skills = vec!["Figma".into()];
    assert!(!s.ingest_ui_job(non_match));
    assert!(s.pending_new_job_ids.is_empty());

    assert!(!s.ingest_ui_job(make_live_job(
        64,
        Platform::Mostaql,
        "Rust async CLI",
        vec![1]
    )));
    assert_eq!(s.pending_new_job_ids.len(), 1);
}

#[test]
fn inbox_new_jobs_reveal_preserves_selection_and_view_changes_flush() {
    use radar_desktop::ui::state::NoteSaveState;

    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut s = init_demo();
    s.selected_job_id = Some(2);
    // Defer arrivals via #35 post-blur Unsaved state since the 3 demo jobs do not overflow vertically.
    s.note_save_state = NoteSaveState::Unsaved;

    let mut rt = Runtime::new(s, view, (1280.0, 800.0), env);
    rt.poll = Some(poll);
    rt.frame(0.0);
    assert!(!has_elem(&rt, "inbox-new-jobs-banner"));

    // Singular label for 1 pending job.
    rt.update(|s, _| {
        s.ingest_ui_job(make_live_job(70, Platform::Mostaql, "New Rust 70", vec![1]));
    });
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }
    assert!(has_elem(&rt, "inbox-new-jobs-banner"));
    assert!(text_inside(&rt, "inbox-new-jobs-banner").contains("1 new job"));
    assert!(!text_inside(&rt, "inbox-new-jobs-banner").contains("1 new jobs"));

    // Plural label for 2 pending jobs.
    rt.update(|s, _| {
        s.ingest_ui_job(make_live_job(71, Platform::Mostaql, "New Rust 71", vec![1]));
    });
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }
    assert!(text_inside(&rt, "inbox-new-jobs-banner").contains("2 new jobs"));

    // Clicking the banner reveals rows at the top while keeping selected_job_id locked to 2.
    tap(&mut rt, "inbox-new-jobs-banner");
    assert!(rt.state.pending_new_job_ids.is_empty());
    assert!(!has_elem(&rt, "inbox-new-jobs-banner"));
    assert_eq!(rt.state.selected_job_id, Some(2));
    assert_eq!(rt.state.visible_jobs()[0].id, 71);
    assert_eq!(rt.state.visible_jobs()[1].id, 70);

    // Changing profile filter, platform filter, project type filter, search, and sidebar view all flush.
    rt.state.list_at_top = false;
    rt.state
        .ingest_ui_job(make_live_job(72, Platform::Mostaql, "New Rust 72", vec![1]));
    assert_eq!(rt.state.pending_new_job_ids.len(), 1);
    rt.state.toggle_profile_filter(1);
    assert!(rt.state.pending_new_job_ids.is_empty());
    rt.state.toggle_profile_filter(1);

    rt.state
        .ingest_ui_job(make_live_job(73, Platform::Mostaql, "New Rust 73", vec![1]));
    assert_eq!(rt.state.pending_new_job_ids.len(), 1);
    rt.state.toggle_platform_filter(Platform::Mostaql);
    assert!(rt.state.pending_new_job_ids.is_empty());

    rt.state
        .ingest_ui_job(make_live_job(74, Platform::Mostaql, "New Rust 74", vec![1]));
    assert_eq!(rt.state.pending_new_job_ids.len(), 1);
    rt.state
        .set_project_type_filter(radar_core::ProjectTypeFilter::Fixed);
    assert!(rt.state.pending_new_job_ids.is_empty());

    rt.state
        .ingest_ui_job(make_live_job(75, Platform::Mostaql, "New Rust 75", vec![1]));
    assert_eq!(rt.state.pending_new_job_ids.len(), 1);
    rt.state.clear_search();
    assert!(rt.state.pending_new_job_ids.is_empty());

    rt.state
        .ingest_ui_job(make_live_job(76, Platform::Mostaql, "New Rust 76", vec![1]));
    assert_eq!(rt.state.pending_new_job_ids.len(), 1);
    rt.state.set_sidebar_view(SidebarView::Bookmarked);
    assert!(rt.state.pending_new_job_ids.is_empty());

    // Saving/deleting a filter profile flushes pending arrivals.
    rt.state.set_sidebar_view(SidebarView::Inbox);
    rt.state.platform_filters.clear();
    rt.state
        .ingest_ui_job(make_live_job(77, Platform::Mostaql, "New Rust 77", vec![1]));
    assert_eq!(rt.state.pending_new_job_ids.len(), 1);
    rt.state.open_edit_filter(1);
    rt.state.save_draft_profile();
    assert!(rt.state.pending_new_job_ids.is_empty());
    assert!(rt.state.jobs.iter().any(|j| j.id == 77));
}

#[test]
fn inbox_new_jobs_live_store_notifications_decoupled() {
    use radar_core::NotificationDispatchMode;
    use radar_desktop::ui::state::NoteSaveState;
    use std::sync::{Arc, Mutex};

    struct DecoupledSink {
        notified: Arc<Mutex<Vec<String>>>,
        badges: Arc<Mutex<Vec<u32>>>,
    }
    impl radar_core::NotificationTraySink for DecoupledSink {
        fn notify_job(&self, job: &ScrapedJob, _: &[String]) -> Result<(), String> {
            self.notified.lock().unwrap().push(job.external_id.clone());
            Ok(())
        }
        fn notify_job_summary(&self, _: Platform, _: usize) -> Result<(), String> {
            Ok(())
        }
        fn notify_health_warning(&self, _: &radar_core::HealthWarning) -> Result<(), String> {
            Ok(())
        }
        fn notify_admin_message(&self, _: &str, _: &str, _: Option<&str>) -> Result<(), String> {
            Ok(())
        }
        fn notify_test(&self) -> Result<(), String> {
            Ok(())
        }
        fn set_unread_badge(&self, c: u32) {
            self.badges.lock().unwrap().push(c);
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("desktop.db");
    let tokio_rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let notified = Arc::new(Mutex::new(Vec::new()));
    let badges = Arc::new(Mutex::new(Vec::new()));
    struct DaytimeClock;
    impl radar_core::Clock for DaytimeClock {
        fn now_utc(&self) -> chrono::DateTime<Utc> {
            chrono::TimeZone::with_ymd_and_hms(&Utc, 2026, 12, 25, 10, 0, 0).unwrap()
        }
    }

    let store = radar_storage::DesktopStore::open(&db_path).unwrap();
    let engine = radar_desktop::DesktopEngine::new(
        store.clone(),
        Arc::new(StubTransport),
        Arc::new(DaytimeClock),
        Arc::new(DecoupledSink {
            notified: Arc::clone(&notified),
            badges: Arc::clone(&badges),
        }),
    );

    let seed = make_live_job(1, Platform::Mostaql, "Initial Rust job", vec![]).job;
    let first = engine
        .ingest_job_with_mode(
            &seed,
            JobSource::Server,
            Some(1),
            NotificationDispatchMode::Live,
        )
        .unwrap()
        .unwrap();

    let mut state = AppState::from_engine(engine.clone(), tokio_rt.handle().clone(), true);
    assert_eq!(state.jobs.len(), 1);
    assert_eq!(state.selected_job_id, Some(first.id));
    assert_eq!(state.unread_inbox_count, 1);

    // Put UI into #35 post-blur Unsaved state so incoming live job must defer in the list.
    state.inline_editor_focused = false;
    state.note_save_state = NoteSaveState::Unsaved;

    let mut incoming_scraped =
        make_live_job(2, Platform::Mostaql, "Urgent live Rust job", vec![]).job;
    incoming_scraped.external_id = "ext-live-2".into();
    let second = engine
        .ingest_job_with_mode(
            &incoming_scraped,
            JobSource::Server,
            Some(2),
            NotificationDispatchMode::Live,
        )
        .unwrap()
        .unwrap();
    state.reload_from_store();

    // Notifications and tray badge fired immediately while the UI list held back reflow.
    assert!(notified.lock().unwrap().contains(&"ext-live-2".to_string()));
    assert_eq!(badges.lock().unwrap().last().copied(), Some(2));
    assert_eq!(state.unread_inbox_count, 2);
    assert_eq!(state.jobs.len(), 1);
    assert_eq!(state.pending_new_job_ids.len(), 1);
    assert!(state.pending_new_job_ids.contains(&second.id));
    assert_eq!(state.selected_job_id, Some(first.id));

    // Stage 2 update to the already-visible first job updates in place without raising count.
    let mut updated_first = seed.clone();
    updated_first.description = "Updated from Stage 2".into();
    let server_job = radar_core::ServerJob {
        seq_id: 1,
        job: updated_first,
        detail_status: radar_core::DetailFetchStatus::Ready,
        detail_fetched_at: Some(Utc::now()),
        detail_last_attempt_at: Some(Utc::now()),
        detail_error: None,
    };
    store
        .upsert_server_job(
            &server_job,
            JobSource::Server,
            &[],
            NotificationState::NotMatched,
        )
        .unwrap();
    state.reload_from_store();
    assert_eq!(state.pending_new_job_ids.len(), 1);
    assert_eq!(state.jobs[0].job.description, "Updated from Stage 2");

    // Flushing reveals the deferred job and preserves selected_job_id.
    state.flush_pending_new_jobs();
    assert!(state.pending_new_job_ids.is_empty());
    assert_eq!(state.jobs.len(), 2);
    assert_eq!(state.selected_job_id, Some(first.id));
}

#[test]
fn inbox_new_jobs_banner_layout_and_scroll_tracking_at_960x620_and_1280x800() {
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };

    for (w, h) in [(960.0_f32, 620.0_f32), (1280.0_f32, 800.0_f32)] {
        let mut s = init_demo();
        s.list_at_top = false;
        for id in [80_i64, 81, 82] {
            s.ingest_ui_job(make_live_job(
                id,
                Platform::Mostaql,
                &format!("Rust listing {id}"),
                vec![1],
            ));
        }

        let mut rt = Runtime::new(s, view, (w, h), env);
        rt.poll = Some(poll);
        rt.frame(0.0);

        let top_rect = rect_of(&rt, "inbox-list-top");
        let strip_rect = rect_of(&rt, "inbox-new-jobs-strip");
        let banner_rect = rect_of(&rt, "inbox-new-jobs-banner");
        let scroll_rect = rect_of(&rt, "inbox-list-scroll");
        let pane_rect = rect_of(&rt, "inbox-list-pane");

        assert!(banner_rect[2] > 0.0 && banner_rect[3] > 0.0);
        assert!(
            strip_rect[1] >= top_rect[1] + top_rect[3] - 0.5,
            "banner strip overlapped header at {w}x{h}: strip={strip_rect:?} top={top_rect:?}"
        );
        assert!(
            scroll_rect[1] >= strip_rect[1] + strip_rect[3] - 0.5,
            "banner strip overlapped list scroll viewport at {w}x{h}: strip={strip_rect:?} scroll={scroll_rect:?}"
        );
        assert!(
            banner_rect[0] >= pane_rect[0] - 0.5
                && banner_rect[0] + banner_rect[2] <= pane_rect[0] + pane_rect[2] + 0.5,
            "banner overflowed list pane horizontally at {w}x{h}: banner={banner_rect:?} pane={pane_rect:?}"
        );
        assert!(text_inside(&rt, "inbox-new-jobs-banner").contains("3 new jobs"));
    }

    // Real scroll viewport offset tracking toggles `list_at_top` around LIST_AT_TOP_THRESHOLD_PX.
    let mut s = init_demo();
    for id in 200_i64..220 {
        s.jobs.push(make_live_job(
            id,
            Platform::Mostaql,
            &format!("Scrollable job {id}"),
            vec![1],
        ));
    }
    let mut rt = Runtime::new(s, view, (1280.0, 800.0), env);
    rt.poll = Some(poll);
    rt.frame(0.0);
    assert!(rt.state.list_at_top);

    rt.update(|_, tx| tx.scroll_to_y("inbox-list-scroll", 120.0));
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }
    assert!(!rt.state.list_at_top);

    rt.update(|s, _| {
        s.ingest_ui_job(make_live_job(
            999,
            Platform::Mostaql,
            "Deferred while scrolled",
            vec![1],
        ));
    });
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }
    assert!(has_elem(&rt, "inbox-new-jobs-banner"));

    tap(&mut rt, "inbox-new-jobs-banner");
    for _ in 0..25 {
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.state.pending_new_job_ids.is_empty());
    assert!(!has_elem(&rt, "inbox-new-jobs-banner"));
    assert!(rt.state.list_at_top);
    assert_eq!(rt.state.visible_jobs()[0].id, 999);
}

#[test]
fn private_notes_shared_editor_inbox_and_bookmarked_rtl_ltr() {
    let mut state = AppState::empty();
    state.seed_demo_data();
    // Job 3 is bookmarked and linked to `sent_applications[0]` in demo data.
    if let Some(j) = state.jobs.iter_mut().find(|j| j.id == 3) {
        j.notes = Some("ملاحظة محفوظة مسبقا".into());
    }
    state.sync_note_editor_for_selection();

    let mut rt = Runtime::new(state, view, (1220.0, 760.0), Env::default());
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }

    // Card indicator appears only on job 3 (which has a saved note).
    assert!(rt.find("job-note-indicator-1").is_none());
    assert!(rt.find("job-note-indicator-3").is_some());
    // Toolbar sticky-note icon starts closed for job 1 (no bottom notes bar on Inbox).
    assert!(rt.find("detail-note-btn").is_some());
    assert!(rt.find("detail-private-notes").is_none());
    assert!(!rt.state.note_popover_open);

    // Clicking the note icon opens the floating popover with the RTL/LTR editor and View all notes link.
    let (tx, ty) = rt.find("detail-note-btn").unwrap();
    rt.pointer_down(tx, ty);
    rt.pointer_up(tx, ty);
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.state.note_popover_open);
    assert!(rt.find("detail-private-notes-input").is_some());
    assert!(rt.find("detail-view-all-notes-btn").is_some());

    // Editing marks Unsaved; switching to Bookmarked flushes the note and loads job 3's note
    // into the SAME shared `note_editor` buffer (zero duplicate per-view note state).
    rt.state.note_editor = rune::TextEdit::new("  Ask about WASM budget\nاسأل عن المدة  ");
    rt.state.on_note_editor_changed();
    assert_eq!(
        rt.state.note_save_state,
        radar_desktop::ui::state::NoteSaveState::Unsaved
    );

    rt.state.set_sidebar_view(SidebarView::Bookmarked);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state
            .jobs
            .iter()
            .find(|j| j.id == 1)
            .unwrap()
            .notes
            .as_deref(),
        Some("Ask about WASM budget\nاسأل عن المدة")
    );
    assert_eq!(rt.state.selected_job_id, Some(3));
    assert_eq!(rt.state.note_job_id, Some(3));
    assert_eq!(rt.state.note_editor.text, "ملاحظة محفوظة مسبقا");
    assert!(!rt.state.note_popover_open);
    assert!(rt.find("job-note-indicator-3").is_some());

    // Sidebar Notes page lists saved notes cleanly with NO Propose button and NO #id header label.
    rt.update(|s, _| s.open_notes_for_job(3));
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(rt.state.sidebar_view, SidebarView::Notes);
    assert!(rt.find("view-notes").is_some());
    assert!(rt.find("notes-page-editor").is_some());
    assert!(rt.find("notes-open-source-btn").is_some());
    assert!(rt.find("propose-btn").is_none());
    let notes_top_txt = text_inside(&rt, "notes-detail-top");
    assert!(!notes_top_txt.contains('#'), "got: {notes_top_txt}");
    assert!(!notes_top_txt.contains("Job note"), "got: {notes_top_txt}");
    rt.update(|s, _| s.set_sidebar_view(SidebarView::Bookmarked));
    rt.frame(1.0 / 60.0);

    // Detail top bar omits #id, puts Open in browser right of Propose, and toggles right inspector.
    assert!(!text_inside(&rt, "detail-top-bar").contains('#'));
    let propose_rect = rect_of(&rt, "propose-btn");
    let open_rect = rect_of(&rt, "open-in-browser");
    let inspector_rect = rect_of(&rt, "detail-inspector-toggle-btn");
    assert!(open_rect[0] >= propose_rect[0] + propose_rect[2] - 1.0);
    assert!(inspector_rect[0] >= open_rect[0] + open_rect[2] - 1.0);
    assert!(rt.state.inspector_open);
    tap(&mut rt, "detail-inspector-toggle-btn");
    assert!(!rt.state.inspector_open);
    assert!(rt.find("inbox-inspector-rail-3").is_none());
    tap(&mut rt, "detail-inspector-toggle-btn");
    assert!(rt.state.inspector_open);

    // Updating job 3's note updates linked `sent_applications` in memory too.
    rt.update(|s, _| {
        s.note_editor = rune::TextEdit::new("Updated bookmarked note");
        s.on_note_editor_changed();
        assert!(s.flush_active_note());
    });
    assert_eq!(
        rt.state.sent_applications[0].notes.as_deref(),
        Some("Updated bookmarked note")
    );

    // Clearing to whitespace normalizes to None and removes the card indicator.
    rt.update(|s, _| {
        s.note_editor = rune::TextEdit::new("   \n\t  ");
        s.on_note_editor_changed();
        assert!(s.flush_active_note());
    });
    assert_eq!(
        rt.state.jobs.iter().find(|j| j.id == 3).unwrap().notes,
        None
    );
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.find("job-note-indicator-3").is_none());

    // Refreshing an active job in place preserves an unsaved note buffer.
    rt.state.note_editor = rune::TextEdit::new("Unsaved typing during refresh");
    rt.state.on_note_editor_changed();
    let refreshed = rt.state.jobs.iter().find(|j| j.id == 3).unwrap().clone();
    rt.state.ingest_ui_job(refreshed);
    assert_eq!(rt.state.note_editor.text, "Unsaved typing during refresh");
}

#[test]
fn notes_page_loads_saved_note_text_when_switching_from_unnoted_inbox_job() {
    let mut state = AppState::empty();
    state.seed_demo_data();
    // Ensure job 1 (selected in Inbox) has NO note, while job 3 has note "No".
    if let Some(j1) = state.jobs.iter_mut().find(|j| j.id == 1) {
        j1.notes = None;
    }
    if let Some(j3) = state.jobs.iter_mut().find(|j| j.id == 3) {
        j3.notes = Some("No".into());
    }
    state.sent_applications.clear();
    state.selected_job_id = Some(1);
    state.note_job_id = None;
    state.sync_note_editor_for_selection();
    assert_eq!(state.note_job_id, Some(1));
    assert_eq!(state.note_editor.text, "");

    let mut rt = Runtime::new(
        state,
        view,
        (1280.0 * UI_ZOOM, 800.0 * UI_ZOOM),
        Env::default(),
    );
    for _ in 0..2 {
        rt.frame(1.0 / 60.0);
    }

    // Switching to Notes MUST flush/switch off job 1 and display job 3's saved note "No".
    rt.update(|s, _| s.set_sidebar_view(SidebarView::Notes));
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(rt.state.note_job_id, Some(3));
    assert_eq!(rt.state.note_editor.text, "No");
    assert_eq!(
        rt.state.note_save_state,
        radar_desktop::ui::state::NoteSaveState::Clean
    );
}

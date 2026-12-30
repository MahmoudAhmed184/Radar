use chrono::{Duration as ChronoDuration, TimeZone, Utc};
use radar_core::{
    DesktopJob, JobCategory, JobSource, NotificationState, Platform, ScrapedJob, ThemeMode,
    parser_for,
};
use radar_desktop::ServerConnectionState;
use radar_desktop::ui::state::{AppState, InboxTab, SettingsTab, SidebarView, TOAST_TIMEOUT_SECS};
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
    assert_eq!(rt.state.settings_tab, SettingsTab::General);
    assert_eq!(rt.state.theme_mode, ThemeMode::Auto);

    // Switch theme via native pill SegmentedControl in Appearance.
    tap(&mut rt, "settings-tab-appearance");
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
    rt.update(|_, tx| tx.scroll_to_y("settings-nav-scroll", 400.0));
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    tap(&mut rt, "settings-tab-server");
    rt.state.server_url_input = TextEdit::new("ftp://bad.example");
    tap(&mut rt, "server-url-save");
    assert!(rt.state.server_url_error.is_some());
    assert!(!has_elem(&rt, "server-url-error-callout"));
    rt.update(|_, tx| tx.scroll_to_y("settings-nav-scroll", 0.0));
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    tap(&mut rt, "settings-tab-platforms");
    tap(&mut rt, "platforms-scope-mostaql");
    assert!(has_elem(&rt, "fb-mostaql"));
    tap(&mut rt, "fb-mostaql");
    assert!(
        rt.state
            .local_scrapers
            .iter()
            .find(|e| e.platform == Platform::Mostaql)
            .unwrap()
            .enabled
    );
    assert!(has_elem(&rt, "src-enabled-mostaql"));
    assert!(has_elem(&rt, "src-alerts-mostaql"));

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
fn inbox_toast_category_and_notes_switch_share_runtime() {
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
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
    if let Some(j1) = s.jobs.iter_mut().find(|j| j.id == 1) {
        j1.notes = None;
    }
    if let Some(j3) = s.jobs.iter_mut().find(|j| j.id == 3) {
        j3.notes = Some("No".into());
    }
    s.sent_applications.clear();
    s.selected_job_id = Some(1);
    s.note_job_id = None;
    s.sync_note_editor_for_selection();

    let mut rt = Runtime::new(s, view, (1280.0 * UI_ZOOM, 800.0 * UI_ZOOM), env);
    rt.poll = Some(poll);
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);

    // 1. Toast auto-dismisses after TOAST_TIMEOUT_SECS.
    tap(&mut rt, "job-bookmark-1");
    assert_eq!(rt.state.toasts.entries().len(), 1);
    rt.frame(TOAST_TIMEOUT_SECS - 0.5);
    assert_eq!(rt.state.toasts.entries().len(), 1);
    rt.frame(0.7);
    assert!(rt.state.toasts.entries().is_empty());

    // 2. Detail inspector displays raw category or Uncategorized for legacy/blank/missing.
    assert!(text_inside(&rt, "inbox-inspector-rail-1").contains("برمجة، تطوير المواقع والتطبيقات"));
    rt.update(|st, _| st.select_job(2));
    rt.frame(0.0);
    let rail = text_inside(&rt, "inbox-inspector-rail-2");
    assert!(rail.contains("Uncategorized") && !rail.contains("community_requests"));
    for id in [5, 6] {
        rt.update(|st, _| st.select_job(id));
        rt.frame(0.0);
        assert!(text_inside(&rt, &format!("inbox-inspector-rail-{id}")).contains("Uncategorized"));
    }

    // 3. Switching from an unnoted inbox job to Notes loads job 3's saved note.
    rt.update(|st, _| st.select_job(1));
    rt.frame(0.0);
    rt.update(|st, _| st.set_sidebar_view(SidebarView::Notes));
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
        offers_count_is_lower_bound: false,
        project_type: None,
        renew_every: None,
        renew_raw: None,
        duration_raw: None,
        duration_days: None,
        project_status: None,
        client_metrics_json: None,
        attachments_json: None,
        last_activity_at: None,
        agreed_price: None,
        agreed_duration_days: None,
        views_count: None,
        work_started_at: None,
        completed_at: None,
        category_id: None,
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
    // #24: when posted_at is None and posted_raw is non-empty, display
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
                    offers_count_is_lower_bound: false,
                    project_type: None,
                    renew_every: None,
                    renew_raw: None,
                    duration_raw: None,
                    duration_days: None,
                    project_status: None,
                    client_metrics_json: None,
                    attachments_json: None,
                    last_activity_at: None,
                    agreed_price: None,
                    agreed_duration_days: None,
                    views_count: None,
                    work_started_at: None,
                    completed_at: None,
                    category_id: None,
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

    // Create an active filter matching only "Rust" -> badge, Unread tab, and Inbox all drop to 1.
    rt.state.open_new_filter();
    rt.state.draft.name = TextEdit::new("Rust");
    rt.state.draft.include_keywords = TextEdit::new("rust");
    rt.state.save_draft_profile();
    rt.frame(0.0);
    assert_eq!(rt.state.unread_inbox_count, 1);
    assert_eq!(rt.state.inbox_tab_counts(), (1, 1));
    assert_eq!(rt.state.visible_jobs().len(), 1);
    assert_eq!(badges.lock().unwrap().last().copied(), Some(1));

    // Selecting that profile filter keeps Inbox narrowed to the 1 matching job.
    let pid = rt.state.profiles[0].id;
    rt.state.toggle_profile_filter(pid);
    rt.frame(0.0);
    assert_eq!(rt.state.visible_jobs().len(), 1);

    // Disable the active profile -> profile filter clears, Inbox, tab counts & badge return to 2!
    rt.state.toggle_filter_enabled(pid);
    rt.frame(0.0);
    assert_eq!(rt.state.active_profile_filter, None);
    assert_eq!(rt.state.unread_inbox_count, 2);
    assert_eq!(rt.state.inbox_tab_counts(), (2, 2));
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
        result: Arc<Mutex<Result<(), String>>>,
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
            self.result.lock().unwrap().clone()
        }
        fn set_unread_badge(&self, _: u32) {}
    }

    let night_utc = Utc.with_ymd_and_hms(2026, 12, 23, 23, 0, 0).unwrap();
    let night_wall = UNIX_EPOCH + Duration::from_secs(night_utc.timestamp() as u64);
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };

    let dir = tempfile::tempdir().unwrap();
    let tokio_rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let calls = Arc::new(Mutex::new(0usize));
    let result = Arc::new(Mutex::new(Ok(())));
    let store = radar_storage::DesktopStore::open(dir.path().join("desktop.db")).unwrap();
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
            result: Arc::clone(&result),
        }),
    );
    let mut s = AppState::from_engine(engine, tokio_rt.handle().clone(), true);
    s.open_settings(SettingsTab::Notifications);
    let mut rt = Runtime::new(s, view, (1220.0 * UI_ZOOM, 760.0 * UI_ZOOM), env);
    rt.poll = Some(poll);
    rt.set_wall_time(night_wall);
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);

    for (idx, expected) in [Ok(()), Err("notification service unavailable".to_string())]
        .into_iter()
        .enumerate()
    {
        *result.lock().unwrap() = expected.clone();
        tap(&mut rt, "send-test-notification-btn");
        for _ in 0..50 {
            if !rt.state.test_notification_sending {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(*calls.lock().unwrap(), idx + 1);
        assert!(!has_elem(&rt, "test-notification-feedback"));
        let msg = &rt.state.toasts.entries().last().unwrap().options.message;
        match expected {
            Ok(()) => assert_eq!(msg, "Test notification sent"),
            Err(err) => assert!(
                msg.contains("Test notification failed") && msg.contains(&err),
                "unexpected toast: {msg}"
            ),
        }
    }
}

#[test]
fn chrome_modes_titlebar_toggle_and_unread_dot_share_runtime() {
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(init_demo(), view, (1220.0 * UI_ZOOM, 760.0 * UI_ZOOM), env);

    // 1. Fallback mode (zero chrome insets) hides custom titlebar and restores sidebar brand/toggle.
    rt.set_chrome_insets(ChromeInsets::default());
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);
    assert!(!has_elem(&rt, "titlebar"));
    assert!(!has_elem(&rt, "titlebar-divider"));
    assert!(has_elem(&rt, "sidebar-brand"));
    assert!(has_elem(&rt, "sidebar-toggle"));

    // 2. Integrated mode shows titlebar, moves brand/toggle/inspector toggle into titlebar, clears right inset.
    rt.set_chrome_insets(ChromeInsets::new(0.0, 114.0 * UI_ZOOM, 38.0 * UI_ZOOM));
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);
    assert!(!has_elem(&rt, "sidebar-brand"));
    assert!(has_elem_inside(&rt, "titlebar", "titlebar-brand"));
    assert!(has_elem_inside(&rt, "titlebar", "sidebar-toggle"));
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
    assert!(inspector_btn[0] + inspector_btn[2] <= 1220.0 - 114.0 + 0.5);

    // 3. Sidebar toggle label & unread dot appear only when collapsed with unread > 0.
    assert!(rt.state.unread_inbox_count > 0 && rt.state.sidebar.is_open());
    assert!(!has_elem(&rt, "sidebar-toggle-unread"));
    assert_eq!(
        elem_of(&rt, "sidebar-toggle").label.as_deref(),
        Some("Hide sidebar")
    );

    tap(&mut rt, "sidebar-toggle");
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }
    assert!(!rt.state.sidebar.is_open());
    assert_eq!(
        elem_of(&rt, "sidebar-toggle").label.as_deref(),
        Some("Show sidebar")
    );
    assert!(has_elem_inside(
        &rt,
        "sidebar-toggle",
        "sidebar-toggle-unread"
    ));

    rt.update(|s, _| s.unread_inbox_count = 0);
    rt.frame(1.0 / 60.0);
    assert!(!has_elem(&rt, "sidebar-toggle-unread"));

    rt.update(|s, _| s.unread_inbox_count = 2);
    rt.frame(1.0 / 60.0);
    assert!(has_elem_inside(
        &rt,
        "sidebar-toggle",
        "sidebar-toggle-unread"
    ));

    tap(&mut rt, "sidebar-toggle");
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.state.sidebar.is_open());
    assert!(!has_elem(&rt, "sidebar-toggle-unread"));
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
    s.open_settings(SettingsTab::Platforms);
    let mut rt = Runtime::new(s, view, (1280.0 * UI_ZOOM, 800.0 * UI_ZOOM), env);
    rt.poll = Some(poll);
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);

    // Platforms tab initially shows warning dot because Mostaql is Warning and Khamsat is Backoff.
    assert!(has_elem(&rt, "settings-tab-platforms-dot"));
    let initial_mostaql_txt = text_inside(&rt, "health-row-mostaql");
    assert!(
        initial_mostaql_txt.contains("HTTP 202"),
        "expected warning status line on Mostaql, got: {initial_mostaql_txt}"
    );
    assert!(has_elem(&rt, "status-dot-mostaql"));
    assert!(has_elem(&rt, "sidebar-status-dot-mostaql"));

    // Disable Mostaql from its scoped view: warning text clears immediately, hollow ring appears, toast shown.
    tap(&mut rt, "platforms-scope-mostaql");
    assert!(text_inside(&rt, "health-row-mostaql").contains("3 blocks"));
    tap(&mut rt, "src-enabled-mostaql");
    assert!(!rt.state.is_platform_enabled(Platform::Mostaql));
    assert!(text_inside(&rt, "health-row-mostaql").contains("Disabled"));
    assert!(!text_inside(&rt, "health-row-mostaql").contains("HTTP 202"));
    assert_eq!(
        rt.state.toasts.entries()[0].options.message,
        "Mostaql disabled"
    );
    tap(&mut rt, "platforms-scope-all");
    assert!(has_elem(&rt, "status-ring-mostaql"));
    assert!(!has_elem(&rt, "status-dot-mostaql"));
    assert!(has_elem(&rt, "sidebar-status-ring-mostaql"));
    assert!(!has_elem(&rt, "sidebar-status-dot-mostaql"));
    let ring = elem_of(&rt, "status-ring-mostaql");
    assert_eq!(ring.fill.a, 0.0, "disabled ring must be hollow");

    // Disable Nafezly (which has Local IP saved ON): Local IP switch becomes disabled
    // and ignores clicks, while preserving its saved true value across disable and re-enable.
    assert!(
        rt.state
            .local_scrapers
            .iter()
            .find(|e| e.platform == Platform::Nafezly)
            .unwrap()
            .enabled
    );
    tap(&mut rt, "platforms-scope-nafezly");
    tap(&mut rt, "src-enabled-nafezly");
    assert!(!rt.state.is_platform_enabled(Platform::Nafezly));
    assert!(text_inside(&rt, "health-row-nafezly").contains("Local IP saved"));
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
    tap(&mut rt, "platforms-scope-all");

    // Disabled takes precedence over Paused when server global_paused is active.
    rt.update(|st, _| {
        st.server_health.as_mut().unwrap().config.global_paused = true;
    });
    rt.frame(0.0);
    let mostaql_paused = text_inside(&rt, "health-row-mostaql");
    let kafiil_paused = text_inside(&rt, "health-row-kafiil");
    assert!(mostaql_paused.contains("Disabled"));
    assert!(!mostaql_paused.contains("Paused"));
    assert!(kafiil_paused.contains("Paused"));

    // Disable remaining platforms -> all four Disabled, neutral state, NO Platforms tab warning dot.
    tap(&mut rt, "platforms-scope-khamsat");
    tap(&mut rt, "src-enabled-khamsat");
    tap(&mut rt, "platforms-scope-kafiil");
    tap(&mut rt, "src-enabled-kafiil");
    tap(&mut rt, "platforms-scope-all");
    assert!(!has_elem(&rt, "settings-tab-platforms-dot"));
    for plat in Platform::ALL {
        assert!(!rt.state.is_platform_enabled(plat));
        assert!(has_elem(&rt, &format!("status-ring-{}", plat.as_str())));
        assert!(has_elem(
            &rt,
            &format!("sidebar-status-ring-{}", plat.as_str())
        ));
    }

    // Re-enable Nafezly -> Local IP switch is active again and still ON.
    tap(&mut rt, "platforms-scope-nafezly");
    tap(&mut rt, "src-enabled-nafezly");
    assert!(rt.state.is_platform_enabled(Platform::Nafezly));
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

    // 2-way Monitoring mode control starts on Remote with Cairo schedule labels and link to Platforms.
    assert!(has_elem(&rt, "monitoring-mode-seg"));
    assert!(has_elem(&rt, "mode-radar"));
    assert!(has_elem(&rt, "mode-local"));
    assert!(has_elem(&rt, "server-open-platforms-btn"));
    assert!(text_inside(&rt, "settings-pane-server").contains("Cairo"));
    assert!(!text_inside(&rt, "settings-pane-server").contains("EET"));
    assert!(text_inside(&rt, "sidebar-conn-status").contains("Live · seq 42"));

    // Enable Local IP on Kafiil inside Platforms -> Kafiil reflects Local IP.
    tap(&mut rt, "settings-tab-platforms");
    tap(&mut rt, "platforms-scope-kafiil");
    tap(&mut rt, "fb-kafiil");
    tap(&mut rt, "platforms-scope-all");
    assert!(text_inside(&rt, "health-row-kafiil").contains("Local IP"));

    // Switch to Local -> shows local pause and Cairo time window.
    rt.update(|_, tx| tx.scroll_to_y("settings-nav-scroll", 400.0));
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    tap(&mut rt, "settings-tab-server");
    tap(&mut rt, "mode-local");
    assert_eq!(rt.state.monitoring_mode, radar_core::MonitoringMode::Local);
    assert!(has_elem(&rt, "local-pause-toggle"));
    assert!(has_elem(&rt, "local-start"));
    assert!(has_elem(&rt, "local-end"));
    assert!(text_inside(&rt, "settings-pane-server").contains("00:00 to 00:00 runs all day"));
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
    let mut s = init_demo();
    s.open_settings(SettingsTab::Notifications);
    let mut rt = Runtime::new(s, view, (1280.0, 800.0), env);
    rt.poll = Some(poll);
    rt.frame(0.0);
    assert!(has_elem(&rt, "notif-open-platforms-btn"));

    // Muting Khamsat inside Platforms shows toast, updates Notifications desc, marks Platforms row, and keeps platform enabled.
    tap(&mut rt, "notif-open-platforms-btn");
    tap(&mut rt, "platforms-scope-khamsat");
    assert!(has_elem(&rt, "src-alerts-khamsat"));
    tap(&mut rt, "src-alerts-khamsat");
    assert!(rt.state.is_platform_alerts_muted(Platform::Khamsat));
    assert!(rt.state.is_platform_enabled(Platform::Khamsat));
    assert!(!has_elem(&rt, "notifications-status-callout"));
    assert!(
        rt.state
            .toasts
            .entries()
            .iter()
            .any(|t| t.options.message == "Khamsat alerts muted")
    );
    tap(&mut rt, "platforms-scope-all");
    assert!(
        text_inside(&rt, "health-row-khamsat").contains("Alerts muted"),
        "{}",
        text_inside(&rt, "health-row-khamsat")
    );
    tap(&mut rt, "settings-tab-notifications");
    assert!(
        text_inside(&rt, "settings-pane-notifications").contains("1 site muted"),
        "{}",
        text_inside(&rt, "settings-pane-notifications")
    );

    // Muting Kafiil shows 2 sites muted; disabling Kafiil drops enabled muted count to 1
    // while keeping Kafiil's saved alerts_muted flag intact and disabling its Alerts switch.
    tap(&mut rt, "settings-tab-platforms");
    tap(&mut rt, "platforms-scope-kafiil");
    tap(&mut rt, "src-alerts-kafiil");
    tap(&mut rt, "settings-tab-notifications");
    assert!(
        text_inside(&rt, "settings-pane-notifications").contains("2 sites muted"),
        "{}",
        text_inside(&rt, "settings-pane-notifications")
    );

    tap(&mut rt, "settings-tab-platforms");
    tap(&mut rt, "platforms-scope-kafiil");
    tap(&mut rt, "src-enabled-kafiil");
    assert!(rt.state.is_platform_alerts_muted(Platform::Kafiil));
    assert!(elem_of(&rt, "src-alerts-kafiil").disabled);
    tap(&mut rt, "settings-tab-notifications");
    assert!(
        text_inside(&rt, "settings-pane-notifications").contains("1 site muted"),
        "{}",
        text_inside(&rt, "settings-pane-notifications")
    );

    // Unmuting Khamsat shows toast and clears row marker in Platforms.
    tap(&mut rt, "settings-tab-platforms");
    tap(&mut rt, "platforms-scope-khamsat");
    tap(&mut rt, "src-alerts-khamsat");
    assert!(!rt.state.is_platform_alerts_muted(Platform::Khamsat));
    assert!(
        rt.state
            .toasts
            .entries()
            .iter()
            .any(|t| t.options.message == "Khamsat alerts unmuted")
    );
    tap(&mut rt, "platforms-scope-all");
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
                offers_count_is_lower_bound: false,
                project_type: Some(ProjectType::Recurring),
                renew_every: Some(RenewalPeriod::Month),
                renew_raw: Some("شهرياً".into()),
                duration_raw: None,
                duration_days: None,
                project_status: None,
                client_metrics_json: None,
                attachments_json: None,
                last_activity_at: None,
                agreed_price: None,
                agreed_duration_days: None,
                views_count: None,
                work_started_at: None,
                completed_at: None,
                category_id: None,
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
                offers_count_is_lower_bound: false,
                project_type: Some(ProjectType::Fixed),
                renew_every: None,
                renew_raw: None,
                duration_raw: Some("10 أيام".into()),
                duration_days: Some(10),
                project_status: None,
                client_metrics_json: None,
                attachments_json: None,
                last_activity_at: None,
                agreed_price: None,
                agreed_duration_days: None,
                views_count: None,
                work_started_at: None,
                completed_at: None,
                category_id: None,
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
                offers_count_is_lower_bound: false,
                project_type: None,
                renew_every: None,
                renew_raw: None,
                duration_raw: None,
                duration_days: None,
                project_status: None,
                client_metrics_json: None,
                attachments_json: None,
                last_activity_at: None,
                agreed_price: None,
                agreed_duration_days: None,
                views_count: None,
                work_started_at: None,
                completed_at: None,
                category_id: None,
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
                    offers_count_is_lower_bound: false,
                    project_type: None,
                    renew_every: None,
                    renew_raw: None,
                    duration_raw: None,
                    duration_days: None,
                    project_status: None,
                    client_metrics_json: None,
                    attachments_json: None,
                    last_activity_at: None,
                    agreed_price: None,
                    agreed_duration_days: None,
                    views_count: None,
                    work_started_at: None,
                    completed_at: None,
                    category_id: None,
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

    // Without search, only page 1 (bounded keyset page size) is loaded in memory,
    // while SQLite tab counts still reflect all 605 visible archive rows (#148).
    assert_eq!(
        rt.state.jobs.len(),
        radar_desktop::ui::state::DEFAULT_JOBS_PAGE_SIZE
    );
    assert!(rt.state.jobs_has_more);
    assert_eq!(rt.state.inbox_tab_counts(), (605, 605));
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

    // Selecting/marking read works even for rows outside page 1.
    rt.state.select_job(old_job.id);
    rt.notify_clock_change(ClockChangeKind::SystemClockAdjusted);
    rt.frame(0.0);
    let reloaded = store
        .get_job_by_composite_key(Platform::Mostaql, "old-archive-1")
        .unwrap()
        .unwrap();
    assert!(reloaded.is_read);

    // Clearing via the clear button restores page 1 ordering immediately.
    tap(&mut rt, "job-search-clear");
    assert_eq!(rt.state.search_query.text, "");
    assert!(rt.state.search_results.is_none());
    assert_eq!(
        rt.state.visible_jobs().len(),
        radar_desktop::ui::state::DEFAULT_JOBS_PAGE_SIZE
    );
    assert_eq!(rt.state.inbox_tab_counts(), (605, 604));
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
    let mut rt = Runtime::new(init_demo(), view, (960.0, 620.0), env);
    rt.poll = Some(poll);
    rt.frame(0.0);

    // Ready state renders compact last-fetched age and no failure/deferred chip.
    assert!(!has_elem(&rt, "detail-status-chip"));
    assert!(has_elem(&rt, "detail-fetched-age"));
    assert!(has_elem_inside(&rt, "detail-top-bar", "refresh-detail-btn"));

    for (status, expected_text) in [
        (DetailFetchStatus::Failed, "Details failed"),
        (DetailFetchStatus::Deferred, "Deferred"),
        (DetailFetchStatus::Unsupported, "Unsupported"),
    ] {
        rt.update(|st, _| {
            if let Some(job) = st.jobs.iter_mut().find(|j| j.id == 1) {
                job.detail_status = status;
                job.detail_error = Some("test reason".to_string());
            }
        });
        rt.frame(0.0);
        assert!(has_elem_inside(&rt, "detail-top-bar", "refresh-detail-btn"));
        assert!(has_elem(&rt, "detail-status-chip"));
        let chip_text = text_inside(&rt, "detail-status-chip");
        assert!(
            chip_text.contains(expected_text),
            "expected {expected_text:?}, got {chip_text:?}"
        );
        let chip = rect_of(&rt, "detail-status-chip");
        assert!(chip[2] > 0.0 && chip[3] > 0.0 && chip[0] >= 0.0 && chip[0] + chip[2] <= 960.0);
    }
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

    // Open Settings -> Platforms: verify Last new job, warning callout, and Copy health report.
    tap(&mut rt, "btn-settings");
    tap(&mut rt, "settings-tab-platforms");
    assert!(has_elem(&rt, "sources-copy-health-report"));
    assert!(has_elem(&rt, "src-gap-badge-khamsat"));
    tap(&mut rt, "platforms-scope-khamsat");
    assert!(text_inside(&rt, "health-row-khamsat").contains("Last new job"));
    assert!(has_elem(&rt, "src-gap-row-khamsat"));
    tap(&mut rt, "platforms-scope-all");

    tap(&mut rt, "sources-copy-health-report");
    let copied = mem.snapshot();
    assert!(copied.contains("\"last_new_job_at\""));
    assert!(!copied.contains("super-secret-token"));
    assert!(!copied.contains("100.64.0.9"));
    assert!(!copied.contains("khamsat.com/?k=1"));
    assert!(
        rt.state
            .toasts
            .entries()
            .iter()
            .any(|e| e.options.message == "Sanitized health report copied")
    );

    // Dismissing from Khamsat scope clears both the row and the Inbox notice strip.
    tap(&mut rt, "platforms-scope-khamsat");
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
            offers_count_is_lower_bound: false,
            project_type: Some(radar_core::ProjectType::Fixed),
            renew_every: None,
            renew_raw: None,
            duration_raw: Some("7 days".into()),
            duration_days: Some(7),
            project_status: None,
            client_metrics_json: None,
            attachments_json: None,
            last_activity_at: None,
            agreed_price: None,
            agreed_duration_days: None,
            views_count: None,
            work_started_at: None,
            completed_at: None,
            category_id: None,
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

    // With active filter profiles enabled, unmatched jobs stay excluded from Inbox base scope
    // regardless of whether a specific profile filter is selected (#148).
    s.active_profile_filter = Some(1);
    assert!(!s.ingest_ui_job(make_live_job(61, Platform::Mostaql, "Unmatched", vec![])));
    assert!(s.pending_new_job_ids.is_empty());
    s.active_profile_filter = None;
    assert!(!s.ingest_ui_job(make_live_job(
        65,
        Platform::Mostaql,
        "Unmatched With Active Profiles",
        vec![]
    )));
    assert!(s.pending_new_job_ids.is_empty());

    // When 0 active filter profiles exist, an unmatched job enters Inbox base scope and raises the banner.
    for p in &mut s.profiles {
        p.enabled = false;
    }
    assert!(!s.ingest_ui_job(make_live_job(
        66,
        Platform::Mostaql,
        "Unmatched All",
        vec![]
    )));
    assert_eq!(s.pending_new_job_ids.len(), 1);
    s.flush_pending_new_jobs();
    assert!(s.pending_new_job_ids.is_empty());
    for p in &mut s.profiles {
        p.enabled = true;
    }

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
    // List rows omit large description blobs while the hydrated detail pane updates in place (#148).
    assert!(state.jobs[0].job.description.is_empty());
    assert_eq!(
        state.selected_job().unwrap().job.description,
        "Updated from Stage 2"
    );

    // Flushing reveals the deferred job and preserves selected_job_id.
    state.flush_pending_new_jobs();
    assert!(state.pending_new_job_ids.is_empty());
    assert_eq!(state.jobs.len(), 2);
    assert_eq!(state.selected_job_id, Some(first.id));
}

#[test]
fn inbox_new_jobs_banner_layout_and_scroll_tracking() {
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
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
    for _ in 0..25 {
        rt.frame(1.0 / 60.0);
    }
    let top_rect = rect_of(&rt, "inbox-list-top");
    let strip_rect = rect_of(&rt, "inbox-new-jobs-strip");
    let banner_rect = rect_of(&rt, "inbox-new-jobs-banner");
    let scroll_rect = rect_of(&rt, "inbox-list-scroll");
    assert!(banner_rect[2] > 0.0 && banner_rect[3] > 0.0);
    assert!(strip_rect[1] >= top_rect[1] + top_rect[3] - 0.5);
    assert!(
        scroll_rect[1] >= strip_rect[1] + strip_rect[3] - 0.5,
        "banner overlapped scroll: strip={strip_rect:?} scroll={scroll_rect:?}"
    );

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
    assert!(rt.find("apply-split").is_none());
    assert!(rt.find("propose-btn").is_none());
    let notes_top_txt = text_inside(&rt, "notes-detail-top");
    assert!(!notes_top_txt.contains('#'), "got: {notes_top_txt}");
    assert!(!notes_top_txt.contains("Job note"), "got: {notes_top_txt}");
    rt.update(|s, _| s.set_sidebar_view(SidebarView::Bookmarked));
    rt.frame(1.0 / 60.0);

    // Detail top bar omits #id, puts Open in browser right of the unified Apply split button, and toggles right inspector.
    assert!(!text_inside(&rt, "detail-top-bar").contains('#'));
    let apply_rect = rect_of(&rt, "apply-split");
    let open_rect = rect_of(&rt, "open-in-browser");
    let inspector_rect = rect_of(&rt, "detail-inspector-toggle-btn");
    assert!(open_rect[0] >= apply_rect[0] + apply_rect[2] - 1.0);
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
fn kit_and_root_enforce_zero_motion() {
    for dark in [false, true] {
        let k = radar_desktop::ui::theme::kit(dark);
        assert_eq!(k.motion.control, rune::Spring::NONE);
        assert_eq!(k.motion.overlay, rune::Spring::NONE);
        assert_eq!(k.motion.disclosure, rune::Spring::NONE);
        assert_eq!(
            k.motion.hover,
            Some((rune::Anim::INSTANT, rune::Anim::INSTANT))
        );
        assert_eq!(
            k.motion.press,
            Some((rune::Anim::INSTANT, rune::Anim::INSTANT))
        );
    }

    let mut s = init_demo();
    s.window_open = true;
    let mut rt = Runtime::new(s, view, (1440.0, 900.0), Env::new(true, 1.0));
    let _ = rt.frame(0.0);
    let still = rt.frame(1.0 / 60.0);
    assert!(!still, "root view must settle with zero animating frames");
    assert!(
        rt.motion_events().is_empty(),
        "root view emitted motion events: {:?}",
        rt.motion_events()
    );
    assert!(
        rt.elements().iter().all(|e| !e.exiting),
        "root view left exiting elements animating"
    );
}

#[test]
fn tray_server_pause_result_preserves_state_on_error_and_updates_on_ok() {
    let mut s = init_demo();
    s.dismiss_all_toasts();
    assert!(
        !s.server_health
            .as_ref()
            .expect("demo server health")
            .config
            .global_paused
    );

    // Failed pause preserves `global_paused == false` and reports an error toast.
    s.apply_tray_server_pause_result(true, Err("connection refused"));
    assert!(
        !s.server_health.as_ref().unwrap().config.global_paused,
        "failed tray pause must not flip global_paused"
    );
    let err_toast = s.pending_toasts_snapshot().last().unwrap().message.clone();
    assert!(
        err_toast.contains("Failed to pause server scraping")
            && err_toast.contains("connection refused"),
        "unexpected error toast: {err_toast}"
    );
    assert!(!err_toast.contains("paused from tray"));

    // Successful pause updates `global_paused == true` and shows confirmation toast.
    s.dismiss_all_toasts();
    s.apply_tray_server_pause_result(true, Ok(true));
    assert!(s.server_health.as_ref().unwrap().config.global_paused);
    assert_eq!(
        s.pending_toasts_snapshot().last().unwrap().message,
        "Server scraping paused from tray"
    );

    // Failed resume preserves `global_paused == true` and reports an error toast.
    s.dismiss_all_toasts();
    s.apply_tray_server_pause_result(false, Err("server unreachable"));
    assert!(
        s.server_health.as_ref().unwrap().config.global_paused,
        "failed tray resume must not flip global_paused"
    );
    let resume_err = s.pending_toasts_snapshot().last().unwrap().message.clone();
    assert!(
        resume_err.contains("Failed to resume server scraping")
            && resume_err.contains("server unreachable"),
        "unexpected error toast: {resume_err}"
    );

    // Successful resume updates `global_paused == false` and shows confirmation toast.
    s.dismiss_all_toasts();
    s.apply_tray_server_pause_result(false, Ok(false));
    assert!(!s.server_health.as_ref().unwrap().config.global_paused);
    assert_eq!(
        s.pending_toasts_snapshot().last().unwrap().message,
        "Server scraping resumed from tray"
    );

    // When `server_health` is None, error leaves it None and reports failure.
    s.dismiss_all_toasts();
    s.server_health = None;
    s.apply_tray_server_pause_result(true, Err("no server URL configured"));
    assert!(s.server_health.is_none());
    assert!(
        s.pending_toasts_snapshot()
            .last()
            .unwrap()
            .message
            .contains("Failed to pause server scraping")
    );
}

#[test]
fn inbox_renders_lower_bound_50_plus_offers() {
    let mut s = init_demo();
    s.jobs[0].job.offers_count = Some(50);
    s.jobs[0].job.offers_count_is_lower_bound = true;
    s.selected_job_id = Some(s.jobs[0].id);
    let row_key = format!("job-row-{}", s.jobs[0].id);

    let env = Env {
        system_dark: true,
        ..Env::default()
    };
    let mut rt = Runtime::new(s, view, (1280.0 * UI_ZOOM, 800.0 * UI_ZOOM), env);
    rt.poll = Some(poll);
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);

    let row_text = text_inside(&rt, &row_key);
    assert!(
        row_text.contains("50+ offers"),
        "expected '50+ offers' in inbox row, got: {row_text}"
    );
    let detail_text = text_inside(&rt, "inbox-detail");
    assert!(
        detail_text.contains("50+"),
        "expected '50+' in inbox detail pane, got: {detail_text}"
    );
}

#[test]
fn unread_tab_clicking_job_marks_read_and_keeps_it_shown() {
    let mut s = init_demo();
    // Make two jobs unread so we can verify switching drops the previous read job.
    s.jobs[0].is_read = false; // id 1
    s.jobs[1].is_read = false; // id 2
    s.refresh_unread_count();
    let title_1 = s.jobs[0].job.title.clone();
    let title_2 = s.jobs[1].job.title.clone();

    let env = Env {
        system_dark: true,
        ..Env::default()
    };
    let mut rt = Runtime::new(s, view, (1280.0 * UI_ZOOM, 800.0 * UI_ZOOM), env);
    rt.poll = Some(poll);
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);

    tap(&mut rt, "tab-unread");
    assert_eq!(rt.state.inbox_tab, InboxTab::Unread);
    assert_eq!(rt.state.unread_inbox_count, 2);
    assert!(has_elem(&rt, "job-row-1"));
    assert!(has_elem(&rt, "job-row-2"));

    // Clicking unread job 1 marks it read, decrements Unread badge, AND keeps it visible & shown.
    tap(&mut rt, "job-row-1");
    assert_eq!(rt.state.selected_job_id, Some(1));
    assert_eq!(rt.state.unread_inbox_count, 1);
    assert!(rt.state.jobs.iter().find(|j| j.id == 1).unwrap().is_read);
    assert!(!has_elem(&rt, "job-unread-dot-1"));
    assert!(
        has_elem(&rt, "job-row-1"),
        "just-read job should remain visible while selected on Unread tab"
    );
    assert!(
        rt.state.selected_job().is_some_and(|j| j.id == 1),
        "selected_job() must still resolve the just-read job on Unread tab"
    );
    let detail_1 = text_inside(&rt, "inbox-detail");
    assert!(
        detail_1.contains(&title_1),
        "expected detail pane to show clicked job '{title_1}', got: {detail_1}"
    );

    // Clicking unread job 2 pins/shows job 2 and drops previously-read job 1 from Unread list.
    tap(&mut rt, "job-row-2");
    assert_eq!(rt.state.selected_job_id, Some(2));
    assert_eq!(rt.state.unread_inbox_count, 0);
    assert!(!has_elem(&rt, "job-row-1"));
    assert!(has_elem(&rt, "job-row-2"));
    let detail_2 = text_inside(&rt, "inbox-detail");
    assert!(
        detail_2.contains(&title_2),
        "expected detail pane to show clicked job '{title_2}', got: {detail_2}"
    );

    // Switching away and back to Unread clears the pin so read jobs are gone.
    tap(&mut rt, "tab-inbox");
    tap(&mut rt, "tab-unread");
    assert_eq!(rt.state.unread_pinned_job_id, None);
    assert!(!has_elem(&rt, "job-row-1"));
    assert!(!has_elem(&rt, "job-row-2"));
}

#[test]
fn settings_server_browser_fallback_card_visibility_controls_validation_and_env_override() {
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut s = init_demo();
    // Disable all demo Local IP toggles first so Remote mode starts with none active.
    for entry in &mut s.local_scrapers {
        entry.enabled = false;
    }
    // Browser fallback card always lives in Settings -> Network regardless of Remote/Local mode.
    s.open_settings(SettingsTab::Network);
    let mut rt = Runtime::new(s, view, (1280.0, 800.0), env);
    rt.poll = Some(poll);
    rt.frame(0.0);

    assert!(has_elem(&rt, "browser-fallback-card"));
    assert!(has_elem(&rt, "moli-enabled-toggle"));
    assert!(has_elem(&rt, "moli-path-input"));
    assert!(has_elem(&rt, "moli-readiness-timeout-input"));
    assert!(has_elem(&rt, "moli-process-timeout-input"));
    assert!(!has_elem(&rt, "moli-env-override-notice"));

    // Missing binary displays install instructions (auto-saved without Save button).
    rt.state.moli_path_input = TextEdit::new("/nonexistent/radar-test-moli");
    rt.update(|st, _| st.auto_save_moli_settings());
    rt.frame(1.0 / 60.0);
    assert!(has_elem(&rt, "moli-install-instructions"));
    assert!(
        text_inside(&rt, "moli-resolved-status").contains("not found"),
        "{}",
        text_inside(&rt, "moli-resolved-status")
    );

    // Reject invalid timeout bounds / ordering on explicit submit.
    rt.state.moli_readiness_timeout_input = TextEdit::new("50");
    rt.state.moli_process_timeout_input = TextEdit::new("20");
    rt.update(|st, _| st.save_moli_settings());
    rt.frame(1.0 / 60.0);
    assert!(rt.state.moli_timeout_error.is_some());

    // Valid timeout auto-saves and clears the error.
    rt.state.moli_readiness_timeout_input = TextEdit::new("15");
    rt.state.moli_process_timeout_input = TextEdit::new("25");
    rt.update(|st, _| st.auto_save_moli_settings());
    rt.frame(1.0 / 60.0);
    assert!(rt.state.moli_timeout_error.is_none());

    // Toggling off disables status and hides install instructions.
    tap(&mut rt, "moli-enabled-toggle");
    assert!(!rt.state.moli_enabled);
    assert_eq!(
        rt.state.browser_fallback_status,
        radar_core::BrowserFallbackStatus::Disabled
    );
    assert!(!has_elem(&rt, "moli-install-instructions"));
    drop(rt);

    // Active environment overrides display the notice and take precedence.
    #[inline(never)]
    fn check_env_override(env: Env) {
        let mut overridden = init_demo();
        overridden.set_monitoring_mode(radar_core::MonitoringMode::Local);
        overridden.moli_env_overrides = radar_core::BrowserFallbackEnvOverrides {
            enabled: Some(false),
            moli_path: Some(std::path::PathBuf::from("/opt/env/moli")),
        };
        overridden.moli_path_input = TextEdit::new("/opt/env/moli");
        overridden.refresh_browser_fallback_status();
        overridden.open_settings(SettingsTab::Network);
        let mut rt_override = Runtime::new(overridden, view, (1280.0, 800.0), env);
        rt_override.poll = Some(poll);
        rt_override.frame(0.0);
        assert!(has_elem(&rt_override, "moli-env-override-notice"));
        let notice = text_inside(&rt_override, "moli-env-override-notice");
        assert!(notice.contains("RADAR_BROWSER_FALLBACK"), "{notice}");
        assert!(notice.contains("RADAR_MOLI_PATH"), "{notice}");
        assert_eq!(
            rt_override.state.browser_fallback_status,
            radar_core::BrowserFallbackStatus::DisabledByEnv
        );
    }
    check_env_override(env);

    // Settings search matches "moli" to the Network tab.
    #[inline(never)]
    fn check_search(env: Env) {
        let mut searched = init_demo();
        searched.open_settings(SettingsTab::Network);
        searched.settings_search_input = TextEdit::new("moli");
        let mut rt_search = Runtime::new(searched, view, (1280.0, 800.0), env);
        rt_search.poll = Some(poll);
        rt_search.frame(0.0);
        assert!(has_elem(&rt_search, "settings-tab-network"));
    }
    check_search(env);

    // Layout remains valid at compact 960x620 viewport (including install instructions).
    #[inline(never)]
    fn check_compact(env: Env) {
        let mut compact = init_demo();
        compact.set_monitoring_mode(radar_core::MonitoringMode::Local);
        compact.moli_path_input = TextEdit::new("/nonexistent/radar-test-moli");
        compact.save_moli_settings();
        compact.open_settings(SettingsTab::Network);
        let mut rt_compact = Runtime::new(compact, view, (960.0, 620.0), env);
        rt_compact.poll = Some(poll);
        rt_compact.frame(0.0);
        assert!(has_elem(&rt_compact, "browser-fallback-card"));
        assert!(has_elem(&rt_compact, "moli-install-instructions"));
        let card_rect = rect_of(&rt_compact, "browser-fallback-card");
        assert!(
            card_rect[2] > 0.0
                && card_rect[3] > 0.0
                && card_rect[0] >= 0.0
                && card_rect[0] + card_rect[2] <= 960.0,
            "browser-fallback-card overflowed 960x620 viewport: {card_rect:?}"
        );
    }
    check_compact(env);
}

#[test]
fn sources_shows_local_cairo_wait_window_and_settings_sync_tray_menu() {
    use radar_core::{
        BoxFuture, Clock, HealthWarning, HttpRequest, HttpResponse, HttpTransport, MonitoringMode,
        NotificationTraySink, ScrapedJob, TransportError,
    };
    use radar_desktop::DesktopEngine;
    use radar_storage::DesktopStore;
    use std::sync::{Arc, Mutex};
    use tempfile::tempdir;

    struct DummyTransport;
    impl HttpTransport for DummyTransport {
        fn get(&self, _req: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
            Box::pin(async { Err(TransportError::Network("unused".into())) })
        }
    }
    struct FixedClock(chrono::DateTime<Utc>);
    impl Clock for FixedClock {
        fn now_utc(&self) -> chrono::DateTime<Utc> {
            self.0
        }
    }
    #[derive(Default)]
    struct TrayRecordingSink {
        tray_syncs: Mutex<Vec<(MonitoringMode, bool, bool)>>,
    }
    impl NotificationTraySink for TrayRecordingSink {
        fn notify_job(&self, _: &ScrapedJob, _: &[String]) -> Result<(), String> {
            Ok(())
        }
        fn notify_job_summary(&self, _: Platform, _: usize) -> Result<(), String> {
            Ok(())
        }
        fn notify_health_warning(&self, _: &HealthWarning) -> Result<(), String> {
            Ok(())
        }
        fn notify_admin_message(&self, _: &str, _: &str, _: Option<&str>) -> Result<(), String> {
            Ok(())
        }
        fn notify_test(&self) -> Result<(), String> {
            Ok(())
        }
        fn set_unread_badge(&self, _: u32) {}
        fn sync_tray_menu(&self, mode: MonitoringMode, scraper_paused: bool, alerts_paused: bool) {
            self.tray_syncs
                .lock()
                .unwrap()
                .push((mode, scraper_paused, alerts_paused));
        }
    }

    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("ui_tray_window.db")).unwrap();
    let now_outside = Utc.with_ymd_and_hms(2026, 12, 28, 1, 0, 0).unwrap(); // 03:00 Cairo (outside 09:00-21:00)
    let sink = Arc::new(TrayRecordingSink::default());
    let engine = DesktopEngine::new(
        store,
        Arc::new(DummyTransport),
        Arc::new(FixedClock(now_outside)),
        sink.clone(),
    );
    let tokio_rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    let mut state = AppState::from_engine(engine, tokio_rt.handle().clone(), true);
    state.open_settings(SettingsTab::Server);
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(state, view, (1220.0, 760.0), env);
    rt.poll = Some(poll);
    rt.set_wall_time(UNIX_EPOCH + Duration::from_secs(now_outside.timestamp() as u64));
    rt.frame(0.0);

    // Switch to Local mode and save a 09:00..21:00 Cairo window -> syncs tray immediately!
    tap(&mut rt, "mode-local");
    assert_eq!(
        sink.tray_syncs.lock().unwrap().last().copied(),
        Some((MonitoringMode::Local, false, false))
    );
    rt.update(|st, _| {
        st.local_start_input = TextEdit::new("09:00");
        st.local_end_input = TextEdit::new("21:00");
        st.auto_save_local_window();
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.synced_local_window(), ("09:00", "21:00"));

    // Navigate to Platforms -> Mostaql while outside the 09:00..21:00 Cairo window -> shows waiting copy.
    rt.update(|_, tx| tx.scroll_to_y("settings-nav-scroll", 0.0));
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    tap(&mut rt, "settings-tab-platforms");
    tap(&mut rt, "platforms-scope-mostaql");
    let mostaql_row = text_inside(&rt, "health-row-mostaql");
    assert!(
        mostaql_row.contains("Waiting for 09:00 to 21:00 Cairo time"),
        "expected Local Cairo wait window in Sources row, got: {mostaql_row}"
    );
    assert!(
        mostaql_row.contains("Idle"),
        "expected Idle code outside Local Cairo window, got: {mostaql_row}"
    );

    // Advance wall clock to 10:00 UTC (12:00 Cairo, inside 09:00..21:00) -> wait copy clears.
    let now_inside = Utc.with_ymd_and_hms(2026, 12, 28, 10, 0, 0).unwrap();
    rt.set_wall_time(UNIX_EPOCH + Duration::from_secs(now_inside.timestamp() as u64));
    rt.notify_clock_change(ClockChangeKind::SystemClockAdjusted);
    rt.frame(0.0);
    let mostaql_inside = text_inside(&rt, "health-row-mostaql");
    assert!(
        !mostaql_inside.contains("Waiting for 09:00 to 21:00 Cairo time"),
        "wait copy should clear inside Cairo window, got: {mostaql_inside}"
    );
    assert!(
        mostaql_inside.contains("Ready"),
        "expected Ready inside Local Cairo window, got: {mostaql_inside}"
    );

    // Toggling local pause & alerts mute in Settings immediately updates the tray sink.
    rt.update(|_, tx| tx.scroll_to_y("settings-nav-scroll", 400.0));
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    tap(&mut rt, "settings-tab-server");
    tap(&mut rt, "local-pause-toggle");
    assert_eq!(
        sink.tray_syncs.lock().unwrap().last().copied(),
        Some((MonitoringMode::Local, true, false))
    );
    rt.update(|_, tx| tx.scroll_to_y("settings-nav-scroll", 0.0));
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    tap(&mut rt, "settings-tab-notifications");
    tap(&mut rt, "settings-alerts-toggle");
    assert_eq!(
        sink.tray_syncs.lock().unwrap().last().copied(),
        Some((MonitoringMode::Local, true, true))
    );
}

#[test]
fn settings_server_proxy_card_controls_validation_and_keyring_auth() {
    use radar_core::{
        BrowserFallback, HealthWarning, MonitoringMode, NotificationTraySink, ProxyMode,
        ScrapedJob, SystemClock, WreqTransport,
    };
    use radar_desktop::{DesktopEngine, SecretStore};
    use radar_storage::DesktopStore;
    use std::sync::Arc;
    use tempfile::tempdir;

    struct NoopSink;
    impl NotificationTraySink for NoopSink {
        fn notify_job(&self, _: &ScrapedJob, _: &[String]) -> Result<(), String> {
            Ok(())
        }
        fn notify_job_summary(&self, _: Platform, _: usize) -> Result<(), String> {
            Ok(())
        }
        fn notify_health_warning(&self, _: &HealthWarning) -> Result<(), String> {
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

    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("ui_proxy.db")).unwrap();
    let fallback = BrowserFallback::disabled();
    let transport = Arc::new(
        WreqTransport::chrome_default()
            .unwrap()
            .with_browser_fallback(Some(fallback.clone())),
    );
    let engine = DesktopEngine::new(
        store.clone(),
        transport.clone(),
        Arc::new(SystemClock),
        Arc::new(NoopSink),
    )
    .with_browser_fallback(Some(fallback.clone()))
    .with_wreq_transport(Arc::clone(&transport));

    let tokio_rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    let mut state = AppState::from_engine(engine, tokio_rt.handle().clone(), true);
    state.secrets = SecretStore::in_memory();
    state.open_settings(SettingsTab::Network);
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(state, view, (1220.0, 1280.0), env);
    rt.poll = Some(poll);
    rt.frame(0.0);

    // Default Direct mode: Network proxy card & bypass summary are visible, custom rows hidden.
    assert!(has_elem(&rt, "proxy-settings-card"));
    assert!(has_elem(&rt, "proxy-mode-seg"));
    assert!(has_elem(&rt, "proxy-row-bypass"));
    assert!(!has_elem(&rt, "proxy-row-url"));
    assert!(!has_elem(&rt, "proxy-row-username"));
    assert!(!has_elem(&rt, "proxy-row-password"));
    let bypass_txt = text_inside(&rt, "proxy-row-bypass");
    assert!(bypass_txt.contains("127.0.0.1") && bypass_txt.contains("100.64.0.0/10"));

    // Switch to System mode: persists & updates live transport immediately.
    tap(&mut rt, "proxy-mode-system");
    assert_eq!(rt.state.proxy_mode, ProxyMode::System);
    assert_eq!(
        store.get_sync_state().unwrap().proxy_mode,
        ProxyMode::System
    );
    assert_eq!(transport.proxy_config().mode, ProxyMode::System);
    assert_eq!(fallback.proxy_config().mode, ProxyMode::System);

    // Switch to Custom mode: reveals URL & separate keyring username/password rows.
    tap(&mut rt, "proxy-mode-custom");
    assert!(has_elem(&rt, "proxy-row-url"));
    assert!(has_elem(&rt, "proxy-row-username"));
    assert!(has_elem(&rt, "proxy-row-password"));

    // Embedded credentials in the URL field are rejected with an inline error on submit.
    rt.state.proxy_url_input = TextEdit::new("http://alice:hunter2@proxy.example.com:8080");
    rt.update(|st, _| st.save_proxy_settings());
    rt.frame(1.0 / 60.0);
    assert!(rt.state.proxy_url_error.is_some());
    assert_eq!(
        store.get_sync_state().unwrap().proxy_mode,
        ProxyMode::System
    );

    // Valid SOCKS5h URL auto-saves cleanly and reloads live transport + moli.
    rt.state.proxy_url_input = TextEdit::new("socks5h://127.0.0.1:1080");
    rt.update(|st, _| st.auto_save_proxy_url());
    rt.frame(1.0 / 60.0);
    assert!(rt.state.proxy_url_error.is_none());
    assert_eq!(
        store.get_sync_state().unwrap().proxy_mode,
        ProxyMode::Custom
    );
    assert_eq!(
        store.get_sync_state().unwrap().proxy_custom_url,
        "socks5h://127.0.0.1:1080"
    );
    assert_eq!(transport.proxy_config().mode, ProxyMode::Custom);
    assert_eq!(fallback.proxy_config().mode, ProxyMode::Custom);

    // Save credentials exclusively to SecretStore; inputs clear and never render plaintext secrets.
    rt.state.proxy_username_input = TextEdit::new("alice");
    rt.state.proxy_password_input = TextEdit::new("topsecret-pw").secure();
    rt.frame(1.0 / 60.0);
    tap(&mut rt, "proxy-auth-save-btn");
    assert!(rt.state.proxy_credentials_configured);
    assert!(rt.state.proxy_username_input.text.is_empty());
    assert!(rt.state.proxy_password_input.text.is_empty());
    assert!(has_elem(&rt, "proxy-auth-clear-btn"));
    let card_txt = text_inside(&rt, "proxy-settings-card");
    assert!(!card_txt.contains("alice") && !card_txt.contains("topsecret-pw"));
    assert_eq!(
        transport
            .proxy_config()
            .custom_credentials
            .as_ref()
            .map(|c| c.username.as_str()),
        Some("alice")
    );

    // Clear credentials removes them from SecretStore and live transport immediately.
    tap(&mut rt, "proxy-auth-clear-btn");
    assert!(!rt.state.proxy_credentials_configured);
    assert!(!has_elem(&rt, "proxy-auth-clear-btn"));
    assert!(rt.state.secrets.read_proxy_credentials().unwrap().is_none());
    assert!(transport.proxy_config().custom_credentials.is_none());
    assert!(fallback.proxy_config().custom_credentials.is_none());
    assert_eq!(rt.state.monitoring_mode, MonitoringMode::Radar);

    // Settings search matches "proxy" to the Network tab.
    let mut searched = init_demo();
    searched.open_settings(SettingsTab::Network);
    searched.settings_search_input = TextEdit::new("proxy");
    let mut rt_search = Runtime::new(searched, view, (1280.0, 800.0), env);
    rt_search.poll = Some(poll);
    rt_search.frame(0.0);
    assert!(has_elem(&rt_search, "settings-tab-network"));

    // Compact 960x620 viewport keeps proxy card within horizontal bounds without overflow.
    let mut compact = init_demo();
    compact.set_monitoring_mode(MonitoringMode::Local);
    compact.proxy_mode = ProxyMode::Custom;
    compact.proxy_url_input = TextEdit::new("socks5h://127.0.0.1:1080");
    compact.proxy_credentials_configured = true;
    compact.refresh_proxy_status();
    compact.open_settings(SettingsTab::Network);
    let mut rt_compact = Runtime::new(compact, view, (960.0, 620.0), env);
    rt_compact.poll = Some(poll);
    rt_compact.frame(0.0);
    assert!(has_elem(&rt_compact, "proxy-settings-card"));
    let card_rect = rect_of(&rt_compact, "proxy-settings-card");
    assert!(
        card_rect[2] > 0.0
            && card_rect[3] > 0.0
            && card_rect[0] >= 0.0
            && card_rect[0] + card_rect[2] <= 960.0,
        "proxy-settings-card overflowed 960x620 viewport: {card_rect:?}"
    );
}

#[test]
fn inspector_client_details_narrow_three_state_slots_and_validate_profile_url() {
    use radar_core::{ClientMetrics, MetricValue};

    let make_desktop_job = |id: i64, platform: Platform, metrics: ClientMetrics| -> DesktopJob {
        let now = Utc.with_ymd_and_hms(2026, 12, 28, 12, 0, 0).unwrap();
        let url = match platform {
            Platform::Mostaql => format!("https://mostaql.com/project/{id}"),
            Platform::Khamsat => format!("https://khamsat.com/community/requests/{id}"),
            Platform::Kafiil => format!("https://kafiil.com/projects/{id}"),
            Platform::Nafezly => format!("https://nafezly.com/project/{id}"),
        };
        let mut job = ScrapedJob::merge(
            radar_core::ListingStub::new(
                platform,
                id.to_string(),
                format!("{} job {id}", platform.display_name()),
                url,
            ),
            None,
            now,
        );
        job.description = "Build a reliable Rust service with tests.".into();
        job.budget_min = Some(100.0);
        job.budget_max = Some(250.0);
        job.currency = Some("USD".into());
        job.budget_raw = Some("$100 - $250".into());
        job.category = Some("Development".into());
        job.offers_count = Some(3);
        job.skills = vec!["Rust".into()];
        job.duration_raw = Some("5 days".into());
        job.duration_days = Some(5);
        job.client_metrics_json = metrics.to_json_if_non_empty();
        job.posted_at = Some(now);
        job.scraped_at = now;
        DesktopJob {
            id,
            server_seq_id: None,
            source: JobSource::Server,
            job,
            is_read: true,
            is_bookmarked: false,
            is_applied: false,
            is_hidden: false,
            is_matched: false,
            matched_profile_ids: Vec::new(),
            notification_state: NotificationState::NotMatched,
            detail_status: radar_core::DetailFetchStatus::Ready,
            detail_fetched_at: Some(now),
            detail_last_attempt_at: Some(now),
            detail_error: None,
            notes: None,
        }
    };

    // 1. Khamsat with only client_name omits empty three-state Missing rows.
    let khamsat_name_only = make_desktop_job(
        101,
        Platform::Khamsat,
        ClientMetrics {
            client_name: Some("Khamsat Buyer".into()),
            ..ClientMetrics::default()
        },
    );
    // 2. Kafiil with parsed profile fields + one populated count + avg_offer_amount.
    let kafiil_full = make_desktop_job(
        102,
        Platform::Kafiil,
        ClientMetrics {
            client_id: Some("ahmed-dev".into()),
            client_name: Some("Ahmed Dev".into()),
            client_type: Some("شركة".into()),
            client_country: Some("مصر".into()),
            client_profile_url: Some("https://kafiil.com/u/ahmed-dev".into()),
            open_projects: MetricValue::Value(2),
            avg_offer_amount: MetricValue::Value(310.0),
            ..ClientMetrics::default()
        },
    );
    // 3. Nafezly with unsafe javascript: URL blocks clickable profile button.
    let nafezly_unsafe = make_desktop_job(
        103,
        Platform::Nafezly,
        ClientMetrics {
            client_name: Some("Unsafe Link Client".into()),
            client_profile_url: Some("javascript:alert(1)".into()),
            ..ClientMetrics::default()
        },
    );
    // 4. Nafezly with file:// URL also blocks clickable profile button.
    let nafezly_file = make_desktop_job(
        104,
        Platform::Nafezly,
        ClientMetrics {
            client_profile_url: Some("file:///etc/passwd".into()),
            ..ClientMetrics::default()
        },
    );
    // 5. Mostaql retains all three-state slots (Not calculated and N/A for Missing).
    let mostaql_slots = make_desktop_job(
        105,
        Platform::Mostaql,
        ClientMetrics {
            client_name: Some("New Mostaql Client".into()),
            client_id: Some("very_long_mostaql_client_identifier_for_overflow_check".into()),
            client_type: Some("Independent Agency".into()),
            client_country: Some("Saudi Arabia".into()),
            client_profile_url: Some("https://mostaql.com/u/new_client".into()),
            open_projects: MetricValue::NotCalculated,
            in_progress_projects: MetricValue::Missing,
            ongoing_communications: MetricValue::Missing,
            avg_offer_amount: MetricValue::Value(420.0),
            ..ClientMetrics::default()
        },
    );
    // 6. Non-Mostaql job with only a valid client_profile_url still displays CLIENT section.
    let khamsat_url_only = make_desktop_job(
        106,
        Platform::Khamsat,
        ClientMetrics {
            client_profile_url: Some("https://khamsat.com/user/only_link".into()),
            ..ClientMetrics::default()
        },
    );

    let url_rec = radar_desktop::actions::RecordingUrlLauncher::default();
    let mut s = AppState::empty();
    s.url_launcher = std::sync::Arc::new(url_rec.clone());
    s.jobs = vec![
        khamsat_name_only,
        kafiil_full,
        nafezly_unsafe,
        nafezly_file,
        mostaql_slots,
        khamsat_url_only,
    ];
    s.selected_job_id = Some(101);

    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(s, view, (1280.0 * UI_ZOOM, 800.0 * UI_ZOOM), env);
    rt.poll = Some(poll);
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);

    // Check #1: Khamsat name-only omits Open / In progress / Ongoing / N/A / Not calculated.
    let kh_txt = text_inside(&rt, "detail-client-meta");
    assert!(kh_txt.contains("Khamsat Buyer"), "got: {kh_txt}");
    for absent in ["Open", "In progress", "Ongoing", "N/A", "Not calculated"] {
        assert!(
            !kh_txt.contains(absent),
            "unexpected '{absent}' on non-Mostaql name-only row: {kh_txt}"
        );
    }
    assert!(!has_elem(&rt, "detail-client-profile-btn"));

    // Check #2: Kafiil shows client_id, client_type, client_country, validated profile button,
    // populated Open count, and Avg offer; omits unpopulated In progress / Ongoing.
    rt.update(|st, _| st.select_job(102));
    rt.frame(1.0 / 60.0);
    let kf_txt = text_inside(&rt, "detail-client-meta");
    for expected in ["Ahmed Dev", "ahmed-dev", "شركة", "مصر", "Open", "$310"] {
        assert!(
            kf_txt.contains(expected),
            "missing '{expected}' in Kafiil client meta: {kf_txt}"
        );
    }
    for absent in ["In progress", "Ongoing", "N/A", "Not calculated"] {
        assert!(
            !kf_txt.contains(absent),
            "unexpected '{absent}' on Kafiil row: {kf_txt}"
        );
    }
    assert!(has_elem(&rt, "detail-client-profile-btn"));
    tap(&mut rt, "detail-client-profile-btn");
    assert_eq!(url_rec.opened(), vec!["https://kafiil.com/u/ahmed-dev"]);

    // Check #3: javascript: URL is blocked.
    rt.update(|st, _| st.select_job(103));
    rt.frame(1.0 / 60.0);
    assert!(has_elem(&rt, "detail-client-meta"));
    assert!(!has_elem(&rt, "detail-client-profile-btn"));

    // Check #4: file:// URL is blocked and CLIENT section stays hidden when nothing else exists.
    rt.update(|st, _| st.select_job(104));
    rt.frame(1.0 / 60.0);
    assert!(!has_elem(&rt, "detail-client-meta"));
    assert!(!has_elem(&rt, "detail-client-profile-btn"));

    // Check #5: Mostaql preserves all three-state slots + renders Avg offer & new fields.
    rt.update(|st, _| st.select_job(105));
    rt.frame(1.0 / 60.0);
    let ms_txt = text_inside(&rt, "detail-client-meta");
    for expected in [
        "New Mostaql Client",
        "Independent Agency",
        "Saudi Arabia",
        "Open",
        "Not calculated",
        "In progress",
        "Ongoing",
        "N/A",
        "$420",
    ] {
        assert!(
            ms_txt.contains(expected),
            "missing '{expected}' in Mostaql client meta: {ms_txt}"
        );
    }
    assert!(has_elem(&rt, "detail-client-profile-btn"));

    // Check #6: Valid client_profile_url alone still shows the CLIENT section and button.
    rt.update(|st, _| st.select_job(106));
    rt.frame(1.0 / 60.0);
    assert!(has_elem(&rt, "detail-client-meta"));
    assert!(has_elem(&rt, "detail-client-profile-btn"));
    tap(&mut rt, "detail-client-profile-btn");
    assert_eq!(
        url_rec.opened(),
        vec![
            "https://kafiil.com/u/ahmed-dev",
            "https://khamsat.com/user/only_link"
        ]
    );

    // Compact viewport check: long Mostaql client details stay inside horizontal bounds.
    let mut compact_state = AppState::empty();
    compact_state.jobs = rt.state.jobs.clone();
    compact_state.select_job(105);
    let mut rt_compact = Runtime::new(compact_state, view, (960.0, 620.0), env);
    rt_compact.poll = Some(poll);
    rt_compact.frame(0.0);
    let meta_rect = rect_of(&rt_compact, "detail-client-meta");
    assert!(
        meta_rect[2] > 0.0 && meta_rect[0] >= 0.0 && meta_rect[0] + meta_rect[2] <= 960.0,
        "detail-client-meta overflowed 960x620 viewport: {meta_rect:?}"
    );
    let btn_rect = rect_of(&rt_compact, "detail-client-profile-btn");
    assert!(
        btn_rect[2] > 0.0 && btn_rect[0] >= 0.0 && btn_rect[0] + btn_rect[2] <= 960.0,
        "detail-client-profile-btn overflowed 960x620 viewport: {btn_rect:?}"
    );
}

#[test]
fn sources_pane_exposes_rss_selector_for_mostaql_and_nafezly_only() {
    use radar_core::ListingSourceMode;

    let mut state = init_demo();
    let dir = tempfile::tempdir().unwrap();
    let store = radar_storage::DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let transport = std::sync::Arc::new(radar_core::WreqTransport::plain_local().unwrap());
    let clock = std::sync::Arc::new(radar_core::SystemClock);
    let sink = std::sync::Arc::new(StubSink);
    let engine = radar_desktop::DesktopEngine::new(store.clone(), transport, clock, sink);
    let rt_tokio = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    state.engine = Some(engine);
    state.tokio_handle = Some(rt_tokio.handle().clone());
    state.monitoring_mode = radar_core::MonitoringMode::Local;
    state.open_settings(SettingsTab::Platforms);

    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(state, view, (1280.0, 900.0), env);
    rt.poll = Some(poll);
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }

    tap(&mut rt, "platforms-scope-mostaql");
    assert!(has_elem(&rt, "src-source-seg-mostaql"));
    tap(&mut rt, "src-source-mostaql-fallback");

    tap(&mut rt, "platforms-scope-nafezly");
    assert!(has_elem(&rt, "src-source-seg-nafezly"));
    tap(&mut rt, "src-source-nafezly-rss");

    tap(&mut rt, "platforms-scope-khamsat");
    assert!(!has_elem(&rt, "src-source-seg-khamsat"));
    tap(&mut rt, "platforms-scope-kafiil");
    assert!(!has_elem(&rt, "src-source-seg-kafiil"));
    rt_tokio.block_on(async {
        tokio::task::yield_now().await;
    });

    assert_eq!(
        rt.state.platform_listing_source(Platform::Mostaql),
        ListingSourceMode::RssFallback
    );
    assert_eq!(
        rt.state.platform_listing_source(Platform::Nafezly),
        ListingSourceMode::RssPrimary
    );
    assert_eq!(
        store
            .get_platform_listing_source(Platform::Mostaql)
            .unwrap(),
        ListingSourceMode::RssFallback
    );
    assert_eq!(
        store
            .get_platform_listing_source(Platform::Nafezly)
            .unwrap(),
        ListingSourceMode::RssPrimary
    );

    tap(&mut rt, "platforms-scope-all");
    let mostaql_txt = text_inside(&rt, "health-row-mostaql");
    let nafezly_txt = text_inside(&rt, "health-row-nafezly");
    assert!(
        mostaql_txt.contains("Source: Fallback"),
        "expected Mostaql row to describe RSS fallback: {mostaql_txt}"
    );
    assert!(
        nafezly_txt.contains("Source: RSS"),
        "expected Nafezly row to describe RSS primary: {nafezly_txt}"
    );
}

#[test]
fn issue_148_sidebar_badge_unread_tab_and_list_match_past_rank_500_for_zero_and_active_profiles() {
    use radar_core::{Clock, HealthWarning, NotificationTraySink, ProjectType};
    use radar_desktop::DesktopEngine;
    use radar_desktop::ui::state::DEFAULT_JOBS_PAGE_SIZE;
    use std::sync::{Arc, Mutex};

    struct FixedClock(chrono::DateTime<Utc>);
    impl Clock for FixedClock {
        fn now_utc(&self) -> chrono::DateTime<Utc> {
            self.0
        }
    }
    struct RecordingSink {
        badges: Arc<Mutex<Vec<u32>>>,
    }
    impl NotificationTraySink for RecordingSink {
        fn notify_job(
            &self,
            _job: &ScrapedJob,
            _matched_profile_names: &[String],
        ) -> Result<(), String> {
            Ok(())
        }
        fn notify_job_summary(&self, _platform: Platform, _count: usize) -> Result<(), String> {
            Ok(())
        }
        fn notify_health_warning(&self, _warning: &HealthWarning) -> Result<(), String> {
            Ok(())
        }
        fn notify_admin_message(
            &self,
            _title: &str,
            _body: &str,
            _url: Option<&str>,
        ) -> Result<(), String> {
            Ok(())
        }
        fn notify_test(&self) -> Result<(), String> {
            Ok(())
        }
        fn set_unread_badge(&self, count: u32) {
            self.badges.lock().unwrap().push(count);
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let store = radar_storage::DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let now = Utc.with_ymd_and_hms(2026, 12, 28, 12, 0, 0).unwrap();
    let badges = Arc::new(Mutex::new(Vec::new()));
    let engine = DesktopEngine::new(
        store.clone(),
        Arc::new(StubTransport),
        Arc::new(FixedClock(now)),
        Arc::new(RecordingSink {
            badges: Arc::clone(&badges),
        }),
    );

    // Seed 640 newer read jobs (ranks 1..=640) and 4 older unread jobs sorting at ranks 641..=644.
    for i in 1_i64..=640 {
        let mut job = ScrapedJob {
            platform: Platform::Mostaql,
            external_id: format!("recent-{i}"),
            title: if i % 20 == 0 {
                format!("Rust microservice #{i}")
            } else {
                format!("General website #{i}")
            },
            description: format!("Large description blob for recent job #{i}"),
            url: format!("https://mostaql.com/project/recent-{i}"),
            budget_min: Some(100.0),
            budget_max: Some(300.0),
            currency: Some("USD".into()),
            budget_raw: Some("$100 - $300".into()),
            category: Some("برمجة، تطوير المواقع والتطبيقات".into()),
            skills: if i % 20 == 0 {
                vec!["Rust".into()]
            } else {
                vec!["HTML".into()]
            },
            offers_count: Some(2),
            offers_count_is_lower_bound: false,
            project_type: Some(ProjectType::Fixed),
            renew_every: None,
            renew_raw: None,
            duration_raw: None,
            duration_days: Some(7),
            project_status: None,
            client_metrics_json: None,
            attachments_json: None,
            last_activity_at: None,
            agreed_price: None,
            agreed_duration_days: None,
            views_count: None,
            work_started_at: None,
            completed_at: None,
            category_id: None,
            posted_at: Some(now - ChronoDuration::minutes(i)),
            posted_raw: None,
            scraped_at: now,
        };
        if i == 635 {
            job.title = "Bookmarked old job past rank 500".into();
        }
        let saved = store
            .insert_incoming_job(
                &job,
                JobSource::Server,
                Some(i),
                &[],
                NotificationState::NotMatched,
            )
            .unwrap()
            .unwrap();
        store.set_job_read(saved.id, true).unwrap();
        if i == 635 {
            store.set_job_bookmarked(saved.id, true).unwrap();
        }
    }

    let mut deep_unread_ids = Vec::new();
    let mut deep_rust_unread_ids = Vec::new();
    for (idx, (ext, title)) in [
        ("26829", "Rust deep unread Kafiil 26829"),
        ("26796", "Design deep unread Kafiil 26796"),
        ("26795", "Rust deep unread Kafiil 26795"),
        ("26794", "Copywriting deep unread Kafiil 26794"),
    ]
    .into_iter()
    .enumerate()
    {
        let job = ScrapedJob {
            platform: Platform::Kafiil,
            external_id: ext.into(),
            title: title.into(),
            description: format!("Hydrated full description for {ext}"),
            url: format!("https://kafiil.com/project/{ext}"),
            budget_min: Some(250.0),
            budget_max: Some(500.0),
            currency: Some("USD".into()),
            budget_raw: Some("$250 - $500".into()),
            category: Some("برمجة، تطوير المواقع والتطبيقات".into()),
            skills: if title.contains("Rust") {
                vec!["Rust".into()]
            } else {
                vec!["Design".into()]
            },
            offers_count: Some(1),
            offers_count_is_lower_bound: false,
            project_type: Some(ProjectType::Fixed),
            renew_every: None,
            renew_raw: None,
            duration_raw: None,
            duration_days: Some(5),
            project_status: None,
            client_metrics_json: None,
            attachments_json: None,
            last_activity_at: None,
            agreed_price: None,
            agreed_duration_days: None,
            views_count: None,
            work_started_at: None,
            completed_at: None,
            category_id: None,
            posted_at: Some(now - ChronoDuration::days(18 + idx as i64)),
            posted_raw: None,
            scraped_at: now + ChronoDuration::seconds(idx as i64),
        };
        let saved = store
            .insert_incoming_job(
                &job,
                JobSource::Server,
                Some(700 + idx as i64),
                &[],
                NotificationState::Dispatched,
            )
            .unwrap()
            .unwrap();
        deep_unread_ids.push(saved.id);
        if title.contains("Rust") {
            deep_rust_unread_ids.push(saved.id);
        }
    }

    let tokio_rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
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
    rt.frame(1.0 / 60.0);

    // 1. 0 active profiles: page 1 loads only DEFAULT_JOBS_PAGE_SIZE lightweight rows (omitting
    //    descriptions), while sidebar badge, Bookmarked count, and Inbox/Unread pills all reflect
    //    the full 644-row archive.
    assert_eq!(rt.state.jobs.len(), DEFAULT_JOBS_PAGE_SIZE);
    assert!(rt.state.jobs_has_more);
    assert!(rt.state.jobs.iter().all(|j| j.job.description.is_empty()));
    assert!(
        rt.state
            .selected_job()
            .unwrap()
            .job
            .description
            .contains("Large description blob")
    );
    assert_eq!(rt.state.unread_inbox_count, 4);
    assert_eq!(rt.state.inbox_tab_counts(), (644, 4));
    assert_eq!(rt.state.bookmarked_count(), 1);
    assert!(text_inside(&rt, "nav-inbox").contains('4'));
    assert!(text_inside(&rt, "tab-inbox").contains("644"));
    assert!(text_inside(&rt, "tab-unread").contains('4'));

    // Switching to Unread reloads page 1 from SQLite and immediately surfaces all 4 deep unread rows!
    tap(&mut rt, "tab-unread");
    assert_eq!(rt.state.inbox_tab, InboxTab::Unread);
    assert_eq!(rt.state.unread_inbox_count, 4);
    assert_eq!(rt.state.inbox_tab_counts(), (644, 4));
    assert_eq!(
        rt.state
            .visible_jobs()
            .iter()
            .map(|j| j.id)
            .collect::<Vec<_>>(),
        deep_unread_ids
    );
    assert_eq!(rt.state.bookmarked_count(), 1);
    // Detail pane hydrates full description for the first deep unread job!
    assert_eq!(
        rt.state.selected_job().unwrap().job.description,
        "Hydrated full description for 26829"
    );

    // 2. Create >0 active filter profiles matching only "Rust" (32 read + 2 deep unread = 34 matched).
    rt.state.open_new_filter();
    rt.state.draft.name = TextEdit::new("Rust");
    rt.state.draft.include_keywords = TextEdit::new("rust");
    rt.state.save_draft_profile();
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);

    assert_eq!(rt.state.unread_inbox_count, 2);
    assert_eq!(rt.state.inbox_tab_counts(), (34, 2));
    assert_eq!(
        rt.state
            .visible_jobs()
            .iter()
            .map(|j| j.id)
            .collect::<Vec<_>>(),
        deep_rust_unread_ids
    );
    assert_eq!(badges.lock().unwrap().last().copied(), Some(2));
    assert!(text_inside(&rt, "nav-inbox").contains('2'));
    assert!(text_inside(&rt, "tab-unread").contains('2'));
    assert!(text_inside(&rt, "tab-inbox").contains("34"));

    // Clicking the first deep unread Rust job marks it read, decrements badge & tab count to 1,
    // and keeps it pinned in the reading pane until switching tabs.
    let first_rust_id = deep_rust_unread_ids[0];
    tap(&mut rt, &format!("job-row-{first_rust_id}"));
    assert_eq!(rt.state.unread_inbox_count, 1);
    assert_eq!(rt.state.inbox_tab_counts(), (34, 1));
    assert!(has_elem(&rt, &format!("job-row-{first_rust_id}")));
    assert!(text_inside(&rt, "inbox-detail").contains("Hydrated full description for 26829"));
}

#[test]
fn issue_148_temporary_view_filters_keep_base_sidebar_badge_independent_of_filtered_tab_counts() {
    use radar_core::{
        ApplyDecisionKind, ApplyDecisionRecord, Clock, HealthWarning, NotificationTraySink,
        ProjectType, ProjectTypeFilter, ScoreTier,
    };
    use radar_desktop::DesktopEngine;
    use radar_desktop::ui::state::{InboxSortOrder, QualityTierFilter};
    use std::sync::Arc;

    struct FixedClock(chrono::DateTime<Utc>);
    impl Clock for FixedClock {
        fn now_utc(&self) -> chrono::DateTime<Utc> {
            self.0
        }
    }
    struct NoopSink;
    impl NotificationTraySink for NoopSink {
        fn notify_job(&self, _job: &ScrapedJob, _names: &[String]) -> Result<(), String> {
            Ok(())
        }
        fn notify_job_summary(&self, _platform: Platform, _count: usize) -> Result<(), String> {
            Ok(())
        }
        fn notify_health_warning(&self, _warning: &HealthWarning) -> Result<(), String> {
            Ok(())
        }
        fn notify_admin_message(
            &self,
            _title: &str,
            _body: &str,
            _url: Option<&str>,
        ) -> Result<(), String> {
            Ok(())
        }
        fn notify_test(&self) -> Result<(), String> {
            Ok(())
        }
        fn set_unread_badge(&self, _count: u32) {}
    }

    let dir = tempfile::tempdir().unwrap();
    let store = radar_storage::DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let now = Utc.with_ymd_and_hms(2026, 12, 28, 12, 0, 0).unwrap();

    // Seed 520 Fixed low-score read jobs + 2 deep unread Recurring high-score jobs + 1 deep unread Fixed high-score job.
    for i in 1_i64..=520 {
        let mut job = make_live_job(i, Platform::Mostaql, &format!("Fixed read #{i}"), vec![]).job;
        job.external_id = format!("fx-{i}");
        job.project_type = Some(ProjectType::Fixed);
        job.posted_at = Some(now - ChronoDuration::minutes(i));
        job.scraped_at = now;
        let saved = store
            .insert_incoming_job(
                &job,
                JobSource::Server,
                Some(i),
                &[],
                NotificationState::NotMatched,
            )
            .unwrap()
            .unwrap();
        store.set_job_read(saved.id, true).unwrap();
    }

    let mut deep_fixed_high_id = 0_i64;
    for (idx, (ext, pt, score, tier, dec)) in [
        (
            "deep-rec-1",
            ProjectType::Recurring,
            94_u8,
            ScoreTier::High,
            ApplyDecisionKind::Apply,
        ),
        (
            "deep-rec-2",
            ProjectType::Recurring,
            90_u8,
            ScoreTier::High,
            ApplyDecisionKind::Apply,
        ),
        (
            "deep-fix-1",
            ProjectType::Fixed,
            98_u8,
            ScoreTier::High,
            ApplyDecisionKind::Apply,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let mut job = make_live_job(600 + idx as i64, Platform::Kafiil, ext, vec![]).job;
        job.external_id = ext.into();
        job.project_type = Some(pt);
        job.posted_at = Some(now - ChronoDuration::days(20 + idx as i64));
        job.scraped_at = now;
        let saved = store
            .insert_incoming_job(
                &job,
                JobSource::Server,
                Some(600 + idx as i64),
                &[],
                NotificationState::Dispatched,
            )
            .unwrap()
            .unwrap();
        if ext == "deep-fix-1" {
            deep_fixed_high_id = saved.id;
        }
        store
            .upsert_apply_decision(&ApplyDecisionRecord {
                id: 0,
                job_id: saved.id,
                rules_version: 1,
                profile_version: 1,
                stage1_passed: true,
                gate_failures: Vec::new(),
                score: Some(score),
                sub_scores: None,
                score_tier: Some(tier),
                decision: dec,
                rationale: None,
                top_reasons: Vec::new(),
                risk_flags: Vec::new(),
                suggested_bid: None,
                suggested_days: None,
                model_name: None,
                job_content_hash: None,
                thinking_level: None,
                llm_refined: false,
                baseline_score: None,
                baseline_sub_scores: None,
                baseline_score_tier: None,
                baseline_decision: None,
                refinement_mode: None,
                evaluated_at: now,
            })
            .unwrap();
    }

    let engine = DesktopEngine::new(
        store,
        Arc::new(StubTransport),
        Arc::new(FixedClock(now)),
        Arc::new(NoopSink),
    );
    let tokio_rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let mut state = AppState::from_engine(engine, tokio_rt.handle().clone(), true);

    // Base state: sidebar badge = 3, tab counts = (523, 3).
    assert_eq!(state.unread_inbox_count, 3);
    assert_eq!(state.inbox_tab_counts(), (523, 3));

    // Temporary view filter (Recurring): tab counts narrow to (2, 2), while global sidebar badge
    // stays truthfully bound to the base Inbox scope (3)!
    state.set_project_type_filter(ProjectTypeFilter::Recurring);
    assert_eq!(state.unread_inbox_count, 3);
    assert_eq!(state.inbox_tab_counts(), (2, 2));
    assert_eq!(state.visible_jobs().len(), 2);

    // Temporary quality filter (Fixed + High): narrows tab counts to (1, 1), base badge stays 3!
    state.set_project_type_filter(ProjectTypeFilter::Fixed);
    state.set_inbox_quality_filter(QualityTierFilter::High);
    assert_eq!(state.unread_inbox_count, 3);
    assert_eq!(state.inbox_tab_counts(), (1, 1));
    assert_eq!(
        state
            .visible_jobs()
            .iter()
            .map(|j| j.id)
            .collect::<Vec<_>>(),
        vec![deep_fixed_high_id]
    );

    // QualityHighFirst sort pulls the highest-scored deep job (score 98, rank 523) to row 0!
    state.set_inbox_quality_filter(QualityTierFilter::All);
    state.set_project_type_filter(ProjectTypeFilter::All);
    state.set_inbox_sort_order(InboxSortOrder::QualityHighFirst);
    assert_eq!(state.unread_inbox_count, 3);
    assert_eq!(state.inbox_tab_counts(), (523, 3));
    assert_eq!(state.visible_jobs()[0].id, deep_fixed_high_id);

    // Clearing view filters restores base parity.
    state.clear_list_filters_for_current_view();
    assert_eq!(state.unread_inbox_count, 3);
    assert_eq!(state.inbox_tab_counts(), (523, 3));
}

#[test]
fn issue_148_keyset_pagination_load_more_contiguous_under_live_inserts() {
    use radar_core::{Clock, HealthWarning, NotificationTraySink};
    use radar_desktop::DesktopEngine;
    use std::collections::HashSet;
    use std::sync::Arc;

    struct FixedClock(chrono::DateTime<Utc>);
    impl Clock for FixedClock {
        fn now_utc(&self) -> chrono::DateTime<Utc> {
            self.0
        }
    }
    struct NoopSink;
    impl NotificationTraySink for NoopSink {
        fn notify_job(&self, _job: &ScrapedJob, _names: &[String]) -> Result<(), String> {
            Ok(())
        }
        fn notify_job_summary(&self, _platform: Platform, _count: usize) -> Result<(), String> {
            Ok(())
        }
        fn notify_health_warning(&self, _warning: &HealthWarning) -> Result<(), String> {
            Ok(())
        }
        fn notify_admin_message(
            &self,
            _title: &str,
            _body: &str,
            _url: Option<&str>,
        ) -> Result<(), String> {
            Ok(())
        }
        fn notify_test(&self) -> Result<(), String> {
            Ok(())
        }
        fn set_unread_badge(&self, _count: u32) {}
    }

    let dir = tempfile::tempdir().unwrap();
    let store = radar_storage::DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let now = Utc.with_ymd_and_hms(2026, 12, 28, 12, 0, 0).unwrap();

    for i in 1_i64..=230 {
        let mut job = make_live_job(i, Platform::Mostaql, &format!("Paged job #{i}"), vec![]).job;
        job.external_id = format!("pg-{i}");
        job.posted_at = Some(now - ChronoDuration::minutes(i));
        job.scraped_at = now;
        store
            .insert_incoming_job(
                &job,
                JobSource::Server,
                Some(i),
                &[],
                NotificationState::NotMatched,
            )
            .unwrap()
            .unwrap();
    }

    let engine = DesktopEngine::new(
        store.clone(),
        Arc::new(StubTransport),
        Arc::new(FixedClock(now)),
        Arc::new(NoopSink),
    );
    let tokio_rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let mut state = AppState::from_engine(engine, tokio_rt.handle().clone(), true);

    assert_eq!(state.jobs.len(), 100);
    assert!(state.jobs_has_more);

    // Insert 5 newer jobs between page 1 and page 2 fetches.
    for i in 1_i64..=5 {
        let mut job = make_live_job(
            900 + i,
            Platform::Mostaql,
            &format!("Live insert #{i}"),
            vec![],
        )
        .job;
        job.external_id = format!("live-new-{i}");
        job.posted_at = Some(now + ChronoDuration::minutes(i));
        job.scraped_at = now + ChronoDuration::minutes(i);
        store
            .insert_incoming_job(
                &job,
                JobSource::Server,
                Some(900 + i),
                &[],
                NotificationState::Dispatched,
            )
            .unwrap()
            .unwrap();
    }

    assert!(state.load_next_jobs_page());
    assert_eq!(state.jobs.len(), 200);
    assert!(state.jobs_has_more);

    assert!(state.load_next_jobs_page());
    assert_eq!(state.jobs.len(), 230);
    assert!(!state.jobs_has_more);
    assert!(!state.load_next_jobs_page());

    let ids: Vec<i64> = state.jobs.iter().map(|j| j.id).collect();
    let unique: HashSet<i64> = ids.iter().copied().collect();
    assert_eq!(unique.len(), 230, "loaded pages must be duplicate-free");
}

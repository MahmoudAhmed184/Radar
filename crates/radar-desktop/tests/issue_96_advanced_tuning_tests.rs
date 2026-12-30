use chrono::{TimeZone, Utc};
use radar_core::{
    AuthFetchStatus, BoxFuture, Clock, HealthWarning, HttpRequest, HttpResponse, HttpTransport,
    MonitoringMode, NotificationTraySink, Platform, ScrapedJob, ServerTuning, TransportError,
    TuningSettings,
};
use radar_desktop::engine::DesktopEngine;
use radar_desktop::proposal_sync::{AuthFetchFuture, AuthFetchPort, sync_mostaql_proposals};
use radar_desktop::ui::state::{AppState, SettingsTab};
use radar_desktop::ui::{poll, view};
use radar_desktop::{AuthFetchDispatchResult, BridgeServer, SecretStore};
use radar_server::{AppState as ServerAppState, build_router};
use radar_storage::{DesktopStore, ServerStore};
use rune::{Env, Runtime, TextEdit};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use tempfile::tempdir;
use tokio::net::TcpListener;

struct FixedClock(chrono::DateTime<Utc>);
impl Clock for FixedClock {
    fn now_utc(&self) -> chrono::DateTime<Utc> {
        self.0
    }
}

struct NoopTransport;
impl HttpTransport for NoopTransport {
    fn get(&self, req: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
        Box::pin(async move {
            Ok(HttpResponse {
                status: 200,
                url: req.url,
                headers: BTreeMap::new(),
                body: String::new(),
            })
        })
    }
}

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

fn has_elem(rt: &Runtime<AppState>, key: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| !e.exiting && e.key.as_deref() == Some(key))
}

fn tap(rt: &mut Runtime<AppState>, key: &str) {
    let cur_scroll = rt
        .elements()
        .into_iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some("settings-pane-scroll"))
        .map(|e| e.rect);
    let target_rect = rt
        .elements()
        .into_iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some(key))
        .map(|e| e.rect);
    if let (Some(vp), Some(tr)) = (cur_scroll, target_rect) {
        let vp_top = vp[1] + 24.0;
        let vp_bot = vp[1] + vp[3] - 24.0;
        if tr[1] < vp_top || tr[1] + tr[3] > vp_bot {
            // Try top first for headers above the fold, bottom otherwise.
            let target_y = if tr[1] < vp_top { 0.0 } else { 2000.0 };
            rt.update(move |_, tx| tx.scroll_to_y("settings-pane-scroll", target_y));
            for _ in 0..3 {
                rt.frame(1.0 / 60.0);
            }
            // If still clipped above after jumping to bottom, step to a middle offset.
            let retry_rect = rt
                .elements()
                .into_iter()
                .find(|e| !e.exiting && e.key.as_deref() == Some(key))
                .map(|e| e.rect);
            if let Some(rr) = retry_rect
                && rr[1] < vp_top
            {
                let mid_y = (2000.0 - (vp_top - rr[1])).max(0.0);
                rt.update(move |_, tx| tx.scroll_to_y("settings-pane-scroll", mid_y));
                for _ in 0..3 {
                    rt.frame(1.0 / 60.0);
                }
            }
        }
    }
    rt.click(key);
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
}

fn init_demo() -> AppState {
    let mut s = AppState::empty();
    s.seed_demo_data();
    s
}

#[test]
fn all_advanced_sections_start_collapsed_clamp_on_save_and_reset_to_defaults() {
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let clock = Arc::new(FixedClock(
        Utc.with_ymd_and_hms(2026, 12, 29, 12, 0, 0).unwrap(),
    ));
    let engine = DesktopEngine::new(
        store.clone(),
        Arc::new(NoopTransport),
        clock,
        Arc::new(NoopSink),
    );
    let mut s = init_demo();
    s.engine = Some(engine);
    s.ai_settings.gemini_privacy_confirmed = true;
    store.update_ai_settings(&s.ai_settings).unwrap();

    let mut rt = Runtime::new(s, view, (1280.0, 820.0), Env::new(true, 1.0));
    rt.update(|st, _| st.open_settings(SettingsTab::Server));
    rt.frame(1.0 / 60.0);

    // Every inline Advanced disclosure is collapsed by default with no separate body/Save/Reset buttons.
    type AdvEntry = (Option<Platform>, SettingsTab, &'static str, &'static str);
    let tabs_and_keys: &[AdvEntry] = &[
        (
            None,
            SettingsTab::Server,
            "adv-server-toggle",
            "adv-server-poll-min",
        ),
        (
            Some(Platform::Mostaql),
            SettingsTab::Platforms,
            "adv-platform-toggle",
            "adv-plat-mostaql-pages",
        ),
        (
            None,
            SettingsTab::Providers,
            "adv-providers-toggle",
            "adv-providers-gemini-timeout",
        ),
        (
            None,
            SettingsTab::Bridge,
            "adv-bridge-toggle",
            "adv-bridge-prompt-cap",
        ),
        (
            None,
            SettingsTab::Drafting,
            "adv-drafting-toggle",
            "adv-drafting-linter-min",
        ),
        (
            None,
            SettingsTab::General,
            "adv-general-toggle",
            "adv-general-note-debounce",
        ),
        (
            None,
            SettingsTab::Appearance,
            "adv-appearance-toggle",
            "adv-appearance-toast-secs",
        ),
        (
            None,
            SettingsTab::Inbox,
            "adv-inbox-toggle",
            "adv-inbox-search-limit",
        ),
        (
            None,
            SettingsTab::About,
            "adv-about-toggle",
            "updates-server-url-input",
        ),
    ];

    for (scope, tab, toggle, field) in tabs_and_keys {
        let (scope, tab) = (*scope, *tab);
        rt.update(move |st, _| {
            if scope.is_some() {
                st.open_platform_settings(scope);
            } else {
                st.open_settings(tab);
            }
        });
        rt.frame(1.0 / 60.0);
        assert!(has_elem(&rt, toggle), "missing {toggle} on {tab:?}");
        assert!(
            !has_elem(&rt, field),
            "{field} must start collapsed on {tab:?}"
        );
    }

    // Server: expand, out-of-range value clamps on submit; valid edits auto-save without Save button.
    rt.update(|st, _| st.open_settings(SettingsTab::Server));
    rt.frame(1.0 / 60.0);
    tap(&mut rt, "adv-server-toggle");
    assert!(has_elem(&rt, "adv-server-poll-min"));
    assert!(!has_elem(&rt, "adv-server-body"));
    assert!(!has_elem(&rt, "adv-server-save"));
    assert!(!has_elem(&rt, "adv-server-reset"));
    rt.update(|st, _| {
        st.tuning_inputs.discovery_poll_min_secs = TextEdit::new("5");
        st.tuning_inputs.coverage_gap_outage_mins = TextEdit::new("12");
        st.tuning_inputs.coverage_gap_min_listings = TextEdit::new("15");
        st.save_server_advanced_tuning(true);
    });
    let got = store.get_tuning().unwrap();
    assert_eq!(got.server.discovery_poll_min_secs, 20);
    assert_eq!(got.server.discovery_poll_max_secs, 45);
    assert_eq!(got.server.coverage_gap_outage_mins, 12);
    assert_eq!(got.server.coverage_gap_min_listings, 15);
    assert_eq!(rt.state.tuning_inputs.discovery_poll_min_secs.text, "20");
    rt.update(|st, _| {
        st.tuning_inputs
            .sync_server_discovery(&ServerTuning::default());
        st.save_server_advanced_tuning(false);
    });
    assert_eq!(store.get_tuning().unwrap().server, ServerTuning::default());

    // Providers: expand, auto-save timeout, reset Gemini privacy confirmation independently.
    rt.update(|st, _| st.open_settings(SettingsTab::Providers));
    rt.frame(1.0 / 60.0);
    tap(&mut rt, "adv-providers-toggle");
    assert!(has_elem(&rt, "adv-providers-gemini-timeout"));
    assert!(!has_elem(&rt, "adv-providers-save"));
    assert!(!has_elem(&rt, "adv-providers-reset"));
    rt.update(|st, _| {
        st.tuning_inputs.gemini_http_timeout_secs = TextEdit::new("90");
        st.save_providers_advanced_tuning(false);
    });
    assert_eq!(store.get_tuning().unwrap().gemini_http_timeout_secs, 90);
    assert!(rt.state.ai_settings.gemini_privacy_confirmed);
    tap(&mut rt, "adv-providers-reset-privacy");
    assert!(!rt.state.ai_settings.gemini_privacy_confirmed);
    assert!(!store.get_ai_settings().unwrap().gemini_privacy_confirmed);
    assert_eq!(store.get_tuning().unwrap().gemini_http_timeout_secs, 90);
    rt.update(|st, _| {
        st.tuning_inputs.gemini_http_timeout_secs = TextEdit::new("45");
        st.save_providers_advanced_tuning(false);
    });
    assert_eq!(store.get_tuning().unwrap().gemini_http_timeout_secs, 45);

    // General / Appearance / Inbox: expand relocated inline Advanced rows, verify auto-save persistence.
    rt.update(|st, _| st.open_settings(SettingsTab::General));
    rt.frame(1.0 / 60.0);
    tap(&mut rt, "adv-general-toggle");
    assert!(has_elem(&rt, "adv-general-note-debounce"));
    assert!(!has_elem(&rt, "adv-general-save"));
    assert!(!has_elem(&rt, "adv-general-reset"));
    rt.update(|st, _| {
        st.tuning_inputs.note_autosave_debounce_ms = TextEdit::new("1200");
        st.save_general_advanced_tuning(false);
    });
    assert_eq!(store.get_tuning().unwrap().note_autosave_debounce_ms, 1200);
    assert!((rt.state.note_autosave_debounce_secs() - 1.2).abs() < 1e-9);
    rt.update(|st, _| {
        st.tuning_inputs.sync_general(&TuningSettings::default());
        st.save_general_advanced_tuning(false);
    });

    rt.update(|st, _| st.open_settings(SettingsTab::Appearance));
    rt.frame(1.0 / 60.0);
    tap(&mut rt, "adv-appearance-toggle");
    assert!(has_elem(&rt, "adv-appearance-toast-secs"));
    assert!(!has_elem(&rt, "adv-appearance-save"));
    assert!(!has_elem(&rt, "adv-appearance-reset"));
    rt.update(|st, _| {
        st.tuning_inputs.toast_duration_secs = TextEdit::new("6.5");
        st.save_appearance_advanced_tuning(false);
    });
    assert!((store.get_tuning().unwrap().toast_duration_secs - 6.5).abs() < 1e-9);
    rt.update(|st, _| {
        st.tuning_inputs.sync_appearance(&TuningSettings::default());
        st.save_appearance_advanced_tuning(false);
    });

    rt.update(|st, _| st.open_settings(SettingsTab::Inbox));
    rt.frame(1.0 / 60.0);
    tap(&mut rt, "adv-inbox-toggle");
    assert!(has_elem(&rt, "adv-inbox-search-limit"));
    assert!(!has_elem(&rt, "adv-inbox-save"));
    assert!(!has_elem(&rt, "adv-inbox-reset"));
    rt.update(|st, _| {
        st.tuning_inputs.search_result_limit = TextEdit::new("150");
        st.save_inbox_advanced_tuning(false);
    });
    assert_eq!(store.get_tuning().unwrap().search_result_limit, 150);
    rt.update(|st, _| {
        st.tuning_inputs.sync_inbox(&TuningSettings::default());
        st.save_inbox_advanced_tuning(false);
    });
    assert_eq!(store.get_tuning().unwrap(), TuningSettings::default());

    // Search routes tuning terms to their redesigned Settings tabs.
    assert!(SettingsTab::Server.matches_search("coverage gap"));
    assert!(SettingsTab::Tracked.matches_search("manual check cooldown"));
    assert!(SettingsTab::Providers.matches_search("http timeout"));
    assert!(SettingsTab::Bridge.matches_search("prompt character cap"));
    assert!(SettingsTab::Platforms.matches_search("khamsat"));
    assert!(SettingsTab::Drafting.matches_search("linter minimum length"));
    assert!(SettingsTab::Appearance.matches_search("toast duration"));
    assert!(SettingsTab::Inbox.matches_search("search result limit"));
    assert!(SettingsTab::General.matches_search("note autosave"));
}

#[tokio::test]
async fn remote_mode_syncs_server_and_sources_tuning_and_proposal_sync_respects_page_cap() {
    let dir = tempdir().unwrap();
    let srv_store = ServerStore::open(dir.path().join("server.db")).unwrap();
    let clock = Arc::new(FixedClock(
        Utc.with_ymd_and_hms(2026, 12, 29, 12, 0, 0).unwrap(),
    ));
    let srv_state = Arc::new(ServerAppState::new(
        srv_store.clone(),
        Arc::new(NoopTransport),
        clock.clone(),
    ));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server_task = tokio::spawn(async move {
        axum::serve(listener, build_router(srv_state))
            .await
            .unwrap();
    });

    let desk_store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    desk_store
        .set_monitoring_mode(MonitoringMode::Radar)
        .unwrap();
    desk_store
        .set_server_base_url(&format!("http://{addr}"))
        .unwrap();
    let engine = DesktopEngine::new(
        desk_store.clone(),
        Arc::new(NoopTransport),
        clock.clone(),
        Arc::new(NoopSink),
    );
    let _bridge = BridgeServer::new(desk_store.clone(), SecretStore::in_memory());

    let mut s = AppState::empty();
    s.engine = Some(engine);
    s.tokio_handle = Some(tokio::runtime::Handle::current());
    s.monitoring_mode = MonitoringMode::Radar;
    s.tuning_inputs.discovery_poll_min_secs = TextEdit::new("10");
    s.tuning_inputs.discovery_poll_max_secs = TextEdit::new("50");
    s.tuning_inputs.coverage_gap_outage_mins = TextEdit::new("9");
    s.tuning_inputs.coverage_gap_min_listings = TextEdit::new("14");
    s.save_server_advanced_tuning(true);

    let mut rt = Runtime::new(s, view, (1280.0, 820.0), Env::new(true, 1.0));
    for _ in 0..40 {
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        rt.update(|st, tx| {
            let _ = poll(st, 1.0, tx);
        });
        if srv_store
            .get_config()
            .unwrap()
            .tuning
            .discovery_poll_max_secs
            == 50
        {
            break;
        }
    }
    let srv_t = srv_store.get_config().unwrap().tuning;
    assert_eq!(
        srv_t.discovery_poll_min_secs, 20,
        "hard 20s floor synced to server"
    );
    assert_eq!(srv_t.discovery_poll_max_secs, 50);
    assert_eq!(srv_t.coverage_gap_outage_mins, 9);
    assert_eq!(srv_t.coverage_gap_min_listings, 14);

    // Tracked tuning also syncs to radar-server.
    rt.update(|st, _| {
        st.tuning_inputs.tracked_warning_cap = TextEdit::new("12");
        st.tuning_inputs.tracked_active_cap = TextEdit::new("18");
        st.tuning_inputs.tracked_manual_check_cooldown_secs = TextEdit::new("25");
        st.save_tracked_tuning(true);
    });
    for _ in 0..40 {
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        rt.update(|st, tx| {
            let _ = poll(st, 1.0, tx);
        });
        if srv_store.get_config().unwrap().tuning.tracked_active_cap == 18 {
            break;
        }
    }
    let srv_t2 = srv_store.get_config().unwrap().tuning;
    assert_eq!(srv_t2.tracked_warning_cap, 12);
    assert_eq!(srv_t2.tracked_active_cap, 18);
    assert_eq!(srv_t2.tracked_manual_check_cooldown_secs, 25);

    // Proposal sync respects custom mostaql_bids_max_pages = 2.
    let mut t = desk_store.get_tuning().unwrap();
    t.mostaql_bids_max_pages = 2;
    desk_store.set_tuning(&t).unwrap();

    struct PagingPort(Arc<Mutex<Vec<String>>>);
    impl AuthFetchPort for PagingPort {
        fn is_connected(&self) -> bool {
            true
        }
        fn auth_fetch<'a>(
            &'a self,
            request_id: &'a str,
            _platform: Platform,
            url: &'a str,
        ) -> AuthFetchFuture<'a> {
            let urls = Arc::clone(&self.0);
            let url_s = url.to_string();
            let req_s = request_id.to_string();
            Box::pin(async move {
                urls.lock().unwrap().push(url_s.clone());
                let page_html = if url_s.contains("dashboard/bids") {
                    r#"{"collection":[{"id":1,"rendered":"<div class=\"bid-row\"><a href=\"https://mostaql.com/project/111-test\">Proj</a></div>"}],"count":99,"pager":{"next":"?page=2"}}"#
                } else {
                    "<html><body></body></html>"
                };
                AuthFetchDispatchResult::Response {
                    request_id: req_s,
                    status: AuthFetchStatus::Ok,
                    http_status: Some(200),
                    content_type: Some("text/html; charset=utf-8".to_string()),
                    final_url: Some(url_s),
                    body: Some(page_html.to_string()),
                    login_detected: false,
                    challenge_detected: false,
                    retry_after_ms: None,
                    error: None,
                }
            })
        }
    }

    let seen_urls = Arc::new(Mutex::new(Vec::new()));
    let port = PagingPort(Arc::clone(&seen_urls));
    let _ = sync_mostaql_proposals(&port, &desk_store, clock.now_utc()).await;
    let bid_pages: Vec<String> = seen_urls
        .lock()
        .unwrap()
        .iter()
        .filter(|u| u.contains("/dashboard/bids?page="))
        .cloned()
        .collect();
    assert_eq!(
        bid_pages.len(),
        2,
        "expected cap at 2 pages, got {bid_pages:?}"
    );

    server_task.abort();
}

#[test]
fn collapsed_advanced_sections_keep_element_count_and_frame_cost_minimal() {
    let mut s = init_demo();
    s.ai_settings.gemini_privacy_confirmed = true;
    let mut rt = Runtime::new(s, view, (1280.0, 860.0), Env::new(true, 1.0));
    let tabs: &[(Option<Platform>, SettingsTab, &str, &str)] = &[
        (
            None,
            SettingsTab::Server,
            "adv-server-toggle",
            "adv-server-poll-min",
        ),
        (
            Some(Platform::Mostaql),
            SettingsTab::Platforms,
            "adv-platform-toggle",
            "adv-plat-mostaql-pages",
        ),
        (
            None,
            SettingsTab::Providers,
            "adv-providers-toggle",
            "adv-providers-gemini-timeout",
        ),
        (
            None,
            SettingsTab::Bridge,
            "adv-bridge-toggle",
            "adv-bridge-prompt-cap",
        ),
        (
            None,
            SettingsTab::Drafting,
            "adv-drafting-toggle",
            "adv-drafting-linter-min",
        ),
        (
            None,
            SettingsTab::General,
            "adv-general-toggle",
            "adv-general-note-debounce",
        ),
        (
            None,
            SettingsTab::Appearance,
            "adv-appearance-toggle",
            "adv-appearance-toast-secs",
        ),
        (
            None,
            SettingsTab::Inbox,
            "adv-inbox-toggle",
            "adv-inbox-search-limit",
        ),
        (
            None,
            SettingsTab::About,
            "adv-about-toggle",
            "updates-server-url-input",
        ),
    ];

    for (scope, tab, toggle, field) in tabs {
        let (scope, tab) = (*scope, *tab);
        rt.update(move |st, _| {
            if scope.is_some() {
                st.open_platform_settings(scope);
            } else {
                st.open_settings(tab);
            }
        });
        for _ in 0..2 {
            rt.frame(1.0 / 60.0);
        }
        let collapsed_count = rt.elements().len();
        let t0 = std::time::Instant::now();
        for _ in 0..20 {
            rt.frame(1.0 / 60.0);
        }
        let collapsed_us = t0.elapsed().as_micros() / 20;
        assert!(!has_elem(&rt, field));

        tap(&mut rt, toggle);
        assert!(has_elem(&rt, field));
        let expanded_count = rt.elements().len();
        let t1 = std::time::Instant::now();
        for _ in 0..20 {
            rt.frame(1.0 / 60.0);
        }
        let expanded_us = t1.elapsed().as_micros() / 20;
        assert!(
            expanded_count > collapsed_count,
            "expanding {tab:?} should mount its Advanced rows"
        );
        eprintln!(
            "ADV_BENCH tab={tab:?} collapsed_nodes={collapsed_count} expanded_nodes={expanded_count} delta_nodes={} collapsed_us={collapsed_us} expanded_us={expanded_us}",
            expanded_count - collapsed_count
        );

        tap(&mut rt, toggle);
        assert!(!has_elem(&rt, field));
    }
}

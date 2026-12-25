use directories::ProjectDirs;
use radar_core::{BrowserFallback, MonitoringMode, SystemClock, ThemeMode, WreqTransport};
use radar_desktop::ui::state::{AppState, SettingsTab};
use radar_desktop::ui::theme::tray_icon_rgba;
use radar_desktop::{DesktopEngine, RuneNotificationTraySink, SecretStore};
use radar_storage::DesktopStore;
use rune::{
    App, AppSpec, KeyEvent, QuitReason, QuitResponse, Titlebar, Tray, TrayEvent, TrayItem,
    TraySpec, Tx,
};
use rune_notify::{Click, Identity};
use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::sync::watch;

const APP_ID: &str = "dev.radar.desktop";
thread_local! {
    static INIT_STATE: RefCell<Option<AppState>> = const { RefCell::new(None) };
}

fn init_app_state() -> AppState {
    if let Some(s) = INIT_STATE.with(|cell| cell.borrow_mut().take()) {
        return s;
    }
    let mut s = AppState::empty();
    s.seed_demo_data();
    s
}

fn on_key(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    radar_desktop::ui::handle_key(s, ev, tx)
}

fn on_quit_request(s: &mut AppState, reason: QuitReason, _: &mut Tx) -> QuitResponse {
    if reason == QuitReason::SessionEnd {
        let _ = s.flush_active_note();
        return QuitResponse::Quit;
    }
    if s.prepare_quit() {
        QuitResponse::Quit
    } else {
        QuitResponse::Defer
    }
}

fn default_db_path() -> PathBuf {
    ProjectDirs::from("dev", "radar", "Radar")
        .map(|d| d.data_local_dir().join("desktop.db"))
        .unwrap_or_else(|| PathBuf::from("desktop.db"))
}

fn tray_menu(mode: MonitoringMode, scraper_paused: bool, alerts_paused: bool) -> Vec<TrayItem> {
    let alerts_label = if alerts_paused {
        "Resume Alerts"
    } else {
        "Pause Alerts"
    };
    let mut items = vec![
        TrayItem::action("open", "Open Inbox"),
        TrayItem::action("toggle-alerts", alerts_label),
    ];
    match mode {
        MonitoringMode::Radar => {
            items.push(TrayItem::action(
                "toggle-scraper",
                if scraper_paused {
                    "Resume Server Scraping"
                } else {
                    "Pause Server Scraping"
                },
            ));
        }
        MonitoringMode::Local => {
            items.push(TrayItem::action(
                "toggle-scraper",
                if scraper_paused {
                    "Resume Local Scraping"
                } else {
                    "Pause Local Scraping"
                },
            ));
        }
        MonitoringMode::SignalR => {}
    }
    items.push(TrayItem::Separator);
    items.push(TrayItem::action("quit", "Quit"));
    items
}

fn main() {
    let headless = rune::is_headless();
    let args: Vec<String> = std::env::args().collect();
    let start_minimized = args.iter().any(|a| a == "--minimized");

    if !headless {
        tracing_subscriber::fmt()
            .with_env_filter(
                tracing_subscriber::EnvFilter::try_from_default_env()
                    .unwrap_or_else(|_| "radar_desktop=info,radar_core=info".into()),
            )
            .init();
        rune::set_app_id(APP_ID);
        if !rune::single_instance(APP_ID) {
            return;
        }
        let identity = Identity::new(APP_ID, "Radar").icon_name(APP_ID);
        if let Err(err) = rune_notify::register(&identity) {
            tracing::warn!(error = %err, "notification registration skipped");
        }
        rune_notify::prepare();
    }

    let mut init_state_cell: Option<AppState> = None;
    let mut rt_opt: Option<tokio::runtime::Runtime> = None;
    let mut shutdown_tx_opt: Option<watch::Sender<bool>> = None;
    let mut live_engine_opt: Option<DesktopEngine> = None;
    let mut bridge_server_opt: Option<radar_desktop::BridgeServer> = None;
    let tray_slot: Arc<Mutex<Option<Tray>>> = Arc::new(Mutex::new(None));

    if !headless {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("failed to start Tokio runtime");

        let db_path = std::env::var("RADAR_DB_PATH")
            .map(PathBuf::from)
            .unwrap_or_else(|_| default_db_path());
        let store = DesktopStore::open(&db_path).expect("failed to open local SQLite WAL database");
        // Lazily expire overdue queued Prefill drafts on startup (#19).
        let _ = store.expire_overdue_queued_drafts(chrono::Utc::now());
        if let Ok(url) = std::env::var("RADAR_SERVER_URL")
            && !url.trim().is_empty()
        {
            match radar_desktop::validate_server_url(&url) {
                Ok(valid) => {
                    if let Err(err) = store.set_server_base_url(&valid) {
                        tracing::warn!(
                            url = %valid,
                            error = %err,
                            "failed to persist RADAR_SERVER_URL"
                        );
                    }
                }
                Err(err) => {
                    tracing::warn!(url = %url, error = %err, "ignoring invalid RADAR_SERVER_URL");
                }
            }
        }

        let browser_fallback = BrowserFallback::from_env();
        let transport = Arc::new(
            WreqTransport::chrome_default()
                .expect("failed to init wreq transport")
                .with_browser_fallback(browser_fallback),
        );
        let clock = Arc::new(SystemClock);
        let sink = Arc::new(RuneNotificationTraySink::new(Arc::clone(&tray_slot)));
        let engine = DesktopEngine::new(store.clone(), transport.clone(), clock, sink);

        let secrets = SecretStore::open_default();
        let kwallet_ready = secrets.has_gemini_api_key().is_ok();
        let bridge_server = radar_desktop::BridgeServer::new(store.clone(), secrets.clone());
        let bridge_cfg = store.get_ai_settings().unwrap_or_default();
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let proposal_sync_gate = radar_desktop::ProposalSyncGate::default();
        let (proposal_sync_tx, proposal_sync_rx) = tokio::sync::mpsc::unbounded_channel();
        if bridge_cfg.bridge_enabled {
            let bs = bridge_server.clone();
            let brx = shutdown_rx.clone();
            let port = bridge_cfg.bridge_port;
            rt.spawn(async move {
                match radar_desktop::BridgeServer::bind_loopback(
                    std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
                    port,
                )
                .await
                {
                    Ok(listener) => {
                        if let Err(err) = bs.serve(listener, brx).await {
                            tracing::warn!(error = %err, "loopback bridge stopped with error");
                        }
                    }
                    Err(err) => {
                        tracing::warn!(port, error = %err, "failed to bind loopback bridge");
                    }
                }
            });
            let sync_engine = engine.clone();
            let sync_bridge = bridge_server.clone();
            let sync_gate = proposal_sync_gate.clone();
            let sync_shutdown = shutdown_rx.clone();
            rt.spawn(async move {
                radar_desktop::run_proposal_sync_coordinator(
                    sync_engine,
                    sync_bridge,
                    sync_gate,
                    proposal_sync_rx,
                    sync_shutdown,
                )
                .await;
            });
        }
        let coord_engine = engine.clone();
        let coord_rx = shutdown_rx.clone();
        rt.spawn(async move {
            coord_engine.run_mode_coordinator(coord_rx).await;
        });

        let mut app_state =
            AppState::from_engine(engine.clone(), rt.handle().clone(), kwallet_ready);
        app_state.secrets = secrets;
        app_state.clipboard = Arc::new(radar_desktop::SystemClipboard);
        app_state.url_launcher = Arc::new(radar_desktop::SystemUrlLauncher);
        app_state.bridge_dispatch = Some(Arc::new(bridge_server.clone()));
        app_state.prefill_transport = Some(Arc::new(bridge_server.clone()));
        app_state.auth_fetch_port = Some(Arc::new(bridge_server.clone()));
        app_state.proposal_sync_gate = proposal_sync_gate;
        app_state.proposal_sync_trigger = Some(proposal_sync_tx);
        app_state.bridge_server = Some(bridge_server.clone());
        app_state.ai_http_transport = Some(transport);
        app_state.reload_ai_from_store();
        init_state_cell = Some(app_state);
        live_engine_opt = Some(engine);
        bridge_server_opt = Some(bridge_server);
        shutdown_tx_opt = Some(shutdown_tx);
        rt_opt = Some(rt);
    }

    INIT_STATE.with(|cell| {
        *cell.borrow_mut() = init_state_cell;
    });

    let spec = AppSpec::<AppState> {
        min_size: Some((920.0, 580.0)),
        on_key: Some(on_key),
        poll: Some(radar_desktop::ui::poll),
        fonts: rune_theme_opencode::FONTS,
        families: rune_theme_opencode::FAMILIES,
        scenes: &[
            ("inbox", |s: &mut AppState| {
                s.seed_demo_data();
                s.settings_open = false;
                s.filter_form_open = false;
                s.cmd_palette_open = false;
            }),
            ("inbox-light", |s: &mut AppState| {
                s.seed_demo_data();
                s.theme_mode = ThemeMode::Light;
                s.settings_open = false;
                s.filter_form_open = false;
            }),
            ("inbox-prefill-menu", |s: &mut AppState| {
                s.seed_demo_data();
                s.settings_open = false;
                s.filter_form_open = false;
                s.cmd_palette_open = false;
                s.prefill_menu_open = true;
            }),
            ("inbox-prefill-menu-light", |s: &mut AppState| {
                s.seed_demo_data();
                s.theme_mode = ThemeMode::Light;
                s.settings_open = false;
                s.filter_form_open = false;
                s.cmd_palette_open = false;
                s.prefill_menu_open = true;
            }),
            ("inbox-assistant-provenance", |s: &mut AppState| {
                s.seed_demo_data();
                s.selected_job_id = Some(1);
                if let Some(d) = s.all_drafts.iter_mut().find(|d| d.job_id == Some(1)) {
                    d.persona_name = Some("Rust Systems Lead".to_string());
                    d.updated_at = chrono::Utc::now() - chrono::Duration::minutes(12);
                }
                s.assistant_prefill_error = Some(
                    radar_desktop::ui::assistant_prefill::AssistantPrefillFailure {
                        job_id: 1,
                        draft_id: s
                            .all_drafts
                            .iter()
                            .find(|d| d.job_id == Some(1))
                            .map(|d| d.id)
                            .unwrap_or(1),
                        proposal_text: "Saved draft body".to_string(),
                        job_url: "https://mostaql.com/project/1293010-design".to_string(),
                        reason: "Companion extension disconnected. Your generated draft is preserved locally.".to_string(),
                    },
                );
            }),
            ("inbox-assistant-provenance-light", |s: &mut AppState| {
                s.seed_demo_data();
                s.theme_mode = ThemeMode::Light;
                s.selected_job_id = Some(1);
                if let Some(d) = s.all_drafts.iter_mut().find(|d| d.job_id == Some(1)) {
                    d.persona_name = Some("Rust Systems Lead".to_string());
                    d.updated_at = chrono::Utc::now() - chrono::Duration::minutes(12);
                }
                s.assistant_prefill_error = Some(
                    radar_desktop::ui::assistant_prefill::AssistantPrefillFailure {
                        job_id: 1,
                        draft_id: s
                            .all_drafts
                            .iter()
                            .find(|d| d.job_id == Some(1))
                            .map(|d| d.id)
                            .unwrap_or(1),
                        proposal_text: "Saved draft body".to_string(),
                        job_url: "https://mostaql.com/project/1293010-design".to_string(),
                        reason: "Companion extension disconnected. Your generated draft is preserved locally.".to_string(),
                    },
                );
            }),
            ("assistant-hard-gate", |s: &mut AppState| {
                s.seed_demo_data();
                s.assistant_hard_gate_dialog = Some(
                    radar_desktop::ui::assistant_prefill::AssistantHardGateDialog {
                        job_id: 1,
                        job_title: "Build Browser Extension with Rust & TypeScript (RTL Support)"
                            .to_string(),
                        failures: vec![
                            radar_core::Stage1GateFailure::ClientHiringRateTooLow {
                                actual: "22.0".to_string(),
                                min_required: "40.0".to_string(),
                            },
                            radar_core::Stage1GateFailure::HardExclusionMatched {
                                keyword: "wordpress".to_string(),
                            },
                        ],
                        action: radar_desktop::ui::assistant_prefill::AssistantHardGateAction::ReuseDraft {
                            draft_id: 1,
                            is_user_written: true,
                        },
                    },
                );
            }),
            ("assistant-hard-gate-light", |s: &mut AppState| {
                s.seed_demo_data();
                s.theme_mode = ThemeMode::Light;
                s.assistant_hard_gate_dialog = Some(
                    radar_desktop::ui::assistant_prefill::AssistantHardGateDialog {
                        job_id: 1,
                        job_title: "Build Browser Extension with Rust & TypeScript (RTL Support)"
                            .to_string(),
                        failures: vec![
                            radar_core::Stage1GateFailure::ClientHiringRateTooLow {
                                actual: "22.0".to_string(),
                                min_required: "40.0".to_string(),
                            },
                            radar_core::Stage1GateFailure::HardExclusionMatched {
                                keyword: "wordpress".to_string(),
                            },
                        ],
                        action: radar_desktop::ui::assistant_prefill::AssistantHardGateAction::ReuseDraft {
                            draft_id: 1,
                            is_user_written: true,
                        },
                    },
                );
            }),
            ("inbox-prompt-menu", |s: &mut AppState| {
                s.seed_demo_data();
                s.settings_open = false;
                s.filter_form_open = false;
                s.cmd_palette_open = false;
                s.prompt_menu_open = true;
            }),
            ("inbox-prompt-menu-light", |s: &mut AppState| {
                s.seed_demo_data();
                s.theme_mode = ThemeMode::Light;
                s.settings_open = false;
                s.filter_form_open = false;
                s.cmd_palette_open = false;
                s.prompt_menu_open = true;
            }),
            ("inbox-notes", |s: &mut AppState| {
                s.seed_demo_data();
                let note = "Ask client about WASM bundle size target and Manifest V3 review timeline.\nاسأل العميل عن دعم RTL في نافذة الإضافة وموعد التسليم النهائي.";
                if let Some(j) = s.jobs.iter_mut().find(|j| j.id == 1) {
                    j.notes = Some(note.to_string());
                }
                if let Some(j) = s.jobs.iter_mut().find(|j| j.id == 3) {
                    j.notes = Some("Budget confirmed at $450. Linked proposal note.".to_string());
                }
                s.selected_job_id = Some(1);
                s.note_job_id = None;
                s.sync_note_editor_for_selection();
                s.notes_expanded = true;
            }),
            ("inbox-notes-light", |s: &mut AppState| {
                s.seed_demo_data();
                s.theme_mode = ThemeMode::Light;
                let note = "Ask client about WASM bundle size target and Manifest V3 review timeline.\nاسأل العميل عن دعم RTL في نافذة الإضافة وموعد التسليم النهائي.";
                if let Some(j) = s.jobs.iter_mut().find(|j| j.id == 1) {
                    j.notes = Some(note.to_string());
                }
                if let Some(j) = s.jobs.iter_mut().find(|j| j.id == 3) {
                    j.notes = Some("Budget confirmed at $450. Linked proposal note.".to_string());
                }
                s.selected_job_id = Some(1);
                s.note_job_id = None;
                s.sync_note_editor_for_selection();
                s.notes_expanded = true;
            }),
            ("bookmarked-notes", |s: &mut AppState| {
                s.seed_demo_data();
                let note = "ملاحظة خاصة: مراجعة المتطلبات الفنية قبل إرسال العرض.\nVerify REST API auth flow and rate limits.";
                if let Some(j) = s.jobs.iter_mut().find(|j| j.id == 3) {
                    j.notes = Some(note.to_string());
                }
                s.sidebar_view = radar_desktop::ui::state::SidebarView::Bookmarked;
                s.selected_job_id = Some(3);
                s.note_job_id = None;
                s.sync_note_editor_for_selection();
                s.notes_expanded = true;
            }),
            ("bookmarked-notes-light", |s: &mut AppState| {
                s.seed_demo_data();
                s.theme_mode = ThemeMode::Light;
                let note = "ملاحظة خاصة: مراجعة المتطلبات الفنية قبل إرسال العرض.\nVerify REST API auth flow and rate limits.";
                if let Some(j) = s.jobs.iter_mut().find(|j| j.id == 3) {
                    j.notes = Some(note.to_string());
                }
                s.sidebar_view = radar_desktop::ui::state::SidebarView::Bookmarked;
                s.selected_job_id = Some(3);
                s.note_job_id = None;
                s.sync_note_editor_for_selection();
                s.notes_expanded = true;
            }),
            ("unsaved-changes", |s: &mut AppState| {
                s.seed_demo_data();
                s.open_edit_filter(1);
                s.draft.name = rune::TextEdit::new("Rust & Systems (Edited)");
                s.close_filter_form();
            }),
            ("unsaved-changes-light", |s: &mut AppState| {
                s.seed_demo_data();
                s.theme_mode = ThemeMode::Light;
                s.open_edit_filter(1);
                s.draft.name = rune::TextEdit::new("Rust & Systems (Edited)");
                s.close_filter_form();
            }),
            ("inbox-notes-unsaved", |s: &mut AppState| {
                s.seed_demo_data();
                s.selected_job_id = Some(1);
                s.note_job_id = None;
                s.sync_note_editor_for_selection();
                s.notes_expanded = true;
                s.note_editor = rune::TextEdit::new("Drafting follow-up question for client…");
                s.on_note_editor_changed();
            }),
            ("inbox-notes-saving", |s: &mut AppState| {
                s.seed_demo_data();
                s.selected_job_id = Some(1);
                s.note_job_id = None;
                s.sync_note_editor_for_selection();
                s.notes_expanded = true;
                s.note_editor = rune::TextEdit::new("Saving note update…");
                s.note_save_state = radar_desktop::ui::state::NoteSaveState::Saving;
            }),
            ("inbox-notes-saved", |s: &mut AppState| {
                s.seed_demo_data();
                s.selected_job_id = Some(1);
                s.note_job_id = None;
                s.sync_note_editor_for_selection();
                s.notes_expanded = true;
                s.note_editor = rune::TextEdit::new("Ask client about WASM bundle size target.");
                s.note_save_state = radar_desktop::ui::state::NoteSaveState::Saved;
            }),
            ("inbox-notes-failed", |s: &mut AppState| {
                s.seed_demo_data();
                s.selected_job_id = Some(1);
                s.note_job_id = None;
                s.sync_note_editor_for_selection();
                s.notes_expanded = true;
                s.note_editor = rune::TextEdit::new("Unsaved note after storage error.");
                s.note_save_state = radar_desktop::ui::state::NoteSaveState::SaveFailed;
                s.note_save_error = Some("SQLite database is locked".into());
            }),
            ("inbox-notes-failed-light", |s: &mut AppState| {
                s.seed_demo_data();
                s.theme_mode = ThemeMode::Light;
                s.selected_job_id = Some(1);
                s.note_job_id = None;
                s.sync_note_editor_for_selection();
                s.notes_expanded = true;
                s.note_editor = rune::TextEdit::new("Unsaved note after storage error.");
                s.note_save_state = radar_desktop::ui::state::NoteSaveState::SaveFailed;
                s.note_save_error = Some("SQLite database is locked".into());
            }),
            ("inbox-detail-failed", |s: &mut AppState| {
                s.seed_demo_data();
                if let Some(j) = s.jobs.iter_mut().find(|j| j.id == 1) {
                    j.detail_status = radar_core::DetailFetchStatus::Failed;
                    j.detail_error = Some("HTTP 502 upstream timeout".to_string());
                }
            }),
            ("inbox-detail-failed-light", |s: &mut AppState| {
                s.seed_demo_data();
                s.theme_mode = ThemeMode::Light;
                if let Some(j) = s.jobs.iter_mut().find(|j| j.id == 1) {
                    j.detail_status = radar_core::DetailFetchStatus::Failed;
                    j.detail_error = Some("HTTP 502 upstream timeout".to_string());
                }
            }),
            ("inbox-detail-deferred", |s: &mut AppState| {
                s.seed_demo_data();
                if let Some(j) = s.jobs.iter_mut().find(|j| j.id == 1) {
                    j.detail_status = radar_core::DetailFetchStatus::Deferred;
                    j.detail_error = Some("Deferred during quiet hours".to_string());
                }
            }),
            ("inbox-new-jobs", |s: &mut AppState| {
                s.seed_demo_data();
                s.list_at_top = false;
                for id in [101_i64, 102, 103] {
                    let mut dj = s.jobs[0].clone();
                    dj.id = id;
                    dj.is_read = false;
                    dj.job.external_id = format!("99{id}");
                    dj.job.title = format!("Live deferred Rust job #{id}");
                    s.ingest_ui_job(dj);
                }
            }),
            ("inbox-new-jobs-light", |s: &mut AppState| {
                s.seed_demo_data();
                s.theme_mode = ThemeMode::Light;
                s.list_at_top = false;
                for id in [101_i64, 102, 103] {
                    let mut dj = s.jobs[0].clone();
                    dj.id = id;
                    dj.is_read = false;
                    dj.job.external_id = format!("99{id}");
                    dj.job.title = format!("Live deferred Rust job #{id}");
                    s.ingest_ui_job(dj);
                }
            }),
            ("settings", |s: &mut AppState| {
                s.seed_demo_data();
                s.open_settings(SettingsTab::Appearance);
            }),
            ("settings-light", |s: &mut AppState| {
                s.seed_demo_data();
                s.theme_mode = ThemeMode::Light;
                s.open_settings(SettingsTab::Appearance);
            }),
            ("settings-notifications", |s: &mut AppState| {
                s.seed_demo_data();
                s.open_settings(SettingsTab::Notifications);
            }),
            ("settings-server", |s: &mut AppState| {
                s.seed_demo_data();
                s.open_settings(SettingsTab::Server);
            }),
            ("settings-server-light", |s: &mut AppState| {
                s.seed_demo_data();
                s.theme_mode = ThemeMode::Light;
                s.open_settings(SettingsTab::Server);
            }),
            ("settings-server-signalr", |s: &mut AppState| {
                s.seed_demo_data();
                s.set_monitoring_mode(MonitoringMode::SignalR);
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::Server);
            }),
            ("settings-server-signalr-light", |s: &mut AppState| {
                s.seed_demo_data();
                s.theme_mode = ThemeMode::Light;
                s.set_monitoring_mode(MonitoringMode::SignalR);
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::Server);
            }),
            ("settings-server-local", |s: &mut AppState| {
                s.seed_demo_data();
                s.set_monitoring_mode(MonitoringMode::Local);
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::Server);
            }),
            ("settings-server-local-light", |s: &mut AppState| {
                s.seed_demo_data();
                s.theme_mode = ThemeMode::Light;
                s.set_monitoring_mode(MonitoringMode::Local);
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::Server);
            }),
            ("settings-sources-signalr", |s: &mut AppState| {
                s.seed_demo_data();
                s.set_monitoring_mode(MonitoringMode::SignalR);
                let providers = [
                    radar_core::Platform::Mostaql,
                    radar_core::Platform::Khamsat,
                    radar_core::Platform::Nafezly,
                ]
                .into_iter()
                .collect();
                s.signalr_state = radar_desktop::SignalRConnectionState::Connected {
                    url: "http://100.64.0.2:5000".into(),
                    providers,
                };
                s.signalr_job_counts
                    .insert(radar_core::Platform::Mostaql, 14);
                s.signalr_job_counts
                    .insert(radar_core::Platform::Khamsat, 8);
                s.signalr_job_counts
                    .insert(radar_core::Platform::Nafezly, 5);
                if let Some(entry) = s
                    .local_scrapers
                    .iter_mut()
                    .find(|e| e.platform == radar_core::Platform::Kafiil)
                {
                    entry.enabled = true;
                    entry.health.status = radar_core::HealthStatus::Healthy;
                    entry.health.last_http_status = Some(200);
                    entry.health.total_inserted = 3;
                }
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::Sources);
            }),
            ("settings-sources", |s: &mut AppState| {
                s.seed_demo_data();
                s.open_settings(SettingsTab::Sources);
            }),
            ("settings-sources-light", |s: &mut AppState| {
                s.seed_demo_data();
                s.theme_mode = ThemeMode::Light;
                s.open_settings(SettingsTab::Sources);
            }),
            ("settings-sources-warning", |s: &mut AppState| {
                s.seed_demo_data();
                if let Some(snap) = s.server_health.as_mut()
                    && let Some(h) = snap
                        .platforms
                        .iter_mut()
                        .find(|h| h.platform == radar_core::Platform::Khamsat)
                {
                    let now = chrono::Utc::now();
                    h.coverage_warning = Some(radar_core::CoverageWarning {
                        kind: radar_core::CoverageGapKind::OutageGap,
                        platform: radar_core::Platform::Khamsat,
                        detected_at: now,
                        previous_success_at: Some(now - chrono::Duration::minutes(12)),
                        gap_secs: Some(720),
                        message: "Possible gap on Khamsat: 12m elapsed between successful polls."
                            .into(),
                        acknowledged: false,
                    });
                }
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::Sources);
            }),
            ("settings-sources-warning-light", |s: &mut AppState| {
                s.seed_demo_data();
                s.theme_mode = ThemeMode::Light;
                if let Some(snap) = s.server_health.as_mut()
                    && let Some(h) = snap
                        .platforms
                        .iter_mut()
                        .find(|h| h.platform == radar_core::Platform::Khamsat)
                {
                    let now = chrono::Utc::now();
                    h.coverage_warning = Some(radar_core::CoverageWarning {
                        kind: radar_core::CoverageGapKind::OutageGap,
                        platform: radar_core::Platform::Khamsat,
                        detected_at: now,
                        previous_success_at: Some(now - chrono::Duration::minutes(12)),
                        gap_secs: Some(720),
                        message: "Possible gap on Khamsat: 12m elapsed between successful polls."
                            .into(),
                        acknowledged: false,
                    });
                }
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::Sources);
            }),
            ("settings-sources-muted", |s: &mut AppState| {
                s.seed_demo_data();
                s.toggle_platform_alerts_muted(radar_core::Platform::Khamsat);
                s.toggle_platform_alerts_muted(radar_core::Platform::Kafiil);
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::Sources);
            }),
            ("settings-sources-muted-light", |s: &mut AppState| {
                s.seed_demo_data();
                s.theme_mode = ThemeMode::Light;
                s.toggle_platform_alerts_muted(radar_core::Platform::Khamsat);
                s.toggle_platform_alerts_muted(radar_core::Platform::Kafiil);
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::Sources);
            }),
            ("settings-sources-disabled", |s: &mut AppState| {
                s.seed_demo_data();
                if let Some(snap) = s.server_health.as_mut() {
                    snap.config.global_paused = true;
                }
                s.toggle_platform_enabled(radar_core::Platform::Mostaql);
                s.toggle_platform_enabled(radar_core::Platform::Nafezly);
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::Sources);
            }),
            ("settings-sources-disabled-light", |s: &mut AppState| {
                s.seed_demo_data();
                s.theme_mode = ThemeMode::Light;
                if let Some(snap) = s.server_health.as_mut() {
                    snap.config.global_paused = true;
                }
                s.toggle_platform_enabled(radar_core::Platform::Mostaql);
                s.toggle_platform_enabled(radar_core::Platform::Nafezly);
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::Sources);
            }),
            ("settings-sources-all-disabled", |s: &mut AppState| {
                s.seed_demo_data();
                for plat in radar_core::Platform::ALL {
                    s.toggle_platform_enabled(plat);
                }
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::Sources);
            }),
            ("settings-sources-all-disabled-light", |s: &mut AppState| {
                s.seed_demo_data();
                s.theme_mode = ThemeMode::Light;
                for plat in radar_core::Platform::ALL {
                    s.toggle_platform_enabled(plat);
                }
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::Sources);
            }),
            ("filter-form", |s: &mut AppState| {
                s.seed_demo_data();
                s.open_edit_filter(1);
            }),
            ("filter-form-light", |s: &mut AppState| {
                s.seed_demo_data();
                s.theme_mode = ThemeMode::Light;
                s.open_edit_filter(1);
            }),
            ("filter-form-categories", |s: &mut AppState| {
                s.seed_demo_data();
                s.open_edit_filter(1);
                s.draft.categories = vec![
                    radar_core::JobCategory::ProgrammingDevelopment,
                    radar_core::JobCategory::AiMachineLearning,
                ];
                s.recompute_dry_run();
            }),
            ("filter-form-categories-light", |s: &mut AppState| {
                s.seed_demo_data();
                s.theme_mode = ThemeMode::Light;
                s.open_edit_filter(1);
                s.draft.categories = vec![
                    radar_core::JobCategory::ProgrammingDevelopment,
                    radar_core::JobCategory::AiMachineLearning,
                ];
                s.recompute_dry_run();
            }),
            ("cmd-palette", |s: &mut AppState| {
                s.seed_demo_data();
                s.cmd_palette_open = true;
            }),
            ("composer", |s: &mut AppState| {
                s.seed_demo_data();
                s.open_composer_for_job(1);
                s.set_composer_mode(radar_core::ExecutionMode::WebBridge);
            }),
            ("composer-light", |s: &mut AppState| {
                s.seed_demo_data();
                s.theme_mode = ThemeMode::Light;
                s.open_composer_for_job(1);
                s.set_composer_mode(radar_core::ExecutionMode::WebBridge);
            }),
            ("composer-direct", |s: &mut AppState| {
                s.seed_demo_data();
                s.open_composer_for_job(1);
                s.set_composer_mode(radar_core::ExecutionMode::DirectApi);
            }),
            ("applications", |s: &mut AppState| {
                s.seed_demo_data();
                s.sidebar_view = radar_desktop::ui::state::SidebarView::Applications;
                s.applications_tab = radar_desktop::ui::state::ApplicationsTab::Sent;
            }),
            ("applications-light", |s: &mut AppState| {
                s.seed_demo_data();
                s.theme_mode = ThemeMode::Light;
                s.sidebar_view = radar_desktop::ui::state::SidebarView::Applications;
                s.applications_tab = radar_desktop::ui::state::ApplicationsTab::Sent;
            }),
            ("applications-drafts", |s: &mut AppState| {
                s.seed_demo_data();
                s.sidebar_view = radar_desktop::ui::state::SidebarView::Applications;
                s.applications_tab = radar_desktop::ui::state::ApplicationsTab::Drafts;
            }),
            ("applications-drafts-light", |s: &mut AppState| {
                s.seed_demo_data();
                s.theme_mode = ThemeMode::Light;
                s.sidebar_view = radar_desktop::ui::state::SidebarView::Applications;
                s.applications_tab = radar_desktop::ui::state::ApplicationsTab::Drafts;
            }),
            ("applications-empty", |s: &mut AppState| {
                s.seed_demo_data();
                s.sent_applications.clear();
                s.all_drafts.clear();
                s.proposal_sync_states = radar_core::Platform::ALL
                    .into_iter()
                    .map(|p| (p, radar_core::ProposalSyncState::not_connected(p)))
                    .collect();
                s.sidebar_view = radar_desktop::ui::state::SidebarView::Applications;
                s.applications_tab = radar_desktop::ui::state::ApplicationsTab::Sent;
            }),
            ("applications-empty-light", |s: &mut AppState| {
                s.seed_demo_data();
                s.theme_mode = ThemeMode::Light;
                s.sent_applications.clear();
                s.all_drafts.clear();
                s.proposal_sync_states = radar_core::Platform::ALL
                    .into_iter()
                    .map(|p| (p, radar_core::ProposalSyncState::not_connected(p)))
                    .collect();
                s.sidebar_view = radar_desktop::ui::state::SidebarView::Applications;
                s.applications_tab = radar_desktop::ui::state::ApplicationsTab::Sent;
            }),
            ("bookmarked-empty", |s: &mut AppState| {
                s.seed_demo_data();
                for j in &mut s.jobs {
                    j.is_bookmarked = false;
                }
                s.sidebar_view = radar_desktop::ui::state::SidebarView::Bookmarked;
                s.selected_job_id = None;
            }),
            ("composer-empty", |s: &mut AppState| {
                s.seed_demo_data();
                s.sent_applications.clear();
                s.all_drafts.clear();
                s.open_composer_for_job(1);
                s.set_composer_mode(radar_core::ExecutionMode::WebBridge);
            }),
            ("settings-drafting", |s: &mut AppState| {
                s.seed_demo_data();
                s.ai_settings.default_execution_mode = radar_core::ExecutionMode::DirectApi;
                s.ai_settings.gemini_base_url =
                    Some("https://proxy.example.com/gemini".to_string());
                s.gemini_base_url_input = rune::TextEdit::new("https://proxy.example.com/gemini");
                s.open_settings(SettingsTab::Drafting);
            }),
            ("settings-drafting-light", |s: &mut AppState| {
                s.seed_demo_data();
                s.theme_mode = ThemeMode::Light;
                s.ai_settings.default_execution_mode = radar_core::ExecutionMode::DirectApi;
                s.ai_settings.gemini_base_url =
                    Some("https://proxy.example.com/gemini".to_string());
                s.gemini_base_url_input = rune::TextEdit::new("https://proxy.example.com/gemini");
                s.open_settings(SettingsTab::Drafting);
            }),
            ("settings-drafting-consent", |s: &mut AppState| {
                s.seed_demo_data();
                s.ai_settings.default_execution_mode = radar_core::ExecutionMode::DirectApi;
                s.ai_settings.gemini_base_url =
                    Some("https://proxy.example.com/gemini".to_string());
                s.gemini_base_url_input = rune::TextEdit::new("https://proxy.example.com/gemini");
                s.enable_standing_consent_now();
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::Drafting);
            }),
            ("settings-drafting-consent-light", |s: &mut AppState| {
                s.seed_demo_data();
                s.theme_mode = ThemeMode::Light;
                s.ai_settings.default_execution_mode = radar_core::ExecutionMode::DirectApi;
                s.ai_settings.gemini_base_url =
                    Some("https://proxy.example.com/gemini".to_string());
                s.gemini_base_url_input = rune::TextEdit::new("https://proxy.example.com/gemini");
                s.enable_standing_consent_now();
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::Drafting);
            }),
            ("settings-tpl-editor", |s: &mut AppState| {
                s.seed_demo_data();
                s.open_settings(SettingsTab::Drafting);
                if let Some(id) = s.prompt_templates.first().map(|t| t.id) {
                    s.open_edit_template_editor(id);
                }
            }),
            ("settings-tpl-editor-light", |s: &mut AppState| {
                s.seed_demo_data();
                s.theme_mode = ThemeMode::Light;
                s.open_settings(SettingsTab::Drafting);
                if let Some(id) = s.prompt_templates.first().map(|t| t.id) {
                    s.open_edit_template_editor(id);
                }
            }),
            ("settings-templates", |s: &mut AppState| {
                s.seed_demo_data();
                s.sync_prefill_settings_from_store(
                    radar_core::PrefillPricingConfig {
                        price_position_pct: 50,
                        extra_days: 2,
                    },
                    true,
                );
                s.open_settings(SettingsTab::Templates);
            }),
            ("settings-templates-light", |s: &mut AppState| {
                s.seed_demo_data();
                s.theme_mode = ThemeMode::Light;
                s.sync_prefill_settings_from_store(
                    radar_core::PrefillPricingConfig {
                        price_position_pct: 50,
                        extra_days: 2,
                    },
                    true,
                );
                s.open_settings(SettingsTab::Templates);
            }),
            ("prefill-preview", |s: &mut AppState| {
                s.seed_demo_data();
                s.sync_prefill_settings_from_store(
                    radar_core::PrefillPricingConfig {
                        price_position_pct: 50,
                        extra_days: 2,
                    },
                    true,
                );
                s.open_prefill_preview(1);
            }),
            ("prefill-preview-light", |s: &mut AppState| {
                s.seed_demo_data();
                s.theme_mode = ThemeMode::Light;
                s.sync_prefill_settings_from_store(
                    radar_core::PrefillPricingConfig {
                        price_position_pct: 50,
                        extra_days: 2,
                    },
                    true,
                );
                s.open_prefill_preview(1);
            }),
            ("settings-storage", |s: &mut AppState| {
                s.seed_demo_data();
                s.open_settings(SettingsTab::Storage);
            }),
            ("settings-storage-light", |s: &mut AppState| {
                s.seed_demo_data();
                s.theme_mode = ThemeMode::Light;
                s.open_settings(SettingsTab::Storage);
            }),
            ("template-editor", |s: &mut AppState| {
                s.seed_demo_data();
                s.open_settings(SettingsTab::Drafting);
                s.open_edit_template_editor(1);
            }),
            ("inbox-search", |s: &mut AppState| {
                s.seed_demo_data();
                s.search_query = rune::TextEdit::new("rust");
                s.refresh_search();
            }),
            ("inbox-search-light", |s: &mut AppState| {
                s.seed_demo_data();
                s.theme_mode = ThemeMode::Light;
                s.search_query = rune::TextEdit::new("rust");
                s.refresh_search();
            }),
            ("inbox-search-empty", |s: &mut AppState| {
                s.seed_demo_data();
                s.search_query = rune::TextEdit::new("nonexistentterm");
                s.refresh_search();
            }),
            ("inbox-search-error", |s: &mut AppState| {
                s.seed_demo_data();
                s.search_query = rune::TextEdit::new("rust");
                s.search_results = Some(Vec::new());
                s.search_error = Some("SQLite error: malformed inverted index".to_string());
            }),
            ("analytics", |s: &mut AppState| {
                s.seed_analytics_demo_data();
            }),
            ("analytics-light", |s: &mut AppState| {
                s.seed_analytics_demo_data();
                s.theme_mode = ThemeMode::Light;
            }),
            ("analytics-empty", |s: &mut AppState| {
                s.jobs.clear();
                s.profiles.clear();
                s.refresh_unread_count();
                s.open_analytics();
            }),
            ("analytics-empty-light", |s: &mut AppState| {
                s.jobs.clear();
                s.profiles.clear();
                s.refresh_unread_count();
                s.theme_mode = ThemeMode::Light;
                s.open_analytics();
            }),
            ("tracked", |s: &mut AppState| {
                s.seed_demo_data();
                s.sidebar_view = radar_desktop::ui::state::SidebarView::Tracked;
                s.ensure_valid_selection();
            }),
            ("tracked-light", |s: &mut AppState| {
                s.seed_demo_data();
                s.theme_mode = ThemeMode::Light;
                s.sidebar_view = radar_desktop::ui::state::SidebarView::Tracked;
                s.ensure_valid_selection();
            }),
        ],
        ..AppSpec::new(
            "Radar: Freelance Job Monitor",
            (1220.0, 760.0),
            init_app_state,
            radar_desktop::ui::view,
        )
    };

    let mut app = App::new(spec)
        .titlebar(Titlebar::new(38.0).own_frame(true))
        .keep_running()
        .release_gpu_when_closed()
        .on_close(|_, _| {
            tracing::info!("window closed to tray; GPU context released");
        })
        .on_quit_request_with_reason(on_quit_request);

    if start_minimized && !headless {
        app = app.windowless();
    }

    if !headless {
        let handle = app.handle();
        let reopen_handle = handle.clone();
        handle.update(move |s: &mut AppState, _: &mut Tx| {
            let h = reopen_handle.clone();
            s.reopen_window = Some(Arc::new(move || h.open()));
        });
        if let Some(engine) = &live_engine_opt {
            let ui_handle = handle.clone();
            engine.set_ui_wake(Arc::new(move || {
                ui_handle.update(|s: &mut AppState, _: &mut Tx| {
                    s.reload_from_store();
                });
            }));
            handle.update(|s: &mut AppState, _: &mut Tx| {
                s.reload_from_store();
            });
        }

        let click_handle = handle.clone();
        let click_engine = live_engine_opt.clone();
        let click_bridge = bridge_server_opt.clone();
        let click_rt_handle = rt_opt.as_ref().map(|r| r.handle().clone());
        rune_notify::on_click(move |click: Click| {
            let route = radar_desktop::classify_notification_click(
                click.action(),
                click.get("job_key"),
                click.get("view"),
                click.get("external_url"),
                click.activation_token(),
            );
            match route {
                radar_desktop::NotificationClickRoute::OpenExternalUrl {
                    url,
                    activation_token,
                } => {
                    let launcher = radar_desktop::SystemUrlLauncher;
                    if let Err(err) = radar_desktop::UrlLauncher::open_url_with_token(
                        &launcher,
                        &url,
                        activation_token.as_deref(),
                    ) {
                        tracing::warn!(url = %url, error = %err, "failed to open notification URL");
                    }
                }
                radar_desktop::NotificationClickRoute::Prefill {
                    job_key,
                    activation_token,
                } => {
                    let (Some(engine), Some(bridge), Some(rt_handle)) = (
                        click_engine.clone(),
                        click_bridge.clone(),
                        click_rt_handle.clone(),
                    ) else {
                        tracing::warn!(
                            job_key = %job_key,
                            "cannot run Prefill notification action without live engine/bridge"
                        );
                        return;
                    };
                    let ui_handle = click_handle.clone();
                    rt_handle.spawn_blocking(move || {
                        let clock = engine.clock();
                        let sink = engine.sink();
                        let clipboard = radar_desktop::SystemClipboard;
                        let launcher = radar_desktop::SystemUrlLauncher;
                        let bridge_enabled = engine
                            .store
                            .get_ai_settings()
                            .map(|cfg| cfg.bridge_enabled)
                            .unwrap_or(true);
                        let deps = radar_desktop::NotificationPrefillDeps {
                            store: &engine.store,
                            clock: clock.as_ref(),
                            sink: sink.as_ref(),
                            transport: &bridge,
                            clipboard: &clipboard,
                            launcher: &launcher,
                            bridge_enabled,
                        };
                        let outcome = radar_desktop::handle_notification_prefill(
                            &deps,
                            &job_key,
                            activation_token.as_deref(),
                        );
                        // Keep Radar closed in tray: update state silently without open()/activate().
                        match outcome {
                            radar_desktop::NotificationPrefillOutcome::NoOp { .. } => {}
                            radar_desktop::NotificationPrefillOutcome::NoProposalOpenedBrowser {
                                ..
                            }
                            | radar_desktop::NotificationPrefillOutcome::Dispatched { .. } => {
                                ui_handle.update(|s: &mut AppState, _: &mut Tx| {
                                    s.reload_from_store();
                                });
                            }
                            radar_desktop::NotificationPrefillOutcome::Failed {
                                job_url,
                                proposal_text,
                                message,
                                ..
                            } => {
                                ui_handle.update(move |s: &mut AppState, _: &mut Tx| {
                                    s.reload_from_store();
                                    s.push_toast_item(radar_desktop::ui::state::ToastItem {
                                        message,
                                        undo_job_id: None,
                                        undo_proposal_id: None,
                                        persistent: true,
                                        copy_and_open: Some((proposal_text, job_url)),
                                        open_templates_tab: false,
                                    });
                                });
                            }
                        }
                    });
                }
                radar_desktop::NotificationClickRoute::IgnoreUnknownAction { action } => {
                    tracing::warn!(
                        action = %action,
                        "ignoring unknown notification action"
                    );
                }
                radar_desktop::NotificationClickRoute::OpenWindow {
                    job_key,
                    view,
                    activation_token,
                } => {
                    click_handle.update(move |s: &mut AppState, _: &mut Tx| {
                        s.open_from_notification(job_key.as_deref(), view.as_deref());
                    });
                    if let Some(tok) = activation_token {
                        click_handle.activate(tok);
                    } else {
                        click_handle.open();
                    }
                }
            }
        });

        let tray_app = handle.clone();
        let tray_engine = live_engine_opt.clone();
        let tray_rt_handle = rt_opt.as_ref().map(|r| r.handle().clone());
        let tray_ref = Arc::clone(&tray_slot);
        let initial_unread = live_engine_opt
            .as_ref()
            .and_then(|e| e.store.unread_inbox_count().ok())
            .unwrap_or(0);
        let initial_sync = live_engine_opt
            .as_ref()
            .and_then(|e| e.store.get_sync_state().ok());
        let initial_paused = initial_sync.as_ref().is_some_and(|s| s.alerts_paused);
        let initial_mode = initial_sync
            .as_ref()
            .map(|s| s.monitoring_mode)
            .unwrap_or(MonitoringMode::Radar);
        let initial_scraper_paused = match initial_mode {
            MonitoringMode::Local => initial_sync.as_ref().is_some_and(|s| s.local_paused),
            _ => false,
        };

        let tray_spec = TraySpec::new(APP_ID, "Radar", tray_icon_rgba(initial_unread > 0))
            .tooltip(match initial_unread {
                0 => "Radar: monitoring".to_string(),
                1 => "Radar: 1 unread job".to_string(),
                n => format!("Radar: {n} unread jobs"),
            })
            .menu(tray_menu(
                initial_mode,
                initial_scraper_paused,
                initial_paused,
            ));

        match Tray::new(tray_spec, move |event| match event {
            TrayEvent::Activate { token } => {
                if let Some(tok) = token {
                    tray_app.activate(tok);
                } else {
                    tray_app.open();
                }
            }
            TrayEvent::Menu(id) => match id.as_str() {
                "open" => tray_app.open(),
                "toggle-alerts" => {
                    if let Some(eng) = &tray_engine
                        && let Ok(sync) = eng.store.get_sync_state()
                    {
                        let next = !sync.alerts_paused;
                        let _ = eng.store.set_alerts_paused(next);
                        let scraper_paused = match sync.monitoring_mode {
                            MonitoringMode::Local => sync.local_paused,
                            MonitoringMode::Radar => eng
                                .cached_server_health()
                                .is_some_and(|h| h.config.global_paused),
                            MonitoringMode::SignalR => false,
                        };
                        if let Ok(guard) = tray_ref.lock()
                            && let Some(tray) = guard.as_ref()
                        {
                            tray.set_menu(tray_menu(sync.monitoring_mode, scraper_paused, next));
                        }
                        tray_app.update(move |s: &mut AppState, tx: &mut Tx| {
                            s.alerts_paused = next;
                            s.push_toast(
                                if next {
                                    "Alerts muted from tray"
                                } else {
                                    "Alerts enabled from tray"
                                },
                                None,
                            );
                            tx.request_poll();
                        });
                    }
                }
                "toggle-scraper" => {
                    if let Some(eng) = &tray_engine
                        && let Ok(sync) = eng.store.get_sync_state()
                    {
                        match sync.monitoring_mode {
                            MonitoringMode::Local => {
                                let next = !sync.local_paused;
                                let _ = eng.set_local_paused(next);
                                if let Ok(guard) = tray_ref.lock()
                                    && let Some(tray) = guard.as_ref()
                                {
                                    tray.set_menu(tray_menu(
                                        MonitoringMode::Local,
                                        next,
                                        sync.alerts_paused,
                                    ));
                                }
                                tray_app.update(move |s: &mut AppState, tx: &mut Tx| {
                                    s.local_paused = next;
                                    s.push_toast(
                                        if next {
                                            "Local scraping paused from tray"
                                        } else {
                                            "Local scraping resumed from tray"
                                        },
                                        None,
                                    );
                                    tx.request_poll();
                                });
                            }
                            MonitoringMode::Radar => {
                                let next = !eng
                                    .cached_server_health()
                                    .is_some_and(|h| h.config.global_paused);
                                let eng_bg = eng.clone();
                                if let Some(handle) = &tray_rt_handle {
                                    handle.spawn(async move {
                                        let _ = eng_bg.set_server_paused(next).await;
                                    });
                                }
                                if let Ok(guard) = tray_ref.lock()
                                    && let Some(tray) = guard.as_ref()
                                {
                                    tray.set_menu(tray_menu(
                                        MonitoringMode::Radar,
                                        next,
                                        sync.alerts_paused,
                                    ));
                                }
                                tray_app.update(move |s: &mut AppState, tx: &mut Tx| {
                                    if let Some(snap) = s.server_health.as_mut() {
                                        snap.config.global_paused = next;
                                    }
                                    s.push_toast(
                                        if next {
                                            "Server scraping paused from tray"
                                        } else {
                                            "Server scraping resumed from tray"
                                        },
                                        None,
                                    );
                                    tx.request_poll();
                                });
                            }
                            MonitoringMode::SignalR => {}
                        }
                    }
                }
                "quit" => {
                    tray_app.request_quit();
                }
                _ => {}
            },
            _ => {}
        }) {
            Ok(tray) => {
                *tray_slot.lock().expect("tray slot mutex") = Some(tray);
            }
            Err(err) => {
                eprintln!("radar-desktop: system tray unavailable: {err}");
            }
        }
    }

    app.run();

    drop(tray_slot.lock().expect("tray slot mutex").take());
    if let Some(tx) = shutdown_tx_opt {
        let _ = tx.send(true);
    }
    if let Some(rt) = rt_opt {
        rt.shutdown_timeout(std::time::Duration::from_secs(2));
    }
}

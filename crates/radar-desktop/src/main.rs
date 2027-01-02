#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

use directories::ProjectDirs;
use radar_core::{
    BrowserFallback, MonitoringMode, PriorityGate, ProxyConfig, SystemClock, ThemeMode,
    WreqTransport,
};
use radar_desktop::ui::state::{ActivityLogTab, AppState, SettingsTab};
use radar_desktop::ui::theme::{theme_mode_to_color_scheme, tray_icon_rgba};
use radar_desktop::{
    AutostartPort, DesktopEngine, RuneNotificationTraySink, SecretStore, StartupDbOutcome,
    open_or_quarantine_store,
};
use radar_storage::DesktopStore;
use rune::{
    App, AppSpec, ColorScheme, KeyEvent, QuitReason, QuitResponse, ResizeSync, Titlebar, Tray,
    TrayEvent, TraySpec, Tx,
};
use rune_notify::{Click, Identity};
use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::sync::{mpsc, watch};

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
    s.handle_quit_request(reason)
}

fn on_window_geometry(s: &mut AppState, geometry: rune::WindowGeometry, tx: &mut Tx) -> bool {
    if !s.window_open {
        return false;
    }
    s.window_state
        .handle_geometry(geometry, std::time::Instant::now());
    s.schedule_window_state_flush(tx);
    false
}

fn on_window_placement(s: &mut AppState, placement: rune::WindowPlacement, tx: &mut Tx) -> bool {
    if !s.window_open {
        return false;
    }
    s.window_state
        .handle_placement(placement, std::time::Instant::now());
    s.schedule_window_state_flush(tx);
    false
}

fn default_data_dir() -> Option<PathBuf> {
    ProjectDirs::from("dev", "radar", "Radar").map(|d| d.data_local_dir().to_path_buf())
}

fn default_db_path() -> PathBuf {
    default_data_dir()
        .map(|d| d.join("desktop.db"))
        .unwrap_or_else(|| PathBuf::from("desktop.db"))
}

fn default_updates_dir() -> PathBuf {
    default_data_dir()
        .map(|d| d.join("updates"))
        .unwrap_or_else(|| PathBuf::from("updates"))
}

struct StartupDeps {
    rt_handle: tokio::runtime::Handle,
    secrets: SecretStore,
    secret_store_ready: bool,
    gemini_key_configured: bool,
    initial_proxy_creds: Option<radar_core::ProxyCredentials>,
    proxy_credentials_configured: bool,
    autostart: Arc<dyn AutostartPort>,
    autostart_status: radar_desktop::AutostartStatus,
}

struct PreparedRuntime {
    engine: DesktopEngine,
    bridge_server: radar_desktop::BridgeServer,
    bridge_config_tx: watch::Sender<radar_desktop::BridgeRuntimeConfig>,
    bridge_config_rx: Mutex<Option<watch::Receiver<radar_desktop::BridgeRuntimeConfig>>>,
    ai_http_transport: Arc<radar_core::WreqTransport>,
    proposal_sync_gate: radar_desktop::ProposalSyncGate,
    proposal_sync_tx: mpsc::UnboundedSender<radar_desktop::ProposalSyncTrigger>,
    proposal_sync_rx: Mutex<Option<mpsc::UnboundedReceiver<radar_desktop::ProposalSyncTrigger>>>,
}

fn prepare_live_runtime(
    store: DesktopStore,
    deps: &StartupDeps,
    tray_slot: &Arc<Mutex<Option<Tray>>>,
) -> PreparedRuntime {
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

    let moli_gate = PriorityGate::new();
    let sync_snapshot = store.get_sync_state().ok();
    let persisted_moli_cfg = sync_snapshot
        .as_ref()
        .map(|sync| sync.browser_fallback_config())
        .unwrap_or_default();
    let initial_proxy_cfg = sync_snapshot
        .as_ref()
        .map(|sync| sync.proxy_config(deps.initial_proxy_creds.clone()))
        .unwrap_or_default();
    let (browser_fallback, moli_env_overrides) =
        BrowserFallback::from_env_with_defaults(persisted_moli_cfg);
    let browser_fallback = browser_fallback
        .with_priority_gate(moli_gate.clone())
        .with_proxy_config(initial_proxy_cfg.clone());
    let transport = Arc::new(
        WreqTransport::chrome_default_with_proxy(initial_proxy_cfg)
            .unwrap_or_else(|err| {
                tracing::warn!(
                    error = %err,
                    "invalid persisted proxy config at startup; falling back to direct egress"
                );
                WreqTransport::chrome_default_with_proxy(ProxyConfig::direct())
                    .expect("failed to init direct wreq transport")
            })
            .with_browser_fallback(Some(browser_fallback.clone())),
    );
    let clock = Arc::new(SystemClock);
    let sink = Arc::new(RuneNotificationTraySink::new(Arc::clone(tray_slot)));
    let engine = DesktopEngine::new(store.clone(), transport.clone(), clock, sink)
        .with_moli_gate(moli_gate)
        .with_browser_fallback(Some(browser_fallback))
        .with_moli_env_overrides(moli_env_overrides)
        .with_wreq_transport(Arc::clone(&transport));
    let bridge_server = radar_desktop::BridgeServer::new(store.clone(), deps.secrets.clone());
    let bridge_cfg = store.get_ai_settings().unwrap_or_default();
    let (bridge_config_tx, bridge_config_rx) = watch::channel(radar_desktop::BridgeRuntimeConfig {
        enabled: bridge_cfg.bridge_enabled,
        port: bridge_cfg.bridge_port,
    });
    let proposal_sync_gate = radar_desktop::ProposalSyncGate::default();
    let (proposal_sync_tx, proposal_sync_rx) = mpsc::unbounded_channel();

    PreparedRuntime {
        engine,
        bridge_server,
        bridge_config_tx,
        bridge_config_rx: Mutex::new(Some(bridge_config_rx)),
        ai_http_transport: transport,
        proposal_sync_gate,
        proposal_sync_tx,
        proposal_sync_rx: Mutex::new(Some(proposal_sync_rx)),
    }
}

fn attach_runtime_to_state(app_state: &mut AppState, prep: &PreparedRuntime, deps: &StartupDeps) {
    app_state.moli_env_overrides = prep.engine.moli_env_overrides();
    app_state.engine = Some(prep.engine.clone());
    app_state.tokio_handle = Some(deps.rt_handle.clone());
    app_state.secret_store_ready = deps.secret_store_ready;
    app_state.autostart = Arc::clone(&deps.autostart);
    app_state.autostart_status = deps.autostart_status;
    app_state.secrets = deps.secrets.clone();
    app_state.gemini_key_configured = deps.gemini_key_configured;
    app_state.proxy_credentials_configured = deps.proxy_credentials_configured;
    app_state.clipboard = Arc::new(radar_desktop::SystemClipboard);
    app_state.url_launcher = Arc::new(radar_desktop::SystemUrlLauncher);
    app_state.bridge_dispatch = Some(Arc::new(prep.bridge_server.clone()));
    app_state.prefill_transport = Some(Arc::new(prep.bridge_server.clone()));
    app_state.form_limits_cache = prep.bridge_server.form_limits_cache();
    app_state.auth_fetch_port = Some(Arc::new(prep.bridge_server.clone()));
    app_state.proposal_sync_gate = prep.proposal_sync_gate.clone();
    app_state.proposal_sync_trigger = Some(prep.proposal_sync_tx.clone());
    app_state.bridge_status = prep.bridge_server.status();
    app_state.bridge_server = Some(prep.bridge_server.clone());
    app_state.bridge_config_tx = Some(prep.bridge_config_tx.clone());
    app_state.ai_http_transport =
        Some(Arc::clone(&prep.ai_http_transport) as Arc<dyn radar_core::HttpTransport>);
    app_state.reload_from_store_immediate();
    app_state.refresh_proxy_status();
}

#[allow(clippy::too_many_arguments)]
fn start_background_services(
    prep: &PreparedRuntime,
    handle: &rune::AppHandle<AppState>,
    deps: &StartupDeps,
    tray_slot: &Arc<Mutex<Option<Tray>>>,
    shutdown_rx: &watch::Receiver<bool>,
    pending_update_handoff: &Arc<Mutex<Option<radar_desktop::PendingUpdateHandoff>>>,
    live_store_slot: &Arc<Mutex<Option<DesktopStore>>>,
    headless: bool,
) {
    *live_store_slot.lock().expect("live store slot mutex") = Some(prep.engine.store.clone());

    let ui_handle = handle.clone();
    prep.engine.set_ui_wake(Arc::new(move || {
        ui_handle.update(|s: &mut AppState, _: &mut Tx| {
            s.on_engine_wake();
        });
    }));

    let sync_for_updater = prep.engine.store.get_sync_state().ok();
    let upd_channel = sync_for_updater
        .as_ref()
        .map(|s| s.update_channel)
        .unwrap_or_default();
    let upd_auto_check = sync_for_updater
        .as_ref()
        .map(|s| s.update_auto_check)
        .unwrap_or(radar_core::DEFAULT_UPDATE_AUTO_CHECK);
    let upd_server_url = sync_for_updater
        .as_ref()
        .map(|s| s.update_server_url.clone())
        .unwrap_or_default();

    let quit_handle = handle.clone();
    let quit_requester: rune_update::service::QuitRequester = Arc::new(move |_attempt, reply| {
        let reply_slot = Arc::new(Mutex::new(Some(reply)));
        let wake_after = quit_handle.clone();
        quit_handle.request_quit_then(QuitReason::Update, move |approved| {
            let decision = radar_desktop::quit_decision_from_approved(approved);
            if let Some(cb) = reply_slot.lock().unwrap_or_else(|e| e.into_inner()).take() {
                cb(decision);
            }
            wake_after.update(|s: &mut AppState, tx: &mut Tx| {
                let upd = s.poll_updater();
                if upd.cancel_quit {
                    tx.cancel_quit();
                }
                if upd.handoff_quit {
                    if upd.relaunch {
                        tx.relaunch();
                    } else {
                        tx.quit();
                    }
                }
                tx.request_poll();
            });
        });
    });

    let wake_handle = handle.clone();
    let upd_waker: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        wake_handle.update(|s: &mut AppState, tx: &mut Tx| {
            let upd = s.poll_updater();
            if upd.cancel_quit {
                tx.cancel_quit();
            }
            if upd.handoff_quit {
                if upd.relaunch {
                    tx.relaunch();
                } else {
                    tx.quit();
                }
            }
            tx.request_poll();
        });
    });

    if let Some(updater) = radar_desktop::DesktopUpdater::start_live(
        headless,
        upd_channel,
        upd_auto_check,
        upd_server_url,
        default_updates_dir(),
        Arc::clone(pending_update_handoff),
        quit_requester,
        upd_waker,
    ) {
        let mut updater_slot = Some(updater);
        handle.update(move |s: &mut AppState, tx: &mut Tx| {
            if let Some(upd) = updater_slot.take() {
                s.updater = Some(upd);
                let _ = s.poll_updater();
                tx.request_poll();
            }
        });
    }

    if let Some(bridge_config_rx) = prep
        .bridge_config_rx
        .lock()
        .expect("bridge_config_rx mutex")
        .take()
    {
        let bs = prep.bridge_server.clone();
        let brx = shutdown_rx.clone();
        let bridge_ui_handle = handle.clone();
        let bridge_for_ui = prep.bridge_server.clone();
        let sync_trigger_for_bridge = prep.proposal_sync_tx.clone();
        deps.rt_handle.spawn(async move {
            radar_desktop::run_bridge_supervisor(bs, bridge_config_rx, brx, move |event| {
                let _ = sync_trigger_for_bridge
                    .send(radar_desktop::ProposalSyncTrigger::SettingsChanged);
                let status = bridge_for_ui.status();
                bridge_ui_handle.update(move |s: &mut AppState, tx: &mut Tx| {
                    s.bridge_status = status.clone();
                    if let radar_desktop::BridgeSupervisorEvent::BindFailed { ref error, .. } =
                        event
                    {
                        s.push_toast(error.clone(), None);
                    }
                    tx.request_poll();
                });
            })
            .await;
        });
    }

    if let Some(proposal_sync_rx) = prep
        .proposal_sync_rx
        .lock()
        .expect("proposal_sync_rx mutex")
        .take()
    {
        let sync_engine = prep.engine.clone();
        let sync_bridge = prep.bridge_server.clone();
        let sync_gate = prep.proposal_sync_gate.clone();
        let sync_shutdown = shutdown_rx.clone();
        deps.rt_handle.spawn(async move {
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

    let coord_engine = prep.engine.clone();
    let coord_rx = shutdown_rx.clone();
    deps.rt_handle.spawn(async move {
        coord_engine.run_mode_coordinator(coord_rx).await;
    });

    let wake_for_auto_apply = handle.clone();
    let auto_apply_deps = radar_desktop::AutoApplyDeps {
        store: prep.engine.store.clone(),
        clock: prep.engine.clock(),
        sink: prep.engine.sink(),
        secrets: deps.secrets.clone(),
        ai_http_transport: Some(
            Arc::clone(&prep.ai_http_transport) as Arc<dyn radar_core::HttpTransport>
        ),
        bridge_server: Some(prep.bridge_server.clone()),
        bridge_dispatch: Some(Arc::new(prep.bridge_server.clone())),
        prefill_transport: Some(Arc::new(prep.bridge_server.clone())),
        auth_fetch_port: Some(Arc::new(prep.bridge_server.clone())),
        form_limits_cache: prep.bridge_server.form_limits_cache(),
        proposal_sync_trigger: Some(prep.proposal_sync_tx.clone()),
        ui_wake: Some(Arc::new(move || {
            wake_for_auto_apply.update(|s: &mut AppState, _: &mut Tx| {
                s.on_engine_wake();
            });
        })),
    };
    let auto_apply_handle = radar_desktop::spawn_auto_apply_workers(
        auto_apply_deps,
        &deps.rt_handle,
        shutdown_rx.clone(),
    );
    let arrival_hook_handle = auto_apply_handle.clone();
    prep.engine.set_arrival_hook(Arc::new(move |job| {
        arrival_hook_handle.enqueue(job);
    }));
    handle.update(move |s: &mut AppState, _: &mut Tx| {
        s.auto_apply_handle = Some(auto_apply_handle);
    });

    #[cfg(target_os = "linux")]
    {
        let power_engine = prep.engine.clone();
        let power_rx = shutdown_rx.clone();
        deps.rt_handle.spawn(async move {
            radar_desktop::run_linux_sleep_wake_listener(power_engine, power_rx).await;
        });
    }

    let click_handle = handle.clone();
    let click_engine = prep.engine.clone();
    let click_bridge = prep.bridge_server.clone();
    let click_sync_tx = prep.proposal_sync_tx.clone();
    let click_secrets = deps.secrets.clone();
    let click_http_transport =
        Arc::clone(&prep.ai_http_transport) as Arc<dyn radar_core::HttpTransport>;
    let click_rt_handle = deps.rt_handle.clone();
    let spawn_rt_handle = deps.rt_handle.clone();
    let notif_ai_prefill_active: Arc<Mutex<std::collections::BTreeSet<i64>>> =
        Arc::new(Mutex::new(std::collections::BTreeSet::new()));
    rune_notify::on_click(move |click: Click| {
        let default_click_action = click_engine.notification_preferences().default_click_action;
        let route = radar_desktop::classify_notification_click_with_action(
            click.action(),
            click.get("job_key"),
            click.get("view"),
            click.get("external_url"),
            click.get("job_url"),
            click.activation_token(),
            default_click_action,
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
            radar_desktop::NotificationClickRoute::Apply {
                job_key,
                activation_token,
            } => {
                let engine = click_engine.clone();
                let bridge = click_bridge.clone();
                let sync_tx = click_sync_tx.clone();
                let secrets = click_secrets.clone();
                let http_transport = Arc::clone(&click_http_transport);
                let spawn_rt = spawn_rt_handle.clone();
                let active_set = Arc::clone(&notif_ai_prefill_active);
                let form_limits_cache = bridge.form_limits_cache();
                let ui_handle = click_handle.clone();
                click_rt_handle.spawn_blocking(move || {
                    let clock = engine.clock();
                    let sink = engine.sink();
                    let clipboard = radar_desktop::SystemClipboard;
                    let launcher = radar_desktop::SystemUrlLauncher;
                    let bridge_enabled = engine
                        .store
                        .get_ai_settings()
                        .map(|cfg| cfg.bridge_enabled)
                        .unwrap_or(true);
                    let deps = radar_desktop::NotificationApplyDeps {
                        store: &engine.store,
                        clock: clock.as_ref(),
                        sink: sink.as_ref(),
                        transport: &bridge,
                        clipboard: &clipboard,
                        launcher: &launcher,
                        bridge_enabled,
                        proposal_sync_trigger: Some(&sync_tx),
                        form_limits_cache: Some(&form_limits_cache),
                        auth_fetch: Some(&bridge),
                    };
                    let outcome = radar_desktop::handle_notification_apply(
                        &deps,
                        &job_key,
                        activation_token.as_deref(),
                    );
                    // Keep Radar closed in tray: update state silently without open()/activate().
                    match outcome {
                        radar_desktop::NotificationApplyOutcome::NoOp { .. } => {}
                        radar_desktop::NotificationApplyOutcome::OpenComposer {
                            job_key: open_key,
                            ..
                        } => {
                            ui_handle.update(move |s: &mut AppState, _: &mut Tx| {
                                s.on_window_opened();
                                s.open_from_notification_to_composer(&open_key);
                            });
                            if let Some(tok) = activation_token {
                                ui_handle.activate(tok);
                            } else {
                                ui_handle.open();
                            }
                        }
                        radar_desktop::NotificationApplyOutcome::NeedsGeminiPrivacy {
                            job_id,
                            job_key: open_key,
                        } => {
                            ui_handle.update(move |s: &mut AppState, _: &mut Tx| {
                                s.on_window_opened();
                                s.open_from_notification(Some(&open_key), None);
                                s.pending_gemini_privacy_action = Some(
                                    radar_desktop::ui::state::PendingGeminiPrivacyAction::AiPrefill(
                                        job_id,
                                    ),
                                );
                                s.gemini_privacy_dialog_open = true;
                            });
                            if let Some(tok) = activation_token {
                                ui_handle.activate(tok);
                            } else {
                                ui_handle.open();
                            }
                        }
                        radar_desktop::NotificationApplyOutcome::AiGenerateAndPrefill {
                            job_id,
                            job_key: open_key,
                            auto_submit_requested,
                        } => {
                            if !active_set
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .insert(job_id)
                            {
                                return;
                            }
                            let Ok(Some(job)) = engine.store.get_job_by_id(job_id) else {
                                active_set
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .remove(&job_id);
                                return;
                            };
                            let Ok(resolved) = engine.store.resolve_apply_settings_for_job(&job)
                            else {
                                active_set
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .remove(&job_id);
                                return;
                            };
                            let seq = std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .map(|d| d.as_nanos() as u64)
                                .unwrap_or(1);
                            let gemini_key = secrets
                                .read_gemini_api_key()
                                .ok()
                                .flatten()
                                .filter(|k| !k.trim().is_empty());
                            let input = radar_desktop::ai_pipeline::build_ai_prefill_input_from_store(
                                seq,
                                &job,
                                &resolved,
                                &engine.store,
                                engine.clone(),
                                gemini_key,
                                Some(http_transport),
                                bridge.clone(),
                                Some(sync_tx),
                                auto_submit_requested,
                            );
                            let initial_stage = if matches!(
                                input.meta.mode,
                                radar_core::ExecutionMode::WebBridge
                                    | radar_core::ExecutionMode::Prefill
                            ) && bridge.ai_bridge_busy()
                            {
                                radar_desktop::ai_pipeline::AiPrefillStage::Queued { seq }
                            } else {
                                radar_desktop::ai_pipeline::AiPrefillStage::Generating { seq }
                            };
                            let stage_init = initial_stage.clone();
                            ui_handle.update(move |s: &mut AppState, _: &mut Tx| {
                                s.ai_prefill_in_flight
                                    .entry(job_id)
                                    .or_insert(stage_init);
                            });

                            let active_done = Arc::clone(&active_set);
                            let ui_ev = ui_handle.clone();
                            let sink_ev = engine.sink();
                            let open_key_ev = open_key.clone();
                            spawn_rt.spawn(async move {
                                let outcome = radar_desktop::ai_pipeline::run_ai_prefill_pipeline(
                                    input,
                                    move |ev| {
                                        ui_ev.update(move |s: &mut AppState, _: &mut Tx| {
                                            s.handle_ai_prefill_event(ev);
                                        });
                                    },
                                )
                                .await;
                                active_done
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .remove(&job_id);
                                match outcome {
                                    radar_desktop::ai_pipeline::AiPrefillPipelineOutcome::GenerationFailed { reason, .. }
                                    | radar_desktop::ai_pipeline::AiPrefillPipelineOutcome::DraftSaveFailed { reason } => {
                                        let _ = sink_ev.notify_prefill_failure_with_view(
                                            &open_key_ev,
                                            "Propose with AI failed",
                                            &reason,
                                            None,
                                            "composer",
                                        );
                                    }
                                    radar_desktop::ai_pipeline::AiPrefillPipelineOutcome::PrefillBuildFailed {
                                        proposal_text,
                                        job_url,
                                        reason,
                                        ..
                                    } => {
                                        let clip = radar_desktop::SystemClipboard;
                                        let _ = radar_desktop::ClipboardPort::copy_text(&clip, &proposal_text);
                                        let launcher = radar_desktop::SystemUrlLauncher;
                                        let _ = radar_desktop::UrlLauncher::open_url_with_token(
                                            &launcher,
                                            &job_url,
                                            activation_token.as_deref(),
                                        );
                                        let _ = sink_ev.notify_prefill_failure_with_view(
                                            &open_key_ev,
                                            "Propose with AI — draft saved, prefill failed",
                                            &reason,
                                            None,
                                            "composer",
                                        );
                                    }
                                    radar_desktop::ai_pipeline::AiPrefillPipelineOutcome::AlreadyBid {
                                        reason,
                                        ..
                                    } => {
                                        let _ = sink_ev.notify_prefill_failure_with_view(
                                            &open_key_ev,
                                            "Already submitted a bid",
                                            &reason,
                                            None,
                                            "inbox",
                                        );
                                    }
                                    radar_desktop::ai_pipeline::AiPrefillPipelineOutcome::PrefillCompleted {
                                        proposal_text,
                                        job_url,
                                        outcome: prefill_out,
                                        submit_sent,
                                        auto_submit_failure_reasons,
                                        ..
                                    } => match prefill_out {
                                        radar_desktop::AutofillDispatchOutcome::Submitted { .. } => {}
                                        radar_desktop::AutofillDispatchOutcome::SubmitBlocked {
                                            message,
                                            ..
                                        } => {
                                            let _ = sink_ev.notify_prefill_failure_with_view(
                                                &open_key_ev,
                                                "Auto-submit stopped (form prefilled)",
                                                &message,
                                                None,
                                                "inbox",
                                            );
                                        }
                                        radar_desktop::AutofillDispatchOutcome::Prefilled { .. } => {
                                            if !submit_sent && !auto_submit_failure_reasons.is_empty() {
                                                let _ = sink_ev.notify_prefill_failure_with_view(
                                                    &open_key_ev,
                                                    "Auto-submit stopped (form prefilled)",
                                                    &auto_submit_failure_reasons.join("; "),
                                                    None,
                                                    "inbox",
                                                );
                                            }
                                        }
                                        radar_desktop::AutofillDispatchOutcome::Partial { summary, .. } => {
                                            let _ = sink_ev.notify_prefill_failure_with_view(
                                                &open_key_ev,
                                                "Prefill partially filled",
                                                &format!("{summary} Review and submit manually."),
                                                None,
                                                "inbox",
                                            );
                                        }
                                        radar_desktop::AutofillDispatchOutcome::AlreadyBid { reason, .. }
                                        | radar_desktop::AutofillDispatchOutcome::Rejected {
                                            status: radar_core::AutofillStatus::AlreadyBid,
                                            reason,
                                            ..
                                        } => {
                                            let _ = sink_ev.notify_prefill_failure_with_view(
                                                &open_key_ev,
                                                "Already submitted a bid",
                                                &reason,
                                                None,
                                                "inbox",
                                            );
                                        }
                                        radar_desktop::AutofillDispatchOutcome::Disconnected { .. }
                                        | radar_desktop::AutofillDispatchOutcome::Expired { .. }
                                            if submit_sent =>
                                        {
                                            let _ = sink_ev.notify_prefill_failure_with_view(
                                                &open_key_ev,
                                                "Auto-submit outcome unknown",
                                                "Check the open tab before retrying.",
                                                None,
                                                "inbox",
                                            );
                                        }
                                        radar_desktop::AutofillDispatchOutcome::Disconnected { ref reason, .. }
                                        | radar_desktop::AutofillDispatchOutcome::Expired { ref reason, .. }
                                        | radar_desktop::AutofillDispatchOutcome::Rejected { ref reason, .. } => {
                                            if submit_sent {
                                                let _ = sink_ev.notify_prefill_failure_with_view(
                                                    &open_key_ev,
                                                    "Auto-submit failed",
                                                    reason,
                                                    None,
                                                    "composer",
                                                );
                                            } else {
                                                let already_opened = matches!(
                                                    prefill_out,
                                                    radar_desktop::AutofillDispatchOutcome::Rejected {
                                                        tab_url: Some(_),
                                                        ..
                                                    }
                                                );
                                                let clip = radar_desktop::SystemClipboard;
                                                let copied = radar_desktop::ClipboardPort::copy_text(&clip, &proposal_text).is_ok();
                                                let opened = if already_opened {
                                                    false
                                                } else {
                                                    let launcher = radar_desktop::SystemUrlLauncher;
                                                    radar_desktop::UrlLauncher::open_url_with_token(
                                                        &launcher,
                                                        &job_url,
                                                        activation_token.as_deref(),
                                                    )
                                                    .is_ok()
                                                };
                                                let suffix = match (copied, opened) {
                                                    (true, true) => " Draft copied and project opened.",
                                                    (true, false) => " Draft copied to clipboard.",
                                                    (false, true) => " Project opened in browser.",
                                                    (false, false) => "",
                                                };
                                                let _ = sink_ev.notify_prefill_failure_with_view(
                                                    &open_key_ev,
                                                    "Propose with AI — draft saved, browser prefill failed",
                                                    &format!("{reason}{suffix}"),
                                                    None,
                                                    "composer",
                                                );
                                            }
                                        }
                                    },
                                }
                            });
                        }
                        radar_desktop::NotificationApplyOutcome::Dispatched {
                            outcome:
                                radar_desktop::AutofillDispatchOutcome::AlreadyBid { reason, .. },
                            ..
                        } => {
                            ui_handle.update(move |s: &mut AppState, _: &mut Tx| {
                                s.reload_from_store();
                                s.push_toast(reason, None);
                            });
                        }
                        radar_desktop::NotificationApplyOutcome::NoProposalOpenedBrowser {
                            ..
                        }
                        | radar_desktop::NotificationApplyOutcome::Dispatched { .. } => {
                            ui_handle.update(|s: &mut AppState, _: &mut Tx| {
                                s.reload_from_store();
                            });
                        }
                        radar_desktop::NotificationApplyOutcome::Failed {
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
                                    coverage_warning_platform: None,
                                    open_composer_for_job: None,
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
                    s.on_window_opened();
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
    let tray_engine = prep.engine.clone();
    let tray_rt_handle = deps.rt_handle.clone();
    let initial_unread = prep.engine.store.unread_inbox_count().unwrap_or(0);
    let initial_sync = prep.engine.store.get_sync_state().ok();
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
        .menu(radar_desktop::tray_menu(
            initial_mode,
            initial_scraper_paused,
            initial_paused,
        ));

    match Tray::new(tray_spec, move |event| match event {
        TrayEvent::Activate { token } => {
            tray_app.update(|s: &mut AppState, _: &mut Tx| s.on_window_opened());
            if let Some(tok) = token {
                tray_app.activate(tok);
            } else {
                tray_app.open();
            }
        }
        TrayEvent::Menu(id) => match id.as_str() {
            "open" => {
                tray_app.update(|s: &mut AppState, _: &mut Tx| s.on_window_opened());
                tray_app.open();
            }
            "toggle-alerts" => {
                if let Ok(sync) = tray_engine.store.get_sync_state() {
                    let next = !sync.alerts_paused;
                    let _ = tray_engine.set_alerts_paused(next);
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
                if let Ok(sync) = tray_engine.store.get_sync_state() {
                    match sync.monitoring_mode {
                        MonitoringMode::Local => {
                            let next = !sync.local_paused;
                            let _ = tray_engine.set_local_paused(next);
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
                            let next = !tray_engine
                                .cached_server_health()
                                .is_some_and(|h| h.config.global_paused);
                            let eng_bg = tray_engine.clone();
                            let tray_app_bg = tray_app.clone();
                            tray_rt_handle.spawn(async move {
                                match eng_bg.set_server_paused(next).await {
                                    Ok(cfg) => {
                                        let paused = cfg.global_paused;
                                        tray_app_bg.update(move |s: &mut AppState, tx: &mut Tx| {
                                            s.apply_tray_server_pause_result(next, Ok(paused));
                                            tx.request_poll();
                                        });
                                    }
                                    Err(err) => {
                                        let err_msg = err.to_string();
                                        tracing::warn!(
                                            paused = next,
                                            error = %err_msg,
                                            "failed to toggle server scraping from tray"
                                        );
                                        tray_app_bg.update(move |s: &mut AppState, tx: &mut Tx| {
                                            s.apply_tray_server_pause_result(next, Err(&err_msg));
                                            tx.request_poll();
                                        });
                                    }
                                }
                            });
                        }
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

/// Applies the embedded 256×256 PNG app icon for Windows (taskbar, Alt+Tab, titlebar),
/// unbundled macOS runs (Dock & app switcher), and Linux compositors supporting
/// `xdg-toplevel-icon-v1` / `_NET_WM_ICON`.
fn apply_app_icon() {
    #[cfg(target_os = "macos")]
    {
        // Packaged `.app` bundles already supply `CFBundleIconFile` via `Contents/Resources/*.icns`.
        let bundled = std::env::current_exe()
            .ok()
            .and_then(|exe| Some(exe.parent()?.parent()?.join("Resources")))
            .is_some_and(|res| {
                res.join(format!("{APP_ID}.icns")).is_file()
                    || res.join("icon.icns").is_file()
                    || res.join("AppIcon.icns").is_file()
            });
        if bundled {
            return;
        }
    }
    const APP_ICON_PNG: &[u8] =
        include_bytes!("../../../deploy/desktop/hicolor/256x256/apps/dev.radar.desktop.png");
    if let Err(err) = rune::set_app_icon(APP_ICON_PNG) {
        tracing::warn!(error = %err, "failed to apply app icon");
    }
}

/// Runs an offline packaged headless smoke launch (`--smoke-check [--tree <json>]`) in both
/// release and debug builds without requiring Wayland, X11, AppKit, Win32, D-Bus, or a GPU (#108).
///
/// Verifies end-to-end inside the packaged binary:
/// - SQLite WAL `DesktopStore` open + schema migrations + FTS5 readback + clean `checkpoint_and_close`
/// - BoringSSL (`btls-sys` / `wreq`) TLS transport initialization
/// - Embedded OpenCode font loading, Taffy layout, element tree, and accessibility tree rendering
fn run_packaged_smoke_check(args: &[String]) -> ! {
    let mut tree_out: Option<PathBuf> = None;
    let mut i = 1usize;
    while i < args.len() {
        if args[i] == "--tree"
            && let Some(val) = args.get(i + 1)
        {
            tree_out = Some(PathBuf::from(val));
            i += 2;
            continue;
        }
        if let Some(val) = args[i].strip_prefix("--tree=") {
            tree_out = Some(PathBuf::from(val));
        }
        i += 1;
    }

    let raw_db_path = std::env::var("RADAR_DB_PATH").unwrap_or_default();
    if raw_db_path.trim().is_empty() {
        eprintln!("radar-desktop: --smoke-check requires RADAR_DB_PATH pointing to a temporary DB");
        std::process::exit(2);
    }
    let db_path = PathBuf::from(raw_db_path.trim());

    let store = match open_or_quarantine_store(&db_path, chrono::Utc::now()) {
        Ok(StartupDbOutcome::Ready(store)) => store,
        Ok(StartupDbOutcome::Quarantined { reason, .. }) => {
            eprintln!(
                "radar-desktop: smoke database at {} was quarantined: {reason}",
                db_path.display()
            );
            std::process::exit(1);
        }
        Err(err) => {
            eprintln!(
                "radar-desktop: failed to open smoke database at {}: {err}",
                db_path.display()
            );
            std::process::exit(1);
        }
    };

    let transport = match WreqTransport::chrome_default_with_proxy(ProxyConfig::direct()) {
        Ok(t) => Arc::new(t),
        Err(err) => {
            eprintln!("radar-desktop: failed to initialize wreq/BoringSSL transport: {err}");
            std::process::exit(1);
        }
    };
    let tray_slot: Arc<Mutex<Option<Tray>>> = Arc::new(Mutex::new(None));
    let clock = Arc::new(SystemClock);
    let sink = Arc::new(RuneNotificationTraySink::new(tray_slot));
    let engine = DesktopEngine::new(store.clone(), transport, clock, sink);

    let mut app_state = AppState::empty();
    app_state.engine = Some(engine);
    app_state.window_open = true;
    app_state.reload_from_store_immediate();
    let jobs_loaded = app_state.jobs.len();

    let env = rune::Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = rune::Runtime::new(app_state, radar_desktop::ui::view, (1280.0, 800.0), env);
    for font in rune_theme_opencode::FONTS {
        rt.add_static_font(font);
    }
    let (sans, mono) = rune_theme_opencode::FAMILIES;
    rt.set_font_families(sans, mono);
    rt.poll = Some(radar_desktop::ui::poll);
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);

    let raw_elements = rt.elements();
    let mut warnings: Vec<String> = Vec::new();
    let mut elements_json = Vec::with_capacity(raw_elements.len());
    for el in &raw_elements {
        if el.exiting {
            continue;
        }
        let [x, y, w, h] = el.rect;
        if matches!(el.role, "button" | "tab" | "switch" | "checkbox") && (w <= 0.0 || h <= 0.0) {
            warnings.push(format!(
                "zero-size interactive element role={} key={:?} label={:?}",
                el.role, el.key, el.label
            ));
        }
        elements_json.push(serde_json::json!({
            "path": el.path,
            "key": el.key,
            "role": el.role,
            "label": el.label,
            "text": el.text,
            "accessible_name": el.accessible_name,
            "rect": [x, y, w, h],
        }));
    }

    let payload = serde_json::json!({
        "version": radar_desktop::CURRENT_APP_VERSION,
        "jobs_loaded": jobs_loaded,
        "warnings": warnings,
        "elements": elements_json,
    });
    let serialized = serde_json::to_string_pretty(&payload).expect("serialize smoke tree");
    if let Some(path) = tree_out {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
            && let Err(err) = std::fs::create_dir_all(parent)
        {
            eprintln!("radar-desktop: failed to create smoke tree parent dir: {err}");
            std::process::exit(1);
        }
        if let Err(err) = std::fs::write(&path, format!("{serialized}\n")) {
            eprintln!(
                "radar-desktop: failed to write smoke tree {}: {err}",
                path.display()
            );
            std::process::exit(1);
        }
    } else {
        println!("{serialized}");
    }

    drop(rt);
    if let Err(err) = store.checkpoint_and_close() {
        eprintln!("radar-desktop: failed to checkpoint/close smoke DB: {err}");
        std::process::exit(1);
    }
    std::process::exit(0);
}

fn main() {
    // Handle `--version`, `--stage-warm`, and `--apply-update` supervisor handoffs BEFORE
    // opening `DesktopStore` or acquiring `single_instance` (#107).
    radar_desktop::run_early_cli_and_apply_handoff(default_data_dir);

    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--smoke-check") {
        run_packaged_smoke_check(&args);
    }

    let headless = rune::is_headless();
    let cli_start_minimized = args.iter().any(|a| a == "--minimized");
    let has_scene_arg = args
        .iter()
        .any(|a| a == "--scene" || a.starts_with("--scene="));
    let mut start_minimized = cli_start_minimized;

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
        apply_app_icon();
        let identity = Identity::new(APP_ID, "Radar").icon_name(APP_ID);
        if let Err(err) = rune_notify::register(&identity) {
            tracing::warn!(error = %err, "notification registration skipped");
        }
        rune_notify::prepare();
    }

    let mut init_state_cell: Option<AppState> = None;
    let mut rt_opt: Option<tokio::runtime::Runtime> = None;
    let mut shutdown_tx_opt: Option<watch::Sender<bool>> = None;
    let mut shutdown_rx_opt: Option<watch::Receiver<bool>> = None;
    let mut startup_deps_opt: Option<Arc<StartupDeps>> = None;
    let mut prepared_opt: Option<Arc<PreparedRuntime>> = None;
    let tray_slot: Arc<Mutex<Option<Tray>>> = Arc::new(Mutex::new(None));
    let pending_update_handoff: Arc<Mutex<Option<radar_desktop::PendingUpdateHandoff>>> =
        Arc::new(Mutex::new(None));
    let live_store_slot: Arc<Mutex<Option<DesktopStore>>> = Arc::new(Mutex::new(None));
    let mut loaded_window_state = radar_desktop::window_state::PersistedWindowState::default();

    if !headless {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("failed to start Tokio runtime");

        let db_path = std::env::var("RADAR_DB_PATH")
            .map(PathBuf::from)
            .unwrap_or_else(|_| default_db_path());
        let window_state_path = radar_desktop::window_state::window_state_path_for_db(&db_path);
        loaded_window_state =
            radar_desktop::window_state::PersistedWindowState::load(&window_state_path);

        let secrets = SecretStore::open_default();
        let (secret_store_ready, gemini_key_configured) = match secrets.has_gemini_api_key() {
            Ok(has_key) => (true, has_key),
            Err(_) => (false, false),
        };
        let initial_proxy_creds = secrets.read_proxy_credentials().ok().flatten();
        let proxy_credentials_configured = initial_proxy_creds.is_some();
        let autostart = Arc::new(radar_desktop::SystemAutostart::default());
        let autostart_status = autostart.status();
        let deps = Arc::new(StartupDeps {
            rt_handle: rt.handle().clone(),
            secrets,
            secret_store_ready,
            gemini_key_configured,
            initial_proxy_creds,
            proxy_credentials_configured,
            autostart,
            autostart_status,
        });
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        match open_or_quarantine_store(&db_path, chrono::Utc::now()) {
            Ok(StartupDbOutcome::Ready(store)) => {
                let prepared = Arc::new(prepare_live_runtime(store, &deps, &tray_slot));
                let mut app_state = AppState::empty();
                app_state.window_state = radar_desktop::window_state::WindowStateController::new(
                    window_state_path.clone(),
                    loaded_window_state.clone(),
                );
                attach_runtime_to_state(&mut app_state, &prepared, &deps);
                start_minimized = cli_start_minimized || app_state.start_minimized;
                app_state.window_open = !start_minimized;
                init_state_cell = Some(app_state);
                prepared_opt = Some(prepared);
            }
            Ok(StartupDbOutcome::Quarantined {
                db_path: corrupt_path,
                reason,
                quarantined_paths,
                newest_auto_backup,
            }) => {
                tracing::error!(
                    path = %corrupt_path.display(),
                    reason = %reason,
                    quarantined = ?quarantined_paths,
                    "local database appears corrupted; quarantined files and awaiting user recovery"
                );
                // Always display the window when startup recovery is required.
                start_minimized = false;
                let mut app_state = AppState::empty();
                app_state.window_state = radar_desktop::window_state::WindowStateController::new(
                    window_state_path.clone(),
                    loaded_window_state.clone(),
                );
                app_state.tokio_handle = Some(deps.rt_handle.clone());
                app_state.secret_store_ready = deps.secret_store_ready;
                app_state.autostart = Arc::clone(&deps.autostart);
                app_state.autostart_status = deps.autostart_status;
                app_state.secrets = deps.secrets.clone();
                app_state.gemini_key_configured = deps.gemini_key_configured;
                app_state.proxy_credentials_configured = deps.proxy_credentials_configured;
                app_state.clipboard = Arc::new(radar_desktop::SystemClipboard);
                app_state.url_launcher = Arc::new(radar_desktop::SystemUrlLauncher);
                app_state.window_open = true;
                app_state.startup_recovery =
                    Some(radar_desktop::ui::recovery::StartupRecoveryState {
                        db_path: corrupt_path,
                        error_reason: reason,
                        quarantined_paths,
                        newest_auto_backup,
                        error_message: None,
                        busy: false,
                    });
                init_state_cell = Some(app_state);
            }
            Err(err) => {
                eprintln!(
                    "radar-desktop: failed to open local database at {}: {err}",
                    db_path.display()
                );
                rt.shutdown_timeout(std::time::Duration::from_secs(1));
                std::process::exit(1);
            }
        }

        startup_deps_opt = Some(deps);
        shutdown_tx_opt = Some(shutdown_tx);
        shutdown_rx_opt = Some(shutdown_rx);
        rt_opt = Some(rt);
    } else if !has_scene_arg
        && let Ok(raw_db_path) = std::env::var("RADAR_DB_PATH")
        && !raw_db_path.trim().is_empty()
    {
        // Packaged headless smoke-launch mode (#108): open and migrate the seeded temporary
        // SQLite database and initialize the BoringSSL/wreq transport offline without starting
        // background network/tray/bridge tasks or acquiring `single_instance`.
        let db_path = PathBuf::from(raw_db_path.trim());
        match open_or_quarantine_store(&db_path, chrono::Utc::now()) {
            Ok(StartupDbOutcome::Ready(store)) => {
                let transport = Arc::new(
                    WreqTransport::chrome_default_with_proxy(ProxyConfig::direct())
                        .expect("failed to init direct wreq transport in headless smoke mode"),
                );
                let clock = Arc::new(SystemClock);
                let sink = Arc::new(RuneNotificationTraySink::new(Arc::clone(&tray_slot)));
                let engine = DesktopEngine::new(store.clone(), transport, clock, sink);
                let mut app_state = AppState::empty();
                app_state.engine = Some(engine);
                app_state.window_open = true;
                app_state.reload_from_store_immediate();
                *live_store_slot.lock().expect("live store slot mutex") = Some(store);
                init_state_cell = Some(app_state);
            }
            Ok(StartupDbOutcome::Quarantined { reason, .. }) => {
                eprintln!(
                    "radar-desktop: headless smoke database at {} was quarantined: {reason}",
                    db_path.display()
                );
                std::process::exit(1);
            }
            Err(err) => {
                eprintln!(
                    "radar-desktop: failed to open headless smoke database at {}: {err}",
                    db_path.display()
                );
                std::process::exit(1);
            }
        }
    }

    let initial_color_scheme = init_state_cell
        .as_ref()
        .map(|s| theme_mode_to_color_scheme(s.theme_mode))
        .unwrap_or(ColorScheme::System);

    INIT_STATE.with(|cell| {
        *cell.borrow_mut() = init_state_cell;
    });

    let initial_window_size = (loaded_window_state.width, loaded_window_state.height);
    let spec = AppSpec::<AppState> {
        min_size: Some(radar_desktop::window_state::MIN_WINDOW_SIZE),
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
            ("inbox-client-history", |s: &mut AppState| {
                seed_client_history_scene(s, false);
            }),
            ("inbox-client-history-light", |s: &mut AppState| {
                seed_client_history_scene(s, false);
                s.theme_mode = ThemeMode::Light;
            }),
            ("inbox-repost-flag", |s: &mut AppState| {
                seed_client_history_scene(s, true);
            }),
            ("inbox-repost-flag-light", |s: &mut AppState| {
                seed_client_history_scene(s, true);
                s.theme_mode = ThemeMode::Light;
            }),
            ("inbox-apply-menu", |s: &mut AppState| {
                s.seed_demo_data();
                s.settings_open = false;
                s.filter_form_open = false;
                s.cmd_palette_open = false;
                s.apply_menu_open = true;
            }),
            ("inbox-apply-menu-light", |s: &mut AppState| {
                s.seed_demo_data();
                s.theme_mode = ThemeMode::Light;
                s.settings_open = false;
                s.filter_form_open = false;
                s.cmd_palette_open = false;
                s.apply_menu_open = true;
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
                s.note_popover_open = true;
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
                s.note_popover_open = true;
            }),
            ("notes", |s: &mut AppState| {
                s.seed_demo_data();
                if let Some(j) = s.jobs.iter_mut().find(|j| j.id == 1) {
                    j.notes = Some("Ask client if cPanel SSH access is available before quoting cleanup.\n\nGood quick win — cap scope to audit + backup first.".to_string());
                }
                if let Some(j) = s.jobs.iter_mut().find(|j| j.id == 3) {
                    j.notes =
                        Some("Budget confirmed at $450. Reuse REST sync template.".to_string());
                }
                if let Some(p) = s.sent_applications.first_mut() {
                    p.notes =
                        Some("Followed up after 24h — waiting for milestone approval.".to_string());
                }
                s.note_job_id = None;
                s.proposal_note_id = None;
                s.sync_note_editor_for_selection();
                s.sync_proposal_note_editor_for_selection();
                s.set_sidebar_view(radar_desktop::ui::state::SidebarView::Notes);
            }),
            ("notes-light", |s: &mut AppState| {
                s.seed_demo_data();
                s.theme_mode = ThemeMode::Light;
                if let Some(j) = s.jobs.iter_mut().find(|j| j.id == 1) {
                    j.notes = Some("Ask client if cPanel SSH access is available before quoting cleanup.\n\nGood quick win — cap scope to audit + backup first.".to_string());
                }
                if let Some(j) = s.jobs.iter_mut().find(|j| j.id == 3) {
                    j.notes =
                        Some("Budget confirmed at $450. Reuse REST sync template.".to_string());
                }
                if let Some(p) = s.sent_applications.first_mut() {
                    p.notes =
                        Some("Followed up after 24h — waiting for milestone approval.".to_string());
                }
                s.note_job_id = None;
                s.proposal_note_id = None;
                s.sync_note_editor_for_selection();
                s.sync_proposal_note_editor_for_selection();
                s.set_sidebar_view(radar_desktop::ui::state::SidebarView::Notes);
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
                s.note_popover_open = true;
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
                s.note_popover_open = true;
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
                s.note_popover_open = true;
                s.note_editor = rune::TextEdit::new("Drafting follow-up question for client…");
                s.on_note_editor_changed();
            }),
            ("inbox-notes-saving", |s: &mut AppState| {
                s.seed_demo_data();
                s.selected_job_id = Some(1);
                s.note_job_id = None;
                s.sync_note_editor_for_selection();
                s.note_popover_open = true;
                s.note_editor = rune::TextEdit::new("Saving note update…");
                s.note_save_state = radar_desktop::ui::state::NoteSaveState::Saving;
            }),
            ("inbox-notes-saved", |s: &mut AppState| {
                s.seed_demo_data();
                s.selected_job_id = Some(1);
                s.note_job_id = None;
                s.sync_note_editor_for_selection();
                s.note_popover_open = true;
                s.note_editor = rune::TextEdit::new("Ask client about WASM bundle size target.");
                s.note_save_state = radar_desktop::ui::state::NoteSaveState::Saved;
            }),
            ("inbox-notes-failed", |s: &mut AppState| {
                s.seed_demo_data();
                s.selected_job_id = Some(1);
                s.note_job_id = None;
                s.sync_note_editor_for_selection();
                s.note_popover_open = true;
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
                s.note_popover_open = true;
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
                s.open_settings(SettingsTab::General);
            }),
            ("settings-general", |s: &mut AppState| {
                s.seed_demo_data();
                s.open_settings(SettingsTab::General);
            }),
            ("settings-light", |s: &mut AppState| {
                s.seed_demo_data();
                s.theme_mode = ThemeMode::Light;
                s.open_settings(SettingsTab::General);
            }),
            ("settings-appearance", |s: &mut AppState| {
                s.seed_demo_data();
                s.open_settings(SettingsTab::Appearance);
            }),
            ("settings-inbox", |s: &mut AppState| {
                s.seed_demo_data();
                s.open_settings(SettingsTab::Inbox);
            }),
            ("settings-analytics", |s: &mut AppState| {
                s.seed_demo_data();
                s.analytics.time_range = radar_storage::AnalyticsTimeRange::Days90;
                s.open_settings(SettingsTab::Analytics);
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
            ("settings-server-remote-local-ip", |s: &mut AppState| {
                s.seed_demo_data();
                s.toggle_local_scraper(radar_core::Platform::Mostaql);
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::Server);
            }),
            ("settings-updates-downloading", |s: &mut AppState| {
                s.seed_demo_data();
                s.set_monitoring_mode(MonitoringMode::Local);
                s.update_channel = radar_core::UpdateChannel::Beta;
                s.update_auto_check = true;
                s.update_status = radar_desktop::UpdateUiStatus::Downloading {
                    version: "0.7.0-beta.1".into(),
                    downloaded: 6_291_456,
                    total: 10_485_760,
                    step: "downloading",
                };
                s.update_release_notes = Some((
                    "0.7.0-beta.1".into(),
                    "• In-app Rune self-updater with Ed25519 signature verification\n• Binary rnpatch-v1 delta updates for fast downloads\n• Automatic GitHub Releases fallback".into(),
                ));
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::Server);
            }),
            ("settings-updates-ready", |s: &mut AppState| {
                s.seed_demo_data();
                s.set_monitoring_mode(MonitoringMode::Local);
                s.update_channel = radar_core::UpdateChannel::Stable;
                s.update_auto_check = true;
                s.update_server_url_input = rune::TextEdit::new("https://updates.radar.dev");
                s.save_update_server_url();
                s.update_status = radar_desktop::UpdateUiStatus::Ready {
                    version: "0.7.0".into(),
                };
                s.update_release_notes = Some((
                    "0.7.0".into(),
                    "• Added signed in-app self-updates via rune-update\n• Atomic binary swap with WAL checkpoint before restart".into(),
                ));
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::Server);
            }),
            ("settings-updates-ready-light", |s: &mut AppState| {
                s.seed_demo_data();
                s.theme_mode = ThemeMode::Light;
                s.set_monitoring_mode(MonitoringMode::Local);
                s.update_channel = radar_core::UpdateChannel::Stable;
                s.update_auto_check = true;
                s.update_server_url_input = rune::TextEdit::new("https://updates.radar.dev");
                s.save_update_server_url();
                s.update_status = radar_desktop::UpdateUiStatus::Ready {
                    version: "0.7.0".into(),
                };
                s.update_release_notes = Some((
                    "0.7.0".into(),
                    "• Added signed in-app self-updates via rune-update\n• Atomic binary swap with WAL checkpoint before restart".into(),
                ));
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::Server);
            }),
            ("settings-network", |s: &mut AppState| {
                s.seed_demo_data();
                s.moli_env_overrides = radar_core::BrowserFallbackEnvOverrides {
                    enabled: Some(false),
                    moli_path: Some(PathBuf::from("/opt/env/moli")),
                };
                s.moli_path_input = rune::TextEdit::new("/opt/env/moli");
                s.refresh_browser_fallback_status();
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::Network);
            }),
            ("settings-network-proxy-custom", |s: &mut AppState| {
                s.seed_demo_data();
                s.moli_enabled = false;
                s.refresh_browser_fallback_status();
                s.proxy_mode = radar_core::ProxyMode::Custom;
                s.proxy_url_input = rune::TextEdit::new("socks5h://127.0.0.1:1080");
                s.proxy_credentials_configured = true;
                s.refresh_proxy_status();
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::Network);
            }),
            ("settings-sources", |s: &mut AppState| {
                s.seed_demo_data();
                s.open_platform_settings(None);
            }),
            ("settings-sources-light", |s: &mut AppState| {
                s.seed_demo_data();
                s.theme_mode = ThemeMode::Light;
                s.open_platform_settings(None);
            }),
            ("settings-platforms-all", |s: &mut AppState| {
                s.seed_demo_data();
                s.dismiss_all_toasts();
                s.open_platform_settings(None);
            }),
            ("settings-platforms-mostaql", |s: &mut AppState| {
                s.seed_demo_data();
                s.dismiss_all_toasts();
                s.open_platform_settings(Some(radar_core::Platform::Mostaql));
            }),
            ("settings-platforms-khamsat", |s: &mut AppState| {
                s.seed_demo_data();
                s.dismiss_all_toasts();
                s.open_platform_settings(Some(radar_core::Platform::Khamsat));
            }),
            ("settings-tracked", |s: &mut AppState| {
                s.seed_demo_data();
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::Tracked);
            }),
            ("settings-score-check", |s: &mut AppState| {
                s.seed_demo_data();
                s.ai_settings.gemini_privacy_confirmed = true;
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::ScoreCheck);
            }),
            ("settings-profile", |s: &mut AppState| {
                s.seed_demo_data();
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::Profile);
            }),
            ("settings-guardrails", |s: &mut AppState| {
                s.seed_demo_data();
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::Guardrails);
            }),
            ("settings-auto-submit", |s: &mut AppState| {
                s.seed_demo_data();
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::AutoSubmit);
            }),
            ("settings-auto-apply", |s: &mut AppState| {
                s.seed_demo_data();
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::AutoApply);
            }),
            ("settings-activity", |s: &mut AppState| {
                s.seed_demo_data();
                s.seed_demo_auto_submit_audit_log();
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::Activity);
            }),
            ("settings-automation-log", |s: &mut AppState| {
                s.seed_demo_data();
                s.seed_demo_auto_submit_audit_log();
                s.dismiss_all_toasts();
                s.activity_log_tab = ActivityLogTab::AutomationLog;
                s.open_settings(SettingsTab::Activity);
            }),
            ("settings-about", |s: &mut AppState| {
                s.seed_demo_data();
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::About);
            }),
            ("settings-sources-local-idle", |s: &mut AppState| {
                s.seed_demo_data();
                s.set_monitoring_mode(MonitoringMode::Local);
                let (start, end) =
                    if radar_core::is_within_cairo_window(chrono::Utc::now(), "09:00", "21:00") {
                        ("22:00", "04:00")
                    } else {
                        ("09:00", "21:00")
                    };
                s.local_start_input = rune::TextEdit::new(start);
                s.local_end_input = rune::TextEdit::new(end);
                s.save_local_window();
                s.dismiss_all_toasts();
                s.open_platform_settings(None);
            }),
            ("settings-sources-local-idle-light", |s: &mut AppState| {
                s.seed_demo_data();
                s.theme_mode = ThemeMode::Light;
                s.set_monitoring_mode(MonitoringMode::Local);
                let (start, end) =
                    if radar_core::is_within_cairo_window(chrono::Utc::now(), "09:00", "21:00") {
                        ("22:00", "04:00")
                    } else {
                        ("09:00", "21:00")
                    };
                s.local_start_input = rune::TextEdit::new(start);
                s.local_end_input = rune::TextEdit::new(end);
                s.save_local_window();
                s.dismiss_all_toasts();
                s.open_platform_settings(None);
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
                s.open_platform_settings(Some(radar_core::Platform::Khamsat));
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
                s.open_platform_settings(Some(radar_core::Platform::Khamsat));
            }),
            ("settings-sources-muted", |s: &mut AppState| {
                s.seed_demo_data();
                s.toggle_platform_alerts_muted(radar_core::Platform::Khamsat);
                s.toggle_platform_alerts_muted(radar_core::Platform::Kafiil);
                s.dismiss_all_toasts();
                s.open_platform_settings(None);
            }),
            ("settings-sources-muted-light", |s: &mut AppState| {
                s.seed_demo_data();
                s.theme_mode = ThemeMode::Light;
                s.toggle_platform_alerts_muted(radar_core::Platform::Khamsat);
                s.toggle_platform_alerts_muted(radar_core::Platform::Kafiil);
                s.dismiss_all_toasts();
                s.open_platform_settings(None);
            }),
            ("settings-sources-disabled", |s: &mut AppState| {
                s.seed_demo_data();
                if let Some(snap) = s.server_health.as_mut() {
                    snap.config.global_paused = true;
                }
                s.toggle_platform_enabled(radar_core::Platform::Mostaql);
                s.toggle_platform_enabled(radar_core::Platform::Nafezly);
                s.dismiss_all_toasts();
                s.open_platform_settings(None);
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
                s.open_platform_settings(None);
            }),
            ("settings-sources-all-disabled", |s: &mut AppState| {
                s.seed_demo_data();
                for plat in radar_core::Platform::ALL {
                    s.toggle_platform_enabled(plat);
                }
                s.dismiss_all_toasts();
                s.open_platform_settings(None);
            }),
            ("settings-sources-all-disabled-light", |s: &mut AppState| {
                s.seed_demo_data();
                s.theme_mode = ThemeMode::Light;
                for plat in radar_core::Platform::ALL {
                    s.toggle_platform_enabled(plat);
                }
                s.dismiss_all_toasts();
                s.open_platform_settings(None);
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
            ("filter-form-step2", |s: &mut AppState| {
                s.seed_demo_data();
                s.open_edit_filter(1);
                s.set_filter_form_step(1);
            }),
            ("filter-form-step3", |s: &mut AppState| {
                s.seed_demo_data();
                s.open_edit_filter(1);
                s.set_filter_form_step(2);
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
            ("settings-providers", |s: &mut AppState| {
                s.seed_demo_data();
                s.ai_settings.gemini_base_url =
                    Some("https://proxy.example.com/gemini".to_string());
                s.gemini_base_url_input = rune::TextEdit::new("https://proxy.example.com/gemini");
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::Providers);
            }),
            ("settings-providers-light", |s: &mut AppState| {
                s.seed_demo_data();
                s.theme_mode = ThemeMode::Light;
                s.ai_settings.gemini_base_url =
                    Some("https://proxy.example.com/gemini".to_string());
                s.gemini_base_url_input = rune::TextEdit::new("https://proxy.example.com/gemini");
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::Providers);
            }),
            ("settings-bridge", |s: &mut AppState| {
                s.seed_demo_data();
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::Bridge);
            }),
            ("settings-drafting", |s: &mut AppState| {
                s.seed_demo_data();
                s.ai_settings.drafting.mode = radar_core::ExecutionMode::WebBridge;
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::Drafting);
            }),
            ("settings-drafting-api", |s: &mut AppState| {
                s.seed_demo_data();
                s.ai_settings.drafting.mode = radar_core::ExecutionMode::DirectApi;
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::Drafting);
            }),
            ("settings-estimates", |s: &mut AppState| {
                s.seed_demo_data();
                s.ai_settings.estimates.mode = radar_core::EstimateExecutionMode::GeminiDecisions;
                s.sync_prefill_settings_from_store(
                    radar_core::PrefillPricingConfig {
                        price_position_pct: 50,
                        extra_days: 2,
                    },
                    true,
                );
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::Estimates);
            }),
            ("settings-estimates-api", |s: &mut AppState| {
                s.seed_demo_data();
                s.ai_settings.estimates.mode = radar_core::EstimateExecutionMode::DirectApi;
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::Estimates);
            }),
            ("settings-estimates-bridge", |s: &mut AppState| {
                s.seed_demo_data();
                s.ai_settings.estimates.mode = radar_core::EstimateExecutionMode::WebBridge;
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::Estimates);
            }),
            ("settings-scoring", |s: &mut AppState| {
                s.seed_demo_data();
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::Scoring);
            }),
            ("settings-scoring-decisions", |s: &mut AppState| {
                s.seed_demo_data();
                s.ai_settings.scoring.enabled = true;
                s.ai_settings.scoring.mode = radar_core::EstimateExecutionMode::GeminiDecisions;
                s.ai_settings.gemini_privacy_confirmed = true;
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::ScoreCheck);
            }),
            ("settings-scoring-api", |s: &mut AppState| {
                s.seed_demo_data();
                s.ai_settings.scoring.enabled = true;
                s.ai_settings.scoring.mode = radar_core::EstimateExecutionMode::DirectApi;
                s.ai_settings.gemini_privacy_confirmed = false;
                s.scoring_temp_enabled = true;
                s.scoring_temp_input = rune::TextEdit::new("0.2");
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::ScoreCheck);
            }),
            ("settings-scoring-bridge", |s: &mut AppState| {
                s.seed_demo_data();
                s.ai_settings.scoring.enabled = true;
                s.ai_settings.scoring.mode = radar_core::EstimateExecutionMode::WebBridge;
                s.ai_settings.scoring.bridge_target = radar_core::BridgeTarget::Chatgpt;
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::ScoreCheck);
            }),
            ("settings-apply-rules", |s: &mut AppState| {
                s.seed_demo_data();
                s.seed_demo_apply_rules();
                s.seed_demo_auto_submit_audit_log();
                s.apply_policy.auto_submit_mode = radar_core::AutoSubmitMode::RulesOnly;
                s.apply_policy.auto_submit_min_score = Some(80);
                s.auto_submit_min_score_input = rune::TextEdit::new("80");
                s.apply_policy.auto_apply_on_arrival_enabled = true;
                s.apply_policy.auto_apply_respect_quiet_hours = true;
                if let Some(p) = s
                    .platform_preferences
                    .iter_mut()
                    .find(|p| p.platform == radar_core::Platform::Mostaql)
                {
                    p.auto_submit_enabled = true;
                    p.auto_apply_on_arrival_enabled = true;
                }
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::ApplyRules);
            }),
            ("auto-apply-risk-confirm", |s: &mut AppState| {
                s.seed_demo_data();
                s.seed_demo_apply_rules();
                s.pending_auto_apply_enable_confirm = true;
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::AutoApply);
            }),
            ("apply-auto-submit-armed", |s: &mut AppState| {
                s.seed_demo_data();
                s.all_drafts.clear();
                s.apply_rules.clear();
                s.default_apply_action = radar_core::ApplyAction::PrefillTemplate;
                s.app_apply_action = radar_core::ApplyAction::PrefillTemplate;
                s.app_apply_auto_submit = true;
                s.apply_policy.set_all_workflow_paused(false, None);
                s.apply_policy.auto_submit_mode = radar_core::AutoSubmitMode::DefaultOn;
                if let Some(p) = s
                    .platform_preferences
                    .iter_mut()
                    .find(|p| p.platform == radar_core::Platform::Mostaql)
                {
                    p.auto_submit_enabled = true;
                }
                s.selected_job_id = Some(1);
                s.dismiss_all_toasts();
            }),
            ("auto-submit-risk-confirm", |s: &mut AppState| {
                s.seed_demo_data();
                s.seed_demo_apply_rules();
                s.pending_auto_submit_mode_confirm = Some(radar_core::AutoSubmitMode::RulesOnly);
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::AutoSubmit);
            }),
            ("settings-apply-rules-light", |s: &mut AppState| {
                s.seed_demo_data();
                s.seed_demo_apply_rules();
                s.theme_mode = ThemeMode::Light;
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::ApplyRules);
            }),
            ("apply-rule-editor", |s: &mut AppState| {
                s.seed_demo_data();
                s.seed_demo_apply_rules();
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::ApplyRules);
                if let Some(id) = s.apply_rules.first().map(|r| r.id) {
                    s.open_edit_apply_rule_editor(id);
                }
            }),
            ("apply-rule-editor-light", |s: &mut AppState| {
                s.seed_demo_data();
                s.seed_demo_apply_rules();
                s.theme_mode = ThemeMode::Light;
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::ApplyRules);
                if let Some(id) = s.apply_rules.first().map(|r| r.id) {
                    s.open_edit_apply_rule_editor(id);
                }
            }),
            ("wizard-step-1", |s: &mut AppState| {
                s.seed_demo_data();
                s.seed_demo_apply_rules();
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::ApplyRules);
                s.open_new_apply_rule_editor();
                if let Some(e) = s.apply_rule_editor.as_mut() {
                    e.name = rune::TextEdit::new("High-budget Rust jobs");
                    e.wizard_step = 0;
                }
            }),
            ("wizard-step-2", |s: &mut AppState| {
                s.seed_demo_data();
                s.seed_demo_apply_rules();
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::ApplyRules);
                s.open_new_apply_rule_editor();
                if let Some(e) = s.apply_rule_editor.as_mut() {
                    e.name = rune::TextEdit::new("High-budget Rust jobs");
                    e.platforms = vec![radar_core::Platform::Mostaql];
                    e.categories = vec![radar_core::JobCategory::ProgrammingDevelopment];
                    e.min_budget = rune::TextEdit::new("200");
                    e.min_score = rune::TextEdit::new("80");
                    e.max_offers = rune::TextEdit::new("10");
                    e.include_keywords = rune::TextEdit::new("rust, api");
                    e.exclude_keywords = rune::TextEdit::new("wordpress");
                    e.wizard_step = 1;
                }
            }),
            ("wizard-step-3", |s: &mut AppState| {
                s.seed_demo_data();
                s.seed_demo_apply_rules();
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::ApplyRules);
                s.open_new_apply_rule_editor();
                if let Some(e) = s.apply_rule_editor.as_mut() {
                    e.name = rune::TextEdit::new("High-budget Rust jobs");
                    e.apply_action = Some(radar_core::ApplyAction::AiGenerateAndPrefill);
                    e.price_position_pct = rune::TextEdit::new("75");
                    e.extra_days = rune::TextEdit::new("2");
                    e.auto_apply_on_arrival = Some(true);
                    e.wizard_step = 2;
                }
            }),
            ("wizard-step-4", |s: &mut AppState| {
                s.seed_demo_data();
                s.seed_demo_apply_rules();
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::ApplyRules);
                s.open_new_apply_rule_editor();
                if let Some(e) = s.apply_rule_editor.as_mut() {
                    e.name = rune::TextEdit::new("High-budget Rust jobs");
                    e.platforms = vec![radar_core::Platform::Mostaql];
                    e.categories = vec![radar_core::JobCategory::ProgrammingDevelopment];
                    e.min_budget = rune::TextEdit::new("200");
                    e.min_score = rune::TextEdit::new("80");
                    e.include_keywords = rune::TextEdit::new("rust, api");
                    e.apply_action = Some(radar_core::ApplyAction::AiGenerateAndPrefill);
                    e.price_position_pct = rune::TextEdit::new("75");
                    e.extra_days = rune::TextEdit::new("2");
                    e.auto_apply_on_arrival = Some(true);
                    e.wizard_step = 3;
                }
            }),
            ("apply-menu-ai-prefill", |s: &mut AppState| {
                s.seed_demo_data();
                s.default_apply_action = radar_core::ApplyAction::AiGenerateAndPrefill;
                s.app_apply_action = radar_core::ApplyAction::AiGenerateAndPrefill;
                s.selected_job_id = Some(2);
                s.dismiss_all_toasts();
                s.apply_menu_open = true;
            }),
            ("ai-prefill-progress", |s: &mut AppState| {
                s.seed_demo_data();
                s.selected_job_id = Some(2);
                s.dismiss_all_toasts();
                s.ai_prefill_in_flight.insert(
                    2,
                    radar_desktop::ui::ai_prefill::AiPrefillStage::Generating { seq: 1 },
                );
            }),
            ("ai-prefill-progress-light", |s: &mut AppState| {
                s.seed_demo_data();
                s.theme_mode = ThemeMode::Light;
                s.selected_job_id = Some(2);
                s.dismiss_all_toasts();
                s.ai_prefill_in_flight.insert(
                    2,
                    radar_desktop::ui::ai_prefill::AiPrefillStage::Prefilling {
                        request_id: "demo-req".into(),
                    },
                );
            }),
            ("ai-prefill-fallback-toast", |s: &mut AppState| {
                s.seed_demo_data();
                s.selected_job_id = Some(2);
                s.dismiss_all_toasts();
                s.push_toast_item(radar_desktop::ui::state::ToastItem {
                    message: "Draft saved, but prefill failed: Companion disconnected mid-flight."
                        .to_string(),
                    undo_job_id: None,
                    undo_proposal_id: None,
                    persistent: true,
                    copy_and_open: Some((
                        "Demo draft proposal text".to_string(),
                        "https://mostaql.com/project/2".to_string(),
                    )),
                    open_templates_tab: false,
                    coverage_warning_platform: None,
                    open_composer_for_job: Some((2, None)),
                });
            }),
            ("settings-prefill", |s: &mut AppState| {
                s.seed_demo_data();
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::Prefill);
            }),
            ("settings-prefill-empty", |s: &mut AppState| {
                s.seed_demo_data();
                s.default_templates.clear();
                s.apply_audit_log.clear();
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::Prefill);
            }),
            ("settings-applications", |s: &mut AppState| {
                s.seed_demo_data();
                s.dismiss_all_toasts();
                s.open_settings(SettingsTab::Applications);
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
            ("inbox-ai-estimate", |s: &mut AppState| {
                s.seed_demo_data();
                if let Some(j) = s.jobs.iter_mut().find(|j| j.id == 1) {
                    j.job.budget_min = None;
                    j.job.budget_max = None;
                    j.job.budget_raw = None;
                    j.job.currency = None;
                    j.job.duration_days = None;
                    j.job.duration_raw = None;
                }
                s.job_estimates.insert(
                    1,
                    radar_core::JobOfferEstimate {
                        job_id: 1,
                        delivery_days: Some(9),
                        bid_min_usd: Some(80),
                        bid_max_usd: Some(160),
                        rationale: "MV3 browser extension with RTL popup UI and keyword filtering fits a 9-day MENA freelance scope.".into(),
                        confidence: radar_core::DeliveryEstimateConfidence::High,
                        confidence_score: Some(84),
                        estimated_at: chrono::Utc::now(),
                    },
                );
            }),
            ("prefill-preview-historical", |s: &mut AppState| {
                s.seed_demo_data();
                let now = chrono::Utc::now();
                if let Some(j) = s.jobs.iter_mut().find(|j| j.id == 1) {
                    j.job.duration_days = None;
                    j.job.duration_raw = None;
                    j.job.budget_min = Some(250.0);
                    j.job.budget_max = Some(450.0);
                    j.job.category = Some("برمجة، تطوير المواقع والتطبيقات".into());
                }
                for (i, days) in [(901, 10), (902, 14), (903, 18), (904, 12)] {
                    s.sent_applications.push(radar_core::ProposalRecord {
                        id: i,
                        job_id: None,
                        platform: radar_core::Platform::Mostaql,
                        external_job_id: Some(i.to_string()),
                        external_bid_id: Some(format!("bid-{i}")),
                        source: radar_core::ProposalOrigin::Manual,
                        project_title: format!("Won Project {i}"),
                        project_url: format!("https://mostaql.com/project/{i}"),
                        status: radar_core::ProposalStatus::Completed,
                        raw_status: None,
                        bid_amount: Some(320.0),
                        currency: Some("USD".into()),
                        duration_days: Some(days),
                        body: Some("Completed".into()),
                        notes: None,
                        submitted_at: Some(now),
                        last_seen_at: Some(now),
                        is_hidden: false,
                        is_pinned: false,
                        language: Some("en".into()),
                        skills: vec![],
                        category: Some("programming_development".into()),
                        outcome: Some(radar_core::ProposalOutcome::Won),
                        created_at: now,
                        updated_at: now,
                    });
                }
                s.open_prefill_preview(1);
            }),
            ("settings-maintenance", |s: &mut AppState| {
                s.seed_demo_data();
                s.last_auto_backup_at = Some(chrono::Utc::now() - chrono::Duration::hours(3));
                s.open_settings(SettingsTab::Maintenance);
            }),
            ("settings-maintenance-light", |s: &mut AppState| {
                s.seed_demo_data();
                s.theme_mode = ThemeMode::Light;
                s.last_auto_backup_at = Some(chrono::Utc::now() - chrono::Duration::hours(3));
                s.open_settings(SettingsTab::Maintenance);
            }),
            ("settings-maintenance-restore-dialog", |s: &mut AppState| {
                s.seed_demo_data();
                s.open_settings(SettingsTab::Maintenance);
                s.pending_restore_backup = Some(radar_core::BackupValidationInfo {
                    path: PathBuf::from(
                        "/home/user/.local/share/radar/backups/radar-desktop-auto-20261229-010000Z.db",
                    ),
                    size_bytes: 2_458_624,
                    user_version: radar_storage::CURRENT_DESKTOP_SCHEMA_VERSION,
                    table_count: 19,
                });
            }),
            ("startup-recovery", |s: &mut AppState| {
                s.startup_recovery = Some(radar_desktop::ui::recovery::StartupRecoveryState {
                    db_path: PathBuf::from("/home/user/.local/share/radar/desktop.db"),
                    error_reason: "SQLITE_NOTADB: file is not a database".to_string(),
                    quarantined_paths: vec![
                        PathBuf::from(
                            "/home/user/.local/share/radar/desktop.db.corrupt-20261229T013000Z",
                        ),
                        PathBuf::from(
                            "/home/user/.local/share/radar/desktop.db-wal.corrupt-20261229T013000Z",
                        ),
                        PathBuf::from(
                            "/home/user/.local/share/radar/desktop.db-shm.corrupt-20261229T013000Z",
                        ),
                    ],
                    newest_auto_backup: Some(radar_core::BackupValidationInfo {
                        path: PathBuf::from(
                            "/home/user/.local/share/radar/backups/radar-desktop-auto-20261228-120000Z.db",
                        ),
                        size_bytes: 2_129_920,
                        user_version: radar_storage::CURRENT_DESKTOP_SCHEMA_VERSION,
                        table_count: 19,
                    }),
                    error_message: None,
                    busy: false,
                });
            }),
            ("startup-recovery-light", |s: &mut AppState| {
                s.theme_mode = ThemeMode::Light;
                s.startup_recovery = Some(radar_desktop::ui::recovery::StartupRecoveryState {
                    db_path: PathBuf::from("/home/user/.local/share/radar/desktop.db"),
                    error_reason: "PRAGMA quick_check(1) returned: *** in database main *** page 42: btreeInitPage() returns error code 11".to_string(),
                    quarantined_paths: vec![
                        PathBuf::from("/home/user/.local/share/radar/desktop.db.corrupt-20261229T013000Z"),
                    ],
                    newest_auto_backup: Some(radar_core::BackupValidationInfo {
                        path: PathBuf::from("/home/user/.local/share/radar/backups/radar-desktop-auto-20261228-120000Z.db"),
                        size_bytes: 2_129_920,
                        user_version: radar_storage::CURRENT_DESKTOP_SCHEMA_VERSION,
                        table_count: 19,
                    }),
                    error_message: None,
                    busy: false,
                });
            }),
            ("startup-recovery-empty", |s: &mut AppState| {
                s.startup_recovery = Some(radar_desktop::ui::recovery::StartupRecoveryState {
                    db_path: PathBuf::from("/home/user/.local/share/radar/desktop.db"),
                    error_reason: "SQLITE_CORRUPT: database disk image is malformed".to_string(),
                    quarantined_paths: vec![PathBuf::from(
                        "/home/user/.local/share/radar/desktop.db.corrupt-20261229T013000Z",
                    )],
                    newest_auto_backup: None,
                    error_message: Some(
                        "Selected file is not a valid SQLite database.".to_string(),
                    ),
                    busy: false,
                });
            }),
            ("profile-detect", |s: &mut AppState| {
                s.seed_demo_data();
                s.open_settings(SettingsTab::Scoring);
                let mut handles = std::collections::BTreeMap::new();
                handles.insert(radar_core::Platform::Mostaql, "sample_user".to_string());
                handles.insert(radar_core::Platform::Khamsat, "sample_user".to_string());
                handles.insert(radar_core::Platform::Nafezly, "sample_user".to_string());
                let detected = radar_core::DetectedAccountDefaults {
                    handles,
                    target_skills: vec![
                        "NestJS".to_string(),
                        "TypeScript".to_string(),
                        "SQLite".to_string(),
                        "جافا سكريبت".to_string(),
                    ],
                    preferred_languages: vec!["ar".to_string(), "en".to_string()],
                    khamsat_categories: vec![
                        "برمجة وتطوير".to_string(),
                        "ذكاء اصطناعي وتعلم الآلة".to_string(),
                    ],
                    bio_seed: Some(
                        "مرحبًا، أنا مطور ويب متكامل (Full Stack)، أساعد أصحاب المشاريع على بناء تطبيقات ويب منظمة وقابلة للتطوير."
                            .to_string(),
                    ),
                    portfolio_seed: Some(
                        "- تطوير منصة متكاملة للأسئلة والأجوبة (https://mostaql.com/portfolio/1001001-sample-qa-platform)\n- سأصمم لك Landing Page احترافية (https://khamsat.com/programming/custom-website-development/1002001-landing-page)"
                            .to_string(),
                    ),
                    platform_profiles: Vec::new(),
                    errors: vec![(
                        radar_core::Platform::Kafiil,
                        "Kafiil session expired — sign in in your browser.".to_string(),
                    )],
                };
                s.profile_detect_dialog = Some(
                    radar_desktop::ui::profile_detect::ProfileDetectDialogState::from_detected(
                        s, detected,
                    ),
                );
            }),
            ("profile-detect-light", |s: &mut AppState| {
                s.seed_demo_data();
                s.theme_mode = ThemeMode::Light;
                s.open_settings(SettingsTab::Drafting);
                let mut handles = std::collections::BTreeMap::new();
                handles.insert(radar_core::Platform::Mostaql, "sample_user".to_string());
                handles.insert(radar_core::Platform::Khamsat, "sample_user".to_string());
                let detected = radar_core::DetectedAccountDefaults {
                    handles,
                    target_skills: vec!["NestJS".to_string(), "SQLite".to_string()],
                    preferred_languages: vec!["ar".to_string()],
                    khamsat_categories: vec!["برمجة وتطوير".to_string()],
                    bio_seed: Some(
                        "مطور ويب متكامل بخبرة في بناء واجهات API ولوحات الإدارة."
                            .to_string(),
                    ),
                    portfolio_seed: Some(
                        "- تطوير منصة متجر كتب (https://mostaql.com/portfolio/1001002-sample-book-store)"
                            .to_string(),
                    ),
                    platform_profiles: Vec::new(),
                    errors: Vec::new(),
                };
                s.profile_detect_dialog = Some(
                    radar_desktop::ui::profile_detect::ProfileDetectDialogState::from_detected(
                        s, detected,
                    ),
                );
            }),
            ("settings-server-adv", |s: &mut AppState| {
                s.seed_demo_data();
                s.advanced_server_expanded = true;
                s.open_settings(SettingsTab::Server);
            }),
            ("settings-server-adv-light", |s: &mut AppState| {
                s.seed_demo_data();
                s.theme_mode = ThemeMode::Light;
                s.advanced_server_expanded = true;
                s.open_settings(SettingsTab::Server);
            }),
            ("settings-sources-adv", |s: &mut AppState| {
                s.seed_demo_data();
                s.open_settings(SettingsTab::Tracked);
            }),
            ("settings-providers-adv", |s: &mut AppState| {
                s.seed_demo_data();
                s.ai_settings.gemini_privacy_confirmed = true;
                s.advanced_providers_expanded = true;
                s.open_settings(SettingsTab::Providers);
            }),
            ("settings-bridge-adv", |s: &mut AppState| {
                s.seed_demo_data();
                s.advanced_bridge_expanded = true;
                s.open_settings(SettingsTab::Bridge);
            }),
            ("settings-applications-adv", |s: &mut AppState| {
                s.seed_demo_data();
                s.advanced_platform_expanded = true;
                s.open_platform_settings(Some(radar_core::Platform::Mostaql));
            }),
            ("settings-drafting-adv", |s: &mut AppState| {
                s.seed_demo_data();
                s.advanced_drafting_expanded = true;
                s.open_settings(SettingsTab::Drafting);
            }),
            ("settings-appearance-adv", |s: &mut AppState| {
                s.seed_demo_data();
                s.advanced_appearance_expanded = true;
                s.open_settings(SettingsTab::Appearance);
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
            ("analytics-market", |s: &mut AppState| {
                s.seed_analytics_demo_data();
                s.set_analytics_tab(radar_desktop::ui::state::AnalyticsTab::Market);
            }),
            ("analytics-profiles", |s: &mut AppState| {
                s.seed_analytics_demo_data();
                s.set_analytics_tab(radar_desktop::ui::state::AnalyticsTab::Profiles);
            }),
            ("analytics-applications", |s: &mut AppState| {
                s.seed_analytics_demo_data();
                s.set_analytics_tab(radar_desktop::ui::state::AnalyticsTab::Applications);
            }),
            ("analytics-applications-light", |s: &mut AppState| {
                s.seed_analytics_demo_data();
                s.theme_mode = ThemeMode::Light;
                s.set_analytics_tab(radar_desktop::ui::state::AnalyticsTab::Applications);
            }),
            ("analytics-applications-khamsat", |s: &mut AppState| {
                s.seed_analytics_demo_data();
                s.toggle_analytics_platform(radar_core::Platform::Khamsat);
                s.set_analytics_tab(radar_desktop::ui::state::AnalyticsTab::Applications);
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
            ("analytics-filter", |s: &mut AppState| {
                s.seed_analytics_demo_data();
                s.toggle_analytics_platform(radar_core::Platform::Mostaql);
                s.toggle_analytics_platform(radar_core::Platform::Khamsat);
                s.set_analytics_scope(radar_storage::AnalyticsScope::Matched);
                s.toggle_analytics_profile(1);
                s.analytics.filter_menu_open = true;
                s.analytics.profiles_dropdown_open = true;
            }),
            ("applications-filter", |s: &mut AppState| {
                s.seed_demo_data();
                s.sidebar_view = radar_desktop::ui::state::SidebarView::Applications;
                s.applications_tab = radar_desktop::ui::state::ApplicationsTab::Sent;
                s.toggle_sent_status_filter(radar_core::ProposalStatus::Pending);
                s.toggle_sent_status_filter(radar_core::ProposalStatus::InProgress);
                s.applications_filter_menu_open = true;
            }),
            ("inbox-filter", |s: &mut AppState| {
                s.seed_demo_data();
                s.platform_filters =
                    vec![radar_core::Platform::Mostaql, radar_core::Platform::Nafezly];
                s.set_project_type_filter(radar_core::ProjectTypeFilter::Fixed);
                s.list_filter_menu_open = true;
            }),
        ],
        ..AppSpec::new(
            "Radar: Freelance Job Monitor",
            initial_window_size,
            init_app_state,
            radar_desktop::ui::view,
        )
    };

    let mut app = App::new(spec)
        .color_scheme(initial_color_scheme)
        .titlebar(Titlebar::new(38.0).own_frame(true))
        .resize_sync(ResizeSync::On)
        .tab_visits_controls(true)
        .trim_c_heap_at_rest(true)
        .keep_running()
        .release_gpu_when_closed()
        .release_gpu_when_minimized(std::time::Duration::from_secs(30))
        .on_window_geometry(on_window_geometry)
        .on_placement(on_window_placement)
        .on_close(|s: &mut AppState, tx: &mut Tx| {
            if s.startup_recovery.is_some() {
                tx.quit();
                return;
            }
            s.on_window_closed();
            tracing::info!("window closed to tray; GPU context released");
        })
        .on_quit_request_with_reason(on_quit_request);

    if !headless {
        if let Some(placement) = loaded_window_state.to_rune_placement() {
            app = app.window_placement(placement);
        } else {
            app = app
                .maximized(loaded_window_state.maximized)
                .full_screen(loaded_window_state.full_screen);
        }
    }

    if start_minimized && !headless {
        app = app.windowless();
        // Windowless tray launches have no Frame 1; signal post-update readiness ('R') directly.
        rune::handoff::signal_ready();
    }

    if !headless {
        let handle = app.handle();
        let reopen_handle = handle.clone();
        handle.update(move |s: &mut AppState, _: &mut Tx| {
            let h = reopen_handle.clone();
            s.reopen_window = Some(Arc::new(move || {
                h.update(|st: &mut AppState, _: &mut Tx| st.on_window_opened());
                h.open();
            }));
        });

        if let (Some(prepared), Some(deps), Some(shutdown_rx)) = (
            prepared_opt.as_ref(),
            startup_deps_opt.as_ref(),
            shutdown_rx_opt.as_ref(),
        ) {
            start_background_services(
                prepared,
                &handle,
                deps,
                &tray_slot,
                shutdown_rx,
                &pending_update_handoff,
                &live_store_slot,
                headless,
            );
        } else if let (Some(deps), Some(shutdown_rx)) =
            (startup_deps_opt.clone(), shutdown_rx_opt.clone())
        {
            // Defer BridgeServer, run_mode_coordinator, proposal sync, notifications, and tray
            // until the user completes the startup recovery dialog (#84).
            let wake_handle = handle.clone();
            let finish_handle = handle.clone();
            let finish_tray = Arc::clone(&tray_slot);
            let finish_handoff = Arc::clone(&pending_update_handoff);
            let finish_store = Arc::clone(&live_store_slot);
            let started_once = Arc::new(Mutex::new(false));
            let finish_cb: Arc<dyn Fn(DesktopStore, String) + Send + Sync> =
                Arc::new(move |store: DesktopStore, summary_msg: String| {
                    {
                        let mut started = started_once.lock().expect("recovery start mutex");
                        if *started {
                            return;
                        }
                        *started = true;
                    }
                    let prepared = Arc::new(prepare_live_runtime(store, &deps, &finish_tray));
                    start_background_services(
                        &prepared,
                        &finish_handle,
                        &deps,
                        &finish_tray,
                        &shutdown_rx,
                        &finish_handoff,
                        &finish_store,
                        headless,
                    );
                    let deps_ui = Arc::clone(&deps);
                    let prep_ui = Arc::clone(&prepared);
                    finish_handle.update(move |s: &mut AppState, tx: &mut Tx| {
                        attach_runtime_to_state(s, &prep_ui, &deps_ui);
                        s.startup_recovery = None;
                        s.recovery_complete_cb = None;
                        s.recovery_ui_wake = None;
                        s.push_toast(summary_msg, None);
                        tx.set_color_scheme(theme_mode_to_color_scheme(s.theme_mode));
                        tx.request_poll();
                    });
                });
            let wake_cb: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                wake_handle.update(|s: &mut AppState, tx: &mut Tx| {
                    s.drain_storage_async_results();
                    tx.request_poll();
                });
            });
            handle.update(move |s: &mut AppState, _: &mut Tx| {
                s.recovery_complete_cb = Some(finish_cb);
                s.recovery_ui_wake = Some(wake_cb);
            });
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
    drop(prepared_opt);
    if let Some(store) = live_store_slot
        .lock()
        .expect("live store slot mutex")
        .take()
        && let Err(err) = store.checkpoint_and_close()
    {
        tracing::warn!(
            error = %err,
            "failed to checkpoint and close DesktopStore during shutdown"
        );
    }
    if let Some(handoff) = pending_update_handoff
        .lock()
        .expect("pending update handoff mutex")
        .take()
        && let Err(err) = handoff.execute()
    {
        tracing::error!(
            error = %err,
            "failed to launch --apply-update supervisor handoff"
        );
    }
}

fn seed_client_history_scene(s: &mut AppState, include_repost: bool) {
    s.seed_demo_data();
    s.settings_open = false;
    s.filter_form_open = false;
    s.cmd_palette_open = false;
    let now = chrono::Utc::now();
    let metrics_json = radar_core::ClientMetrics {
        client_id: Some("ahmed_hassan".into()),
        client_name: Some("Ahmed Hassan".into()),
        client_country: Some("Saudi Arabia".into()),
        client_profile_url: Some("https://mostaql.com/u/ahmed_hassan".into()),
        hiring_rate: radar_core::MetricValue::Value(42.0),
        open_projects: radar_core::MetricValue::Value(2),
        in_progress_projects: radar_core::MetricValue::Value(0),
        ongoing_communications: radar_core::MetricValue::Value(4),
        ..radar_core::ClientMetrics::default()
    }
    .to_json_if_non_empty();

    if let Some(j1) = s.jobs.iter_mut().find(|j| j.id == 1) {
        j1.job.client_metrics_json = metrics_json.clone();
        j1.job.project_status = Some(radar_core::ProjectStatus::Open);
        if include_repost {
            j1.job.title = "Build Rust CLI & SQLite Automation Sync Tool".into();
        }
    }

    let prior_closed = radar_core::DesktopJob {
        id: 50,
        server_seq_id: Some(35),
        source: radar_core::JobSource::LocalFallback,
        job: radar_core::ScrapedJob {
            platform: radar_core::Platform::Mostaql,
            external_id: "118900".into(),
            title: if include_repost {
                "Urgent: Build Rust CLI & SQLite Automation Sync Tool!".into()
            } else {
                "Build Inventory Analytics API in Rust".into()
            },
            description: "Previous archived listing for repeat-client history preview.".into(),
            url: "https://mostaql.com/project/118900".into(),
            budget_min: Some(250.0),
            budget_max: Some(500.0),
            currency: Some("USD".into()),
            budget_raw: Some("$250 - $500".into()),
            category: Some("Programming".into()),
            skills: vec!["Rust".into(), "SQLite".into()],
            offers_count: Some(14),
            offers_count_is_lower_bound: false,
            project_type: None,
            renew_every: None,
            renew_raw: None,
            duration_raw: None,
            duration_days: Some(10),
            project_status: Some(radar_core::ProjectStatus::Closed),
            client_metrics_json: metrics_json.clone(),
            attachments_json: None,
            last_activity_at: None,
            agreed_price: None,
            agreed_duration_days: None,
            views_count: None,
            work_started_at: None,
            completed_at: None,
            category_id: None,
            posted_at: Some(now - chrono::Duration::days(12)),
            posted_raw: Some("12 days ago".into()),
            scraped_at: now - chrono::Duration::days(12),
        },
        is_read: true,
        is_bookmarked: false,
        is_applied: true,
        is_hidden: false,
        is_matched: true,
        matched_profile_ids: vec![1],
        notification_state: radar_core::NotificationState::Dispatched,
        detail_status: radar_core::DetailFetchStatus::Ready,
        detail_fetched_at: Some(now - chrono::Duration::days(12)),
        detail_last_attempt_at: None,
        detail_error: None,
        notes: Some("No reply after follow-up. لم يرد بعد إرسال العرض.".into()),
    };

    let prior_won = radar_core::DesktopJob {
        id: 51,
        server_seq_id: Some(30),
        source: radar_core::JobSource::LocalFallback,
        job: radar_core::ScrapedJob {
            platform: radar_core::Platform::Mostaql,
            external_id: "114200".into(),
            title: "تطوير لوحة تقارير SQLite مع تصدير CSV".into(),
            description: "Completed earlier project with this client.".into(),
            url: "https://mostaql.com/project/114200".into(),
            budget_min: Some(300.0),
            budget_max: Some(450.0),
            currency: Some("USD".into()),
            budget_raw: Some("$300 - $450".into()),
            category: Some("Programming".into()),
            skills: vec!["SQLite".into()],
            offers_count: Some(7),
            offers_count_is_lower_bound: false,
            project_type: None,
            renew_every: None,
            renew_raw: None,
            duration_raw: None,
            duration_days: Some(7),
            project_status: Some(radar_core::ProjectStatus::Completed),
            client_metrics_json: metrics_json,
            attachments_json: None,
            last_activity_at: None,
            agreed_price: None,
            agreed_duration_days: None,
            views_count: None,
            work_started_at: None,
            completed_at: None,
            category_id: None,
            posted_at: Some(now - chrono::Duration::days(24)),
            posted_raw: Some("24 days ago".into()),
            scraped_at: now - chrono::Duration::days(24),
        },
        is_read: true,
        is_bookmarked: false,
        is_applied: true,
        is_hidden: false,
        is_matched: true,
        matched_profile_ids: vec![1],
        notification_state: radar_core::NotificationState::Dispatched,
        detail_status: radar_core::DetailFetchStatus::Ready,
        detail_fetched_at: Some(now - chrono::Duration::days(24)),
        detail_last_attempt_at: None,
        detail_error: None,
        notes: Some("Clear spec, paid on delivery.".into()),
    };

    s.jobs.push(prior_closed);
    s.jobs.push(prior_won);
    s.sent_applications.push(radar_core::ProposalRecord {
        id: 500,
        job_id: Some(50),
        platform: radar_core::Platform::Mostaql,
        external_job_id: Some("118900".into()),
        external_bid_id: Some("b-500".into()),
        source: radar_core::ProposalOrigin::Extension,
        project_title: "Build Inventory Analytics API in Rust".into(),
        project_url: "https://mostaql.com/project/118900".into(),
        status: radar_core::ProposalStatus::Excluded,
        raw_status: None,
        bid_amount: Some(380.0),
        currency: Some("USD".into()),
        duration_days: Some(10),
        body: None,
        notes: None,
        submitted_at: Some(now - chrono::Duration::days(12)),
        last_seen_at: None,
        is_hidden: false,
        is_pinned: false,
        language: Some("en".into()),
        skills: vec![],
        category: None,
        outcome: Some(radar_core::ProposalOutcome::Lost),
        created_at: now - chrono::Duration::days(12),
        updated_at: now - chrono::Duration::days(12),
    });
    s.sent_applications.push(radar_core::ProposalRecord {
        id: 501,
        job_id: Some(51),
        platform: radar_core::Platform::Mostaql,
        external_job_id: Some("114200".into()),
        external_bid_id: Some("b-501".into()),
        source: radar_core::ProposalOrigin::Extension,
        project_title: "تطوير لوحة تقارير SQLite مع تصدير CSV".into(),
        project_url: "https://mostaql.com/project/114200".into(),
        status: radar_core::ProposalStatus::Completed,
        raw_status: None,
        bid_amount: Some(420.0),
        currency: Some("USD".into()),
        duration_days: Some(7),
        body: None,
        notes: None,
        submitted_at: Some(now - chrono::Duration::days(24)),
        last_seen_at: None,
        is_hidden: false,
        is_pinned: false,
        language: Some("ar".into()),
        skills: vec![],
        category: None,
        outcome: Some(radar_core::ProposalOutcome::Won),
        created_at: now - chrono::Duration::days(24),
        updated_at: now - chrono::Duration::days(24),
    });
    s.selected_job_id = Some(1);
    s.refresh_selected_client_history();
}

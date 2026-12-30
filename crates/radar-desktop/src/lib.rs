pub mod actions;
pub mod ai_pipeline;
pub mod auto_apply;
pub mod autostart;
pub mod bridge;
pub mod desktop_sink;
pub mod engine;
pub mod form_limits;
pub mod notification_prefill;
pub mod power;
pub mod profile_detect;
pub mod proposal_sync;
pub mod recovery;
pub mod scoring;
pub mod secrets;
pub mod sync_client;
pub mod ui;
pub mod updater;
pub mod window_state;

pub use actions::{
    AutofillDispatchOutcome, BridgeDispatchPort, BridgeDispatchResult, BridgeFallbackOutcome,
    ClipboardPort, MemoryClipboard, PrefillTransportPort, RecordingUrlLauncher, SystemClipboard,
    SystemUrlLauncher, UrlLauncher, classify_autofill_audit_outcome, dispatch_bridge_with_fallback,
    validate_external_url,
};
pub use auto_apply::{
    AUTO_APPLY_MAX_QUEUE_AGE_SECS, AUTO_APPLY_MAX_QUEUE_PER_PLATFORM, ArrivalProcessResult,
    AutoApplyDeps, AutoApplyHandle, process_single_arrival_job, spawn_auto_apply_workers,
};
pub use autostart::{
    AUTOSTART_APP_ID, AUTOSTART_ARG, AUTOSTART_DISPLAY_NAME, AutostartBackend, AutostartPort,
    AutostartStatus, LINUX_SYSTEMD_UNIT_NAME, MemoryAutostart, SystemAutostart,
};
pub use bridge::{
    AuthFetchDispatchResult, AutofillDispatchResult, BridgeRuntimeConfig, BridgeServer,
    BridgeServerStatus, BridgeSupervisorEvent, map_autofill_dispatch_result, run_bridge_supervisor,
};
pub use desktop_sink::{
    JOB_NOTIFICATION_EXPIRE_AFTER, RuneNotificationTraySink, build_coverage_gap_notification,
    build_health_warning_notification, build_job_notification, build_job_notification_with_quality,
    build_job_notification_with_sound, build_job_summary_notification,
    build_tracked_event_notification, build_wake_job_summary_notification,
    build_wake_job_summary_notification_with_sound, tray_menu,
};
pub use engine::{
    DesktopEngine, DesktopRefreshOutcome, DetailRefreshRoute, LocalTrackingLoopState,
    PlatformSyncOutcome, ServerConnectionState, desired_server_platform_enabled,
    resolve_detail_refresh_route,
};
pub use form_limits::{
    PrefillFormLimitsCache, apply_precheck_to_prefill_request,
    precheck_prefill_page_via_auth_fetch, run_precheck_blocking,
};
pub use notification_prefill::{
    NotificationClickRoute, NotificationPrefillDeps, NotificationPrefillOutcome,
    classify_notification_click, classify_notification_click_with_action,
    handle_notification_prefill,
};
#[cfg(target_os = "linux")]
pub use power::run_linux_sleep_wake_listener;
pub use power::{PowerEvent, classify_prepare_for_sleep};
pub use profile_detect::detect_connected_account_defaults;
pub use proposal_sync::{
    AuthFetchFuture, AuthFetchPort, KAFIIL_BIDS_MAX_PAGES, KHAMSAT_MAX_CANDIDATE_REQUESTS,
    MOSTAQL_BIDS_MAX_PAGES, NAFEZLY_OFFERS_MAX_PAGES, PROPOSAL_AUTO_SYNC_INTERVAL,
    PROPOSAL_POST_PREFILL_DELAY, ProposalSyncGate, ProposalSyncRunResult, ProposalSyncTrigger,
    primary_sync_launch_url, run_proposal_sync_coordinator,
    run_proposal_sync_coordinator_with_timing, sync_kafiil_proposals, sync_khamsat_proposals,
    sync_mostaql_proposals, sync_nafezly_proposals, sync_platform_proposals,
};
pub use recovery::{StartupDbOutcome, open_or_quarantine_store};
pub use scoring::{
    EvaluateJobOutcome, ScoringRefinementProviders, SubmissionBridge, apply_account_readback,
    draft_proposal_for_job, evaluate_and_draft_job, evaluate_job_static,
    evaluate_job_static_with_context, handoff_draft_to_prefill,
    handoff_draft_to_prefill_with_context, trigger_fail_fast_pause,
};
pub use secrets::{
    BRIDGE_TOKEN_SLOT, GEMINI_API_KEY_SLOT, PROXY_CREDENTIALS_SLOT, SecretStore,
    generate_bridge_token,
};
pub use sync_client::{
    REMOTE_MOLI_ACTION_TIMEOUT, ServerClient, SyncClientError, validate_server_url,
};
pub use updater::{
    CURRENT_APP_VERSION, DEFAULT_UPDATE_SERVER_URL, DeferredHandoffPlatform, DesktopUpdater,
    EMBEDDED_PRIMARY_KEY_ID, EMBEDDED_PRIMARY_PUBLIC_KEY, GITHUB_OWNER, GITHUB_REPO,
    PendingUpdateHandoff, RadarUpdateFeed, RadarUpdateHooks, ReleaseNotesSlot, UPDATE_APP_NAME,
    UPDATE_APP_SLUG, UPDATE_BUNDLE_ID, UpdateUiStatus, UpdaterPollOutcome,
    build_primary_manifest_url, compiled_build_channel, decode_ed25519_public_key,
    evaluate_start_policy, format_update_bytes, macos_preferred_targets, parse_signing_key_set,
    quit_decision_from_approved, radar_signing_key_set, radar_trust_policy, radar_updater_config,
    resolve_primary_server_url, run_early_cli_and_apply_handoff, to_build_channel,
};

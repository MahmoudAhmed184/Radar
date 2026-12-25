pub mod actions;
pub mod bridge;
pub mod desktop_sink;
pub mod engine;
pub mod notification_prefill;
pub mod proposal_sync;
pub mod scoring;
pub mod secrets;
pub mod signalr_client;
pub mod sync_client;
pub mod ui;

pub use actions::{
    AutofillDispatchOutcome, BridgeDispatchPort, BridgeDispatchResult, BridgeFallbackOutcome,
    ClipboardPort, ClipboardPromptActionSink, MemoryClipboard, PrefillTransportPort,
    PromptActionRequest, PromptActionSink, RecordingUrlLauncher, SystemClipboard,
    SystemUrlLauncher, UrlLauncher, dispatch_bridge_with_fallback, validate_external_url,
};
pub use bridge::{
    AuthFetchDispatchResult, AutofillDispatchResult, BridgeServer, BridgeServerStatus,
    map_autofill_dispatch_result,
};
pub use desktop_sink::{
    JOB_NOTIFICATION_EXPIRE_AFTER, RuneNotificationTraySink, build_job_notification,
};
pub use engine::{
    DesktopEngine, DesktopRefreshOutcome, DetailRefreshRoute, PlatformSyncOutcome,
    ServerConnectionState, desired_server_platform_enabled, resolve_detail_refresh_route,
};
pub use notification_prefill::{
    NotificationClickRoute, NotificationPrefillDeps, NotificationPrefillOutcome,
    classify_notification_click, handle_notification_prefill,
};
pub use proposal_sync::{
    AuthFetchFuture, AuthFetchPort, KAFIIL_BIDS_MAX_PAGES, KHAMSAT_MAX_CANDIDATE_REQUESTS,
    MOSTAQL_BIDS_MAX_PAGES, NAFEZLY_OFFERS_MAX_PAGES, PROPOSAL_AUTO_SYNC_INTERVAL,
    PROPOSAL_POST_PREFILL_DELAY, ProposalSyncGate, ProposalSyncRunResult, ProposalSyncTrigger,
    primary_sync_launch_url, run_proposal_sync_coordinator, sync_kafiil_proposals,
    sync_khamsat_proposals, sync_mostaql_proposals, sync_nafezly_proposals,
    sync_platform_proposals,
};
pub use scoring::{
    EvaluateJobOutcome, SubmissionBridge, apply_account_readback, draft_proposal_for_job,
    evaluate_and_draft_job, handoff_draft_to_prefill, trigger_fail_fast_pause,
};
pub use secrets::{
    BRIDGE_TOKEN_SLOT, GEMINI_API_KEY_SLOT, GEMINI_KEY_REVISION_SLOT, SecretStore,
    generate_bridge_token,
};
pub use signalr_client::{
    DEFAULT_SIGNALR_HUB_PATH, DEFAULT_SIGNALR_PROVIDERS, SIGNALR_RS, SignalRClientConfig,
    SignalRConnectionState, SignalRError, SignalREvent, SignalRJobPayload, SignalRRecord,
    build_signalr_ws_url, connect_and_handshake, fetch_health_hub_path, fetch_providers,
    jittered_backoff_duration, map_signalr_job, map_signalr_job_value, negotiate_signalr,
    parse_signalr_record, split_signalr_records, validate_hub_path,
};
pub use sync_client::{ServerClient, SyncClientError, validate_server_url};

pub mod actions;
pub mod bridge;
pub mod desktop_sink;
pub mod engine;
pub mod rasid_client;
pub mod secrets;
pub mod sync_client;
pub mod ui;

pub use actions::{
    BridgeDispatchPort, BridgeDispatchResult, BridgeFallbackOutcome, ClipboardPort,
    MemoryClipboard, RecordingUrlLauncher, SystemClipboard, SystemUrlLauncher, UrlLauncher,
    dispatch_bridge_with_fallback, validate_external_url,
};
pub use bridge::{
    AuthFetchDispatchResult, AutofillDispatchResult, BridgeServer, BridgeServerStatus,
};
pub use desktop_sink::RuneNotificationTraySink;
pub use engine::{
    DesktopEngine, PlatformSyncOutcome, ServerConnectionState, desired_server_platform_enabled,
};
pub use rasid_client::{
    DEFAULT_RASID_HUB_PATH, DEFAULT_RASID_PROVIDERS, RasidClientConfig, RasidConnectionState,
    RasidError, RasidEvent, RasidJobPayload, SIGNALR_RS, SignalRRecord, build_signalr_ws_url,
    connect_and_handshake, fetch_health_hub_path, fetch_providers, jittered_backoff_duration,
    map_rasid_job, map_rasid_job_value, negotiate_signalr, parse_signalr_record,
    split_signalr_records, validate_hub_path,
};
pub use secrets::{BRIDGE_TOKEN_SLOT, GEMINI_API_KEY_SLOT, SecretStore, generate_bridge_token};
pub use sync_client::{ServerClient, SyncClientError, validate_server_url};

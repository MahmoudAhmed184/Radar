pub mod actions;
pub mod bridge;
pub mod desktop_sink;
pub mod engine;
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
pub use secrets::{BRIDGE_TOKEN_SLOT, GEMINI_API_KEY_SLOT, SecretStore, generate_bridge_token};
pub use sync_client::{ServerClient, SyncClientError, validate_server_url};

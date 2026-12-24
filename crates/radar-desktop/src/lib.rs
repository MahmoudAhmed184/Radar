pub mod desktop_sink;
pub mod engine;
pub mod secrets;
pub mod sync_client;
pub mod ui;

pub use desktop_sink::RuneNotificationTraySink;
pub use engine::{
    DesktopEngine, PlatformSyncOutcome, ServerConnectionState, desired_server_platform_enabled,
};
pub use secrets::SecretStore;
pub use sync_client::{ServerClient, SyncClientError, validate_server_url};

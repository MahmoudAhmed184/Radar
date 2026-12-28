use clap::Parser;
#[cfg(not(target_os = "linux"))]
use directories::ProjectDirs;
use radar_core::{BrowserFallback, PriorityGate, SystemClock, WreqTransport};
use radar_server::{
    AppState, build_router, detect_tailscale_ip, spawn_scraper_loops, spawn_tracking_loop,
    validate_tailscale_ip,
};
use radar_storage::ServerStore;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::sync::watch;
use tracing::{error, info};

#[derive(Debug, Parser)]
#[command(
    name = "radar-server",
    about = "Radar Tailscale-only freelance job scraper & sync server"
)]
struct Args {
    /// Tailscale IP address to bind strictly (auto-detected via `tailscale ip -4` if omitted).
    #[arg(long, env = "RADAR_BIND_IP")]
    bind_ip: Option<IpAddr>,

    /// TCP port to listen on over the Tailscale interface.
    #[arg(long, env = "RADAR_PORT", default_value_t = 8787)]
    port: u16,

    /// Path to the server SQLite database (WAL mode).
    /// Defaults to `/var/lib/radar/server.db` on Linux and the user's local app data dir elsewhere.
    #[arg(long, env = "RADAR_DB_PATH")]
    db: Option<PathBuf>,
}

fn default_db_path() -> PathBuf {
    #[cfg(target_os = "linux")]
    {
        PathBuf::from("/var/lib/radar/server.db")
    }
    #[cfg(not(target_os = "linux"))]
    {
        ProjectDirs::from("dev", "radar", "Radar")
            .map(|d| d.data_local_dir().join("server.db"))
            .unwrap_or_else(|| PathBuf::from("server.db"))
    }
}

// Limit Tokio worker threads to 2 instead of spawning one OS thread per host core
// (20 threads on i7-12700H) for a 4-platform scraper + single-user Tailscale server.
// Source: Tokio official docs (`tokio::runtime::Builder::worker_threads`).
#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "radar_server=info,radar_core=info".into()),
        )
        .init();

    let args = Args::parse();
    let db_path = args.db.unwrap_or_else(default_db_path);
    let bind_ip = match args.bind_ip {
        Some(ip) => ip,
        None => detect_tailscale_ip().inspect_err(|err| error!("{err}"))?,
    };
    validate_tailscale_ip(bind_ip).inspect_err(|err| error!("{err}"))?;

    let store = ServerStore::open(&db_path)?;
    let moli_gate = PriorityGate::new();
    let browser_fallback =
        BrowserFallback::from_env().map(|fb| fb.with_priority_gate(moli_gate.clone()));
    if let Some(fallback) = &browser_fallback {
        info!(
            moli = %fallback.moli_path().display(),
            "on-demand headless browser fallback enabled"
        );
    } else {
        info!("on-demand headless browser fallback disabled");
    }
    let transport =
        Arc::new(WreqTransport::chrome_default()?.with_browser_fallback(browser_fallback.clone()));
    let clock = Arc::new(SystemClock);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let state = Arc::new(
        AppState::new(store, transport, clock)
            .with_moli_gate(moli_gate)
            .with_browser_fallback(browser_fallback)
            .with_shutdown(shutdown_rx.clone()),
    );

    let mut handles = spawn_scraper_loops(Arc::clone(&state), shutdown_rx.clone());
    handles.push(spawn_tracking_loop(Arc::clone(&state), shutdown_rx));

    let addr = SocketAddr::new(bind_ip, args.port);
    let listener = TcpListener::bind(addr).await?;
    info!(%addr, db = %db_path.display(), "radar-server listening on Tailscale IP");

    let router = build_router(state);
    axum::serve(listener, router)
        .with_graceful_shutdown(async move {
            shutdown_signal().await;
            let _ = shutdown_tx.send(true);
        })
        .await?;

    for handle in handles {
        let _ = handle.await;
    }

    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        match tokio::signal::ctrl_c().await {
            Ok(()) => {}
            Err(err) => {
                error!(error = %err, "failed to install SIGINT handler");
                std::future::pending::<()>().await;
            }
        }
    };

    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut sigterm) => {
                sigterm.recv().await;
            }
            Err(err) => {
                error!(error = %err, "failed to install SIGTERM handler");
                std::future::pending::<()>().await;
            }
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {
            info!(signal = "SIGINT", "shutdown signal received");
        }
        () = terminate => {
            info!(signal = "SIGTERM", "shutdown signal received");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_db_path_matches_target_os_convention() {
        let path = default_db_path();
        assert_eq!(path.file_name().and_then(|n| n.to_str()), Some("server.db"));
        #[cfg(target_os = "linux")]
        assert_eq!(path, PathBuf::from("/var/lib/radar/server.db"));
        #[cfg(not(target_os = "linux"))]
        assert_ne!(path, PathBuf::from("/var/lib/radar/server.db"));
    }
}

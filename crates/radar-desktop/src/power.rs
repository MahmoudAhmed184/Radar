//! System sleep and wake lifecycle events (#77).
//!
//! On Linux, subscribes to `org.freedesktop.login1.Manager.PrepareForSleep` on the system D-Bus
//! (`/org/freedesktop/login1`) via `zbus` without any `unsafe` code. Non-Linux platforms still share
//! [`PowerEvent`] and [`DesktopEngine::handle_power_event`] for cross-platform testing and future
//! OS adapters.

#[cfg(target_os = "linux")]
use crate::engine::DesktopEngine;
#[cfg(target_os = "linux")]
use futures_util::StreamExt;
#[cfg(target_os = "linux")]
use tokio::sync::watch;

/// System power-state transitions relevant to local scraping and coverage-gap accounting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerEvent {
    /// System is about to enter suspend/hibernation (`PrepareForSleep(true)`).
    Suspend,
    /// System has resumed from suspend/hibernation (`PrepareForSleep(false)`).
    Resume,
}

/// Maps `org.freedesktop.login1.Manager.PrepareForSleep(start: bool)` to [`PowerEvent`].
pub fn classify_prepare_for_sleep(sleeping: bool) -> PowerEvent {
    if sleeping {
        PowerEvent::Suspend
    } else {
        PowerEvent::Resume
    }
}

/// Subscribes to `org.freedesktop.login1.Manager.PrepareForSleep` on the Linux system D-Bus
/// (`/org/freedesktop/login1`) and forwards suspend/resume transitions to [`DesktopEngine`].
///
/// Degrades gracefully (logs a warning and exits cleanly) if systemd-logind or the system bus
/// is unavailable (e.g. minimal containers or non-systemd environments).
#[cfg(target_os = "linux")]
pub async fn run_linux_sleep_wake_listener(
    engine: DesktopEngine,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    if *shutdown_rx.borrow() {
        return;
    }

    let conn = match zbus::Connection::system().await {
        Ok(c) => c,
        Err(err) => {
            tracing::warn!(
                error = %err,
                "system D-Bus unavailable; Linux sleep/wake listener disabled"
            );
            return;
        }
    };

    let proxy = match zbus::Proxy::new(
        &conn,
        "org.freedesktop.login1",
        "/org/freedesktop/login1",
        "org.freedesktop.login1.Manager",
    )
    .await
    {
        Ok(p) => p,
        Err(err) => {
            tracing::warn!(
                error = %err,
                "org.freedesktop.login1.Manager proxy unavailable; sleep/wake listener disabled"
            );
            return;
        }
    };

    let mut stream = match proxy.receive_signal("PrepareForSleep").await {
        Ok(s) => s,
        Err(err) => {
            tracing::warn!(
                error = %err,
                "failed to subscribe to PrepareForSleep signal; sleep/wake listener disabled"
            );
            return;
        }
    };

    tracing::info!("subscribed to org.freedesktop.login1.Manager.PrepareForSleep");

    loop {
        tokio::select! {
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    break;
                }
            }
            next = stream.next() => {
                match next {
                    Some(signal) => match signal.body().deserialize::<bool>() {
                        Ok(sleeping) => {
                            let event = classify_prepare_for_sleep(sleeping);
                            tracing::info!(?event, "received PrepareForSleep signal");
                            engine.handle_power_event(event);
                        }
                        Err(err) => {
                            tracing::warn!(
                                error = %err,
                                "failed to decode PrepareForSleep signal payload"
                            );
                        }
                    },
                    None => {
                        tracing::warn!("PrepareForSleep D-Bus signal stream closed");
                        break;
                    }
                }
            }
        }
    }
}

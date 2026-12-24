use crate::ui::theme::tray_icon_rgba;
use radar_core::{HealthWarning, NotificationTraySink, Platform, ScrapedJob};
use rune::Tray;
use rune_notify::{Notification, Urgency};
use std::sync::{Arc, Mutex};

/// Production OS notification & KDE Plasma `StatusNotifierItem` tray sink
/// backed by `rune-notify` (`org.freedesktop.Notifications`) and `rune::Tray`.
pub struct RuneNotificationTraySink {
    tray: Arc<Mutex<Option<Tray>>>,
    last_badge: Mutex<Option<u32>>,
}

impl RuneNotificationTraySink {
    pub fn new(tray: Arc<Mutex<Option<Tray>>>) -> Self {
        Self {
            tray,
            last_badge: Mutex::new(None),
        }
    }
}

fn post_notification(kind: &'static str, key: &str, note: &Notification) -> Result<(), String> {
    if rune_notify::post(note) {
        return Ok(());
    }
    let err = if !rune_notify::available() {
        "notification backend unavailable (D-Bus daemon not ready or access denied)".to_string()
    } else {
        "notification daemon rejected post or queue is full".to_string()
    };
    tracing::warn!(
        kind,
        key = %key,
        error = %err,
        "desktop notification failed"
    );
    Err(err)
}

impl NotificationTraySink for RuneNotificationTraySink {
    fn notify_job(&self, job: &ScrapedJob, matched_profile_names: &[String]) -> Result<(), String> {
        let profile_label = if matched_profile_names.is_empty() {
            "New job".to_string()
        } else {
            matched_profile_names.join(", ")
        };
        let budget = match (job.budget_min, job.budget_max) {
            (Some(lo), Some(hi)) if (lo - hi).abs() < 0.01 => format!(" · ${lo:.0}"),
            (Some(lo), Some(hi)) => format!(" · ${lo:.0}–${hi:.0}"),
            _ => String::new(),
        };
        let body = format!(
            "[{}]{} — {}",
            job.platform.display_name(),
            budget,
            profile_label
        );
        let key = format!("job-{}", job.composite_key());
        let note = Notification::new(&key, &job.title)
            .body(body)
            .info("job_key", job.composite_key())
            .urgency(Urgency::Normal)
            .sound(true);
        post_notification("job", &key, &note)
    }

    fn notify_job_summary(&self, platform: Platform, count: usize) -> Result<(), String> {
        let key = format!("job-summary-{}", platform.as_str());
        let noun = if count == 1 { "job" } else { "jobs" };
        let title = format!("{count} new {noun} on {}", platform.display_name());
        let body = format!(
            "Open Radar to review {count} new {noun} from {}.",
            platform.display_name()
        );
        let note = Notification::new(&key, title)
            .body(body)
            .info("view", "inbox")
            .urgency(Urgency::Normal)
            .sound(true);
        post_notification("job_summary", &key, &note)
    }

    fn notify_health_warning(&self, warning: &HealthWarning) -> Result<(), String> {
        let key = format!("health-{}", warning.platform.as_str());
        let note = Notification::new(
            &key,
            format!(
                "Scraper Health Warning: {}",
                warning.platform.display_name()
            ),
        )
        .body(&warning.message)
        .info("view", "settings")
        .urgency(Urgency::TimeSensitive)
        .sound(true);
        post_notification("health_warning", &key, &note)
    }

    fn notify_test(&self) -> Result<(), String> {
        const KEY: &str = "radar-test-notification";
        let note = Notification::new(KEY, "Radar test notification")
            .body("Desktop notifications are working.")
            .info("view", "inbox")
            .urgency(Urgency::Normal)
            .sound(true);
        post_notification("test", KEY, &note)
    }

    fn set_unread_badge(&self, count: u32) {
        let prev = {
            let mut last = self.last_badge.lock().expect("last_badge mutex");
            if *last == Some(count) {
                return;
            }
            let prev = *last;
            *last = Some(count);
            prev
        };
        if let Ok(guard) = self.tray.lock()
            && let Some(tray) = guard.as_ref()
        {
            let title = if count > 0 {
                count.to_string()
            } else {
                String::new()
            };
            tray.set_title(title);
            let tip = match count {
                0 => "Radar — no unread jobs".to_string(),
                1 => "Radar — 1 unread job".to_string(),
                n => format!("Radar — {n} unread jobs"),
            };
            tray.set_tooltip(tip);
            // Regenerate the 44x44 RGBA icon only when the unread dot flips state.
            let has_unread = count > 0;
            if prev.is_none_or(|p| (p > 0) != has_unread) {
                let _ = tray.set_icon(tray_icon_rgba(has_unread));
            }
        }
    }
}

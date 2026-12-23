use crate::ui::theme::tray_icon_rgba;
use radar_core::{HealthWarning, NotificationTraySink, ScrapedJob};
use rune::Tray;
use rune_notify::{Notification, Urgency};
use std::sync::{Arc, Mutex};

/// Production OS notification & KDE Plasma `StatusNotifierItem` tray sink
/// backed by `rune-notify` (`org.freedesktop.Notifications`) and `rune::Tray`.
pub struct RuneNotificationTraySink {
    tray: Arc<Mutex<Option<Tray>>>,
}

impl RuneNotificationTraySink {
    pub fn new(tray: Arc<Mutex<Option<Tray>>>) -> Self {
        Self { tray }
    }
}

impl NotificationTraySink for RuneNotificationTraySink {
    fn notify_job(&self, job: &ScrapedJob, matched_profile_names: &[String]) {
        let profile_label = if matched_profile_names.is_empty() {
            "Matched Job".to_string()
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
        let note = Notification::new(format!("job-{}", job.composite_key()), &job.title)
            .body(body)
            .info("job_key", job.composite_key())
            .urgency(Urgency::Normal)
            .sound(true);
        let _ = rune_notify::post(&note);
    }

    fn notify_health_warning(&self, warning: &HealthWarning) {
        let note = Notification::new(
            format!("health-{}", warning.platform.as_str()),
            format!(
                "Scraper Health Warning: {}",
                warning.platform.display_name()
            ),
        )
        .body(&warning.message)
        .info("view", "settings")
        .urgency(Urgency::TimeSensitive)
        .sound(true);
        let _ = rune_notify::post(&note);
    }

    fn set_unread_badge(&self, count: u32) {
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
            let _ = tray.set_icon(tray_icon_rgba(count > 0));
        }
    }
}

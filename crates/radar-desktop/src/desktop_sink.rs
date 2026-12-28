use crate::actions::validate_external_url;
use crate::ui::theme::tray_icon_rgba;
use radar_core::{
    HealthWarning, MonitoringMode, NotificationTraySink, PREFILL_NOTIFICATION_ACTION_ID,
    PREFILL_NOTIFICATION_ACTION_LABEL, Platform, ScrapedJob, TrackedEvent,
    format_coalesced_tracking_summary, should_attach_prefill_notification_action,
};
use rune::{Tray, TrayItem};
use rune_notify::{Notification, Urgency};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};
use std::time::Duration;

/// Auto-dismiss duration for matched job and summary desktop notifications.
pub const JOB_NOTIFICATION_EXPIRE_AFTER: Duration = Duration::from_secs(30);

static TEST_NOTIFICATION_SEQ: AtomicU64 = AtomicU64::new(1);

/// Returns a unique notification key for each test delivery so `rune-notify` always posts a
/// fresh notification instead of updating an older entry in place.
fn next_test_notification_key() -> String {
    let seq = TEST_NOTIFICATION_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("radar-test-notification-{seq}")
}

/// Builds the OS system tray menu items for the current monitoring mode, scraper pause state,
/// and desktop alert mute state (#77).
pub fn tray_menu(mode: MonitoringMode, scraper_paused: bool, alerts_paused: bool) -> Vec<TrayItem> {
    let alerts_label = if alerts_paused {
        "Resume Alerts"
    } else {
        "Pause Alerts"
    };
    let mut items = vec![
        TrayItem::action("open", "Open Inbox"),
        TrayItem::action("toggle-alerts", alerts_label),
    ];
    match mode {
        MonitoringMode::Radar => {
            items.push(TrayItem::action(
                "toggle-scraper",
                if scraper_paused {
                    "Resume Server Scraping"
                } else {
                    "Pause Server Scraping"
                },
            ));
        }
        MonitoringMode::Local => {
            items.push(TrayItem::action(
                "toggle-scraper",
                if scraper_paused {
                    "Resume Local Scraping"
                } else {
                    "Pause Local Scraping"
                },
            ));
        }
    }
    items.push(TrayItem::Separator);
    items.push(TrayItem::action("quit", "Quit"));
    items
}

/// Builds the coalesced cross-platform wake-up job summary notification payload (#77).
/// Returns `None` when `counts` has no non-zero entries.
pub fn build_wake_job_summary_notification(counts: &[(Platform, usize)]) -> Option<Notification> {
    let non_zero: Vec<(Platform, usize)> = counts
        .iter()
        .copied()
        .filter(|(_, count)| *count > 0)
        .collect();
    let total: usize = non_zero.iter().map(|(_, count)| *count).sum();
    if total == 0 {
        return None;
    }
    let noun = if total == 1 { "job" } else { "jobs" };
    let title = format!("{total} new {noun} since wake");
    let breakdown: Vec<String> = non_zero
        .iter()
        .map(|(p, c)| format!("{} ({c})", p.display_name()))
        .collect();
    let body = format!(
        "Found across {}. Open Radar to review.",
        breakdown.join(", ")
    );
    let note = Notification::new("job-wake-summary", title)
        .body(body)
        .info("view", "inbox")
        .urgency(Urgency::Normal)
        .sound(true)
        .expires_after(JOB_NOTIFICATION_EXPIRE_AFTER);
    Some(note)
}

/// Production cross-platform OS notification & system tray sink backed by `rune-notify`
/// (FDO Notifications / portal on Linux, WinRT Toast on Windows, `UNUserNotificationCenter`
/// on macOS) and `rune::Tray`.
pub struct RuneNotificationTraySink {
    tray: Arc<Mutex<Option<Tray>>>,
    last_badge: Mutex<Option<u32>>,
    last_menu: Mutex<Option<(MonitoringMode, bool, bool)>>,
}

impl RuneNotificationTraySink {
    pub fn new(tray: Arc<Mutex<Option<Tray>>>) -> Self {
        Self {
            tray,
            last_badge: Mutex::new(None),
            last_menu: Mutex::new(None),
        }
    }
}

fn post_notification(kind: &'static str, key: &str, note: &Notification) -> Result<(), String> {
    if rune_notify::post(note) {
        return Ok(());
    }
    let err = if !rune_notify::available() {
        "notification backend unavailable (system notification service not ready or access denied)"
            .to_string()
    } else {
        "notification service rejected post or queue is full".to_string()
    };
    tracing::warn!(
        kind,
        key = %key,
        error = %err,
        "desktop notification failed"
    );
    Err(err)
}

/// Builds the OS notification payload for a matched job (`#10`, `#16`).
/// Attaches the **Prefill** button only when `#19`'s centralized platform capability gate and
/// HTTPS URL allowlist pass.
pub fn build_job_notification(job: &ScrapedJob, matched_profile_names: &[String]) -> Notification {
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
    let mut note = Notification::new(&key, &job.title)
        .body(body)
        .info("job_key", job.composite_key())
        .urgency(Urgency::Normal)
        .sound(true)
        .expires_after(JOB_NOTIFICATION_EXPIRE_AFTER);
    if should_attach_prefill_notification_action(job) {
        note = note.action(
            PREFILL_NOTIFICATION_ACTION_ID,
            PREFILL_NOTIFICATION_ACTION_LABEL,
        );
    }
    note
}

impl NotificationTraySink for RuneNotificationTraySink {
    fn notify_job(&self, job: &ScrapedJob, matched_profile_names: &[String]) -> Result<(), String> {
        let key = format!("job-{}", job.composite_key());
        let note = build_job_notification(job, matched_profile_names);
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
            .sound(true)
            .expires_after(JOB_NOTIFICATION_EXPIRE_AFTER);
        post_notification("job_summary", &key, &note)
    }

    fn notify_wake_job_summary(&self, counts: &[(Platform, usize)]) -> Result<(), String> {
        let Some(note) = build_wake_job_summary_notification(counts) else {
            return Ok(());
        };
        post_notification("wake_job_summary", "job-wake-summary", &note)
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

    fn notify_admin_message(
        &self,
        title: &str,
        body: &str,
        url: Option<&str>,
    ) -> Result<(), String> {
        let key = format!(
            "admin-msg-{}",
            TEST_NOTIFICATION_SEQ.fetch_add(1, Ordering::Relaxed)
        );
        let heading = if title.trim().is_empty() {
            "Announcement"
        } else {
            title.trim()
        };
        let mut note = Notification::new(&key, heading)
            .body(body.trim())
            .info("view", "inbox")
            .urgency(Urgency::Normal)
            .sound(true);
        if let Some(raw_url) = url
            && let Ok(valid) = validate_external_url(raw_url)
        {
            note = note.info("external_url", valid);
        }
        post_notification("admin_message", &key, &note)
    }

    fn notify_tracked_event(&self, event: &TrackedEvent, title: &str) -> Result<(), String> {
        if !event.is_high_signal {
            return Ok(());
        }
        // Stable key per tracked project lets `rune-notify` replace older popups via `replaces_id`.
        let key = format!("tracked-{}", event.composite_key());
        let heading = if title.trim().is_empty() {
            format!("Tracked update: {}", event.external_id)
        } else {
            format!("Tracked update: {}", title.trim())
        };
        let note = Notification::new(&key, heading)
            .body(event.summary_line())
            .info("job_key", event.composite_key())
            .info("view", "tracked")
            .urgency(Urgency::Normal)
            .sound(true);
        post_notification("tracked", &key, &note)
    }

    fn notify_tracked_summary(&self, events: &[TrackedEvent]) -> Result<(), String> {
        let high: Vec<&TrackedEvent> = events.iter().filter(|e| e.is_high_signal).collect();
        if high.is_empty() {
            return Ok(());
        }
        if high.len() == 1 {
            let ev = high[0];
            let title = ev.job_title.as_deref().unwrap_or(&ev.external_id);
            return self.notify_tracked_event(ev, title);
        }
        let owned: Vec<TrackedEvent> = high.into_iter().cloned().collect();
        let (title, body) = format_coalesced_tracking_summary(&owned);
        // Stable summary key prevents reconnect popup storms and updates in place when supported.
        let key = "tracked-reconnect-summary";
        let note = Notification::new(key, title)
            .body(body)
            .info("view", "tracked")
            .urgency(Urgency::Normal)
            .sound(true);
        post_notification("tracked_summary", key, &note)
    }

    fn notify_prefill_failure(
        &self,
        job_key: &str,
        title: &str,
        body: &str,
        job_url: Option<&str>,
    ) -> Result<(), String> {
        let key = format!("prefill-error-{job_key}");
        let mut note = Notification::new(&key, title)
            .body(body)
            .info("job_key", job_key)
            .info("view", "inbox")
            .urgency(Urgency::Normal)
            .sound(false);
        if let Some(raw_url) = job_url
            && let Ok(valid) = validate_external_url(raw_url)
        {
            note = note.info("external_url", valid);
        }
        post_notification("prefill_failure", &key, &note)
    }

    fn notify_test(&self) -> Result<(), String> {
        let key = next_test_notification_key();
        let note = Notification::new(&key, "Radar test notification")
            .body("Desktop notifications are working.")
            .info("view", "inbox")
            .urgency(Urgency::Normal)
            .sound(true);
        post_notification("test", &key, &note)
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
            // `set_title` displays the count next to the macOS/Linux tray icon; Windows ignores
            // `set_title` and surfaces unread counts through `set_tooltip` and the badged icon.
            tray.set_title(title);
            let tip = match count {
                0 => "Radar — no unread jobs".to_string(),
                1 => "Radar — 1 unread job".to_string(),
                n => format!("Radar — {n} unread jobs"),
            };
            tray.set_tooltip(tip.clone());
            tray.set_accessibility_label(tip);
            // Regenerate tray bitmaps only when the unread badge flips state.
            let has_unread = count > 0;
            if prev.is_none_or(|p| (p > 0) != has_unread) {
                let _ = tray.set_icon(tray_icon_rgba(has_unread));
            }
        }
    }

    fn sync_tray_menu(&self, mode: MonitoringMode, scraper_paused: bool, alerts_paused: bool) {
        let next = (mode, scraper_paused, alerts_paused);
        {
            let last = self.last_menu.lock().expect("last_menu mutex");
            if *last == Some(next) {
                return;
            }
        }
        if let Ok(guard) = self.tray.lock()
            && let Some(tray) = guard.as_ref()
        {
            tray.set_menu(tray_menu(mode, scraper_paused, alerts_paused));
            *self.last_menu.lock().expect("last_menu mutex") = Some(next);
        }
    }
}

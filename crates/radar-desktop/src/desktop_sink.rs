use crate::actions::validate_external_url;
use crate::ui::theme::tray_icon_rgba;
use radar_core::{
    ApplyPolicy, CoverageWarning, FreelancerProfile, HealthWarning, MonitoringMode,
    NotificationPreferences, NotificationTraySink, PREFILL_NOTIFICATION_ACTION_ID,
    PREFILL_NOTIFICATION_ACTION_LABEL, Platform, PrefillPricingConfig, ScoreTier, ScrapedJob,
    TrackedEvent, format_coalesced_tracking_summary, score_job_static,
    should_attach_prefill_notification_action,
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
    build_wake_job_summary_notification_with_sound(counts, true)
}

/// Variant of [`build_wake_job_summary_notification`] honoring the notification sound toggle (#94).
pub fn build_wake_job_summary_notification_with_sound(
    counts: &[(Platform, usize)],
    sound_enabled: bool,
) -> Option<Notification> {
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
        .sound(sound_enabled)
        .expires_after(JOB_NOTIFICATION_EXPIRE_AFTER);
    Some(note)
}

/// Builds the OS notification payload for a detected scraper coverage gap (#94).
pub fn build_coverage_gap_notification(
    warning: &CoverageWarning,
    sound_enabled: bool,
) -> Notification {
    let key = format!("coverage-gap-{}", warning.platform.as_str());
    Notification::new(
        &key,
        format!("Coverage Gap: {}", warning.platform.display_name()),
    )
    .body(&warning.message)
    .info("view", "sources")
    .urgency(Urgency::Normal)
    .sound(sound_enabled)
}

/// Builds the OS notification payload for a batch job summary honoring sound preference (#94).
pub fn build_job_summary_notification(
    platform: Platform,
    count: usize,
    sound_enabled: bool,
) -> Notification {
    let key = format!("job-summary-{}", platform.as_str());
    let noun = if count == 1 { "job" } else { "jobs" };
    let title = format!("{count} new {noun} on {}", platform.display_name());
    let body = format!(
        "Open Radar to review {count} new {noun} from {}.",
        platform.display_name()
    );
    Notification::new(&key, title)
        .body(body)
        .info("view", "inbox")
        .urgency(Urgency::Normal)
        .sound(sound_enabled)
        .expires_after(JOB_NOTIFICATION_EXPIRE_AFTER)
}

/// Builds the OS notification payload for a high-signal tracked-project event (#18, #81).
/// Returns `None` when `event.is_high_signal` is `false`.
pub fn build_tracked_event_notification(
    event: &TrackedEvent,
    title: &str,
    sound_enabled: bool,
) -> Option<Notification> {
    if !event.is_high_signal {
        return None;
    }
    // Stable key per tracked project lets `rune-notify` replace older popups via `replaces_id`.
    let key = format!("tracked-{}", event.composite_key());
    let heading = if title.trim().is_empty() {
        format!("Tracked update: {}", event.external_id)
    } else {
        format!("Tracked update: {}", title.trim())
    };
    Some(
        Notification::new(&key, heading)
            .body(event.summary_line())
            .info("job_key", event.composite_key())
            .info("view", "tracked")
            .urgency(Urgency::Normal)
            .sound(sound_enabled),
    )
}

/// Builds the OS notification payload for a scraper health warning honoring sound preference (#94).
pub fn build_health_warning_notification(
    warning: &HealthWarning,
    sound_enabled: bool,
) -> Notification {
    let key = format!("health-{}", warning.platform.as_str());
    Notification::new(
        &key,
        format!(
            "Scraper Health Warning: {}",
            warning.platform.display_name()
        ),
    )
    .body(&warning.message)
    .info("view", "settings")
    .urgency(Urgency::TimeSensitive)
    .sound(sound_enabled)
}

#[derive(Debug, Default)]
struct BadgeRenderState {
    last_raw_count: u32,
    last_rendered: Option<(u32, bool)>,
}

/// Production cross-platform OS notification & system tray sink backed by `rune-notify`
/// (FDO Notifications / portal on Linux, WinRT Toast on Windows, `UNUserNotificationCenter`
/// on macOS) and `rune::Tray`.
pub struct RuneNotificationTraySink {
    tray: Arc<Mutex<Option<Tray>>>,
    prefs: Mutex<NotificationPreferences>,
    badge: Mutex<BadgeRenderState>,
    last_menu: Mutex<Option<(MonitoringMode, bool, bool)>>,
}

impl RuneNotificationTraySink {
    pub fn new(tray: Arc<Mutex<Option<Tray>>>) -> Self {
        Self {
            tray,
            prefs: Mutex::new(NotificationPreferences::default()),
            badge: Mutex::new(BadgeRenderState::default()),
            last_menu: Mutex::new(None),
        }
    }

    /// Returns the currently applied notification presentation preferences (#94).
    pub fn notification_preferences(&self) -> NotificationPreferences {
        *self.prefs.lock().expect("notification prefs mutex")
    }

    /// Returns the last rendered tray badge state `(effective_count, badge_enabled)` for tests.
    pub fn last_rendered_badge(&self) -> Option<(u32, bool)> {
        self.badge.lock().expect("badge mutex").last_rendered
    }

    fn render_badge(&self, raw_count: u32, badge_enabled: bool) {
        let effective = if badge_enabled { raw_count } else { 0 };
        let prev = {
            let mut state = self.badge.lock().expect("badge mutex");
            state.last_raw_count = raw_count;
            let next = (effective, badge_enabled);
            if state.last_rendered == Some(next) {
                return;
            }
            let prev = state.last_rendered;
            state.last_rendered = Some(next);
            prev
        };
        if let Ok(guard) = self.tray.lock()
            && let Some(tray) = guard.as_ref()
        {
            let title = if effective > 0 {
                effective.to_string()
            } else {
                String::new()
            };
            // `set_title` displays the count next to the macOS/Linux tray icon; Windows ignores
            // `set_title` and surfaces unread counts through `set_tooltip` and the badged icon.
            tray.set_title(title);
            let tip = if !badge_enabled {
                "Radar".to_string()
            } else {
                match effective {
                    0 => "Radar — no unread jobs".to_string(),
                    1 => "Radar — 1 unread job".to_string(),
                    n => format!("Radar — {n} unread jobs"),
                }
            };
            tray.set_tooltip(tip.clone());
            tray.set_accessibility_label(tip);
            // Regenerate tray bitmaps only when the unread dot flips state.
            let has_unread = effective > 0;
            if prev.is_none_or(|(p, _)| (p > 0) != has_unread) {
                let _ = tray.set_icon(tray_icon_rgba(has_unread));
            }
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

/// Builds the OS notification payload for a matched job (`#10`, `#16`, `#64`).
/// Computes the instant static quality tier from already-scraped fields with zero network or LLM
/// latency and attaches the **Prefill** button only when `#19`'s centralized platform capability
/// gate and HTTPS URL allowlist pass.
pub fn build_job_notification(job: &ScrapedJob, matched_profile_names: &[String]) -> Notification {
    build_job_notification_with_sound(job, matched_profile_names, true)
}

/// Variant of [`build_job_notification`] honoring the notification sound preference (#94) and
/// computing the instant static quality tier from already-scraped fields (#64).
pub fn build_job_notification_with_sound(
    job: &ScrapedJob,
    matched_profile_names: &[String],
    sound_enabled: bool,
) -> Notification {
    let tier = score_job_static(
        job,
        None,
        &FreelancerProfile::default(),
        &ApplyPolicy::default(),
        PrefillPricingConfig::default(),
        None,
        job.scraped_at,
    )
    .tier;
    build_job_notification_with_quality(job, matched_profile_names, tier, sound_enabled)
}

/// Builds the OS notification payload for a matched job with an explicit instant static
/// [`ScoreTier`] (`#64`), honoring sound preference (`#94`) and attaching a validated `job_url`
/// metadata field so body clicks can open the job URL directly.
pub fn build_job_notification_with_quality(
    job: &ScrapedJob,
    matched_profile_names: &[String],
    tier: ScoreTier,
    sound_enabled: bool,
) -> Notification {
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
        "[{} · {}]{} — {}",
        job.platform.display_name(),
        tier.display_name(),
        budget,
        profile_label
    );
    let key = format!("job-{}", job.composite_key());
    let mut note = Notification::new(&key, &job.title)
        .body(body)
        .info("job_key", job.composite_key())
        .info("score_tier", tier.as_str())
        .urgency(Urgency::Normal)
        .sound(sound_enabled)
        .expires_after(JOB_NOTIFICATION_EXPIRE_AFTER);
    if let Ok(valid_url) = validate_external_url(&job.url) {
        note = note.info("job_url", valid_url);
    }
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
        let sound_enabled = self.notification_preferences().sound_enabled;
        let note = build_job_notification_with_sound(job, matched_profile_names, sound_enabled);
        post_notification("job", &key, &note)
    }

    fn notify_job_with_quality(
        &self,
        job: &ScrapedJob,
        matched_profile_names: &[String],
        tier: ScoreTier,
    ) -> Result<(), String> {
        let key = format!("job-{}", job.composite_key());
        let sound_enabled = self.notification_preferences().sound_enabled;
        let note =
            build_job_notification_with_quality(job, matched_profile_names, tier, sound_enabled);
        post_notification("job", &key, &note)
    }

    fn notify_job_summary(&self, platform: Platform, count: usize) -> Result<(), String> {
        let key = format!("job-summary-{}", platform.as_str());
        let sound_enabled = self.notification_preferences().sound_enabled;
        let note = build_job_summary_notification(platform, count, sound_enabled);
        post_notification("job_summary", &key, &note)
    }

    fn notify_wake_job_summary(&self, counts: &[(Platform, usize)]) -> Result<(), String> {
        let sound_enabled = self.notification_preferences().sound_enabled;
        let Some(note) = build_wake_job_summary_notification_with_sound(counts, sound_enabled)
        else {
            return Ok(());
        };
        post_notification("wake_job_summary", "job-wake-summary", &note)
    }

    fn notify_health_warning(&self, warning: &HealthWarning) -> Result<(), String> {
        let key = format!("health-{}", warning.platform.as_str());
        let sound_enabled = self.notification_preferences().sound_enabled;
        let note = build_health_warning_notification(warning, sound_enabled);
        post_notification("health_warning", &key, &note)
    }

    fn notify_coverage_gap(&self, warning: &CoverageWarning) -> Result<(), String> {
        let key = format!("coverage-gap-{}", warning.platform.as_str());
        let sound_enabled = self.notification_preferences().sound_enabled;
        let note = build_coverage_gap_notification(warning, sound_enabled);
        post_notification("coverage_gap", &key, &note)
    }

    fn apply_notification_preferences(&self, prefs: NotificationPreferences) {
        let prev_badge_enabled = {
            let mut guard = self.prefs.lock().expect("notification prefs mutex");
            let prev = guard.tray_unread_badge_enabled;
            *guard = prefs;
            prev
        };
        if prev_badge_enabled != prefs.tray_unread_badge_enabled {
            let raw_count = self.badge.lock().expect("badge mutex").last_raw_count;
            self.render_badge(raw_count, prefs.tray_unread_badge_enabled);
        }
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
        let sound_enabled = self.notification_preferences().sound_enabled;
        let mut note = Notification::new(&key, heading)
            .body(body.trim())
            .info("view", "inbox")
            .urgency(Urgency::Normal)
            .sound(sound_enabled);
        if let Some(raw_url) = url
            && let Ok(valid) = validate_external_url(raw_url)
        {
            note = note.info("external_url", valid);
        }
        post_notification("admin_message", &key, &note)
    }

    fn notify_tracked_event(&self, event: &TrackedEvent, title: &str) -> Result<(), String> {
        let sound_enabled = self.notification_preferences().sound_enabled;
        let Some(note) = build_tracked_event_notification(event, title, sound_enabled) else {
            return Ok(());
        };
        let key = format!("tracked-{}", event.composite_key());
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
        let sound_enabled = self.notification_preferences().sound_enabled;
        let note = Notification::new(key, title)
            .body(body)
            .info("view", "tracked")
            .urgency(Urgency::Normal)
            .sound(sound_enabled);
        post_notification("tracked_summary", key, &note)
    }

    fn notify_prefill_failure(
        &self,
        job_key: &str,
        title: &str,
        body: &str,
        job_url: Option<&str>,
    ) -> Result<(), String> {
        self.notify_prefill_failure_with_view(job_key, title, body, job_url, "inbox")
    }

    fn notify_prefill_failure_with_view(
        &self,
        job_key: &str,
        title: &str,
        body: &str,
        job_url: Option<&str>,
        view: &str,
    ) -> Result<(), String> {
        let key = format!("prefill-error-{job_key}");
        let mut note = Notification::new(&key, title)
            .body(body)
            .info("job_key", job_key)
            .info("view", view)
            .urgency(Urgency::Normal)
            .sound(false);
        if let Some(raw_url) = job_url
            && let Ok(valid) = validate_external_url(raw_url)
        {
            note = note.info("external_url", valid);
        }
        post_notification("prefill_failure", &key, &note)
    }

    fn notify_auto_apply_outcome(
        &self,
        job_key: &str,
        title: &str,
        body: &str,
        job_url: Option<&str>,
        view: &str,
        is_submitted: bool,
    ) -> Result<(), String> {
        let key = format!("auto-apply-{job_key}");
        let sound_enabled = is_submitted && self.notification_preferences().sound_enabled;
        let mut note = Notification::new(&key, title)
            .body(body)
            .info("job_key", job_key)
            .info("view", view)
            .urgency(Urgency::Normal)
            .sound(sound_enabled);
        if let Some(raw_url) = job_url
            && let Ok(valid) = validate_external_url(raw_url)
        {
            note = note.info("external_url", valid);
        }
        post_notification("auto_apply", &key, &note)
    }

    fn notify_test(&self) -> Result<(), String> {
        let key = next_test_notification_key();
        let sound_enabled = self.notification_preferences().sound_enabled;
        let note = Notification::new(&key, "Radar test notification")
            .body("Desktop notifications are working.")
            .info("view", "inbox")
            .urgency(Urgency::Normal)
            .sound(sound_enabled);
        post_notification("test", &key, &note)
    }

    fn set_unread_badge(&self, count: u32) {
        let badge_enabled = self.notification_preferences().tray_unread_badge_enabled;
        self.render_badge(count, badge_enabled);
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

use crate::autostart::AutostartStatus;
use crate::engine::ServerConnectionState;
use crate::ui::inbox::format_relative_time;
use crate::ui::state::{AppState, SettingsTab};
use crate::ui::theme::{
    BOLT, CLOCK, GAUGE, TARGET, TRACK, USER, danger_color, health_dot_color, pill_kit,
    platform_status_indicator, status_dot, success_color, theme_mode_to_color_scheme,
    warning_color,
};
use crate::updater::{CURRENT_APP_VERSION, UpdateUiStatus, format_update_bytes};
use chrono::{DateTime, Utc};
use radar_core::{
    AnalyticsTimeRange, AnalyticsTimezone, BackupCadence, BrowserFallbackStatus,
    HISTORY_CLEANUP_PRESETS, HealthStatus, HistoryAutoPruneSchedule, ListingSourceMode,
    MOLI_INSTALL_CMD_WINDOWS, MonitoringMode, NotificationClickAction, Platform, PlatformHealth,
    ProxyMode, SettingsImportMode, ThemeMode, UI_ZOOM_PRESETS, UpdateChannel,
    is_within_cairo_window, rolling_30d_bid_usage,
};
use rune::{El, ScrollSpec, TextEdit, Tx, col, el, icon, row, spacer, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Dialog, Divider, IconButton,
    IconButtonVariant, Keybind, Kit, Progress, ScrollBar, SegmentedControl, Select,
    SelectAppearance, SelectOption, Switch, TextInput,
};
use rune_theme_opencode::icons as ic;

const RADAR_LICENSE_TEXT: &str = include_str!("../../../../LICENSE");

pub(crate) fn group_card(k: &Kit, rows: Vec<El>) -> El {
    let mut card = col()
        .w_full()
        .min_w(0.0)
        .radius(k.radius.lg)
        .fill(k.c.bg_base)
        .border(0.5, k.c.border_muted);
    let len = rows.len();
    for (idx, item) in rows.into_iter().enumerate() {
        card = card.child(item);
        if idx + 1 < len {
            card = card.child(Divider::horizontal().build(k));
        }
    }
    card
}

pub(crate) fn setting_row(
    label: impl Into<String>,
    desc: Option<&str>,
    trailing: El,
    k: &Kit,
) -> El {
    let mut left = col()
        .gap(2.0)
        .grow(1.0)
        .min_w(0.0)
        .child(text(label.into()).font(k.ty.ui_medium).color(k.c.text_base));
    if let Some(d) = desc {
        left = left.child(
            text(d.to_string())
                .font(k.ty.small)
                .color(k.c.text_faint)
                .wrap(),
        );
    }
    row()
        .w_full()
        .min_w(0.0)
        .px(16.0)
        .py(14.0)
        .gap(16.0)
        .center_y()
        .child(left)
        .child(trailing)
}

pub(crate) fn stacked_setting_row(
    label: impl Into<String>,
    desc: Option<&str>,
    controls: El,
    k: &Kit,
) -> El {
    let mut header = col()
        .gap(2.0)
        .w_full()
        .min_w(0.0)
        .child(text(label.into()).font(k.ty.ui_medium).color(k.c.text_base));
    if let Some(d) = desc {
        header = header.child(
            text(d.to_string())
                .font(k.ty.small)
                .color(k.c.text_faint)
                .wrap(),
        );
    }
    col()
        .w_full()
        .min_w(0.0)
        .px(16.0)
        .py(14.0)
        .gap(10.0)
        .child(header)
        .child(controls)
}

pub(crate) fn section_header(title: &'static str, actions: Option<El>, k: &Kit) -> El {
    let mut r = row().w_full().center_y().child(
        text(title)
            .font(k.ty.small_medium)
            .color(k.c.text_muted)
            .single_line(),
    );
    if let Some(act) = actions {
        r = r.child(spacer()).child(act);
    }
    r
}

fn time_input(
    key: &'static str,
    label: &'static str,
    edit: &TextEdit,
    k: &Kit,
    accessor: impl for<'a> Fn(&'a mut AppState) -> &'a mut TextEdit + 'static,
    on_submit: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    TextInput::new(edit)
        .label(label)
        .width(Some(76.0))
        .on_edit(accessor)
        .on_submit(on_submit)
        .build(k)
        .key(key)
}

fn format_source_line(
    s: &AppState,
    plat: Platform,
    platform_enabled: bool,
    local_on: bool,
    health: Option<&PlatformHealth>,
    status: HealthStatus,
    now_ms: i64,
) -> (String, String) {
    if !platform_enabled {
        let detail = if local_on {
            "Disabled · Local IP saved"
        } else {
            "Disabled on desktop"
        };
        return ("Disabled".into(), detail.into());
    }
    if s.monitoring_mode == MonitoringMode::Local {
        if !local_on {
            return ("Paused".into(), "Disabled in Local mode".into());
        }
        if s.local_paused {
            return ("Paused".into(), "Local scraping paused".into());
        }
        let now_utc =
            chrono::DateTime::from_timestamp_millis(now_ms).unwrap_or_else(chrono::Utc::now);
        let (local_start, local_end) = s.synced_local_window();
        if !is_within_cairo_window(now_utc, local_start, local_end) {
            return (
                "Idle".into(),
                format!("Waiting for {local_start} to {local_end} Cairo time"),
            );
        }
        let code = health
            .and_then(|h| h.last_http_status)
            .map(|c| format!("HTTP {c}"))
            .unwrap_or_else(|| "Ready".into());
        let saved = health.map(|h| h.total_inserted).unwrap_or(0);
        let detail = health
            .and_then(|h| h.last_error.clone())
            .unwrap_or_else(|| "Local scraping (Cairo time)".into());
        return (code, format!("{detail} · {saved} saved"));
    }
    if local_on {
        let code = health
            .and_then(|h| h.last_http_status)
            .map(|c| format!("HTTP {c}"))
            .unwrap_or_else(|| "Local IP".into());
        let saved = health.map(|h| h.total_inserted).unwrap_or(0);
        let detail = health
            .and_then(|h| h.last_error.clone())
            .unwrap_or_else(|| "Local residential IP".into());
        return (code, format!("{detail} · {saved} saved"));
    }
    match &s.connection_state {
        ServerConnectionState::Disconnected => {
            ("Disconnected".into(), "Not connected to a server".into())
        }
        ServerConnectionState::Connecting { .. } => {
            ("Connecting…".into(), "Awaiting health snapshot".into())
        }
        ServerConnectionState::Error { .. } => ("Unreachable".into(), "Server unavailable".into()),
        ServerConnectionState::Connected { .. } => {
            let saved = health.map(|h| h.total_inserted).unwrap_or(0);
            let blocks = health.map(|h| h.consecutive_http_failures).unwrap_or(0);
            if let Some(snap) = &s.server_health {
                if !snap.config.is_platform_enabled(plat) || status == HealthStatus::Disabled {
                    return (
                        "Disabled".into(),
                        health
                            .and_then(|h| h.last_error.clone())
                            .unwrap_or_else(|| "Disabled on server".into()),
                    );
                }
                if snap.config.global_paused {
                    return ("Paused".into(), "Global scraping paused".into());
                }
                if status == HealthStatus::Idle
                    && !is_within_cairo_window(
                        snap.server_time,
                        &snap.config.window_start_eet,
                        &snap.config.window_end_eet,
                    )
                {
                    return (
                        "Idle".into(),
                        format!(
                            "Waiting for {}–{} Cairo time",
                            snap.config.window_start_eet, snap.config.window_end_eet
                        ),
                    );
                }
            }
            let code = match status {
                HealthStatus::Backoff => "Backoff".into(),
                _ => health
                    .and_then(|h| h.last_http_status)
                    .map(|c| {
                        if c == 200 {
                            "200 OK".into()
                        } else {
                            format!("HTTP {c}")
                        }
                    })
                    .unwrap_or_else(|| "Queued".into()),
            };
            let detail = if blocks == 1 {
                format!("1 block · {saved} saved")
            } else if blocks > 1 {
                format!("{blocks} blocks · {saved} saved")
            } else {
                format!("Azure server · {saved} saved")
            };
            (code, detail)
        }
    }
}

fn any_source_issue(s: &AppState) -> Option<HealthStatus> {
    if !s.unacknowledged_coverage_warnings(None).is_empty() {
        return Some(HealthStatus::Warning);
    }
    let mut backoff = false;
    for plat in Platform::ALL {
        if !s.is_platform_enabled(plat) {
            continue;
        }
        match s.platform_effective_health(plat) {
            HealthStatus::Warning => return Some(HealthStatus::Warning),
            HealthStatus::Backoff => backoff = true,
            _ => {}
        }
    }
    backoff.then_some(HealthStatus::Backoff)
}

fn tab_icon(tab: SettingsTab) -> &'static rune::Icon {
    match tab {
        SettingsTab::General => &ic::SETTINGS_GEAR,
        SettingsTab::Appearance => &ic::APPEARANCE,
        SettingsTab::Inbox => &ic::BULLET_LIST,
        SettingsTab::Tracked => &TRACK,
        SettingsTab::Analytics => &ic::WINDOW_ANALYTICS,
        SettingsTab::Notifications => &ic::NOTIFICATIONS,
        SettingsTab::Platforms => &ic::GLOBE,
        SettingsTab::Providers => &ic::PROVIDERS,
        SettingsTab::Bridge => &ic::LINK,
        SettingsTab::Drafting => &ic::EDIT,
        SettingsTab::Estimates => &ic::SLIDERS,
        SettingsTab::ScoreCheck => &GAUGE,
        SettingsTab::Profile => &USER,
        SettingsTab::Scoring => &TARGET,
        SettingsTab::Guardrails => &ic::SHIELD,
        SettingsTab::ApplyRules => &ic::CHECKLIST,
        SettingsTab::AutoSubmit => &BOLT,
        SettingsTab::AutoApply => &ic::REFRESH,
        SettingsTab::Prefill => &ic::FILE_DOCUMENT,
        SettingsTab::Applications => &ic::OUTLINE_LIST_CHANGELOG,
        SettingsTab::Server => &ic::SERVER,
        SettingsTab::Network => &ic::OUTLINE_GLOBE,
        SettingsTab::Activity => &CLOCK,
        SettingsTab::Maintenance => &ic::ARCHIVE,
        SettingsTab::About => &ic::INFO,
    }
}

fn general_pane(s: &AppState, k: &Kit, layer: &mut Vec<El>) -> El {
    let autostart_desc = match s.autostart_status {
        AutostartStatus::Enabled(backend) => format!(
            "Open Radar in the tray when you sign in ({})",
            backend.display_label()
        ),
        AutostartStatus::RequiresApproval(backend) => format!(
            "Registered in {} — enable Radar in your system startup settings",
            backend.display_label()
        ),
        AutostartStatus::Disabled => "Open Radar in the tray when you sign in".to_string(),
    };
    let autostart_switch = Switch::new(s.autostart_status.is_enabled())
        .key("settings-autostart-toggle")
        .label("Launch at login")
        .hide_label()
        .disabled(s.autostart_busy)
        .on_toggle(|st: &mut AppState| st.toggle_autostart())
        .build(k);

    let start_min_switch = Switch::new(s.start_minimized)
        .key("settings-start-minimized-toggle")
        .label("Start minimized")
        .hide_label()
        .on_toggle(|st: &mut AppState| st.toggle_start_minimized())
        .build(k);

    let presets = crate::actions::browser_presets();
    let mut browser_opts: Vec<SelectOption> = presets
        .iter()
        .map(|(val, label)| SelectOption::new(if val.is_empty() { "auto" } else { *val }, *label))
        .collect();
    browser_opts.push(SelectOption::new("custom", "Custom path…"));
    let current_browser_opt = if s.preferred_browser.trim().is_empty() {
        "auto"
    } else if presets
        .iter()
        .any(|(val, _)| !val.is_empty() && *val == s.preferred_browser.trim())
    {
        s.preferred_browser.trim()
    } else {
        "custom"
    };
    let browser_select = Select::options("settings-preferred-browser-select", browser_opts)
        .label("Preferred browser")
        .appearance(SelectAppearance::Field)
        .control_size(ControlSize::Regular)
        .width(180.0)
        .current(Some(current_browser_opt))
        .open_state(&s.preferred_browser_select, |st: &mut AppState| {
            &mut st.preferred_browser_select
        })
        .on_choose(|st: &mut AppState, id, _: &mut Tx| match id {
            "auto" => st.set_preferred_browser(""),
            "custom" => {
                if st.preferred_browser_custom_input.text.trim().is_empty() {
                    st.preferred_browser_custom_input = TextEdit::new(&st.preferred_browser);
                }
            }
            other => st.set_preferred_browser(other),
        })
        .build(k, layer);

    let mut browser_rows = vec![setting_row(
        "Preferred browser",
        Some("Browser Radar opens for companion tabs"),
        browser_select,
        k,
    )];
    if current_browser_opt == "custom" || !s.preferred_browser_custom_input.text.trim().is_empty() {
        browser_rows.push(setting_row(
            "Custom browser path",
            Some("Program name or full path to the browser executable"),
            row()
                .gap(6.0)
                .center_y()
                .child(
                    TextInput::new(&s.preferred_browser_custom_input)
                        .label("Custom browser executable or path")
                        .placeholder("Custom path")
                        .width(Some(180.0))
                        .on_edit(|st: &mut AppState| &mut st.preferred_browser_custom_input)
                        .on_submit(|st: &mut AppState, _| st.save_custom_preferred_browser())
                        .build(k)
                        .key("settings-preferred-browser-input"),
                )
                .child(
                    Button::new("Save")
                        .variant(ButtonVariant::Neutral)
                        .control_size(ControlSize::Regular)
                        .on_press(|st: &mut AppState| st.save_custom_preferred_browser())
                        .build(k)
                        .key("settings-preferred-browser-save-btn"),
                ),
            k,
        ));
    }

    col()
        .w_full()
        .min_w(0.0)
        .gap(18.0)
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .child(section_header("Startup", None, k))
                .child(group_card(
                    k,
                    vec![
                        setting_row(
                            "Launch at login",
                            Some(&autostart_desc),
                            autostart_switch,
                            k,
                        ),
                        setting_row(
                            "Start minimized",
                            Some("Hide the main window on launch and stay in the tray"),
                            start_min_switch,
                            k,
                        ),
                    ],
                )),
        )
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .child(section_header("Browser", None, k))
                .child(group_card(k, browser_rows)),
        )
        .child(crate::ui::settings_advanced::general_advanced_section(s, k))
}

fn appearance_pane(s: &AppState, k: &Kit) -> El {
    let theme_pill_k = pill_kit(k, 28.0, 14.0);
    let theme_seg = SegmentedControl::new(&["Auto", "Light", "Dark"], Some(s.theme_mode.index()))
        .key("settings-theme-seg")
        .label("Theme mode")
        .segment_key(0, "theme-auto")
        .segment_key(1, "theme-light")
        .segment_key(2, "theme-dark")
        .fit()
        .on_pick(|st: &mut AppState, i: usize, tx: &mut Tx| {
            tx.settle();
            let mode = ThemeMode::from_index(i);
            st.set_theme_mode(mode);
            tx.set_color_scheme(theme_mode_to_color_scheme(mode));
        })
        .build(theme_pill_k);

    let zoom_preset_idx = UI_ZOOM_PRESETS
        .iter()
        .position(|z| (*z - s.ui_zoom).abs() < 0.005);
    let zoom_seg = SegmentedControl::new(
        &["0.85×", "1.00×", "1.25×", "1.50×", "1.75×"],
        zoom_preset_idx,
    )
    .key("settings-ui-zoom-seg")
    .label("UI zoom preset")
    .segment_key(0, "ui-zoom-85")
    .segment_key(1, "ui-zoom-100")
    .segment_key(2, "ui-zoom-125")
    .segment_key(3, "ui-zoom-150")
    .segment_key(4, "ui-zoom-175")
    .fit()
    .on_pick(|st: &mut AppState, i: usize, _: &mut Tx| {
        if let Some(&z) = UI_ZOOM_PRESETS.get(i) {
            st.set_ui_zoom(z);
        }
    })
    .build(theme_pill_k);

    let custom_zoom_controls = row()
        .gap(6.0)
        .center_y()
        .child(
            TextInput::new(&s.ui_zoom_input)
                .label("Custom UI zoom")
                .placeholder("1.25")
                .width(Some(72.0))
                .invalid(s.ui_zoom_error.is_some())
                .on_edit(|st: &mut AppState| &mut st.ui_zoom_input)
                .on_change(|st: &mut AppState, _| st.ui_zoom_error = None)
                .on_submit(|st: &mut AppState, _| st.save_ui_zoom_input())
                .build(k)
                .key("settings-ui-zoom-input"),
        )
        .child(
            Button::new("Apply")
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Regular)
                .on_press(|st: &mut AppState| st.save_ui_zoom_input())
                .build(k)
                .key("settings-ui-zoom-save-btn"),
        );

    col()
        .w_full()
        .min_w(0.0)
        .gap(12.0)
        .child(section_header("Interface", None, k))
        .child(group_card(
            k,
            vec![
                setting_row(
                    "Theme",
                    Some("Auto follows your computer light or dark mode"),
                    theme_seg,
                    k,
                ),
                setting_row(
                    "UI zoom",
                    Some("Adjust text and control size (default 1.25×)"),
                    zoom_seg,
                    k,
                ),
                setting_row(
                    "Custom zoom",
                    Some(
                        s.ui_zoom_error
                            .as_deref()
                            .unwrap_or("Set any scale between 0.75× and 2.00×"),
                    ),
                    custom_zoom_controls,
                    k,
                ),
            ],
        ))
        .child(crate::ui::settings_advanced::appearance_advanced_section(
            s, k,
        ))
}

fn inbox_pane(s: &AppState, k: &Kit) -> El {
    let auto_read_switch = Switch::new(s.inbox_auto_mark_read)
        .key("settings-inbox-auto-read-toggle")
        .label("Mark read on open")
        .hide_label()
        .on_toggle(|st: &mut AppState| st.toggle_inbox_auto_mark_read())
        .build(k);

    let deferred_banner_switch = Switch::new(s.inbox_show_deferred_banner)
        .key("settings-inbox-deferred-banner-toggle")
        .label("Hold new jobs in a banner")
        .hide_label()
        .on_toggle(|st: &mut AppState| st.toggle_inbox_show_deferred_banner())
        .build(k);

    col()
        .w_full()
        .min_w(0.0)
        .gap(12.0)
        .child(section_header("Reading", None, k))
        .child(group_card(
            k,
            vec![
                setting_row(
                    "Mark read on open",
                    Some("Mark a job as read when you select it"),
                    auto_read_switch,
                    k,
                ),
                setting_row(
                    "Hold new jobs in a banner",
                    Some("Keep your place while reading or typing until you load new jobs"),
                    deferred_banner_switch,
                    k,
                ),
            ],
        ))
        .child(crate::ui::settings_advanced::inbox_advanced_section(s, k))
}

fn analytics_pane(s: &AppState, k: &Kit) -> El {
    let theme_pill_k = pill_kit(k, 28.0, 14.0);
    let tz_seg = SegmentedControl::new(&["UTC+2", "Cairo DST"], Some(s.analytics_timezone.index()))
        .key("settings-analytics-tz-seg")
        .label("Analytics timezone")
        .segment_key(0, "analytics-tz-utc2")
        .segment_key(1, "analytics-tz-cairo")
        .fit()
        .on_pick(|st: &mut AppState, i: usize, _: &mut Tx| {
            st.set_analytics_timezone(AnalyticsTimezone::from_index(i));
        })
        .build(theme_pill_k);

    let range_label = match s.analytics.time_range {
        AnalyticsTimeRange::Days7 => "Last 7 days",
        AnalyticsTimeRange::Days30 => "Last 30 days",
        AnalyticsTimeRange::Days90 => "Last 90 days",
        AnalyticsTimeRange::All => "All time",
    };
    let is_default_range = s.analytics.time_range == AnalyticsTimeRange::Days30;

    col()
        .w_full()
        .min_w(0.0)
        .gap(12.0)
        .child(section_header(
            "Charts",
            Some(
                Button::new("Reset range")
                    .variant(ButtonVariant::Neutral)
                    .control_size(ControlSize::Small)
                    .disabled(is_default_range)
                    .on_press(|st: &mut AppState| {
                        st.set_analytics_time_range(AnalyticsTimeRange::Days30);
                    })
                    .build(k)
                    .key("settings-analytics-range-reset-btn"),
            ),
            k,
        ))
        .child(group_card(
            k,
            vec![
                setting_row(
                    "Timezone",
                    Some("Fixed UTC+2 keeps daily totals even; Cairo follows DST"),
                    tz_seg,
                    k,
                ),
                setting_row(
                    "Saved time range",
                    Some("Matches the range selected in Analytics"),
                    Badge::new(range_label)
                        .variant(BadgeVariant::Neutral)
                        .build(k)
                        .key("settings-analytics-range-badge"),
                    k,
                ),
            ],
        ))
}

fn notifications_pane(s: &AppState, k: &Kit) -> El {
    let sending_test = s.test_notification_sending;
    let mut test_btn_builder = Button::new(if sending_test {
        "Sending…"
    } else {
        "Send test"
    })
    .variant(ButtonVariant::Neutral)
    .control_size(ControlSize::Regular)
    .disabled(sending_test)
    .on_press(|st: &mut AppState| st.send_test_notification());
    if sending_test {
        test_btn_builder = test_btn_builder.leading(status_dot(k.c.text_muted, 6.0));
    }
    let test_btn = test_btn_builder.build(k).key("send-test-notification-btn");

    let muted_count = s.muted_enabled_platforms_count();
    let desktop_alerts_desc = match muted_count {
        0 => "Turn individual sites on or off inside Platforms".to_string(),
        1 => "Turn individual sites on or off inside Platforms · 1 site muted".to_string(),
        n => format!("Turn individual sites on or off inside Platforms · {n} sites muted"),
    };

    let batch_threshold_invalid = s.notification_batch_threshold_error.is_some();
    let batch_threshold_controls = row()
        .gap(6.0)
        .center_y()
        .child(
            TextInput::new(&s.notification_batch_threshold_input)
                .label("Group popups after")
                .placeholder("4")
                .width(Some(60.0))
                .invalid(batch_threshold_invalid)
                .on_edit(|st: &mut AppState| &mut st.notification_batch_threshold_input)
                .on_change(|st: &mut AppState, _| st.notification_batch_threshold_error = None)
                .on_submit(|st: &mut AppState, _| st.save_notification_batch_threshold())
                .build(k)
                .key("notif-batch-threshold-input"),
        )
        .child(
            Button::new("Save")
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Regular)
                .on_press(|st: &mut AppState| st.save_notification_batch_threshold())
                .build(k)
                .key("notif-batch-threshold-save-btn"),
        );
    let batch_threshold_desc = s
        .notification_batch_threshold_error
        .as_deref()
        .unwrap_or("Combine new jobs into one popup when at least this many arrive (2 to 50)");

    let click_pill_k = pill_kit(k, 28.0, 12.0);
    let click_action_seg = SegmentedControl::new(
        &["Open Radar", "Job URL"],
        Some(s.notification_prefs.default_click_action.index()),
    )
    .key("notif-click-action-seg")
    .label("Clicking a job popup")
    .segment_key(0, "notif-click-open-window")
    .segment_key(1, "notif-click-open-url")
    .fit()
    .on_pick(|st: &mut AppState, i: usize, _: &mut Tx| {
        st.set_notification_click_action(NotificationClickAction::from_index(i));
    })
    .build(click_pill_k);

    col()
        .w_full()
        .min_w(0.0)
        .gap(18.0)
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .child(section_header(
                    "Delivery",
                    Some(
                        Button::new("Platforms")
                            .variant(ButtonVariant::Neutral)
                            .control_size(ControlSize::Small)
                            .on_press(|st: &mut AppState| st.open_platform_settings(None))
                            .build(k)
                            .key("notif-open-platforms-btn"),
                    ),
                    k,
                ))
                .child(group_card(
                    k,
                    vec![
                        setting_row(
                            "Desktop alerts",
                            Some(&desktop_alerts_desc),
                            Switch::new(!s.alerts_paused)
                                .key("settings-alerts-toggle")
                                .label("Desktop alerts")
                                .hide_label()
                                .on_toggle(|st: &mut AppState| st.toggle_alerts_paused())
                                .build(k),
                            k,
                        ),
                        setting_row(
                            "Quiet hours",
                            Some("Silence popups overnight in Cairo time without replaying them"),
                            Switch::new(s.quiet_hours.enabled)
                                .key("quiet-toggle")
                                .label("Quiet hours enabled")
                                .hide_label()
                                .on_toggle(|st: &mut AppState| {
                                    st.quiet_hours.enabled = !st.quiet_hours.enabled;
                                    st.save_quiet_hours();
                                })
                                .build(k),
                            k,
                        ),
                        setting_row(
                            "Quiet hours start",
                            Some("Time overnight silence begins (Cairo)"),
                            row()
                                .gap(6.0)
                                .center_y()
                                .child(time_input(
                                    "quiet-start",
                                    "Quiet hours start",
                                    &s.quiet_start_input,
                                    k,
                                    |st| &mut st.quiet_start_input,
                                    |st, _| st.save_quiet_hours(),
                                ))
                                .child(
                                    Button::new("Save")
                                        .variant(ButtonVariant::Neutral)
                                        .control_size(ControlSize::Regular)
                                        .on_press(|st: &mut AppState| st.save_quiet_hours())
                                        .build(k)
                                        .key("quiet-save"),
                                ),
                            k,
                        ),
                        setting_row(
                            "Quiet hours end",
                            Some("Time overnight silence ends (Cairo)"),
                            row()
                                .gap(6.0)
                                .center_y()
                                .child(time_input(
                                    "quiet-end",
                                    "Quiet hours end",
                                    &s.quiet_end_input,
                                    k,
                                    |st| &mut st.quiet_end_input,
                                    |st, _| st.save_quiet_hours(),
                                ))
                                .child(
                                    Button::new("Save")
                                        .variant(ButtonVariant::Neutral)
                                        .control_size(ControlSize::Regular)
                                        .on_press(|st: &mut AppState| st.save_quiet_hours())
                                        .build(k)
                                        .key("quiet-end-save"),
                                ),
                            k,
                        ),
                        setting_row(
                            "Test delivery",
                            Some("Show a sample popup right now"),
                            test_btn,
                            k,
                        ),
                    ],
                )),
        )
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .child(section_header("Alert types", None, k))
                .child(group_card(
                    k,
                    vec![
                        setting_row(
                            "Tracked job alerts",
                            Some("Popups when a tracked job changes"),
                            Switch::new(s.notification_prefs.tracked_alerts_enabled)
                                .key("notif-tracked-alerts-toggle")
                                .label("Tracked job alerts")
                                .hide_label()
                                .on_toggle(|st: &mut AppState| {
                                    st.notification_prefs.tracked_alerts_enabled =
                                        !st.notification_prefs.tracked_alerts_enabled;
                                    st.persist_notification_preferences();
                                })
                                .build(k),
                            k,
                        ),
                        setting_row(
                            "Scraper health warnings",
                            Some("Popups when a site blocks or fails repeatedly"),
                            Switch::new(s.notification_prefs.health_warnings_enabled)
                                .key("notif-health-warnings-toggle")
                                .label("Scraper health warnings")
                                .hide_label()
                                .on_toggle(|st: &mut AppState| {
                                    st.notification_prefs.health_warnings_enabled =
                                        !st.notification_prefs.health_warnings_enabled;
                                    st.persist_notification_preferences();
                                })
                                .build(k),
                            k,
                        ),
                        setting_row(
                            "Missing listings popup",
                            Some("Show an OS popup when a site seems to miss new jobs"),
                            Switch::new(s.notification_prefs.coverage_gap_os_alerts)
                                .key("notif-coverage-gap-os-toggle")
                                .label("Missing listings popup")
                                .hide_label()
                                .on_toggle(|st: &mut AppState| {
                                    st.notification_prefs.coverage_gap_os_alerts =
                                        !st.notification_prefs.coverage_gap_os_alerts;
                                    st.persist_notification_preferences();
                                })
                                .build(k),
                            k,
                        ),
                        setting_row(
                            "Mute Low-band jobs",
                            Some("Save Low-band jobs quietly without popping up"),
                            Switch::new(s.notification_prefs.mute_low_quality_alerts)
                                .key("notif-mute-low-quality-toggle")
                                .label("Mute Low-band jobs")
                                .hide_label()
                                .on_toggle(|st: &mut AppState| {
                                    st.notification_prefs.mute_low_quality_alerts =
                                        !st.notification_prefs.mute_low_quality_alerts;
                                    st.persist_notification_preferences();
                                })
                                .build(k),
                            k,
                        ),
                    ],
                )),
        )
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .child(section_header("Behavior", None, k))
                .child(group_card(
                    k,
                    vec![
                        setting_row(
                            "Sound",
                            Some("Play system sound with OS popups"),
                            Switch::new(s.notification_prefs.sound_enabled)
                                .key("notif-sound-toggle")
                                .label("Sound")
                                .hide_label()
                                .on_toggle(|st: &mut AppState| {
                                    st.notification_prefs.sound_enabled =
                                        !st.notification_prefs.sound_enabled;
                                    st.persist_notification_preferences();
                                })
                                .build(k),
                            k,
                        ),
                        setting_row(
                            "Tray unread badge",
                            Some("Show unread count on the tray icon"),
                            Switch::new(s.notification_prefs.tray_unread_badge_enabled)
                                .key("notif-tray-badge-toggle")
                                .label("Tray unread badge")
                                .hide_label()
                                .on_toggle(|st: &mut AppState| {
                                    st.notification_prefs.tray_unread_badge_enabled =
                                        !st.notification_prefs.tray_unread_badge_enabled;
                                    st.persist_notification_preferences();
                                })
                                .build(k),
                            k,
                        ),
                        setting_row(
                            "Group popups after",
                            Some(batch_threshold_desc),
                            batch_threshold_controls,
                            k,
                        ),
                        setting_row(
                            "Clicking a job popup",
                            Some("Choose whether clicking opens Radar or the job page"),
                            click_action_seg,
                            k,
                        ),
                    ],
                )),
        )
}

fn server_pane(s: &AppState, k: &Kit) -> El {
    let mode_pill_k = pill_kit(k, 28.0, 12.0);
    let mode_seg = SegmentedControl::new(&["Remote", "Local"], Some(s.monitoring_mode.index()))
        .key("monitoring-mode-seg")
        .label("Monitoring mode")
        .segment_key(0, "mode-radar")
        .segment_key(1, "mode-local")
        .fit()
        .on_pick(|st: &mut AppState, i: usize, _: &mut Tx| {
            st.set_monitoring_mode(MonitoringMode::from_index(i));
        })
        .build(mode_pill_k);

    let mut stack = col().w_full().gap(12.0).child(
        group_card(
            k,
            vec![setting_row(
                "Monitoring mode",
                Some("Only one monitoring mode runs at a time"),
                mode_seg,
                k,
            )],
        )
        .key("monitoring-mode-card"),
    );

    match s.monitoring_mode {
        MonitoringMode::Radar => {
            stack = stack.child(radar_server_section(s, k).key("radar-server-section"));
        }
        MonitoringMode::Local => {
            stack = stack.child(local_mode_section(s, k).key("local-mode-section"));
        }
    }
    stack.child(crate::ui::settings_advanced::server_advanced_section(s, k))
}

fn about_pane(s: &AppState, k: &Kit) -> El {
    let channel_pill_k = pill_kit(k, 28.0, 12.0);
    let busy = s.update_status.is_busy();
    let disabled_updates = matches!(s.update_status, UpdateUiStatus::Disabled { .. });

    let status_summary = s.update_status.summary_line(CURRENT_APP_VERSION);

    let check_label = if matches!(s.update_status, UpdateUiStatus::Checking) {
        "Checking…"
    } else {
        "Check now"
    };
    let mut check_controls = row().gap(8.0).center_y().child(
        Button::new(check_label)
            .icon(&ic::REFRESH)
            .variant(ButtonVariant::Neutral)
            .control_size(ControlSize::Regular)
            .disabled(busy || disabled_updates)
            .on_press(|st: &mut AppState| st.check_for_updates())
            .build(k)
            .key("updates-check-btn"),
    );

    match &s.update_status {
        UpdateUiStatus::Ready { .. } => {
            check_controls = check_controls.child(
                Button::new("Restart to update")
                    .variant(ButtonVariant::Contrast)
                    .control_size(ControlSize::Regular)
                    .on_press(|st: &mut AppState| st.install_ready_update())
                    .build(k)
                    .key("updates-restart-btn"),
            );
        }
        UpdateUiStatus::DownloadRequired { .. } => {
            check_controls = check_controls.child(
                Button::new("Download update")
                    .variant(ButtonVariant::Contrast)
                    .control_size(ControlSize::Regular)
                    .on_press(|st: &mut AppState| st.install_ready_update())
                    .build(k)
                    .key("updates-download-btn"),
            );
        }
        _ => {}
    }

    let mut app_rows: Vec<El> = vec![
        setting_row(
            "Version",
            Some(&status_summary),
            Badge::new(format!("v{CURRENT_APP_VERSION}"))
                .variant(BadgeVariant::Subtle)
                .mono()
                .build(k)
                .key("updates-current-version-badge"),
            k,
        )
        .key("updates-status-row"),
        setting_row(
            "Check for updates",
            Some("Look for a newer version of Radar now"),
            check_controls,
            k,
        ),
    ];

    if let UpdateUiStatus::Downloading {
        version,
        downloaded,
        total,
        step,
    } = &s.update_status
    {
        let fraction = (*total > 0).then(|| (*downloaded as f32 / *total as f32).clamp(0.0, 1.0));
        let value_text = if *total > 0 {
            format!(
                "{} / {}",
                format_update_bytes(*downloaded),
                format_update_bytes(*total)
            )
        } else {
            step.to_string()
        };
        let step_label = match *step {
            "patching" => format!("Applying update for v{version}"),
            "unpacking" => format!("Unpacking v{version}"),
            "verifying" => format!("Verifying v{version}"),
            _ => format!("Downloading v{version}"),
        };
        let bar = Progress::new(fraction)
            .label(step_label)
            .show_value()
            .value_text(value_text)
            .height(6.0)
            .build(k)
            .key("updates-progress-bar");
        app_rows.push(
            col()
                .key("updates-progress-row")
                .w_full()
                .min_w(0.0)
                .px(16.0)
                .py(12.0)
                .child(bar),
        );
    }

    if let Some((ref ver, ref notes)) = s.update_release_notes {
        let preview_box = col()
            .key("updates-release-notes")
            .w_full()
            .min_w(0.0)
            .px(12.0)
            .py(10.0)
            .gap(6.0)
            .radius(k.radius.md)
            .fill(k.c.layer_02)
            .border(0.5, k.c.border_muted)
            .child(
                text(format!("Release notes · v{ver}"))
                    .font(k.ty.small_medium)
                    .color(k.c.text_base),
            )
            .child(
                text(notes.clone())
                    .font(k.ty.small)
                    .color(k.c.text_muted)
                    .w_full()
                    .min_w(0.0)
                    .wrap(),
            );
        app_rows.push(
            col()
                .key("updates-release-notes-row")
                .w_full()
                .min_w(0.0)
                .px(16.0)
                .py(12.0)
                .child(preview_box),
        );
    }

    let channel_seg = SegmentedControl::new(&["Stable", "Beta"], Some(s.update_channel.index()))
        .key("updates-channel-seg")
        .label("Release channel")
        .segment_key(0, "updates-channel-stable")
        .segment_key(1, "updates-channel-beta")
        .fit()
        .on_pick(|st: &mut AppState, i: usize, _: &mut Tx| {
            st.set_update_channel(UpdateChannel::from_index(i));
        })
        .build(channel_pill_k);

    app_rows.push(
        setting_row(
            "Release channel",
            Some("Stable for regular releases; Beta to try changes early"),
            channel_seg,
            k,
        )
        .key("updates-row-channel"),
    );

    let autocheck_switch = Switch::new(s.update_auto_check)
        .key("updates-autocheck-toggle")
        .label("Automatic update checks")
        .hide_label()
        .on_toggle(|st: &mut AppState| st.toggle_update_auto_check())
        .build(k);

    app_rows.push(
        setting_row(
            "Automatic update checks",
            Some("Check quietly in the background and verify signed updates"),
            autocheck_switch,
            k,
        )
        .key("updates-row-autocheck"),
    );

    let url_desc = s.update_server_url_error.as_deref().unwrap_or(
        "Optional HTTPS update server address. Blank uses the default service. Excluded from settings export.",
    );
    let adv_url_row = setting_row(
        "Custom update server URL",
        Some(url_desc),
        TextInput::new(&s.update_server_url_input)
            .label("Custom update server URL")
            .placeholder("https://updates.radar.dev")
            .width(Some(240.0))
            .invalid(s.update_server_url_error.is_some())
            .on_edit(|st: &mut AppState| &mut st.update_server_url_input)
            .on_change(|st: &mut AppState, _| st.update_server_url_error = None)
            .on_submit(|st: &mut AppState, _| st.save_update_server_url())
            .build(k)
            .key("updates-server-url-input"),
        k,
    )
    .key("updates-row-server-url");

    let customized = !s.update_server_url.trim().is_empty();
    let adv_summary = if customized {
        "Custom update server URL active".to_string()
    } else {
        "Custom update server URL override".to_string()
    };
    let adv_rows = if s.advanced_about_expanded {
        vec![adv_url_row]
    } else {
        Vec::new()
    };
    let adv_section = crate::ui::settings_advanced::collapsible_advanced_section(
        "adv-about-toggle",
        "adv-about-body",
        "updates-server-url-clear-btn",
        "updates-server-url-save-btn",
        adv_summary,
        s.advanced_about_expanded,
        customized,
        s.update_server_url_error.as_deref(),
        k,
        |st: &mut AppState| st.advanced_about_expanded = !st.advanced_about_expanded,
        |st: &mut AppState| st.clear_update_server_url(),
        |st: &mut AppState| st.save_update_server_url(),
        adv_rows,
    );

    let legal_card = group_card(
        k,
        vec![
            setting_row(
                "Privacy",
                Some("Data stays on your computer; Gemini requests need your confirmation"),
                Badge::new("Local-first")
                    .variant(BadgeVariant::Success)
                    .build(k)
                    .key("about-privacy-badge"),
                k,
            ),
            setting_row(
                "License",
                Some("Proprietary — All Rights Reserved"),
                Button::new("View license")
                    .variant(ButtonVariant::Neutral)
                    .control_size(ControlSize::Small)
                    .on_press(|st: &mut AppState| st.license_dialog_open = true)
                    .build(k)
                    .key("about-view-license-btn"),
                k,
            ),
        ],
    );

    col()
        .w_full()
        .min_w(0.0)
        .gap(18.0)
        .child(
            col()
                .key("updates-section")
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .child(section_header("App", None, k).key("updates-section-header"))
                .child(group_card(k, app_rows).key("updates-card")),
        )
        .child(adv_section)
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .child(section_header("Legal", None, k))
                .child(legal_card),
        )
}

/// Modal dialog showing Radar's embedded proprietary license text.
pub fn build_license_dialog(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    if !s.license_dialog_open {
        return;
    }
    let body = col()
        .key("license-dialog-body")
        .w_full()
        .max_h(420.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(
            text(RADAR_LICENSE_TEXT)
                .font(k.ty.small.mono())
                .color(k.c.text_muted)
                .w_full()
                .wrap(),
        )
        .scroll_bar(k);
    let footer = row().w_full().gap(8.0).child(spacer()).child(
        Button::new("Close")
            .variant(ButtonVariant::Contrast)
            .on_press(|st: &mut AppState| st.license_dialog_open = false)
            .build(k)
            .key("license-dialog-close-btn"),
    );
    Dialog::new("license-dialog", "Proprietary License")
        .open(true)
        .width(560.0)
        .fit()
        .body_padded(true)
        .on_close(|st: &mut AppState| st.license_dialog_open = false)
        .child(body)
        .footer(footer)
        .build(k, layer);
}

fn network_pane(s: &AppState, k: &Kit) -> El {
    col()
        .w_full()
        .min_w(0.0)
        .gap(20.0)
        .child(browser_fallback_card(s, k))
        .child(proxy_settings_card(s, k))
}

fn radar_server_section(s: &AppState, k: &Kit) -> El {
    let is_connecting = matches!(s.connection_state, ServerConnectionState::Connecting { .. });
    let server_paused = s
        .server_health
        .as_ref()
        .is_some_and(|h| h.config.global_paused);

    let url_desc = match &s.connection_state {
        ServerConnectionState::Connected { sse_live: true, .. } => {
            format!("Direct SSE · seq {}", s.last_synced_seq_id)
        }
        ServerConnectionState::Connected { .. } => {
            format!("Connected · seq {}", s.last_synced_seq_id)
        }
        ServerConnectionState::Connecting { .. } => "Connecting".into(),
        ServerConnectionState::Error { .. } => "Unreachable".into(),
        ServerConnectionState::Disconnected => "Disconnected".into(),
    };

    let mut url_controls = row()
        .gap(6.0)
        .center_y()
        .child(
            TextInput::new(&s.server_url_input)
                .label("Tailscale server URL")
                .width(Some(240.0))
                .invalid(s.server_url_error.is_some())
                .on_edit(|st: &mut AppState| &mut st.server_url_input)
                .on_change(|st: &mut AppState, _| st.server_url_error = None)
                .on_submit(|st: &mut AppState, _| st.save_server_url())
                .build(k)
                .key("server-url"),
        )
        .child(
            Button::new(if is_connecting {
                "Connecting"
            } else {
                "Connect"
            })
            .variant(ButtonVariant::Neutral)
            .control_size(ControlSize::Regular)
            .disabled(is_connecting)
            .leading(if is_connecting {
                status_dot(k.c.text_muted, 6.0)
            } else {
                el().size(0.0, 0.0).a11y_hidden()
            })
            .on_press(|st: &mut AppState| st.save_server_url())
            .build(k)
            .key("server-url-save"),
        );
    if matches!(s.connection_state, ServerConnectionState::Error { .. }) {
        url_controls = url_controls.child(
            Button::new("Retry")
                .icon(&ic::REFRESH)
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Regular)
                .on_press(|st: &mut AppState| st.retry_server_connect())
                .build(k)
                .key("server-retry-btn"),
        );
    }

    let stack = col().w_full().gap(12.0);

    stack.child(group_card(
        k,
        vec![
            setting_row("Server address", Some(&url_desc), url_controls, k),
            setting_row(
                "Server scraping",
                Some(if server_paused {
                    "Scraping is currently paused"
                } else {
                    "Pause or resume checking sites on the server"
                }),
                Button::new(if server_paused {
                    "Resume server"
                } else {
                    "Pause server"
                })
                .variant(if server_paused {
                    ButtonVariant::Contrast
                } else {
                    ButtonVariant::Neutral
                })
                .control_size(ControlSize::Regular)
                .on_press(|st: &mut AppState| st.toggle_server_pause())
                .build(k)
                .key("server-pause-toggle"),
                k,
            ),
            setting_row(
                "Schedule start (Cairo)",
                Some("Daily time checking starts"),
                row()
                    .gap(6.0)
                    .center_y()
                    .child(time_input(
                        "server-start",
                        "Schedule start (Cairo)",
                        &s.server_start_input,
                        k,
                        |st| &mut st.server_start_input,
                        |st, _| st.save_server_schedule(),
                    ))
                    .child(
                        Button::new("Save")
                            .variant(ButtonVariant::Neutral)
                            .control_size(ControlSize::Regular)
                            .on_press(|st: &mut AppState| st.save_server_schedule())
                            .build(k)
                            .key("server-schedule-save"),
                    ),
                k,
            ),
            setting_row(
                "Schedule end (Cairo)",
                Some("Daily time checking stops"),
                row()
                    .gap(6.0)
                    .center_y()
                    .child(time_input(
                        "server-end",
                        "Schedule end (Cairo)",
                        &s.server_end_input,
                        k,
                        |st| &mut st.server_end_input,
                        |st, _| st.save_server_schedule(),
                    ))
                    .child(
                        Button::new("Save")
                            .variant(ButtonVariant::Neutral)
                            .control_size(ControlSize::Regular)
                            .on_press(|st: &mut AppState| st.save_server_schedule())
                            .build(k)
                            .key("server-schedule-end-save"),
                    ),
                k,
            ),
            setting_row(
                "Local IP fallback",
                Some("Choose which sites check from this computer inside Platforms"),
                Button::new("Open Platforms")
                    .variant(ButtonVariant::Neutral)
                    .control_size(ControlSize::Small)
                    .on_press(|st: &mut AppState| st.open_platform_settings(None))
                    .build(k)
                    .key("server-open-platforms-btn"),
                k,
            ),
        ],
    ))
}

fn local_mode_section(s: &AppState, k: &Kit) -> El {
    let local_mode_desc = if s.local_paused {
        "Paused — no local marketplace requests will run".to_string()
    } else {
        format!(
            "Polling directly from this computer ({} to {}s jittered)",
            s.tuning.server.discovery_poll_min_secs, s.tuning.server.discovery_poll_max_secs
        )
    };
    group_card(
        k,
        vec![
            setting_row(
                "Local scraping",
                Some(&local_mode_desc),
                Button::new(if s.local_paused {
                    "Resume local"
                } else {
                    "Pause local"
                })
                .variant(if s.local_paused {
                    ButtonVariant::Contrast
                } else {
                    ButtonVariant::Neutral
                })
                .control_size(ControlSize::Regular)
                .on_press(|st: &mut AppState| st.toggle_local_pause())
                .build(k)
                .key("local-pause-toggle"),
                k,
            ),
            setting_row(
                "Schedule start (Cairo)",
                Some("Daily time local checks start (00:00 to 00:00 runs all day)"),
                row()
                    .gap(6.0)
                    .center_y()
                    .child(time_input(
                        "local-start",
                        "Local schedule start (Cairo)",
                        &s.local_start_input,
                        k,
                        |st| &mut st.local_start_input,
                        |st, _| st.save_local_window(),
                    ))
                    .child(
                        Button::new("Save")
                            .variant(ButtonVariant::Neutral)
                            .control_size(ControlSize::Regular)
                            .on_press(|st: &mut AppState| st.save_local_window())
                            .build(k)
                            .key("local-window-save"),
                    ),
                k,
            ),
            setting_row(
                "Schedule end (Cairo)",
                Some("Daily time local checks stop"),
                row()
                    .gap(6.0)
                    .center_y()
                    .child(time_input(
                        "local-end",
                        "Local schedule end (Cairo)",
                        &s.local_end_input,
                        k,
                        |st| &mut st.local_end_input,
                        |st, _| st.save_local_window(),
                    ))
                    .child(
                        Button::new("Save")
                            .variant(ButtonVariant::Neutral)
                            .control_size(ControlSize::Regular)
                            .on_press(|st: &mut AppState| st.save_local_window())
                            .build(k)
                            .key("local-window-end-save"),
                    ),
                k,
            ),
        ],
    )
}

fn browser_fallback_card(s: &AppState, k: &Kit) -> El {
    let enabled_overridden = s.moli_env_overrides.enabled.is_some();
    let path_overridden = s.moli_env_overrides.moli_path.is_some();
    let effective_enabled = s.effective_moli_enabled();
    let status_color = match &s.browser_fallback_status {
        BrowserFallbackStatus::Available(_) => success_color(k),
        BrowserFallbackStatus::BinaryMissing(_) => warning_color(k),
        BrowserFallbackStatus::Disabled | BrowserFallbackStatus::DisabledByEnv => k.c.text_faint,
    };

    let mut card_rows = Vec::new();
    let active_vars = s.moli_env_overrides.active_var_names();
    let override_banner = (!active_vars.is_empty()).then(|| {
        row()
            .key("moli-env-override-notice")
            .w_full()
            .min_w(0.0)
            .px(14.0)
            .py(10.0)
            .gap(10.0)
            .center_y()
            .radius(k.radius.lg)
            .fill(k.c.layer_02)
            .border(0.5, k.c.border_muted)
            .child(status_dot(warning_color(k), 6.0))
            .child(
                text(format!(
                    "Environment override active: {} — unset to edit overridden fields here.",
                    active_vars.join(", ")
                ))
                .font(k.ty.small)
                .color(k.c.text_muted)
                .grow(1.0)
                .min_w(0.0)
                .wrap(),
            )
    });

    let enable_desc = if enabled_overridden {
        "Use moli when a site blocks normal requests · Overridden by RADAR_BROWSER_FALLBACK"
    } else {
        "Use moli when a site blocks normal requests"
    };
    card_rows.push(
        setting_row(
            "Use moli fallback",
            Some(enable_desc),
            Switch::new(effective_enabled)
                .key("moli-enabled-toggle")
                .label("Use moli fallback")
                .hide_label()
                .disabled(enabled_overridden)
                .on_toggle(|st: &mut AppState| st.toggle_moli_enabled())
                .build(k),
            k,
        )
        .key("moli-row-enable"),
    );

    let status_line = if path_overridden {
        format!(
            "{} · Overridden by RADAR_MOLI_PATH",
            s.browser_fallback_status.summary()
        )
    } else {
        s.browser_fallback_status.summary()
    };
    let path_controls = row()
        .gap(6.0)
        .center_y()
        .child(
            TextInput::new(&s.moli_path_input)
                .label("moli binary path")
                .placeholder("moli")
                .width(Some(200.0))
                .disabled(path_overridden)
                .on_edit(|st: &mut AppState| &mut st.moli_path_input)
                .on_submit(|st: &mut AppState, _| st.save_moli_settings())
                .build(k)
                .key("moli-path-input"),
        )
        .child(
            Button::new("Save")
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Regular)
                .disabled(path_overridden)
                .on_press(|st: &mut AppState| st.save_moli_settings())
                .build(k)
                .key("moli-path-save-btn"),
        );
    card_rows.push(
        row()
            .key("moli-row-path")
            .w_full()
            .min_w(0.0)
            .px(16.0)
            .py(14.0)
            .gap(16.0)
            .center_y()
            .child(
                col()
                    .gap(2.0)
                    .grow(1.0)
                    .min_w(0.0)
                    .child(
                        text("Binary path")
                            .font(k.ty.ui_medium)
                            .color(k.c.text_base),
                    )
                    .child(
                        text(status_line)
                            .font(k.ty.small.mono())
                            .color(status_color)
                            .wrap()
                            .key("moli-resolved-status"),
                    ),
            )
            .child(path_controls),
    );

    let timeout_invalid = s.moli_timeout_error.is_some();
    card_rows.push(
        setting_row(
            "Startup timeout",
            Some(
                s.moli_timeout_error
                    .as_deref()
                    .unwrap_or("Seconds to wait for moli to start (1 to 300)"),
            ),
            row()
                .gap(6.0)
                .center_y()
                .child(
                    TextInput::new(&s.moli_readiness_timeout_input)
                        .label("Startup timeout in seconds")
                        .placeholder("30")
                        .width(Some(64.0))
                        .invalid(timeout_invalid)
                        .on_edit(|st: &mut AppState| &mut st.moli_readiness_timeout_input)
                        .on_change(|st: &mut AppState, _| st.moli_timeout_error = None)
                        .on_submit(|st: &mut AppState, _| st.save_moli_settings())
                        .build(k)
                        .key("moli-readiness-timeout-input"),
                )
                .child(text("sec").font(k.ty.small).color(k.c.text_faint))
                .child(
                    Button::new("Save")
                        .variant(ButtonVariant::Neutral)
                        .control_size(ControlSize::Regular)
                        .on_press(|st: &mut AppState| st.save_moli_settings())
                        .build(k)
                        .key("moli-timeouts-save-btn"),
                ),
            k,
        )
        .key("moli-row-readiness-timeout"),
    );
    card_rows.push(
        setting_row(
            "Run timeout",
            Some("Seconds before stopping a stuck check (1 to 300)"),
            row()
                .gap(6.0)
                .center_y()
                .child(
                    TextInput::new(&s.moli_process_timeout_input)
                        .label("Run timeout in seconds")
                        .placeholder("40")
                        .width(Some(64.0))
                        .invalid(timeout_invalid)
                        .on_edit(|st: &mut AppState| &mut st.moli_process_timeout_input)
                        .on_change(|st: &mut AppState, _| st.moli_timeout_error = None)
                        .on_submit(|st: &mut AppState, _| st.save_moli_settings())
                        .build(k)
                        .key("moli-process-timeout-input"),
                )
                .child(text("sec").font(k.ty.small).color(k.c.text_faint))
                .child(
                    Button::new("Save")
                        .variant(ButtonVariant::Neutral)
                        .control_size(ControlSize::Regular)
                        .on_press(|st: &mut AppState| st.save_moli_settings())
                        .build(k)
                        .key("moli-process-timeout-save-btn"),
                ),
            k,
        )
        .key("moli-row-process-timeout"),
    );

    if matches!(
        s.browser_fallback_status,
        BrowserFallbackStatus::BinaryMissing(_)
    ) {
        let install_display = if cfg!(windows) {
            MOLI_INSTALL_CMD_WINDOWS.to_string()
        } else {
            "curl --proto '=https' --tlsv1.2 -fsSL \\\n  https://github.com/lexmount/moli/releases/latest/download/moli-installer.sh | sh"
                .to_string()
        };
        card_rows.push(
            col()
                .key("moli-install-instructions")
                .w_full()
                .min_w(0.0)
                .px(16.0)
                .py(12.0)
                .gap(8.0)
                .child(
                    row()
                        .w_full()
                        .min_w(0.0)
                        .gap(12.0)
                        .center_y()
                        .child(
                            col()
                                .gap(2.0)
                                .grow(1.0)
                                .min_w(0.0)
                                .child(
                                    text("Install moli")
                                        .font(k.ty.ui_medium)
                                        .color(k.c.text_base),
                                )
                                .child(
                                    text("Install lexmount/moli and ensure it is on PATH, or set the binary path above.")
                                        .font(k.ty.small)
                                        .color(k.c.text_faint)
                                        .wrap(),
                                ),
                        )
                        .child(
                            Button::new("Copy command")
                                .variant(ButtonVariant::Neutral)
                                .control_size(ControlSize::Small)
                                .on_press(|st: &mut AppState| st.copy_moli_install_command())
                                .build(k)
                                .key("moli-copy-install-btn"),
                        ),
                )
                .child(
                    col()
                        .w_full()
                        .min_w(0.0)
                        .px(10.0)
                        .py(8.0)
                        .radius(k.radius.md)
                        .fill(k.c.layer_02)
                        .border(0.5, k.c.border_muted)
                        .child(
                            text(install_display)
                                .font(k.ty.caption().mono())
                                .color(k.c.text_muted)
                                .w_full()
                                .min_w(0.0)
                                .wrap(),
                        ),
                ),
        );
    }

    let mut card = col()
        .key("browser-fallback-card-body")
        .w_full()
        .min_w(0.0)
        .radius(k.radius.lg)
        .fill(k.c.bg_base)
        .border(0.5, k.c.border_muted);
    let len = card_rows.len();
    for (idx, item) in card_rows.into_iter().enumerate() {
        card = card.child(item);
        if idx + 1 < len {
            card = card.child(
                Divider::horizontal()
                    .build(k)
                    .key(format!("moli-div-{idx}")),
            );
        }
    }

    let mut section = col()
        .key("browser-fallback-card")
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .pt(8.0)
        .child(section_header("Backup browser", None, k).key("moli-section-header"));
    if let Some(banner) = override_banner {
        section = section.child(banner);
    }
    section.child(card)
}

fn proxy_settings_card(s: &AppState, k: &Kit) -> El {
    let mode_pill_k = pill_kit(k, 28.0, 12.0);
    let mode_seg =
        SegmentedControl::new(&["Direct", "System", "Custom"], Some(s.proxy_mode.index()))
            .key("proxy-mode-seg")
            .label("Proxy mode")
            .segment_key(0, "proxy-mode-direct")
            .segment_key(1, "proxy-mode-system")
            .segment_key(2, "proxy-mode-custom")
            .fit()
            .on_pick(|st: &mut AppState, i: usize, _: &mut Tx| {
                st.set_proxy_mode(ProxyMode::from_index(i));
            })
            .build(mode_pill_k);

    let mut card_rows = Vec::new();
    card_rows.push(
        setting_row(
            "Proxy mode",
            Some(s.proxy_status_summary.as_str()),
            mode_seg,
            k,
        )
        .key("proxy-row-mode"),
    );

    if s.proxy_mode == ProxyMode::Custom {
        let url_desc = s.proxy_url_error.as_deref().unwrap_or(
            "HTTP, HTTPS, or SOCKS5 endpoint (e.g. http://127.0.0.1:7890 or socks5h://host:1080)",
        );
        let url_controls = row()
            .w_full()
            .min_w(0.0)
            .gap(6.0)
            .center_y()
            .child(
                TextInput::new(&s.proxy_url_input)
                    .label("Custom proxy URL")
                    .placeholder("socks5h://127.0.0.1:1080")
                    .width(Some(260.0))
                    .invalid(s.proxy_url_error.is_some())
                    .on_edit(|st: &mut AppState| &mut st.proxy_url_input)
                    .on_change(|st: &mut AppState, _| st.proxy_url_error = None)
                    .on_submit(|st: &mut AppState, _| st.save_proxy_settings())
                    .build(k)
                    .key("proxy-url-input"),
            )
            .child(
                Button::new("Save")
                    .variant(ButtonVariant::Contrast)
                    .control_size(ControlSize::Regular)
                    .on_press(|st: &mut AppState| st.save_proxy_settings())
                    .build(k)
                    .key("proxy-url-save-btn"),
            );
        card_rows.push(
            col()
                .key("proxy-row-url")
                .w_full()
                .min_w(0.0)
                .px(16.0)
                .py(14.0)
                .gap(10.0)
                .child(
                    col()
                        .gap(2.0)
                        .w_full()
                        .min_w(0.0)
                        .child(
                            text("Custom proxy URL")
                                .font(k.ty.ui_medium)
                                .color(k.c.text_base),
                        )
                        .child(
                            text(url_desc)
                                .font(k.ty.small)
                                .color(if s.proxy_url_error.is_some() {
                                    danger_color(k)
                                } else {
                                    k.c.text_faint
                                })
                                .wrap(),
                        ),
                )
                .child(url_controls),
        );

        let user_desc = if s.proxy_credentials_configured {
            "Stored in your OS password storage"
        } else {
            "Optional proxy username"
        };
        card_rows.push(
            setting_row(
                "Proxy username",
                Some(user_desc),
                row()
                    .gap(6.0)
                    .center_y()
                    .child(
                        TextInput::new(&s.proxy_username_input)
                            .label("Proxy username")
                            .placeholder("Username")
                            .width(Some(160.0))
                            .on_edit(|st: &mut AppState| &mut st.proxy_username_input)
                            .on_submit(|st: &mut AppState, _| st.save_proxy_credentials())
                            .build(k)
                            .key("proxy-username-input"),
                    )
                    .child(
                        Button::new("Save")
                            .variant(ButtonVariant::Neutral)
                            .control_size(ControlSize::Regular)
                            .on_press(|st: &mut AppState| st.save_proxy_credentials())
                            .build(k)
                            .key("proxy-auth-save-btn"),
                    ),
                k,
            )
            .key("proxy-row-username"),
        );
        card_rows.push(
            setting_row(
                "Proxy password",
                Some(if s.proxy_credentials_configured {
                    "Replace the password stored in your OS password storage"
                } else {
                    "Optional proxy password stored only in your OS password storage"
                }),
                row()
                    .gap(6.0)
                    .center_y()
                    .child(
                        TextInput::new(&s.proxy_password_input)
                            .label("Proxy password")
                            .placeholder(if s.proxy_credentials_configured {
                                "Replace password"
                            } else {
                                "Password"
                            })
                            .width(Some(160.0))
                            .on_edit(|st: &mut AppState| &mut st.proxy_password_input)
                            .on_submit(|st: &mut AppState, _| st.save_proxy_credentials())
                            .build(k)
                            .key("proxy-password-input"),
                    )
                    .child(
                        Button::new(if s.proxy_credentials_configured {
                            "Replace"
                        } else {
                            "Save"
                        })
                        .variant(ButtonVariant::Neutral)
                        .control_size(ControlSize::Regular)
                        .on_press(|st: &mut AppState| st.save_proxy_credentials())
                        .build(k)
                        .key("proxy-password-save-btn"),
                    ),
                k,
            )
            .key("proxy-row-password"),
        );
        if s.proxy_credentials_configured {
            card_rows.push(
                setting_row(
                    "Saved proxy login",
                    Some("Remove saved proxy username and password from your OS password storage"),
                    Button::new("Clear")
                        .variant(ButtonVariant::Danger)
                        .control_size(ControlSize::Regular)
                        .on_press(|st: &mut AppState| st.delete_proxy_credentials())
                        .build(k)
                        .key("proxy-auth-clear-btn"),
                    k,
                )
                .key("proxy-row-auth-clear"),
            );
        }
    }

    card_rows.push(
        col()
            .key("proxy-row-bypass")
            .w_full()
            .min_w(0.0)
            .px(16.0)
            .py(14.0)
            .gap(8.0)
            .child(
                col()
                    .gap(2.0)
                    .w_full()
                    .min_w(0.0)
                    .child(
                        text("Always bypassed")
                            .font(k.ty.ui_medium)
                            .color(k.c.text_base),
                    )
                    .child(
                        text("Loopback and Tailscale connections always bypass the proxy so the bridge and Radar server stay direct")
                            .font(k.ty.small)
                            .color(k.c.text_faint)
                            .wrap(),
                    ),
            )
            .child(
                col()
                    .w_full()
                    .min_w(0.0)
                    .px(10.0)
                    .py(6.0)
                    .radius(k.radius.md)
                    .fill(k.c.layer_02)
                    .border(0.5, k.c.border_muted)
                    .child(
                        text("127.0.0.1 · ::1 · localhost · 100.64.0.0/10 · fd7a:115c:a1e0::/48")
                            .font(k.ty.caption().mono())
                            .color(k.c.text_muted)
                            .w_full()
                            .min_w(0.0)
                            .wrap()
                            .key("proxy-bypass-summary"),
                    ),
            ),
    );

    let mut card = col()
        .key("proxy-settings-card-body")
        .w_full()
        .min_w(0.0)
        .radius(k.radius.lg)
        .fill(k.c.bg_base)
        .border(0.5, k.c.border_muted);
    let len = card_rows.len();
    for (idx, item) in card_rows.into_iter().enumerate() {
        card = card.child(item);
        if idx + 1 < len {
            card = card.child(
                Divider::horizontal()
                    .build(k)
                    .key(format!("proxy-div-{idx}")),
            );
        }
    }

    col()
        .key("proxy-settings-card")
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .pt(8.0)
        .child(section_header("Proxy", None, k).key("proxy-section-header"))
        .child(card)
}

fn format_opt_rel_time(ts: Option<chrono::DateTime<chrono::Utc>>, now_ms: i64) -> String {
    ts.map(|dt| format_relative_time(dt, now_ms).0)
        .unwrap_or_else(|| "Never".to_string())
}

fn scope_pill(
    key: String,
    label: &'static str,
    dot_color: Option<rune::Color>,
    active: bool,
    k: &Kit,
    on_press: impl Fn(&mut AppState) + 'static,
) -> El {
    let mut r = row()
        .key(key)
        .role("tab")
        .label(label)
        .h(28.0)
        .px(11.0)
        .gap(6.0)
        .center_y()
        .radius(14.0)
        .border(
            0.5,
            if active {
                k.c.border_strong
            } else {
                k.c.border_muted
            },
        )
        .cursor(rune::Cursor::Pointer)
        .on_press(on_press);
    if let Some(dc) = dot_color {
        r = r.child(status_dot(dc, 6.0));
    }
    r = r.child(
        text(label)
            .font(if active {
                k.ty.small_medium
            } else {
                k.ty.small
            })
            .color(if active {
                k.c.text_base
            } else {
                k.c.text_muted
            })
            .single_line(),
    );
    k.hover_surface(
        r,
        if active { k.c.layer_03 } else { k.c.bg_base },
        k.c.hover,
        false,
        true,
    )
}

fn platforms_pane(s: &AppState, k: &Kit, now_ms: i64) -> El {
    let mut pills = row().gap(6.0).center_y().flex_wrap().child(scope_pill(
        "platforms-scope-all".into(),
        "All platforms",
        None,
        s.settings_platform_scope.is_none(),
        k,
        |st: &mut AppState| st.settings_platform_scope = None,
    ));
    for plat in Platform::ALL {
        let st_health = s.platform_effective_health(plat);
        let dot_c = health_dot_color(st_health, k);
        pills = pills.child(scope_pill(
            format!("platforms-scope-{}", plat.as_str()),
            plat.display_name(),
            Some(dot_c),
            s.settings_platform_scope == Some(plat),
            k,
            move |st: &mut AppState| st.settings_platform_scope = Some(plat),
        ));
    }

    let scope_bar = row()
        .key("platforms-scope-bar")
        .w_full()
        .min_w(0.0)
        .gap(10.0)
        .center_y()
        .flex_wrap()
        .child(
            text("Scope")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .single_line(),
        )
        .child(pills);

    let Some(plat) = s.settings_platform_scope else {
        let rows: Vec<El> = Platform::ALL
            .into_iter()
            .map(|plat| {
                let enabled = s.is_platform_enabled(plat);
                let alerts_muted = s.is_platform_alerts_muted(plat);
                let source_mode = s.platform_listing_source(plat);
                let (health, local_on) = s.platform_health_record(plat);
                let status = s.platform_effective_health(plat);
                let (code, _) =
                    format_source_line(s, plat, enabled, local_on, health, status, now_ms);
                let active_gap = if enabled {
                    health.and_then(|h| h.unacknowledged_coverage_warning())
                } else {
                    None
                };
                let show_status_badge = active_gap.is_none()
                    && (status == HealthStatus::Backoff || status == HealthStatus::Warning);
                let mut parts = Vec::new();
                if !show_status_badge {
                    parts.push(code.clone());
                }
                parts.push(if alerts_muted {
                    "Alerts muted".to_string()
                } else {
                    "Alerts on".to_string()
                });
                if plat.supports_rss() {
                    let rss_label = match source_mode {
                        ListingSourceMode::HtmlOnly => "HTML",
                        ListingSourceMode::RssFallback => "Fallback",
                        ListingSourceMode::RssPrimary => "RSS",
                    };
                    parts.push(format!("Source: {rss_label}"));
                }
                if local_on {
                    parts.push("Local IP".to_string());
                }
                if plat.supports_auto_submit() && s.is_platform_auto_submit_enabled(plat) {
                    parts.push("Auto-submit".to_string());
                }
                let mut title_row = row()
                    .gap(8.0)
                    .center_y()
                    .child(platform_status_indicator(status, k, 7.0).key(
                        if status == HealthStatus::Disabled {
                            format!("status-ring-{}", plat.as_str())
                        } else {
                            format!("status-dot-{}", plat.as_str())
                        },
                    ))
                    .child(
                        text(plat.display_name())
                            .font(k.ty.ui_medium)
                            .color(if enabled {
                                k.c.text_base
                            } else {
                                k.c.text_muted
                            })
                            .single_line(),
                    );
                if let Some(gap) = active_gap {
                    title_row = title_row.child(
                        Badge::new(gap.kind.display_label())
                            .variant(BadgeVariant::Warning)
                            .build(k)
                            .key(format!("src-gap-badge-{}", plat.as_str())),
                    );
                } else if show_status_badge {
                    title_row = title_row.child(
                        Badge::new(code)
                            .variant(BadgeVariant::Warning)
                            .build(k)
                            .key(format!("plat-status-badge-{}", plat.as_str())),
                    );
                }
                row()
                    .key(format!("health-row-{}", plat.as_str()))
                    .w_full()
                    .min_w(0.0)
                    .px(16.0)
                    .py(13.0)
                    .gap(16.0)
                    .center_y()
                    .child(
                        col().gap(2.0).grow(1.0).min_w(0.0).child(title_row).child(
                            text(parts.join(" · "))
                                .font(k.ty.small)
                                .color(k.c.text_faint)
                                .truncate(),
                        ),
                    )
                    .child(
                        Button::new("Open")
                            .variant(ButtonVariant::Neutral)
                            .control_size(ControlSize::Small)
                            .on_press(move |st: &mut AppState| {
                                st.settings_platform_scope = Some(plat);
                            })
                            .build(k)
                            .key(format!("plat-open-{}", plat.as_str())),
                    )
            })
            .collect();

        let copy_report_btn = Button::new("Copy health report")
            .variant(ButtonVariant::Neutral)
            .control_size(ControlSize::Small)
            .on_press(|st: &mut AppState| st.copy_health_report())
            .build(k)
            .key("sources-copy-health-report");

        return col().w_full().min_w(0.0).gap(16.0).child(scope_bar).child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .child(section_header("Marketplaces", Some(copy_report_btn), k))
                .child(group_card(k, rows)),
        );
    };

    // Single-platform scoped view
    let platform_enabled = s.is_platform_enabled(plat);
    let alerts_muted = s.is_platform_alerts_muted(plat);
    let source_mode = s.platform_listing_source(plat);
    let (health, local_on) = s.platform_health_record(plat);
    let status = s.platform_effective_health(plat);
    let (code, detail) =
        format_source_line(s, plat, platform_enabled, local_on, health, status, now_ms);
    let last_check = format_opt_rel_time(health.and_then(|h| h.last_check_at), now_ms);
    let last_new_job = format_opt_rel_time(health.and_then(|h| h.last_new_job_at), now_ms);
    let timing_line = format!("{detail} · Last check {last_check} · Last new job {last_new_job}");
    let active_gap = if platform_enabled {
        health.and_then(|h| h.unacknowledged_coverage_warning())
    } else {
        None
    };

    let enabled_toggle_key = match plat {
        Platform::Mostaql => "src-enabled-mostaql",
        Platform::Khamsat => "src-enabled-khamsat",
        Platform::Nafezly => "src-enabled-nafezly",
        Platform::Kafiil => "src-enabled-kafiil",
    };
    let local_toggle_key = match plat {
        Platform::Mostaql => "fb-mostaql",
        Platform::Khamsat => "fb-khamsat",
        Platform::Nafezly => "fb-nafezly",
        Platform::Kafiil => "fb-kafiil",
    };
    let alerts_toggle_key = match plat {
        Platform::Mostaql => "src-alerts-mostaql",
        Platform::Khamsat => "src-alerts-khamsat",
        Platform::Nafezly => "src-alerts-nafezly",
        Platform::Kafiil => "src-alerts-kafiil",
    };

    let health_badge_variant = match status {
        HealthStatus::Healthy => BadgeVariant::Success,
        HealthStatus::Backoff | HealthStatus::Warning => BadgeVariant::Warning,
        _ => BadgeVariant::Subtle,
    };

    let mut disc_rows = vec![
        setting_row(
            "Enabled",
            Some("Look for new jobs on this site"),
            Switch::new(platform_enabled)
                .key(enabled_toggle_key)
                .label(format!("{} enabled", plat.display_name()))
                .hide_label()
                .on_toggle(move |st: &mut AppState| st.toggle_platform_enabled(plat))
                .build(k),
            k,
        ),
        setting_row(
            "Health",
            Some(&timing_line),
            Badge::new(code)
                .variant(health_badge_variant)
                .build(k)
                .key(format!("plat-health-badge-{}", plat.as_str())),
            k,
        )
        .key(format!("health-row-{}", plat.as_str())),
    ];

    if let Some(gap) = active_gap {
        disc_rows.push(
            setting_row(
                gap.kind.display_label(),
                Some(&gap.message),
                Button::new("Dismiss")
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .on_press(move |st: &mut AppState| st.dismiss_coverage_warning(plat))
                    .build(k)
                    .key(format!("src-dismiss-gap-{}", plat.as_str())),
                k,
            )
            .key(format!("src-gap-row-{}", plat.as_str())),
        );
    }

    if plat.supports_rss() {
        let seg_pill_k = pill_kit(k, 26.0, 12.0);
        let seg_key = format!("src-source-seg-{}", plat.as_str());
        let key_html = format!("src-source-{}-html", plat.as_str());
        let key_fallback = format!("src-source-{}-fallback", plat.as_str());
        let key_rss = format!("src-source-{}-rss", plat.as_str());
        let source_seg =
            SegmentedControl::new(&["HTML", "Fallback", "RSS"], Some(source_mode.index()))
                .key(seg_key)
                .label(format!("{} listing source", plat.display_name()))
                .segment_key(0, key_html)
                .segment_key(1, key_fallback)
                .segment_key(2, key_rss)
                .fit()
                .on_pick(move |st: &mut AppState, i: usize, _: &mut Tx| {
                    st.set_platform_listing_source(plat, ListingSourceMode::from_index(i));
                })
                .build(seg_pill_k);
        disc_rows.push(
            setting_row(
                "Listing source",
                Some("Use public RSS if normal pages get blocked"),
                source_seg,
                k,
            )
            .key(format!("src-source-row-{}", plat.as_str())),
        );
    }

    disc_rows.push(setting_row(
        "Local IP fallback",
        Some("Check this site from your own computer instead of the remote server"),
        Switch::new(local_on)
            .key(local_toggle_key)
            .label(format!("{} local IP fallback", plat.display_name()))
            .hide_label()
            .disabled(!platform_enabled)
            .on_toggle(move |st: &mut AppState| st.toggle_local_scraper(plat))
            .build(k),
        k,
    ));
    disc_rows.push(setting_row(
        "Desktop alerts",
        Some("Show OS popups for new jobs on this site"),
        Switch::new(!alerts_muted)
            .key(alerts_toggle_key)
            .label(format!("{} desktop alerts", plat.display_name()))
            .hide_label()
            .disabled(!platform_enabled)
            .on_toggle(move |st: &mut AppState| st.toggle_platform_alerts_muted(plat))
            .build(k),
        k,
    ));

    // Automation and quota
    let auto_supported = plat.supports_auto_submit();
    let auto_submit_on = auto_supported && s.is_platform_auto_submit_enabled(plat);
    let auto_apply_on = auto_supported && s.is_platform_auto_apply_on_arrival_enabled(plat);
    let auto_submit_desc = if auto_supported {
        "Allow submit on Apply click when every check passes"
    } else {
        "Unavailable until live Khamsat form checks are finished (#48)"
    };
    let auto_apply_desc = if auto_supported {
        "Run matching new jobs when they arrive"
    } else {
        "Unavailable until live Khamsat form checks are finished (#48)"
    };

    let mut auto_rows = vec![
        setting_row(
            "Auto-submit",
            Some(auto_submit_desc),
            Switch::new(auto_submit_on)
                .key(format!("auto-submit-plat-{}", plat.as_str()))
                .label(format!("Enable auto-submit for {}", plat.display_name()))
                .hide_label()
                .disabled(!auto_supported || !platform_enabled)
                .on_toggle(move |st: &mut AppState| st.toggle_platform_auto_submit_enabled(plat))
                .build(k),
            k,
        ),
        setting_row(
            "Auto-apply on arrival",
            Some(auto_apply_desc),
            Switch::new(auto_apply_on)
                .key(format!("auto-apply-plat-{}", plat.as_str()))
                .label(format!(
                    "Enable auto-apply on arrival for {}",
                    plat.display_name()
                ))
                .hide_label()
                .disabled(!auto_supported || !platform_enabled)
                .on_toggle(move |st: &mut AppState| {
                    st.toggle_platform_auto_apply_on_arrival_enabled(plat)
                })
                .build(k),
            k,
        ),
    ];

    let now_utc = DateTime::from_timestamp_millis(now_ms).unwrap_or_else(Utc::now);
    let is_stale_for = |st: Option<&radar_core::ProposalSyncState>| {
        if s.apply_policy.quota_stale_hours == 0 {
            return false;
        }
        match st.and_then(|st| st.quota_fetched_at.or(st.last_synced_at)) {
            None => true,
            Some(ts) => (now_utc - ts).num_hours() > i64::from(s.apply_policy.quota_stale_hours),
        }
    };

    match plat {
        Platform::Mostaql => {
            let (used_30d, _) =
                rolling_30d_bid_usage(&s.sent_applications, Platform::Mostaql, now_utc);
            let st_sync = s.proposal_sync_states.get(&Platform::Mostaql);
            let is_stale = is_stale_for(st_sync);
            let readout = match (
                st_sync.and_then(|st| st.available_bids),
                st_sync.and_then(|st| st.active_projects_count),
            ) {
                (Some(avail), Some(active)) => {
                    format!("{avail} bids left · {active} active · {used_30d} used in 30 days")
                }
                (Some(avail), None) => {
                    format!("{avail} bids left · active not set · {used_30d} used in 30 days")
                }
                _ => format!("Not synced yet · {used_30d} used in 30 days"),
            };
            auto_rows.push(setting_row(
                "Bid quota",
                Some(&readout),
                Badge::new(if is_stale {
                    "Out of date"
                } else {
                    "Up to date"
                })
                .variant(if is_stale {
                    BadgeVariant::Warning
                } else {
                    BadgeVariant::Success
                })
                .build(k)
                .key("quota-staleness-badge"),
                k,
            ));
            auto_rows.push(setting_row(
                "Available bids override",
                Some("Replace the synced Mostaql bid count manually"),
                TextInput::new(&s.quota_available_bids_input)
                    .label("Available bids override")
                    .placeholder("Not set")
                    .width(Some(88.0))
                    .on_edit(|st: &mut AppState| &mut st.quota_available_bids_input)
                    .build(k)
                    .key("quota-available-bids-input"),
                k,
            ));
            auto_rows.push(setting_row(
                "Active projects override",
                Some("Replace the synced Mostaql active project count manually"),
                TextInput::new(&s.quota_active_projects_input)
                    .label("Active projects override")
                    .placeholder("Not set")
                    .width(Some(88.0))
                    .on_edit(|st: &mut AppState| &mut st.quota_active_projects_input)
                    .build(k)
                    .key("quota-active-projects-input"),
                k,
            ));
        }
        Platform::Khamsat => {
            auto_rows.push(setting_row(
                "Bid quota",
                Some("Khamsat does not track bid counts"),
                Badge::new("None").variant(BadgeVariant::Subtle).build(k),
                k,
            ));
            auto_rows.push(setting_row(
                "Category allowlist",
                Some("Only match these Khamsat categories (blank allows all)"),
                TextInput::new(&s.fp_khamsat_cats_input)
                    .label("Khamsat category allowlist")
                    .placeholder("برمجة وتطوير")
                    .width(Some(220.0))
                    .on_edit(|st: &mut AppState| &mut st.fp_khamsat_cats_input)
                    .on_change(|st: &mut AppState, _| st.save_scoring_policy_instant(false))
                    .on_submit(|st: &mut AppState, _| st.save_scoring_policy_instant(true))
                    .build(k)
                    .key("fp-khamsat-cats-input"),
                k,
            ));
        }
        Platform::Nafezly => {
            let st_sync = s.proposal_sync_states.get(&Platform::Nafezly);
            let underway = st_sync.and_then(|st| st.active_projects_count);
            let is_stale = s.apply_policy.quota_stale_hours > 0
                && (underway.is_none() || is_stale_for(st_sync));
            let readout = match underway {
                Some(n) => format!("{n} active projects underway"),
                None => "Not synced yet".to_string(),
            };
            auto_rows.push(
                setting_row(
                    "Bid quota",
                    Some(&readout),
                    Badge::new(if is_stale {
                        "Out of date"
                    } else {
                        "Up to date"
                    })
                    .variant(if is_stale {
                        BadgeVariant::Warning
                    } else {
                        BadgeVariant::Success
                    })
                    .build(k)
                    .key("nafezly-quota-badge"),
                    k,
                )
                .key("settings-nafezly-quota-row"),
            );
        }
        Platform::Kafiil => {
            let st_sync = s.proposal_sync_states.get(&Platform::Kafiil);
            let has_quota = st_sync.is_some_and(|st| {
                st.available_bids.is_some()
                    || st.max_bids_limit.is_some()
                    || st.total_bids_count.is_some()
                    || st.waiting_bids_count.is_some()
                    || st.active_projects_count.is_some()
            });
            let is_stale =
                s.apply_policy.quota_stale_hours > 0 && (!has_quota || is_stale_for(st_sync));
            let readout = if let Some(st) = st_sync.filter(|_| has_quota) {
                let mut parts = Vec::new();
                match (st.available_bids, st.max_bids_limit) {
                    (Some(avail), Some(cap)) => parts.push(format!("{avail} of {cap} bids left")),
                    (Some(avail), None) => parts.push(format!("{avail} bids left")),
                    (None, Some(cap)) => parts.push(format!("Max cap: {cap}")),
                    (None, None) => {}
                }
                if let Some(total) = st.total_bids_count {
                    parts.push(format!("{total} total"));
                }
                if let Some(waiting) = st.waiting_bids_count {
                    parts.push(format!("{waiting} waiting"));
                }
                if let Some(accepted) = st.active_projects_count {
                    parts.push(format!("{accepted} accepted"));
                }
                parts.join(" · ")
            } else {
                "Not synced yet".to_string()
            };
            auto_rows.push(
                setting_row(
                    "Bid quota",
                    Some(&readout),
                    Badge::new(if is_stale {
                        "Out of date"
                    } else {
                        "Up to date"
                    })
                    .variant(if is_stale {
                        BadgeVariant::Warning
                    } else {
                        BadgeVariant::Success
                    })
                    .build(k)
                    .key("kafiil-quota-badge"),
                    k,
                )
                .key("settings-kafiil-quota-row"),
            );
        }
    }

    let disc_title = match plat {
        Platform::Mostaql => "Mostaql discovery and alerts",
        Platform::Khamsat => "Khamsat discovery and alerts",
        Platform::Nafezly => "Nafezly discovery and alerts",
        Platform::Kafiil => "Kafiil discovery and alerts",
    };
    let auto_title = match plat {
        Platform::Mostaql => "Mostaql automation and quota",
        Platform::Khamsat => "Khamsat automation and quota",
        Platform::Nafezly => "Nafezly automation and quota",
        Platform::Kafiil => "Kafiil automation and quota",
    };
    let auto_action = (plat == Platform::Mostaql).then(|| {
        Button::new("Save override")
            .variant(ButtonVariant::Neutral)
            .control_size(ControlSize::Small)
            .on_press(|st: &mut AppState| st.save_manual_quota_override())
            .build(k)
            .key("quota-manual-save-btn")
    });

    col()
        .w_full()
        .min_w(0.0)
        .gap(18.0)
        .child(scope_bar)
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .child(section_header(disc_title, None, k))
                .child(group_card(k, disc_rows)),
        )
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .child(section_header(auto_title, auto_action, k))
                .child(group_card(k, auto_rows)),
        )
        .child(crate::ui::settings_advanced::platform_advanced_section(
            s, plat, k,
        ))
}

fn maintenance_pane(s: &AppState, k: &Kit) -> El {
    let pill_k = pill_kit(k, 26.0, 12.0);
    let storage_ok = s.secret_store_ready;
    let local_card = group_card(
        k,
        vec![setting_row(
            "Database and OS keyring",
            Some(if storage_ok {
                "Local database is healthy and OS password storage is ready"
            } else {
                "Local database is healthy; OS password storage is unavailable"
            }),
            Badge::new(if storage_ok {
                "Healthy"
            } else {
                "Keyring unavailable"
            })
            .variant(if storage_ok {
                BadgeVariant::Success
            } else {
                BadgeVariant::Warning
            })
            .build(k)
            .key("storage-health-badge"),
            k,
        )],
    );

    let desktop_backup_btn = Button::new(if s.desktop_backup_in_flight {
        "Exporting…"
    } else {
        "Export"
    })
    .variant(ButtonVariant::Neutral)
    .control_size(ControlSize::Regular)
    .disabled(s.desktop_backup_in_flight)
    .on_press(|st: &mut AppState| st.request_export_desktop_backup())
    .build(k)
    .key("storage-export-desktop-backup-btn");

    let restore_backup_btn = Button::new(if s.restore_in_flight {
        "Restoring…"
    } else {
        "Restore…"
    })
    .variant(ButtonVariant::Neutral)
    .control_size(ControlSize::Regular)
    .disabled(s.restore_in_flight)
    .on_press(|st: &mut AppState| st.request_restore_backup())
    .build(k)
    .key("storage-restore-backup-btn");

    let auto_backup_switch = Switch::new(s.auto_backup_enabled)
        .key("storage-auto-backup-switch")
        .label("Automatic backups")
        .hide_label()
        .on_toggle(|st: &mut AppState| st.set_auto_backup_enabled(!st.auto_backup_enabled))
        .build(k);

    let backup_cadence_seg =
        SegmentedControl::new(&["Daily", "Weekly"], Some(s.backup_cadence.index()))
            .key("storage-backup-cadence-seg")
            .label("Backup schedule")
            .segment_key(0, "backup-cadence-daily")
            .segment_key(1, "backup-cadence-weekly")
            .fit()
            .on_pick(|st: &mut AppState, i: usize, _: &mut Tx| {
                st.set_backup_cadence(BackupCadence::from_index(i));
            })
            .build(pill_k);

    let last_backup_label = match s.last_auto_backup_at {
        Some(ts) => ts.format("%Y-%m-%d %H:%M UTC").to_string(),
        None => "Never".to_string(),
    };
    let last_backup_desc = format!("Last automatic backup: {last_backup_label}");
    let run_backup_btn = Button::new(if s.auto_backup_in_flight {
        "Backing up…"
    } else {
        "Back up now"
    })
    .variant(ButtonVariant::Neutral)
    .control_size(ControlSize::Small)
    .disabled(s.auto_backup_in_flight)
    .on_press(|st: &mut AppState| st.request_run_auto_backup_now())
    .build(k)
    .key("storage-auto-backup-now-btn");

    let retention_count_controls = row()
        .gap(6.0)
        .center_y()
        .child(
            TextInput::new(&s.backup_retention_input)
                .label("Keep newest backups")
                .placeholder("7")
                .width(Some(64.0))
                .invalid(s.backup_retention_error.is_some())
                .on_edit(|st: &mut AppState| &mut st.backup_retention_input)
                .on_change(|st: &mut AppState, _| st.backup_retention_error = None)
                .on_submit(|st: &mut AppState, _| st.save_backup_retention_input())
                .build(k)
                .key("storage-backup-retention-input"),
        )
        .child(text("copies").font(k.ty.small).color(k.c.text_faint))
        .child(
            Button::new("Save")
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Regular)
                .on_press(|st: &mut AppState| st.save_backup_retention_input())
                .build(k)
                .key("storage-backup-retention-save-btn"),
        );

    let has_custom_backup_dir = !s.backup_dir.trim().is_empty();
    let backup_dir_controls = row()
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .center_y()
        .child(
            text(s.effective_backup_dir_display.clone())
                .font(k.ty.caption().mono())
                .color(k.c.text_muted)
                .grow(1.0)
                .min_w(0.0)
                .wrap()
                .key("storage-backup-dir-label"),
        )
        .child(
            Button::new("Choose folder…")
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Small)
                .on_press(|st: &mut AppState| st.request_choose_backup_dir())
                .build(k)
                .key("storage-backup-dir-browse-btn"),
        )
        .child(
            Button::new("Reset")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .disabled(!has_custom_backup_dir)
                .on_press(|st: &mut AppState| st.reset_backup_dir())
                .build(k)
                .key("storage-backup-dir-reset-btn"),
        );

    let backups_card = group_card(
        k,
        vec![
            setting_row(
                "Automatic backups",
                Some("Save verified local database copies on schedule (not encrypted)"),
                auto_backup_switch,
                k,
            ),
            setting_row(
                "Backup schedule",
                Some("How often automatic copies run while Radar is open"),
                backup_cadence_seg,
                k,
            ),
            setting_row(
                "Backups to keep",
                Some(
                    s.backup_retention_error
                        .as_deref()
                        .unwrap_or("Keep the newest copies and remove older ones (1 to 100)"),
                ),
                retention_count_controls,
                k,
            ),
            stacked_setting_row(
                "Backup folder",
                Some(
                    "Defaults to backups/ next to your database (not included in settings export)",
                ),
                backup_dir_controls,
                k,
            ),
            setting_row("Run backup now", Some(&last_backup_desc), run_backup_btn, k),
            setting_row(
                "Export backup",
                Some("Save a copy of the database to a file"),
                desktop_backup_btn,
                k,
            ),
            setting_row(
                "Restore backup",
                Some("Replace local data from a checked backup file"),
                restore_backup_btn,
                k,
            ),
        ],
    );

    let server_backup_enabled = s.monitoring_mode == MonitoringMode::Radar;
    let server_backup_desc = if server_backup_enabled {
        "Save a copy from the remote server (not encrypted)"
    } else {
        "Available only in Remote mode"
    };
    let server_backup_btn = Button::new(if s.server_backup_in_flight {
        "Exporting…"
    } else {
        "Export"
    })
    .variant(ButtonVariant::Neutral)
    .control_size(ControlSize::Regular)
    .disabled(!server_backup_enabled || s.server_backup_in_flight)
    .on_press(|st: &mut AppState| st.request_export_server_backup())
    .build(k)
    .key("storage-export-server-backup-btn");

    let selected_idx = HISTORY_CLEANUP_PRESETS
        .iter()
        .position(|d| *d == s.cleanup_cutoff_days);
    let cutoff_seg = SegmentedControl::new(&["30d", "60d", "90d", "180d"], selected_idx)
        .key("storage-cleanup-cutoff-seg")
        .label("Cleanup window")
        .segment_key(0, "cleanup-preset-30")
        .segment_key(1, "cleanup-preset-60")
        .segment_key(2, "cleanup-preset-90")
        .segment_key(3, "cleanup-preset-180")
        .fit()
        .on_pick(|st: &mut AppState, i: usize, _: &mut Tx| {
            if let Some(days) = HISTORY_CLEANUP_PRESETS.get(i).copied() {
                st.set_cleanup_cutoff_days(days);
            }
        })
        .build(pill_k);

    let custom_cutoff_controls = row()
        .gap(6.0)
        .center_y()
        .child(
            TextInput::new(&s.cleanup_cutoff_input)
                .label("Custom cleanup cutoff days")
                .placeholder("90")
                .width(Some(64.0))
                .invalid(s.cleanup_cutoff_error.is_some())
                .on_edit(|st: &mut AppState| &mut st.cleanup_cutoff_input)
                .on_change(|st: &mut AppState, _| st.cleanup_cutoff_error = None)
                .on_submit(|st: &mut AppState, _| st.save_cleanup_cutoff_input())
                .build(k)
                .key("storage-cleanup-cutoff-input"),
        )
        .child(text("days").font(k.ty.small).color(k.c.text_faint))
        .child(
            Button::new("Save")
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Regular)
                .on_press(|st: &mut AppState| st.save_cleanup_cutoff_input())
                .build(k)
                .key("storage-cleanup-cutoff-save-btn"),
        );

    let auto_prune_seg = SegmentedControl::new(
        &["Off", "Daily", "Weekly"],
        Some(s.history_auto_prune_schedule.index()),
    )
    .key("storage-auto-prune-seg")
    .label("Automatic history cleanup")
    .segment_key(0, "auto-prune-off")
    .segment_key(1, "auto-prune-daily")
    .segment_key(2, "auto-prune-weekly")
    .fit()
    .on_pick(|st: &mut AppState, i: usize, _: &mut Tx| {
        st.set_history_auto_prune_schedule(HistoryAutoPruneSchedule::from_index(i));
    })
    .build(pill_k);

    let retention_desc = s.tracked_event_retention_error.clone().unwrap_or_else(|| {
        if s.monitoring_mode == MonitoringMode::Radar
            && let Some(snap) = &s.server_health
        {
            format!(
                "Remove tracked change events older than this (default 90 days · server: {} days)",
                snap.config.tracked_event_retention_days
            )
        } else {
            "Remove tracked change events older than this (default 90 days)".to_string()
        }
    });
    let retention_controls = row()
        .gap(6.0)
        .center_y()
        .child(
            TextInput::new(&s.tracked_event_retention_input)
                .label("Tracked event retention days")
                .placeholder("90")
                .width(Some(72.0))
                .invalid(s.tracked_event_retention_error.is_some())
                .on_edit(|st: &mut AppState| &mut st.tracked_event_retention_input)
                .on_change(|st: &mut AppState, _| st.tracked_event_retention_error = None)
                .on_submit(|st: &mut AppState, _| st.save_tracked_event_retention_input())
                .build(k)
                .key("storage-tracked-retention-input"),
        )
        .child(text("days").font(k.ty.small).color(k.c.text_faint))
        .child(
            Button::new("Save")
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Regular)
                .on_press(|st: &mut AppState| st.save_tracked_event_retention_input())
                .build(k)
                .key("storage-tracked-retention-save-btn"),
        );

    let cleanup_btn = Button::new("Clean up")
        .icon(&ic::TRASH)
        .variant(ButtonVariant::Danger)
        .control_size(ControlSize::Regular)
        .on_press(|st: &mut AppState| st.open_cleanup_history_dialog())
        .build(k)
        .key("storage-cleanup-history-btn");

    let cleanup_desc = format!(
        "Removes jobs older than {} days while keeping bookmarked, applied, tracked, proposal-linked, noted, and active-draft jobs",
        s.cleanup_cutoff_days,
    );

    let data_card = group_card(
        k,
        vec![
            setting_row(
                "Export settings",
                Some("Save settings as JSON without keys or server URLs"),
                Button::new("Export")
                    .variant(ButtonVariant::Neutral)
                    .control_size(ControlSize::Regular)
                    .on_press(|st: &mut AppState| st.request_export_settings())
                    .build(k)
                    .key("storage-export-settings-btn"),
                k,
            ),
            setting_row(
                "Import settings",
                Some("Load settings from a JSON file (resets proposal sync cursors)"),
                Button::new("Import")
                    .variant(ButtonVariant::Neutral)
                    .control_size(ControlSize::Regular)
                    .on_press(|st: &mut AppState| st.request_import_settings())
                    .build(k)
                    .key("storage-import-settings-btn"),
                k,
            ),
            setting_row(
                "Server backup",
                Some(server_backup_desc),
                server_backup_btn,
                k,
            ),
            setting_row(
                "Cleanup cutoff",
                Some("Remove old local jobs scraped before this age"),
                cutoff_seg,
                k,
            ),
            setting_row(
                "Custom cutoff",
                Some(
                    s.cleanup_cutoff_error
                        .as_deref()
                        .unwrap_or("Set any age between 1 and 3650 days"),
                ),
                custom_cutoff_controls,
                k,
            ),
            setting_row(
                "Automatic cleanup",
                Some("Run safe history cleanup on a schedule using the cutoff above"),
                auto_prune_seg,
                k,
            ),
            setting_row(
                "Tracked event retention",
                Some(retention_desc.as_str()),
                retention_controls,
                k,
            ),
            setting_row(
                "Clean up old history",
                Some(cleanup_desc.as_str()),
                cleanup_btn,
                k,
            ),
        ],
    );

    col()
        .w_full()
        .min_w(0.0)
        .gap(18.0)
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .child(section_header("Storage", None, k))
                .child(local_card),
        )
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .child(section_header("Backups", None, k))
                .child(backups_card),
        )
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .child(section_header("Data", None, k))
                .child(data_card),
        )
}

/// Confirmation dialog shown after a backup file passes read-only integrity/schema validation (#84).
pub fn build_restore_backup_dialog(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    let Some(ref info) = s.pending_restore_backup else {
        return;
    };
    let name = info
        .path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| info.path.display().to_string());
    let body = col()
        .key("restore-backup-dialog-body")
        .w_full()
        .gap(10.0)
        .child(
            text(format!(
                "Verified backup \"{name}\" ({} · schema v{} · {} tables) is ready to restore.",
                crate::ui::recovery::format_bytes(info.size_bytes),
                info.user_version,
                info.table_count
            ))
            .font(k.ty.ui)
            .color(k.c.text_base)
            .w_full()
            .wrap(),
        )
        .child(
            text("Radar will save a safety copy of your current database, remove temporary database files, swap the verified backup into place, run updates, reset sync cursors, and reload the UI without restarting.")
                .font(k.ty.small)
                .color(k.c.text_muted)
                .w_full()
                .wrap(),
        );
    let footer = row()
        .w_full()
        .gap(8.0)
        .child(spacer())
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Neutral)
                .on_press(|st: &mut AppState| st.cancel_restore_backup())
                .build(k)
                .key("restore-backup-cancel"),
        )
        .child(
            Button::new("Restore backup")
                .variant(ButtonVariant::Danger)
                .disabled(s.restore_in_flight)
                .on_press(|st: &mut AppState| st.confirm_restore_backup_now())
                .build(k)
                .key("restore-backup-confirm"),
        );

    Dialog::alert("restore-backup-dialog", "Restore desktop backup?")
        .open(true)
        .width(480.0)
        .fit()
        .body_padded(true)
        .on_close(|st: &mut AppState| st.cancel_restore_backup())
        .child(body)
        .footer(footer)
        .build(k, layer);
}

/// Confirmation dialog showing dry-run Merge vs Replace counts before importing settings JSON (#28).
pub fn build_import_settings_dialog(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    let Some((_, ref preview)) = s.pending_settings_import else {
        return;
    };
    let pill_k = pill_kit(k, 28.0, 14.0);
    let mode_idx = match s.import_settings_mode {
        SettingsImportMode::Merge => 0,
        SettingsImportMode::Replace => 1,
    };
    let mode_seg = SegmentedControl::new(&["Merge", "Replace"], Some(mode_idx))
        .key("import-settings-mode-seg")
        .label("Import mode")
        .segment_key(0, "import-mode-merge")
        .segment_key(1, "import-mode-replace")
        .fit()
        .on_pick(|st: &mut AppState, i: usize, _: &mut Tx| {
            st.import_settings_mode = if i == 1 {
                SettingsImportMode::Replace
            } else {
                SettingsImportMode::Merge
            };
        })
        .build(pill_k);

    let (added, replaced, removed) = preview.counts_for_mode(s.import_settings_mode);
    let summary_text = match s.import_settings_mode {
        SettingsImportMode::Merge => format!(
            "Merge matches profiles by ID ({added} added, {replaced} replaced) and personas by ID ({} added, {} replaced; local default preserved).",
            preview.persona_merge_added_count, preview.persona_merge_replaced_count
        ),
        SettingsImportMode::Replace => format!(
            "Replace clears unmatched items: {added} profiles imported ({removed} removed) and {} personas imported ({} removed).",
            preview.persona_replace_added_count, preview.persona_replace_removed_count
        ),
    };
    let merge_blocked =
        s.import_settings_mode == SettingsImportMode::Merge && preview.persona_merge_exceeds_limit;

    let mut body = col()
        .key("import-settings-dialog-body")
        .w_full()
        .gap(12.0)
        .child(
            text(format!(
                "Schema v{} · Exported {} · {} profiles · {} personas",
                preview.schema_version,
                preview.exported_at.format("%Y-%m-%d %H:%M UTC"),
                preview.incoming_profile_count,
                preview.incoming_persona_count
            ))
            .font(k.ty.small)
            .color(k.c.text_faint)
            .wrap(),
        )
        .child(
            row()
                .w_full()
                .center_y()
                .child(text("Import mode").font(k.ty.ui_medium).color(k.c.text_base))
                .child(spacer())
                .child(mode_seg),
        )
        .child(
            text(summary_text)
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .w_full()
                .wrap(),
        )
        .child(
            text("Preferences and alert rules will be updated. Secrets and server URLs remain untouched, and proposal sync cursors will be reset.")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .w_full()
                .wrap(),
        );
    if merge_blocked {
        body = body.child(
            text("Merging these personas would exceed the 10-persona cap. Choose Replace mode instead.")
                .font(k.ty.small)
                .color(k.c.text_muted)
                .w_full()
                .wrap()
                .key("import-settings-persona-limit-note"),
        );
    }

    let footer = row()
        .w_full()
        .gap(8.0)
        .child(spacer())
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Neutral)
                .on_press(|st: &mut AppState| st.cancel_import_settings())
                .build(k)
                .key("import-settings-cancel"),
        )
        .child(
            Button::new(if s.import_settings_mode == SettingsImportMode::Replace {
                "Replace and import"
            } else {
                "Import settings"
            })
            .variant(if s.import_settings_mode == SettingsImportMode::Replace {
                ButtonVariant::Danger
            } else {
                ButtonVariant::Contrast
            })
            .disabled(merge_blocked)
            .on_press(|st: &mut AppState| st.confirm_import_settings_now())
            .build(k)
            .key("import-settings-confirm"),
        );

    Dialog::alert("import-settings-dialog", "Import settings?")
        .open(true)
        .width(480.0)
        .fit()
        .body_padded(true)
        .on_close(|st: &mut AppState| st.cancel_import_settings())
        .child(body)
        .footer(footer)
        .build(k, layer);
}

/// Confirmation dialog showing dry-run deletion and protection counts before history cleanup (#28).
pub fn build_cleanup_history_dialog(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    let Some(ref preview) = s.pending_cleanup_preview else {
        return;
    };
    let breakdown = format!(
        "Protected old jobs ({}): {} bookmarked · {} applied · {} noted · {} tracked · {} proposal-linked · {} active draft",
        preview.protected_old_count,
        preview.protected_bookmarked,
        preview.protected_applied,
        preview.protected_noted,
        preview.protected_tracked,
        preview.protected_proposal_linked,
        preview.protected_active_draft,
    );

    let body = col()
        .key("cleanup-history-dialog-body")
        .w_full()
        .gap(10.0)
        .child(
            text(format!(
                "{} job(s) scraped before {} ({} days ago) will be permanently deleted.",
                preview.eligible_to_delete,
                preview.cutoff_at.format("%Y-%m-%d %H:%M UTC"),
                preview.cutoff_days,
            ))
            .font(k.ty.ui)
            .color(k.c.text_base)
            .w_full()
            .wrap(),
        )
        .child(
            text(breakdown)
                .font(k.ty.small)
                .color(k.c.text_muted)
                .w_full()
                .wrap(),
        )
        .child(
            text(preview.auto_vacuum.cleanup_space_note())
                .font(k.ty.small)
                .color(k.c.text_faint)
                .w_full()
                .wrap(),
        );

    let delete_label = if preview.eligible_to_delete == 0 {
        "Nothing to delete".to_string()
    } else {
        format!("Delete {} job(s)", preview.eligible_to_delete)
    };
    let footer = row()
        .w_full()
        .gap(8.0)
        .child(spacer())
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Neutral)
                .on_press(|st: &mut AppState| st.cancel_cleanup_history())
                .build(k)
                .key("cleanup-history-cancel"),
        )
        .child(
            Button::new(delete_label)
                .icon(&ic::TRASH)
                .variant(ButtonVariant::Danger)
                .disabled(preview.eligible_to_delete == 0)
                .on_press(|st: &mut AppState| st.confirm_cleanup_history_now())
                .build(k)
                .key("cleanup-history-confirm"),
        );

    Dialog::alert("cleanup-history-dialog", "Clean up job history?")
        .open(true)
        .width(480.0)
        .fit()
        .body_padded(true)
        .on_close(|st: &mut AppState| st.cancel_cleanup_history())
        .child(body)
        .footer(footer)
        .build(k, layer);
}

/// Builds the T3 Code–style 2-pane modal Settings dialog (`rune_kit::Dialog`).
pub fn build_dialog(
    s: &AppState,
    k: &Kit,
    win_w: f32,
    win_h: f32,
    now_ms: i64,
    layer: &mut Vec<El>,
) {
    if !s.settings_open {
        return;
    }
    let (modal_w, modal_h) = crate::ui::theme::primary_modal_size(win_w, win_h);

    let conn_dot = match s.monitoring_mode {
        MonitoringMode::Radar => match &s.connection_state {
            ServerConnectionState::Connected { .. } => success_color(k),
            ServerConnectionState::Connecting { .. } => warning_color(k),
            ServerConnectionState::Error { .. } | ServerConnectionState::Disconnected => {
                danger_color(k)
            }
        },
        MonitoringMode::Local => {
            if s.local_paused {
                k.c.icon_faint
            } else {
                success_color(k)
            }
        }
    };
    let source_issue = any_source_issue(s).map(|st| health_dot_color(st, k));

    let query = s.settings_search_input.text.trim().to_string();
    let search_trailing = if query.is_empty() {
        Keybind::new(&["/"]).build(k)
    } else {
        IconButton::new(&ic::CLOSE_SMALL)
            .variant(IconButtonVariant::Ghost)
            .control_size(ControlSize::Mini)
            .side(20.0)
            .label("Clear settings search")
            .on_press(|st: &mut AppState| {
                st.settings_search_input = TextEdit::new("");
            })
            .build(k)
            .key("settings-search-clear")
    };
    let search_bar = TextInput::new(&s.settings_search_input)
        .label("Search settings")
        .placeholder("Search")
        .leading_icon(&ic::MAGNIFYING_GLASS)
        .trailing(search_trailing)
        .width(None)
        .on_edit(|st: &mut AppState| &mut st.settings_search_input)
        .build(k)
        .key("settings-search-input");

    let groups: &[(&str, &[SettingsTab])] = &[
        (
            "",
            &[
                SettingsTab::General,
                SettingsTab::Appearance,
                SettingsTab::Inbox,
                SettingsTab::Tracked,
                SettingsTab::Analytics,
                SettingsTab::Notifications,
            ],
        ),
        ("Marketplaces", &[SettingsTab::Platforms]),
        (
            "Models",
            &[
                SettingsTab::Providers,
                SettingsTab::Bridge,
                SettingsTab::Drafting,
                SettingsTab::Estimates,
                SettingsTab::ScoreCheck,
            ],
        ),
        (
            "Workflow",
            &[
                SettingsTab::Profile,
                SettingsTab::Scoring,
                SettingsTab::Guardrails,
                SettingsTab::ApplyRules,
                SettingsTab::AutoSubmit,
                SettingsTab::AutoApply,
                SettingsTab::Prefill,
                SettingsTab::Applications,
            ],
        ),
        ("Connections", &[SettingsTab::Server, SettingsTab::Network]),
    ];

    let footer_tabs: &[SettingsTab] = &[
        SettingsTab::Activity,
        SettingsTab::Maintenance,
        SettingsTab::About,
    ];

    let tab_key = |tab: SettingsTab| match tab {
        SettingsTab::General => "settings-tab-general",
        SettingsTab::Appearance => "settings-tab-appearance",
        SettingsTab::Inbox => "settings-tab-inbox",
        SettingsTab::Tracked => "settings-tab-tracked",
        SettingsTab::Analytics => "settings-tab-analytics",
        SettingsTab::Notifications => "settings-tab-notifications",
        SettingsTab::Platforms => "settings-tab-platforms",
        SettingsTab::Providers => "settings-tab-providers",
        SettingsTab::Bridge => "settings-tab-bridge",
        SettingsTab::Drafting => "settings-tab-drafting",
        SettingsTab::Estimates => "settings-tab-estimates",
        SettingsTab::ScoreCheck => "settings-tab-score-check",
        SettingsTab::Profile => "settings-tab-profile",
        SettingsTab::Scoring => "settings-tab-scoring",
        SettingsTab::Guardrails => "settings-tab-guardrails",
        SettingsTab::ApplyRules => "settings-tab-apply-rules",
        SettingsTab::AutoSubmit => "settings-tab-auto-submit",
        SettingsTab::AutoApply => "settings-tab-auto-apply",
        SettingsTab::Prefill => "settings-tab-prefill",
        SettingsTab::Applications => "settings-tab-applications",
        SettingsTab::Server => "settings-tab-server",
        SettingsTab::Network => "settings-tab-network",
        SettingsTab::Activity => "settings-tab-activity",
        SettingsTab::Maintenance => "settings-tab-maintenance",
        SettingsTab::About => "settings-tab-about",
    };

    let render_tab_row = |tab: SettingsTab| {
        let selected = s.settings_tab == tab;
        let mut r = row()
            .key(tab_key(tab))
            .role("tab")
            .label(tab.label())
            .w_full()
            .h(26.0)
            .px(10.0)
            .gap(10.0)
            .center_y()
            .radius(k.radius.md)
            .cursor(rune::Cursor::Pointer)
            .on_press(move |st: &mut AppState| st.request_switch_settings_tab(tab))
            .child(icon(tab_icon(tab), 15.0).color(if selected {
                k.c.icon_base
            } else {
                k.c.icon_muted
            }))
            .child(
                text(tab.label())
                    .font(if selected { k.ty.ui_medium } else { k.ty.ui })
                    .color(if selected {
                        k.c.text_base
                    } else {
                        k.c.text_muted
                    })
                    .single_line(),
            );
        if tab == SettingsTab::Server {
            r = r.child(spacer()).child(status_dot(conn_dot, 6.0));
        } else if tab == SettingsTab::Platforms
            && let Some(c) = source_issue
        {
            r = r
                .child(spacer())
                .child(status_dot(c, 6.0).key("settings-tab-platforms-dot"));
        }
        if selected {
            r.fill(k.c.layer_03)
        } else {
            k.hover_surface(r, rune::Color::TRANSPARENT, k.c.hover, false, true)
        }
    };

    let mut nav_list = col().w_full().gap(1.0);
    let mut any_match = false;
    for (group_idx, (group_label, tabs)) in groups.iter().enumerate() {
        let visible_tabs: Vec<SettingsTab> = tabs
            .iter()
            .copied()
            .filter(|t| t.matches_search(&query))
            .collect();
        if visible_tabs.is_empty() {
            continue;
        }
        any_match = true;
        if !group_label.is_empty() {
            nav_list = nav_list.child(
                text(*group_label)
                    .font(k.ty.caption())
                    .color(k.c.text_faint)
                    .px(10.0)
                    .pt(if group_idx == 0 { 2.0 } else { 5.0 })
                    .pb(1.0),
            );
        }
        for tab in visible_tabs {
            nav_list = nav_list.child(render_tab_row(tab));
        }
    }
    let visible_footer: Vec<SettingsTab> = footer_tabs
        .iter()
        .copied()
        .filter(|t| t.matches_search(&query))
        .collect();
    if !visible_footer.is_empty() {
        if any_match {
            nav_list = nav_list.child(
                col()
                    .w_full()
                    .pt(4.0)
                    .pb(3.0)
                    .child(Divider::horizontal().build(k)),
            );
        }
        any_match = true;
        for tab in visible_footer {
            nav_list = nav_list.child(render_tab_row(tab));
        }
    }
    if !any_match {
        nav_list = nav_list.child(
            text("No matching settings")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .px(10.0)
                .py(12.0),
        );
    }

    let nav = col()
        .key("settings-nav")
        .w(228.0)
        .h_full()
        .fill(k.c.page)
        .px(12.0)
        .py(12.0)
        .gap(10.0)
        .child(search_bar)
        .child(
            col()
                .key("settings-nav-scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(nav_list)
                .scroll_bar(k),
        );

    let (pane_key, pane_content) = match s.settings_tab {
        SettingsTab::General => ("settings-pane-general", general_pane(s, k, layer)),
        SettingsTab::Appearance => ("settings-pane-appearance", appearance_pane(s, k)),
        SettingsTab::Inbox => ("settings-pane-inbox", inbox_pane(s, k)),
        SettingsTab::Tracked => (
            "settings-pane-tracked",
            crate::ui::settings_advanced::tracked_tuning_pane(s, k),
        ),
        SettingsTab::Analytics => ("settings-pane-analytics", analytics_pane(s, k)),
        SettingsTab::Notifications => ("settings-pane-notifications", notifications_pane(s, k)),
        SettingsTab::Platforms => ("settings-pane-platforms", platforms_pane(s, k, now_ms)),
        SettingsTab::Providers => (
            "settings-pane-providers",
            crate::ui::settings_ai::providers_pane(s, k),
        ),
        SettingsTab::Bridge => (
            "settings-pane-bridge",
            crate::ui::settings_ai::bridge_pane(s, k),
        ),
        SettingsTab::Drafting => (
            "settings-pane-drafting",
            crate::ui::settings_ai::drafting_pane(s, k, layer),
        ),
        SettingsTab::Estimates => (
            "settings-pane-estimates",
            crate::ui::settings_ai::estimates_pane(s, k, layer),
        ),
        SettingsTab::ScoreCheck => (
            "settings-pane-score-check",
            crate::ui::settings_ai::score_check_pane(s, k, layer),
        ),
        SettingsTab::Profile => (
            "settings-pane-profile",
            crate::ui::settings_ai::profile_pane(s, k),
        ),
        SettingsTab::Scoring => (
            "settings-pane-scoring",
            crate::ui::settings_ai::scoring_pane(s, k),
        ),
        SettingsTab::Guardrails => (
            "settings-pane-guardrails",
            crate::ui::settings_ai::guardrails_pane(s, k),
        ),
        SettingsTab::ApplyRules => (
            "settings-pane-apply-rules",
            crate::ui::settings_apply_rules::pane(s, k, layer),
        ),
        SettingsTab::AutoSubmit => (
            "settings-pane-auto-submit",
            crate::ui::settings_apply_rules::auto_submit_pane(s, k),
        ),
        SettingsTab::AutoApply => (
            "settings-pane-auto-apply",
            crate::ui::settings_apply_rules::auto_apply_pane(s, k),
        ),
        SettingsTab::Prefill => (
            "settings-pane-prefill",
            crate::ui::settings_templates::pane(s, k),
        ),
        SettingsTab::Applications => (
            "settings-pane-applications",
            crate::ui::settings_ai::applications_pane(s, k),
        ),
        SettingsTab::Server => ("settings-pane-server", server_pane(s, k)),
        SettingsTab::Network => ("settings-pane-network", network_pane(s, k)),
        SettingsTab::Activity => (
            "settings-pane-activity",
            crate::ui::settings_ai::activity_pane(s, k),
        ),
        SettingsTab::Maintenance => ("settings-pane-maintenance", maintenance_pane(s, k)),
        SettingsTab::About => ("settings-pane-about", about_pane(s, k)),
    };
    let pane = col().key(pane_key).w_full().min_w(0.0).child(pane_content);

    let header_badge = match s.settings_tab {
        SettingsTab::Scoring => Some(("Rules only", BadgeVariant::Success)),
        SettingsTab::Platforms => Some(("6 tabs to 1", BadgeVariant::Success)),
        SettingsTab::Tracked => Some(("Moved from Sources", BadgeVariant::Success)),
        SettingsTab::ScoreCheck => Some(("Moved from Scoring", BadgeVariant::Success)),
        _ => None,
    };

    let breadcrumb = row()
        .gap(8.0)
        .center_y()
        .grow(1.0)
        .min_w(0.0)
        .child(text("Settings").font(k.ty.body).color(k.c.text_muted))
        .child(text("/").font(k.ty.body).color(k.c.text_faint))
        .child(
            text(s.settings_tab.title())
                .font(k.ty.body_medium)
                .color(k.c.text_base),
        );

    let mut header_row = row()
        .w_full()
        .px(24.0)
        .h(52.0)
        .gap(12.0)
        .center_y()
        .child(breadcrumb);
    if let Some((label, variant)) = header_badge {
        header_row = header_row.child(Badge::new(label).variant(variant).build(k));
    } else if s.settings_tab == SettingsTab::About {
        header_row = header_row.child(
            Badge::new(format!("v{CURRENT_APP_VERSION}"))
                .variant(BadgeVariant::Subtle)
                .mono()
                .build(k),
        );
    }
    header_row = header_row.child(
        IconButton::new(&ic::CLOSE)
            .variant(IconButtonVariant::Ghost)
            .control_size(ControlSize::Regular)
            .label("Close settings")
            .on_press(|st: &mut AppState| st.request_close_settings())
            .build(k)
            .key("settings-close-btn"),
    );

    let body = row()
        .key("settings-modal-body")
        .w_full()
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .child(nav)
        .child(Divider::vertical().build(k))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .h_full()
                .min_h(0.0)
                .child(header_row)
                .child(Divider::horizontal().build(k))
                .child(
                    col()
                        .key("settings-pane-scroll")
                        .w_full()
                        .grow(1.0)
                        .min_w(0.0)
                        .min_h(0.0)
                        .scroll(ScrollSpec {
                            stick_bottom: false,
                        })
                        .child(col().w_full().px(32.0).py(24.0).child(pane))
                        .scroll_bar(k),
                ),
        );

    Dialog::new("settings", "Settings")
        .open(true)
        .width(modal_w)
        .height(modal_h)
        .header(false)
        .on_close(|st: &mut AppState| st.request_close_settings())
        .child(body)
        .build(k, layer);
}

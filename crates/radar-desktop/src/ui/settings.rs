use crate::autostart::AutostartStatus;
use crate::engine::ServerConnectionState;
use crate::ui::inbox::format_relative_time;
use crate::ui::state::{AppState, SettingsTab};
use crate::ui::theme::{
    danger_color, health_dot_color, pill_kit, platform_status_indicator, platform_tile, status_dot,
    success_color, theme_mode_to_color_scheme, warning_color,
};
use crate::updater::{CURRENT_APP_VERSION, UpdateUiStatus, format_update_bytes};
use radar_core::{
    AnalyticsTimeRange, AnalyticsTimezone, BackupCadence, BrowserFallbackStatus,
    HISTORY_CLEANUP_PRESETS, HealthStatus, HistoryAutoPruneSchedule, ListingSourceMode,
    MOLI_INSTALL_CMD_WINDOWS, MonitoringMode, NotificationClickAction, Platform, PlatformHealth,
    ProxyMode, SettingsImportMode, ThemeMode, UI_ZOOM_PRESETS, UpdateChannel,
    is_within_cairo_window,
};
use rune::{El, ScrollSpec, TextEdit, Tx, col, el, icon, row, spacer, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Dialog, Divider, IconButton,
    IconButtonVariant, Keybind, Kit, Progress, ScrollBar, SegmentedControl, Select,
    SelectAppearance, SelectOption, Switch, TextInput,
};
use rune_theme_opencode::icons as ic;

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
        SettingsTab::Analytics => &ic::WINDOW_ANALYTICS,
        SettingsTab::Notifications => &ic::NOTIFICATIONS,
        SettingsTab::Providers => &ic::PROVIDERS,
        SettingsTab::Bridge => &ic::LINK,
        SettingsTab::Drafting => &ic::EDIT,
        SettingsTab::Estimates => &ic::SLIDERS,
        SettingsTab::Scoring => &ic::STATUS,
        SettingsTab::ApplyRules => &ic::CHECKLIST,
        SettingsTab::Prefill => &ic::FILE_DOCUMENT,
        SettingsTab::Applications => &ic::OUTLINE_LIST_CHANGELOG,
        SettingsTab::Sources => &ic::GLOBE,
        SettingsTab::Server => &ic::SERVER,
        SettingsTab::Network => &ic::OUTLINE_GLOBE,
        SettingsTab::Maintenance => &ic::ARCHIVE,
    }
}

fn general_pane(s: &AppState, k: &Kit, layer: &mut Vec<El>) -> El {
    let autostart_desc = match s.autostart_status {
        AutostartStatus::Enabled(backend) => format!(
            "Start minimized to the system tray when you sign in ({})",
            backend.display_label()
        ),
        AutostartStatus::RequiresApproval(backend) => format!(
            "Registered in {} — enable Radar in your system startup settings",
            backend.display_label()
        ),
        AutostartStatus::Disabled => {
            "Start minimized to the system tray when you sign in".to_string()
        }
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
        .label("Start minimized to tray")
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
        .width(152.0)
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
    let browser_controls = row()
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .center_y()
        .flex_wrap()
        .child(browser_select)
        .child(
            TextInput::new(&s.preferred_browser_custom_input)
                .label("Custom browser executable or path")
                .placeholder("Custom path")
                .width(Some(160.0))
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
        );

    col()
        .w_full()
        .min_w(0.0)
        .gap(12.0)
        .child(section_header("Startup and browser", None, k))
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
                    Some("Launch directly to the system tray on startup (applies on next launch)"),
                    start_min_switch,
                    k,
                ),
                stacked_setting_row(
                    "Preferred browser",
                    Some(
                        "Overrides the default browser probe order when cold-launching Radar Companion (machine-local)",
                    ),
                    browser_controls,
                    k,
                ),
            ],
        ))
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
    let zoom_controls = col().w_full().min_w(0.0).gap(8.0).child(zoom_seg).child(
        row()
            .gap(8.0)
            .center_y()
            .child(
                text("Custom")
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .single_line(),
            )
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
            ),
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
                    Some("Defaults to Auto following system preference"),
                    theme_seg,
                    k,
                ),
                stacked_setting_row(
                    "UI zoom",
                    Some(
                        s.ui_zoom_error
                            .as_deref()
                            .unwrap_or("Scale interface from 0.75× to 2.00× (default 1.25×, live)"),
                    ),
                    zoom_controls,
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
        .label("Mark jobs read on selection")
        .hide_label()
        .on_toggle(|st: &mut AppState| st.toggle_inbox_auto_mark_read())
        .build(k);

    let deferred_banner_switch = Switch::new(s.inbox_show_deferred_banner)
        .key("settings-inbox-deferred-banner-toggle")
        .label("Show deferred arrival banner")
        .hide_label()
        .on_toggle(|st: &mut AppState| st.toggle_inbox_show_deferred_banner())
        .build(k);

    col()
        .w_full()
        .min_w(0.0)
        .gap(12.0)
        .child(section_header("Reading behavior", None, k))
        .child(group_card(
            k,
            vec![
                setting_row(
                    "Auto-read on selection",
                    Some("Mark unread Inbox jobs as read immediately when clicked or selected"),
                    auto_read_switch,
                    k,
                ),
                setting_row(
                    "Deferred arrival banner",
                    Some(
                        "Buffer live incoming jobs behind the banner while scrolling, editing, or viewing modals",
                    ),
                    deferred_banner_switch,
                    k,
                ),
            ],
        ))
}

fn analytics_pane(s: &AppState, k: &Kit) -> El {
    let theme_pill_k = pill_kit(k, 28.0, 14.0);
    let tz_seg = SegmentedControl::new(
        &["UTC+2 (fixed)", "Africa/Cairo (DST)"],
        Some(s.analytics_timezone.index()),
    )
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
        AnalyticsTimeRange::Days30 => "Last 30 days (default)",
        AnalyticsTimeRange::Days90 => "Last 90 days",
        AnalyticsTimeRange::All => "All time",
    };
    let is_default_range = s.analytics.time_range == AnalyticsTimeRange::Days30;
    let range_trailing = row()
        .gap(8.0)
        .center_y()
        .child(
            Badge::new(range_label)
                .variant(BadgeVariant::Neutral)
                .build(k)
                .key("settings-analytics-range-badge"),
        )
        .child(
            Button::new("Reset to 30 days")
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Small)
                .disabled(is_default_range)
                .on_press(|st: &mut AppState| {
                    st.set_analytics_time_range(AnalyticsTimeRange::Days30);
                })
                .build(k)
                .key("settings-analytics-range-reset-btn"),
        );

    col()
        .w_full()
        .min_w(0.0)
        .gap(12.0)
        .child(section_header("Charts and history", None, k))
        .child(group_card(
            k,
            vec![
                setting_row(
                    "Timezone",
                    Some("Fixed UTC+2 keeps daily buckets uniform; Africa/Cairo follows Egypt DST"),
                    tz_seg,
                    k,
                ),
                setting_row(
                    "Saved time range",
                    Some(
                        "Remembered across launches and synced when you switch windows in Analytics",
                    ),
                    range_trailing,
                    k,
                ),
            ],
        ))
}

#[allow(clippy::too_many_arguments)]
fn platform_switch_row(
    row_key: String,
    plat: Platform,
    desc: &str,
    enabled: bool,
    checked: bool,
    switch_key: &'static str,
    switch_label: String,
    k: &Kit,
    on_toggle: impl Fn(&mut AppState) + 'static,
) -> El {
    row()
        .key(row_key)
        .w_full()
        .min_w(0.0)
        .px(16.0)
        .py(12.0)
        .gap(16.0)
        .center_y()
        .opacity(if enabled { 1.0 } else { 0.55 })
        .child(
            row()
                .grow(1.0)
                .min_w(0.0)
                .gap(12.0)
                .center_y()
                .child(platform_tile(plat, 18.0, k))
                .child(
                    col()
                        .gap(2.0)
                        .grow(1.0)
                        .min_w(0.0)
                        .child(
                            text(plat.display_name())
                                .font(k.ty.ui_medium)
                                .color(if enabled {
                                    k.c.text_base
                                } else {
                                    k.c.text_muted
                                })
                                .single_line(),
                        )
                        .child(text(desc).font(k.ty.small).color(k.c.text_faint).truncate()),
                ),
        )
        .child(
            Switch::new(checked)
                .key(switch_key)
                .label(switch_label)
                .hide_label()
                .disabled(!enabled)
                .on_toggle(on_toggle)
                .build(k),
        )
}

fn notifications_pane(s: &AppState, k: &Kit) -> El {
    let platform_alert_rows: Vec<El> = Platform::ALL
        .into_iter()
        .map(|plat| {
            let platform_enabled = s.is_platform_enabled(plat);
            let alerts_muted = s.is_platform_alerts_muted(plat);
            let alerts_toggle_key = match plat {
                Platform::Mostaql => "src-alerts-mostaql",
                Platform::Khamsat => "src-alerts-khamsat",
                Platform::Nafezly => "src-alerts-nafezly",
                Platform::Kafiil => "src-alerts-kafiil",
            };
            let desc = if !platform_enabled {
                "Platform disabled in Sources"
            } else if alerts_muted {
                "Alerts muted"
            } else {
                "Alerts active"
            };
            platform_switch_row(
                format!("notif-alert-row-{}", plat.as_str()),
                plat,
                desc,
                platform_enabled,
                !alerts_muted,
                alerts_toggle_key,
                format!("{} alerts", plat.display_name()),
                k,
                move |st: &mut AppState| st.toggle_platform_alerts_muted(plat),
            )
        })
        .collect();

    let window_controls = row()
        .gap(6.0)
        .center_y()
        .child(time_input(
            "quiet-start",
            "Quiet Hours Start",
            &s.quiet_start_input,
            k,
            |st| &mut st.quiet_start_input,
            |st, _| st.save_quiet_hours(),
        ))
        .child(text("–").font(k.ty.ui).color(k.c.text_faint))
        .child(time_input(
            "quiet-end",
            "Quiet Hours End",
            &s.quiet_end_input,
            k,
            |st| &mut st.quiet_end_input,
            |st, _| st.save_quiet_hours(),
        ))
        .child(
            Button::new("Save")
                .variant(ButtonVariant::Contrast)
                .control_size(ControlSize::Regular)
                .on_press(|st: &mut AppState| st.save_quiet_hours())
                .build(k)
                .key("quiet-save"),
        );

    let sending_test = s.test_notification_sending;
    let mut test_btn_builder = Button::new(if sending_test {
        "Sending…"
    } else {
        "Send test notification"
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
        0 => "OS popups for new jobs (or matched jobs when filters are active)".to_string(),
        1 => "OS popups for new jobs (or matched jobs when filters are active) · 1 platform muted"
            .to_string(),
        n => format!(
            "OS popups for new jobs (or matched jobs when filters are active) · {n} platforms muted"
        ),
    };

    let batch_threshold_invalid = s.notification_batch_threshold_error.is_some();
    let batch_threshold_controls = row()
        .gap(6.0)
        .center_y()
        .child(
            TextInput::new(&s.notification_batch_threshold_input)
                .label("Batch summary threshold")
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
        .unwrap_or("Group into one summary popup at or above this count (2–50)");

    let click_pill_k = pill_kit(k, 28.0, 12.0);
    let click_action_seg = SegmentedControl::new(
        &["Open Radar", "Open job URL"],
        Some(s.notification_prefs.default_click_action.index()),
    )
    .key("notif-click-action-seg")
    .label("Default notification click action")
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
        .gap(20.0)
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(12.0)
                .child(section_header("Platform alerts", None, k))
                .child(group_card(k, platform_alert_rows)),
        )
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(12.0)
                .child(section_header("Delivery", None, k))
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
                            "Quiet hours (Cairo time)",
                            Some("Mute popups overnight; never replay"),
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
                        setting_row("Silent window", None, window_controls, k),
                        setting_row(
                            "Test delivery",
                            Some("Bypasses pause, quiet hours, and filter profiles"),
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
                .gap(12.0)
                .child(section_header("Alert types", None, k))
                .child(group_card(
                    k,
                    vec![
                        setting_row(
                            "Tracked job alerts",
                            Some("OS popups for high-signal updates on tracked projects"),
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
                            Some("OS popups when a platform blocks or fails repeatedly"),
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
                            "Coverage-gap OS alerts",
                            Some("Also send an OS popup for scrape outages (in addition to in-app toast)"),
                            Switch::new(s.notification_prefs.coverage_gap_os_alerts)
                                .key("notif-coverage-gap-os-toggle")
                                .label("Coverage-gap OS alerts")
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
                            "Mute Low quality job alerts",
                            Some("Still save Low-tier jobs to Inbox without firing desktop popups"),
                            Switch::new(s.notification_prefs.mute_low_quality_alerts)
                                .key("notif-mute-low-quality-toggle")
                                .label("Mute Low quality job alerts")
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
                .gap(12.0)
                .child(section_header("Behavior", None, k))
                .child(group_card(
                    k,
                    vec![
                        setting_row(
                            "Notification sound",
                            Some("Play system sound with OS notifications"),
                            Switch::new(s.notification_prefs.sound_enabled)
                                .key("notif-sound-toggle")
                                .label("Notification sound")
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
                            Some("Show unread count and indicator dot on the system tray icon"),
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
                            "Batch summary threshold",
                            Some(batch_threshold_desc),
                            batch_threshold_controls,
                            k,
                        ),
                        setting_row(
                            "Default click action",
                            Some("Action when clicking a job notification body"),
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
    stack
        .child(crate::ui::settings_advanced::server_advanced_section(s, k))
        .child(updates_section(s, k).key("updates-section"))
}

fn updates_section(s: &AppState, k: &Kit) -> El {
    let channel_pill_k = pill_kit(k, 28.0, 12.0);
    let busy = s.update_status.is_busy();
    let disabled_updates = matches!(s.update_status, UpdateUiStatus::Disabled { .. });

    let status_summary = s.update_status.summary_line(CURRENT_APP_VERSION);
    let status_color = match &s.update_status {
        UpdateUiStatus::Ready { .. } | UpdateUiStatus::UpToDate => success_color(k),
        UpdateUiStatus::Error { .. } => danger_color(k),
        UpdateUiStatus::Downloading { .. }
        | UpdateUiStatus::DownloadRequired { .. }
        | UpdateUiStatus::AwaitingQuit { .. }
        | UpdateUiStatus::Installing { .. } => warning_color(k),
        _ => k.c.text_faint,
    };

    let check_label = if matches!(s.update_status, UpdateUiStatus::Checking) {
        "Checking…"
    } else {
        "Check for updates"
    };
    let mut action_btns = row().gap(8.0).center_y().child(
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
            action_btns = action_btns.child(
                Button::new("Restart to update")
                    .variant(ButtonVariant::Contrast)
                    .control_size(ControlSize::Regular)
                    .on_press(|st: &mut AppState| st.install_ready_update())
                    .build(k)
                    .key("updates-restart-btn"),
            );
        }
        UpdateUiStatus::DownloadRequired { .. } => {
            action_btns = action_btns.child(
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

    let status_row = row()
        .key("updates-status-row")
        .w_full()
        .min_w(0.0)
        .px(16.0)
        .py(14.0)
        .gap(16.0)
        .center_y()
        .child(
            col()
                .gap(3.0)
                .grow(1.0)
                .min_w(0.0)
                .child(
                    row()
                        .gap(8.0)
                        .center_y()
                        .child(
                            text("Application version")
                                .font(k.ty.ui_medium)
                                .color(k.c.text_base),
                        )
                        .child(
                            Badge::new(format!("v{CURRENT_APP_VERSION}"))
                                .variant(BadgeVariant::Subtle)
                                .mono()
                                .build(k)
                                .key("updates-current-version-badge"),
                        ),
                )
                .child(
                    text(status_summary)
                        .font(k.ty.small)
                        .color(status_color)
                        .wrap()
                        .key("updates-status-text"),
                ),
        )
        .child(action_btns);

    let mut card_rows: Vec<El> = vec![status_row];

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
            "patching" => format!("Applying binary delta for v{version}"),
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
        card_rows.push(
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
        card_rows.push(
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

    card_rows.push(
        setting_row(
            "Release channel",
            Some("Stable tracks vetted releases; Beta receives pre-release builds early"),
            channel_seg,
            k,
        )
        .key("updates-row-channel"),
    );

    let autocheck_switch = Switch::new(s.update_auto_check)
        .key("updates-autocheck-toggle")
        .label("Automatically check for updates")
        .hide_label()
        .on_toggle(|st: &mut AppState| st.toggle_update_auto_check())
        .build(k);

    card_rows.push(
        setting_row(
            "Automatic update checks",
            Some(
                "Check in the background off the UI thread and verify Ed25519 signatures before staging",
            ),
            autocheck_switch,
            k,
        )
        .key("updates-row-autocheck"),
    );

    let url_desc = s.update_server_url_error.as_deref().unwrap_or(
        "Optional https:// update server URL override. Leave blank to use the default service and GitHub Releases fallback. Excluded from Settings Export.",
    );
    let mut url_controls = row()
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .center_y()
        .flex_wrap()
        .child(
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
        )
        .child(
            Button::new("Save")
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Regular)
                .on_press(|st: &mut AppState| st.save_update_server_url())
                .build(k)
                .key("updates-server-url-save-btn"),
        );
    if !s.update_server_url.is_empty() || !s.update_server_url_input.text.trim().is_empty() {
        url_controls = url_controls.child(
            Button::new("Clear")
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Regular)
                .on_press(|st: &mut AppState| st.clear_update_server_url())
                .build(k)
                .key("updates-server-url-clear-btn"),
        );
    }

    card_rows.push(
        col()
            .key("updates-row-server-url")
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
                        text("Custom update server URL")
                            .font(k.ty.ui_medium)
                            .color(k.c.text_base),
                    )
                    .child(
                        text(url_desc)
                            .font(k.ty.small)
                            .color(if s.update_server_url_error.is_some() {
                                danger_color(k)
                            } else {
                                k.c.text_faint
                            })
                            .wrap(),
                    ),
            )
            .child(url_controls),
    );

    col()
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .pt(8.0)
        .child(section_header("Updates", None, k).key("updates-section-header"))
        .child(group_card(k, card_rows).key("updates-card"))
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

    let schedule_controls = row()
        .gap(6.0)
        .center_y()
        .child(time_input(
            "server-start",
            "Window start (Cairo time)",
            &s.server_start_input,
            k,
            |st| &mut st.server_start_input,
            |st, _| st.save_server_schedule(),
        ))
        .child(text("–").font(k.ty.ui).color(k.c.text_faint))
        .child(time_input(
            "server-end",
            "Window end (Cairo time)",
            &s.server_end_input,
            k,
            |st| &mut st.server_end_input,
            |st, _| st.save_server_schedule(),
        ))
        .child(
            Button::new("Update")
                .variant(ButtonVariant::Contrast)
                .control_size(ControlSize::Regular)
                .on_press(|st: &mut AppState| st.save_server_schedule())
                .build(k)
                .key("server-schedule-save"),
        );

    let stack = col().w_full().gap(12.0);

    let local_ip_rows: Vec<El> = Platform::ALL
        .into_iter()
        .map(|plat| {
            let platform_enabled = s.is_platform_enabled(plat);
            let (_, local_on) = s.platform_health_record(plat);
            let local_toggle_key = match plat {
                Platform::Mostaql => "fb-mostaql",
                Platform::Khamsat => "fb-khamsat",
                Platform::Nafezly => "fb-nafezly",
                Platform::Kafiil => "fb-kafiil",
            };
            let desc = if !platform_enabled {
                "Platform disabled in Sources"
            } else if local_on {
                "Scraping via local residential IP"
            } else {
                "Using Remote"
            };
            platform_switch_row(
                format!("server-local-ip-row-{}", plat.as_str()),
                plat,
                desc,
                platform_enabled,
                local_on,
                local_toggle_key,
                format!("{} local IP fallback", plat.display_name()),
                k,
                move |st: &mut AppState| st.toggle_local_scraper(plat),
            )
        })
        .collect();

    stack
        .child(group_card(
            k,
            vec![
                setting_row("Tailscale endpoint", Some(&url_desc), url_controls, k),
                setting_row(
                    "Remote scraping",
                    Some(if server_paused {
                        "Scraping is currently paused"
                    } else {
                        "Pause all server polling"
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
                setting_row("12h Cairo time window", None, schedule_controls, k),
            ],
        ))
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .pt(8.0)
                .child(section_header("Local residential IP", None, k))
                .child(group_card(k, local_ip_rows)),
        )
}

fn local_mode_section(s: &AppState, k: &Kit) -> El {
    let window_controls = row()
        .gap(6.0)
        .center_y()
        .child(time_input(
            "local-start",
            "Local window start (Cairo time)",
            &s.local_start_input,
            k,
            |st| &mut st.local_start_input,
            |st, _| st.save_local_window(),
        ))
        .child(text("–").font(k.ty.ui).color(k.c.text_faint))
        .child(time_input(
            "local-end",
            "Local window end (Cairo time)",
            &s.local_end_input,
            k,
            |st| &mut st.local_end_input,
            |st, _| st.save_local_window(),
        ))
        .child(
            Button::new("Save")
                .variant(ButtonVariant::Contrast)
                .control_size(ControlSize::Regular)
                .on_press(|st: &mut AppState| st.save_local_window())
                .build(k)
                .key("local-window-save"),
        );

    let local_mode_desc = if s.local_paused {
        "Paused — no local marketplace requests will run".to_string()
    } else {
        format!(
            "Polling directly from this computer ({}–{}s jittered)",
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
                "Cairo time window",
                Some("00:00–00:00 spans all 24 hours"),
                window_controls,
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
        "Used when AWS WAF challenges appear · Overridden by RADAR_BROWSER_FALLBACK"
    } else {
        "Used automatically when AWS WAF challenges appear"
    };
    card_rows.push(
        setting_row(
            "Enable moli fallback",
            Some(enable_desc),
            Switch::new(effective_enabled)
                .key("moli-enabled-toggle")
                .label("Enable headless browser fallback")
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
    let timeout_controls = row()
        .gap(6.0)
        .center_y()
        .child(text("Ready").font(k.ty.small).color(k.c.text_faint))
        .child(
            TextInput::new(&s.moli_readiness_timeout_input)
                .label("Readiness timeout in seconds")
                .placeholder("30")
                .width(Some(54.0))
                .invalid(timeout_invalid)
                .on_edit(|st: &mut AppState| &mut st.moli_readiness_timeout_input)
                .on_change(|st: &mut AppState, _| st.moli_timeout_error = None)
                .on_submit(|st: &mut AppState, _| st.save_moli_settings())
                .build(k)
                .key("moli-readiness-timeout-input"),
        )
        .child(text("Process").font(k.ty.small).color(k.c.text_faint))
        .child(
            TextInput::new(&s.moli_process_timeout_input)
                .label("Process timeout in seconds")
                .placeholder("40")
                .width(Some(54.0))
                .invalid(timeout_invalid)
                .on_edit(|st: &mut AppState| &mut st.moli_process_timeout_input)
                .on_change(|st: &mut AppState, _| st.moli_timeout_error = None)
                .on_submit(|st: &mut AppState, _| st.save_moli_settings())
                .build(k)
                .key("moli-process-timeout-input"),
        )
        .child(
            Button::new("Save")
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Regular)
                .on_press(|st: &mut AppState| st.save_moli_settings())
                .build(k)
                .key("moli-timeouts-save-btn"),
        );
    card_rows.push(
        setting_row(
            "Timeouts",
            Some("Readiness wait and process kill limit (1–300s)"),
            timeout_controls,
            k,
        )
        .key("moli-row-timeouts"),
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
        .child(section_header("Headless browser fallback", None, k).key("moli-section-header"));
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

        let auth_desc = if s.proxy_credentials_configured {
            "Credentials stored in system keyring (slot proxy-auth) — excluded from SQLite, logs, and exports"
        } else {
            "Optional username and password stored only in system keyring"
        };
        let mut auth_controls = row()
            .gap(6.0)
            .center_y()
            .child(
                TextInput::new(&s.proxy_username_input)
                    .label("Proxy username")
                    .placeholder("Username")
                    .width(Some(136.0))
                    .on_edit(|st: &mut AppState| &mut st.proxy_username_input)
                    .on_submit(|st: &mut AppState, _| st.save_proxy_credentials())
                    .build(k)
                    .key("proxy-username-input"),
            )
            .child(
                TextInput::new(&s.proxy_password_input)
                    .label("Proxy password")
                    .placeholder(if s.proxy_credentials_configured {
                        "Replace password"
                    } else {
                        "Password"
                    })
                    .width(Some(156.0))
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
                .key("proxy-auth-save-btn"),
            );
        if s.proxy_credentials_configured {
            auth_controls = auth_controls.child(
                Button::new("Clear")
                    .variant(ButtonVariant::Danger)
                    .control_size(ControlSize::Regular)
                    .on_press(|st: &mut AppState| st.delete_proxy_credentials())
                    .build(k)
                    .key("proxy-auth-clear-btn"),
            );
        }
        card_rows.push(
            col()
                .key("proxy-row-auth")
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
                            text("Proxy authentication")
                                .font(k.ty.ui_medium)
                                .color(k.c.text_base),
                        )
                        .child(
                            text(auth_desc)
                                .font(k.ty.small)
                                .color(k.c.text_faint)
                                .wrap(),
                        ),
                )
                .child(auth_controls),
        );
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
        .child(section_header("Network proxy", None, k).key("proxy-section-header"))
        .child(card)
}

fn format_opt_rel_time(ts: Option<chrono::DateTime<chrono::Utc>>, now_ms: i64) -> String {
    ts.map(|dt| format_relative_time(dt, now_ms).0)
        .unwrap_or_else(|| "Never".to_string())
}

fn sources_pane(s: &AppState, k: &Kit, now_ms: i64) -> El {
    let rows = Platform::ALL
        .into_iter()
        .map(|plat| {
            let platform_enabled = s.is_platform_enabled(plat);
            let alerts_muted = s.is_platform_alerts_muted(plat);
            let source_mode = s.platform_listing_source(plat);
            let (health, local_on) = s.platform_health_record(plat);
            let status = s.platform_effective_health(plat);
            let (code, mut detail) =
                format_source_line(s, plat, platform_enabled, local_on, health, status, now_ms);
            if platform_enabled && alerts_muted {
                detail.push_str(" · Alerts muted");
            }
            if platform_enabled && plat.supports_rss() {
                if health.is_some_and(|h| h.rss_fallback_active) {
                    detail.push_str(" · RSS fallback active");
                } else if source_mode == ListingSourceMode::RssPrimary {
                    detail.push_str(" · RSS primary");
                } else if source_mode == ListingSourceMode::RssFallback {
                    detail.push_str(" · RSS fallback");
                }
            }
            let last_check = format_opt_rel_time(health.and_then(|h| h.last_check_at), now_ms);
            let last_new_job = format_opt_rel_time(health.and_then(|h| h.last_new_job_at), now_ms);
            let timing_line = format!("Last check {last_check} · Last new job {last_new_job}");
            let active_gap = if platform_enabled {
                health.and_then(|h| h.unacknowledged_coverage_warning())
            } else {
                None
            };
            let dot_color = health_dot_color(status, k);
            let indicator_key = if status == HealthStatus::Disabled {
                format!("status-ring-{}", plat.as_str())
            } else {
                format!("status-dot-{}", plat.as_str())
            };
            let enabled_toggle_key = match plat {
                Platform::Mostaql => "src-enabled-mostaql",
                Platform::Khamsat => "src-enabled-khamsat",
                Platform::Nafezly => "src-enabled-nafezly",
                Platform::Kafiil => "src-enabled-kafiil",
            };

            let mut title_row = row()
                .gap(6.0)
                .center_y()
                .child(
                    text(plat.display_name())
                        .font(k.ty.ui_medium)
                        .color(if platform_enabled {
                            k.c.text_base
                        } else {
                            k.c.text_muted
                        })
                        .single_line(),
                )
                .child(platform_status_indicator(status, k, 7.0).key(indicator_key))
                .child(
                    text(code)
                        .font(k.ty.small.mono())
                        .color(dot_color)
                        .single_line(),
                );
            if let Some(gap) = active_gap {
                title_row = title_row.child(
                    Badge::new(gap.kind.display_label())
                        .variant(BadgeVariant::Warning)
                        .build(k)
                        .key(format!("src-gap-badge-{}", plat.as_str())),
                );
            }

            let info_cluster = row()
                .grow(1.0)
                .min_w(0.0)
                .gap(12.0)
                .center_y()
                .opacity(if platform_enabled { 1.0 } else { 0.55 })
                .child(platform_tile(plat, 18.0, k))
                .child(
                    col()
                        .gap(2.0)
                        .grow(1.0)
                        .min_w(0.0)
                        .child(title_row)
                        .child(
                            text(detail)
                                .font(k.ty.small)
                                .color(k.c.text_faint)
                                .truncate(),
                        )
                        .child(
                            text(timing_line)
                                .font(k.ty.caption())
                                .color(k.c.text_faint)
                                .truncate(),
                        ),
                );

            let enabled_control = row()
                .gap(6.0)
                .center_y()
                .child(
                    text("Enabled")
                        .font(k.ty.small)
                        .color(if platform_enabled {
                            k.c.text_muted
                        } else {
                            k.c.text_faint
                        })
                        .single_line(),
                )
                .child(
                    Switch::new(platform_enabled)
                        .key(enabled_toggle_key)
                        .label(format!("{} enabled", plat.display_name()))
                        .hide_label()
                        .on_toggle(move |st: &mut AppState| st.toggle_platform_enabled(plat))
                        .build(k),
                );

            let mut item = col()
                .key(format!("health-row-{}", plat.as_str()))
                .w_full()
                .min_w(0.0)
                .px(16.0)
                .py(14.0)
                .gap(10.0)
                .child(
                    row()
                        .w_full()
                        .min_w(0.0)
                        .gap(12.0)
                        .center_y()
                        .child(info_cluster)
                        .child(enabled_control),
                );

            if plat.supports_rss() {
                let source_hint = match source_mode {
                    ListingSourceMode::HtmlOnly => "HTML listing pages only",
                    ListingSourceMode::RssFallback => {
                        "Switches to public RSS after repeated anti-bot blocks"
                    }
                    ListingSourceMode::RssPrimary => {
                        "Polls public RSS first; details load in Stage 2"
                    }
                };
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

                item = item.child(
                    row()
                        .w_full()
                        .min_w(0.0)
                        .gap(12.0)
                        .center_y()
                        .opacity(if platform_enabled { 1.0 } else { 0.55 })
                        .child(
                            col()
                                .grow(1.0)
                                .min_w(0.0)
                                .gap(1.0)
                                .child(
                                    text("Listing source")
                                        .font(k.ty.small)
                                        .color(k.c.text_muted)
                                        .single_line(),
                                )
                                .child(
                                    text(source_hint)
                                        .font(k.ty.caption())
                                        .color(k.c.text_faint)
                                        .truncate(),
                                ),
                        )
                        .child(source_seg)
                        .key(format!("src-source-row-{}", plat.as_str())),
                );
            }

            if let Some(gap) = active_gap {
                let dismiss_btn = Button::new("Dismiss")
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .on_press(move |st: &mut AppState| st.dismiss_coverage_warning(plat))
                    .build(k)
                    .key(format!("src-dismiss-gap-{}", plat.as_str()));
                item = item.child(
                    row()
                        .w_full()
                        .min_w(0.0)
                        .gap(12.0)
                        .center_y()
                        .child(
                            text(gap.message.clone())
                                .font(k.ty.small)
                                .color(k.c.text_muted)
                                .grow(1.0)
                                .min_w(0.0)
                                .wrap(),
                        )
                        .child(dismiss_btn)
                        .key(format!("src-gap-row-{}", plat.as_str())),
                );
            }

            item
        })
        .collect();

    let copy_report_btn = Button::new("Copy health report")
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Small)
        .on_press(|st: &mut AppState| st.copy_health_report())
        .build(k)
        .key("sources-copy-health-report");

    col()
        .w_full()
        .min_w(0.0)
        .gap(12.0)
        .child(section_header("Platforms", Some(copy_report_btn), k))
        .child(group_card(k, rows))
        .child(crate::ui::settings_advanced::sources_advanced_section(s, k))
}

fn maintenance_pane(s: &AppState, k: &Kit) -> El {
    let pill_k = pill_kit(k, 26.0, 12.0);
    let local_card = group_card(
        k,
        vec![
            setting_row(
                "SQLite WAL",
                Some(s.auto_vacuum_mode.cleanup_space_note()),
                row()
                    .gap(8.0)
                    .center_y()
                    .child(
                        Badge::new(s.auto_vacuum_mode.display_label())
                            .variant(BadgeVariant::Neutral)
                            .build(k)
                            .key("storage-auto-vacuum-badge"),
                    )
                    .child(
                        text("Active")
                            .font(k.ty.caption().mono())
                            .color(success_color(k)),
                    ),
                k,
            ),
            setting_row(
                "System keyring",
                Some("OS credential store"),
                text(if s.secret_store_ready {
                    "Ready"
                } else {
                    "Unavailable"
                })
                .font(k.ty.caption().mono())
                .color(if s.secret_store_ready {
                    success_color(k)
                } else {
                    warning_color(k)
                }),
                k,
            ),
        ],
    );

    let transfer_btns = row()
        .gap(8.0)
        .center_y()
        .child(
            Button::new("Export settings")
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Regular)
                .on_press(|st: &mut AppState| st.request_export_settings())
                .build(k)
                .key("storage-export-settings-btn"),
        )
        .child(
            Button::new("Import settings")
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Regular)
                .on_press(|st: &mut AppState| st.request_import_settings())
                .build(k)
                .key("storage-import-settings-btn"),
        );

    let desktop_backup_btn = Button::new(if s.desktop_backup_in_flight {
        "Exporting…"
    } else {
        "Export desktop backup"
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
        "Restore backup…"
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
    let last_backup_controls = row()
        .gap(10.0)
        .center_y()
        .child(
            text(last_backup_label)
                .font(k.ty.caption().mono())
                .color(k.c.text_muted)
                .key("storage-last-auto-backup-label"),
        )
        .child(
            Button::new(if s.auto_backup_in_flight {
                "Backing up…"
            } else {
                "Back up now"
            })
            .variant(ButtonVariant::Neutral)
            .control_size(ControlSize::Small)
            .disabled(s.auto_backup_in_flight)
            .on_press(|st: &mut AppState| st.request_run_auto_backup_now())
            .build(k)
            .key("storage-auto-backup-now-btn"),
        );

    let retention_count_controls = row()
        .gap(6.0)
        .center_y()
        .child(
            TextInput::new(&s.backup_retention_input)
                .label("Backup retention count")
                .placeholder("7")
                .width(Some(64.0))
                .invalid(s.backup_retention_error.is_some())
                .on_edit(|st: &mut AppState| &mut st.backup_retention_input)
                .on_change(|st: &mut AppState, _| st.backup_retention_error = None)
                .on_submit(|st: &mut AppState, _| st.save_backup_retention_input())
                .build(k)
                .key("storage-backup-retention-input"),
        )
        .child(text("snapshots").font(k.ty.small).color(k.c.text_faint))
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

    let backup_action_btns = row()
        .gap(8.0)
        .center_y()
        .child(desktop_backup_btn)
        .child(restore_backup_btn);

    let backups_card = group_card(
        k,
        vec![
            setting_row(
                "Automatic backups",
                Some(
                    "Create verified WAL-safe SQLite snapshots automatically on schedule. Local backups are unencrypted.",
                ),
                auto_backup_switch,
                k,
            ),
            setting_row(
                "Backup schedule",
                Some("How often automatic snapshots run while Radar is open."),
                backup_cadence_seg,
                k,
            ),
            setting_row(
                "Last automatic backup",
                Some("Timestamp of the most recent verified scheduled snapshot."),
                last_backup_controls,
                k,
            ),
            setting_row(
                "Backup retention",
                Some(s.backup_retention_error.as_deref().unwrap_or(
                    "Keep the newest snapshots and prune older automatic backups (1–100).",
                )),
                retention_count_controls,
                k,
            ),
            stacked_setting_row(
                "Backup directory",
                Some(
                    "Defaults to backups/ next to desktop.db. Machine-local path excluded from settings export.",
                ),
                backup_dir_controls,
                k,
            ),
            stacked_setting_row(
                "Manual backup & restore",
                Some(
                    "Export a snapshot to a custom file, or validate and hot-swap a backup without restarting.",
                ),
                backup_action_btns,
                k,
            ),
        ],
    );

    let server_backup_enabled = s.monitoring_mode == MonitoringMode::Radar;
    let server_backup_desc = if server_backup_enabled {
        "Stream a consistent offline snapshot from the remote server. Backups are unencrypted."
    } else {
        "Available only in Remote mode."
    };
    let server_backup_btn = Button::new(if s.server_backup_in_flight {
        "Exporting…"
    } else {
        "Export server backup"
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
    let cutoff_controls = row()
        .gap(8.0)
        .center_y()
        .child(cutoff_seg)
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
    .label("Automatic history prune")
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
                "Prune tracked change events older than this (default 90 days · server: {} days)",
                snap.config.tracked_event_retention_days
            )
        } else {
            "Prune tracked change events older than this (default 90 days)".to_string()
        }
    });
    let retention_controls = row()
        .gap(6.0)
        .center_y()
        .child(
            TextInput::new(&s.tracked_event_retention_input)
                .label("Tracked-event retention days")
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

    let cleanup_btn = Button::new("Clean up history")
        .icon(&ic::TRASH)
        .variant(ButtonVariant::Danger)
        .control_size(ControlSize::Regular)
        .on_press(|st: &mut AppState| st.open_cleanup_history_dialog())
        .build(k)
        .key("storage-cleanup-history-btn");

    let cleanup_desc = format!(
        "Removes listings scraped more than {} days ago while protecting bookmarked, applied, tracked, proposal-linked, noted, and active-draft jobs. {}",
        s.cleanup_cutoff_days,
        s.auto_vacuum_mode.cleanup_space_note()
    );

    let data_card = group_card(
        k,
        vec![
            stacked_setting_row(
                "Settings transfer",
                Some(
                    "Export or import filter profiles, preferences, and alert rules as JSON. API keys, passwords, browser pairing, backup folder, and server URLs are excluded. Importing resets proposal sync cursors.",
                ),
                transfer_btns,
                k,
            ),
            setting_row(
                "Server backup",
                Some(server_backup_desc),
                server_backup_btn,
                k,
            ),
            stacked_setting_row(
                "Cleanup window",
                Some(s.cleanup_cutoff_error.as_deref().unwrap_or(
                    "Prune local listings scraped earlier than the selected age (1–3650 days)",
                )),
                cutoff_controls,
                k,
            ),
            setting_row(
                "Automatic history prune",
                Some(
                    "Automatically run safe job history cleanup on a schedule using the cleanup window above",
                ),
                auto_prune_seg,
                k,
            ),
            setting_row(
                "Tracked-event retention",
                Some(retention_desc.as_str()),
                retention_controls,
                k,
            ),
            setting_row(
                "Job history cleanup",
                Some(cleanup_desc.as_str()),
                cleanup_btn,
                k,
            ),
        ],
    );

    col()
        .w_full()
        .min_w(0.0)
        .gap(20.0)
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(12.0)
                .child(section_header("Local storage", None, k))
                .child(local_card),
        )
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(12.0)
                .child(section_header("Backups", None, k))
                .child(backups_card),
        )
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(12.0)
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
            text("Radar will save a pre-restore safety copy of your current database, remove stale WAL/SHM files, swap the verified backup into place, run forward migrations, reset sync cursors, and reload the UI without restarting.")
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
                "Replace & import"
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
                SettingsTab::Analytics,
                SettingsTab::Notifications,
            ],
        ),
        (
            "Models",
            &[
                SettingsTab::Providers,
                SettingsTab::Bridge,
                SettingsTab::Drafting,
                SettingsTab::Estimates,
            ],
        ),
        (
            "Workflow",
            &[
                SettingsTab::Scoring,
                SettingsTab::ApplyRules,
                SettingsTab::Prefill,
                SettingsTab::Applications,
            ],
        ),
        (
            "Monitoring",
            &[
                SettingsTab::Sources,
                SettingsTab::Server,
                SettingsTab::Network,
            ],
        ),
    ];

    let tab_key = |tab: SettingsTab| match tab {
        SettingsTab::General => "settings-tab-general",
        SettingsTab::Appearance => "settings-tab-appearance",
        SettingsTab::Inbox => "settings-tab-inbox",
        SettingsTab::Analytics => "settings-tab-analytics",
        SettingsTab::Notifications => "settings-tab-notifications",
        SettingsTab::Providers => "settings-tab-providers",
        SettingsTab::Bridge => "settings-tab-bridge",
        SettingsTab::Drafting => "settings-tab-drafting",
        SettingsTab::Estimates => "settings-tab-estimates",
        SettingsTab::Scoring => "settings-tab-scoring",
        SettingsTab::ApplyRules => "settings-tab-apply-rules",
        SettingsTab::Prefill => "settings-tab-prefill",
        SettingsTab::Applications => "settings-tab-applications",
        SettingsTab::Sources => "settings-tab-sources",
        SettingsTab::Server => "settings-tab-server",
        SettingsTab::Network => "settings-tab-network",
        SettingsTab::Maintenance => "settings-tab-maintenance",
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
        } else if tab == SettingsTab::Sources
            && let Some(c) = source_issue
        {
            r = r
                .child(spacer())
                .child(status_dot(c, 6.0).key("settings-tab-sources-dot"));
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
    if SettingsTab::Maintenance.matches_search(&query) {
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
        nav_list = nav_list.child(render_tab_row(SettingsTab::Maintenance));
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

    let pane = match s.settings_tab {
        SettingsTab::General => general_pane(s, k, layer).key("settings-pane-general"),
        SettingsTab::Appearance => appearance_pane(s, k).key("settings-pane-appearance"),
        SettingsTab::Inbox => inbox_pane(s, k).key("settings-pane-inbox"),
        SettingsTab::Analytics => analytics_pane(s, k).key("settings-pane-analytics"),
        SettingsTab::Notifications => notifications_pane(s, k).key("settings-pane-notifications"),
        SettingsTab::Providers => {
            crate::ui::settings_ai::providers_pane(s, k).key("settings-pane-providers")
        }
        SettingsTab::Bridge => {
            crate::ui::settings_ai::bridge_pane(s, k).key("settings-pane-bridge")
        }
        SettingsTab::Drafting => {
            crate::ui::settings_ai::drafting_pane(s, k, layer).key("settings-pane-drafting")
        }
        SettingsTab::Estimates => {
            crate::ui::settings_ai::estimates_pane(s, k, layer).key("settings-pane-estimates")
        }
        SettingsTab::Scoring => {
            crate::ui::settings_ai::scoring_pane(s, k, now_ms, layer).key("settings-pane-scoring")
        }
        SettingsTab::ApplyRules => {
            crate::ui::settings_apply_rules::pane(s, k, layer).key("settings-pane-apply-rules")
        }
        SettingsTab::Prefill => {
            crate::ui::settings_templates::pane(s, k).key("settings-pane-prefill")
        }
        SettingsTab::Applications => {
            crate::ui::settings_ai::applications_pane(s, k).key("settings-pane-applications")
        }
        SettingsTab::Sources => sources_pane(s, k, now_ms).key("settings-pane-sources"),
        SettingsTab::Server => server_pane(s, k).key("settings-pane-server"),
        SettingsTab::Network => network_pane(s, k).key("settings-pane-network"),
        SettingsTab::Maintenance => maintenance_pane(s, k).key("settings-pane-maintenance"),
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
                .child(
                    row()
                        .w_full()
                        .px(24.0)
                        .h(52.0)
                        .gap(12.0)
                        .center_y()
                        .child(breadcrumb)
                        .child(
                            IconButton::new(&ic::CLOSE)
                                .variant(IconButtonVariant::Ghost)
                                .control_size(ControlSize::Regular)
                                .label("Close settings")
                                .on_press(|st: &mut AppState| st.request_close_settings())
                                .build(k)
                                .key("settings-close-btn"),
                        ),
                )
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

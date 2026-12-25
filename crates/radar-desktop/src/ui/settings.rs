use crate::engine::ServerConnectionState;
use crate::signalr_client::SignalRConnectionState;
use crate::ui::inbox::format_relative_time;
use crate::ui::state::{AppState, SettingsTab};
use crate::ui::theme::{
    danger_color, health_dot_color, pill_kit, platform_status_indicator, platform_tile, status_dot,
    success_color, warning_color,
};
use radar_core::{
    HISTORY_CLEANUP_PRESETS, HealthStatus, MonitoringMode, Platform, PlatformHealth,
    SettingsImportMode, ThemeMode, is_within_cairo_window,
};
use rune::{El, ScrollSpec, TextEdit, Tx, col, el, icon, row, spacer, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Callout, ControlSize, Dialog, Divider, IconButton,
    IconButtonVariant, Keybind, Kit, ScrollBar, SegmentedControl, Spinner, Switch, TextInput,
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
) -> (String, String) {
    if !platform_enabled {
        let detail = if local_on {
            "Disabled · Local IP saved"
        } else {
            "Disabled on desktop"
        };
        return ("Disabled".into(), detail.into());
    }
    if s.monitoring_mode == MonitoringMode::SignalR && !local_on {
        return match &s.signalr_state {
            SignalRConnectionState::NotConfigured => (
                "Not configured".into(),
                "Set a SignalR server URL in Server".into(),
            ),
            SignalRConnectionState::Disconnected => (
                "Disconnected".into(),
                "Waiting to connect to SignalR server".into(),
            ),
            SignalRConnectionState::Connecting { .. } => {
                ("Connecting…".into(), "Awaiting SignalR handshake".into())
            }
            SignalRConnectionState::Error { .. } => {
                ("Unavailable".into(), "SignalR server unreachable".into())
            }
            SignalRConnectionState::Connected { providers, .. } => {
                if !providers.contains(&plat) {
                    (
                        "Not provided".into(),
                        "Not provided by SignalR server · enable Local IP to scrape".into(),
                    )
                } else {
                    let count = s.signalr_job_counts.get(&plat).copied().unwrap_or(0);
                    (
                        "SignalR live".into(),
                        format!("Provided by SignalR server · {count} stored"),
                    )
                }
            }
        };
    }
    if s.monitoring_mode == MonitoringMode::Local {
        if !local_on {
            return ("Paused".into(), "Disabled in Local mode".into());
        }
        if s.local_paused {
            return ("Paused".into(), "Local scraping paused".into());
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
        SettingsTab::Appearance => &ic::APPEARANCE,
        SettingsTab::Notifications => &ic::NOTIFICATIONS,
        SettingsTab::Server => &ic::SERVER,
        SettingsTab::Sources => &ic::GLOBE,
        SettingsTab::Storage => &ic::LOCK,
        SettingsTab::Templates => &ic::FILE_DOCUMENT,
        SettingsTab::Drafting => &ic::SLIDERS,
    }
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
        .on_pick(|st: &mut AppState, i: usize, _: &mut Tx| {
            st.set_theme_mode(ThemeMode::from_index(i));
        })
        .build(&theme_pill_k);

    group_card(
        k,
        vec![
            setting_row(
                "Theme",
                Some("Defaults to Auto following KDE Plasma"),
                theme_seg,
                k,
            ),
            setting_row(
                "Reduce motion",
                Some("Disable sidebar and modal spring animations"),
                Switch::new(s.reduce_motion)
                    .key("settings-reduce-motion")
                    .label("Reduce motion")
                    .hide_label()
                    .on_toggle(|st: &mut AppState| st.reduce_motion = !st.reduce_motion)
                    .build(k),
                k,
            ),
        ],
    )
}

fn notifications_pane(s: &AppState, k: &Kit) -> El {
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
        test_btn_builder =
            test_btn_builder.leading(Spinner::new().size(11.0).color(k.c.text_muted).build(k));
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

    group_card(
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
    )
}

fn server_pane(s: &AppState, k: &Kit) -> El {
    let mode_pill_k = pill_kit(k, 28.0, 12.0);
    let mode_seg = SegmentedControl::new(
        &["Radar server", "SignalR server", "Local"],
        Some(s.monitoring_mode.index()),
    )
    .key("monitoring-mode-seg")
    .label("Monitoring mode")
    .segment_key(0, "mode-radar")
    .segment_key(1, "mode-signalr")
    .segment_key(2, "mode-local")
    .fit()
    .on_pick(|st: &mut AppState, i: usize, _: &mut Tx| {
        st.set_monitoring_mode(MonitoringMode::from_index(i));
    })
    .build(&mode_pill_k);

    let mut stack = col().w_full().gap(12.0).child(group_card(
        k,
        vec![setting_row(
            "Monitoring mode",
            Some("Only one monitoring mode runs at a time"),
            mode_seg,
            k,
        )],
    ));

    match s.monitoring_mode {
        MonitoringMode::Radar => stack = stack.child(radar_server_section(s, k)),
        MonitoringMode::SignalR => stack = stack.child(signalr_server_section(s, k)),
        MonitoringMode::Local => stack = stack.child(local_mode_section(s, k)),
    }
    stack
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

    let url_controls = row()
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
                Spinner::new().size(11.0).color(k.c.text_muted).build(k)
            } else {
                el().size(0.0, 0.0).a11y_hidden()
            })
            .on_press(|st: &mut AppState| st.save_server_url())
            .build(k)
            .key("server-url-save"),
        );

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

    let mut stack = col().w_full().gap(12.0);
    if let Some(err) = &s.server_url_error {
        stack = stack.child(
            Callout::danger()
                .role("alert")
                .title("Invalid server URL")
                .description(err.clone())
                .wrap_anywhere()
                .build(k)
                .key("server-url-error-callout"),
        );
    } else if let ServerConnectionState::Error { url, message } = &s.connection_state {
        stack = stack.child(
            Callout::danger()
                .role("alert")
                .title(if url.is_empty() {
                    "Cannot reach remote server".to_string()
                } else {
                    format!("Cannot reach {url}")
                })
                .description(message.clone())
                .wrap_anywhere()
                .trailing(
                    Button::new("Retry")
                        .icon(&ic::REFRESH)
                        .variant(ButtonVariant::Neutral)
                        .on_press(|st: &mut AppState| st.retry_server_connect())
                        .build(k)
                        .key("server-retry-btn"),
                )
                .build(k)
                .key("server-error-callout"),
        );
    } else if let (ServerConnectionState::Connected { .. }, Some(snap)) =
        (&s.connection_state, &s.server_health)
        && !snap.config.global_paused
        && !is_within_cairo_window(
            snap.server_time,
            &snap.config.window_start_eet,
            &snap.config.window_end_eet,
        )
    {
        stack = stack.child(
            Callout::info()
                .role("status")
                .title("Outside server scrape window")
                .description(format!(
                    "Scheduled for {}–{} Cairo time",
                    snap.config.window_start_eet, snap.config.window_end_eet
                ))
                .build(k)
                .key("server-window-callout"),
        );
    }

    stack.child(group_card(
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
}

fn signalr_server_section(s: &AppState, k: &Kit) -> El {
    let is_connecting = matches!(s.signalr_state, SignalRConnectionState::Connecting { .. });
    let (status_text, provider_summary) = match &s.signalr_state {
        SignalRConnectionState::NotConfigured => (
            "Not configured".to_string(),
            "Enter a SignalR server base URL to connect".to_string(),
        ),
        SignalRConnectionState::Disconnected => (
            "Disconnected".to_string(),
            "Not yet connected to SignalR server".to_string(),
        ),
        SignalRConnectionState::Connecting { .. } => (
            "Connecting…".to_string(),
            "Checking /health and negotiating SignalR".to_string(),
        ),
        SignalRConnectionState::Error { .. } => (
            "Connection error".to_string(),
            "Will retry automatically with backoff".to_string(),
        ),
        SignalRConnectionState::Connected { providers, .. } => {
            let names: Vec<&'static str> = Platform::ALL
                .into_iter()
                .filter(|p| providers.contains(p))
                .map(Platform::display_name)
                .collect();
            let summary = if names.is_empty() {
                "None advertised".to_string()
            } else {
                names.join(", ")
            };
            ("Connected (SignalR WebSocket)".to_string(), summary)
        }
    };

    let url_controls = row()
        .gap(6.0)
        .center_y()
        .child(
            TextInput::new(&s.signalr_url_input)
                .label("SignalR server base URL")
                .placeholder("http://100.64.0.2:5000")
                .width(Some(240.0))
                .invalid(s.signalr_url_error.is_some())
                .on_edit(|st: &mut AppState| &mut st.signalr_url_input)
                .on_change(|st: &mut AppState, _| st.signalr_url_error = None)
                .on_submit(|st: &mut AppState, _| st.save_signalr_url())
                .build(k)
                .key("signalr-url"),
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
                Spinner::new().size(11.0).color(k.c.text_muted).build(k)
            } else {
                el().size(0.0, 0.0).a11y_hidden()
            })
            .on_press(|st: &mut AppState| st.save_signalr_url())
            .build(k)
            .key("signalr-url-save"),
        );

    let mut stack = col().w_full().gap(12.0);
    if let Some(err) = &s.signalr_url_error {
        stack = stack.child(
            Callout::danger()
                .role("alert")
                .title("Invalid SignalR server URL")
                .description(err.clone())
                .wrap_anywhere()
                .build(k)
                .key("signalr-url-error-callout"),
        );
    } else if let SignalRConnectionState::Error { url, message } = &s.signalr_state {
        stack = stack.child(
            Callout::danger()
                .role("alert")
                .title(if url.is_empty() {
                    "Cannot reach SignalR server".to_string()
                } else {
                    format!("Cannot reach {url}")
                })
                .description(message.clone())
                .wrap_anywhere()
                .trailing(
                    Button::new("Retry")
                        .icon(&ic::REFRESH)
                        .variant(ButtonVariant::Neutral)
                        .on_press(|st: &mut AppState| st.save_signalr_url())
                        .build(k)
                        .key("signalr-retry-btn"),
                )
                .build(k)
                .key("signalr-error-callout"),
        );
    }

    stack
        .child(group_card(
            k,
            vec![
                setting_row(
                    "SignalR server URL",
                    Some("Base server URL only — do not append /jobNotificationHub"),
                    url_controls,
                    k,
                ),
                setting_row(
                    "SignalR status",
                    Some(&status_text),
                    text(provider_summary)
                        .font(k.ty.small)
                        .color(k.c.text_muted)
                        .wrap(),
                    k,
                ),
            ],
        ))
        .child(
            Callout::info()
                .role("status")
                .title("SignalR server feature scope")
                .description(
                    "Offline job catch-up, remote pause, and remote schedule controls are not supported by SignalR server. Your Radar server sync cursor stays frozen while in SignalR mode.",
                )
                .build(k)
                .key("signalr-scope-callout"),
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

    let fallback_color = if s.browser_fallback_status.is_available() {
        success_color(k)
    } else {
        k.c.text_faint
    };

    group_card(
        k,
        vec![
            setting_row(
                "Local scraping",
                Some(if s.local_paused {
                    "Paused — no local marketplace requests will run"
                } else {
                    "Polling directly from this computer (30–45s jittered)"
                }),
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
            setting_row(
                "Headless browser fallback",
                Some("Used automatically when AWS WAF challenges appear"),
                text(s.browser_fallback_status.summary())
                    .font(k.ty.small.mono())
                    .color(fallback_color)
                    .wrap(),
                k,
            ),
        ],
    )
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
            let (health, local_on) = s.platform_health_record(plat);
            let status = s.platform_effective_health(plat);
            let (code, mut detail) =
                format_source_line(s, plat, platform_enabled, local_on, health, status);
            if platform_enabled && alerts_muted {
                detail.push_str(" · Alerts muted");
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
            let (alerts_toggle_key, local_toggle_key, enabled_toggle_key) = match plat {
                Platform::Mostaql => ("src-alerts-mostaql", "fb-mostaql", "src-enabled-mostaql"),
                Platform::Khamsat => ("src-alerts-khamsat", "fb-khamsat", "src-enabled-khamsat"),
                Platform::Nafezly => ("src-alerts-nafezly", "fb-nafezly", "src-enabled-nafezly"),
                Platform::Kafiil => ("src-alerts-kafiil", "fb-kafiil", "src-enabled-kafiil"),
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

            let alerts_control = row()
                .gap(6.0)
                .center_y()
                .opacity(if platform_enabled { 1.0 } else { 0.45 })
                .child(
                    text("Alerts")
                        .font(k.ty.small)
                        .color(if platform_enabled && !alerts_muted {
                            k.c.text_muted
                        } else {
                            k.c.text_faint
                        })
                        .single_line(),
                )
                .child(
                    Switch::new(!alerts_muted)
                        .key(alerts_toggle_key)
                        .label(format!("{} alerts", plat.display_name()))
                        .hide_label()
                        .disabled(!platform_enabled)
                        .on_toggle(move |st: &mut AppState| st.toggle_platform_alerts_muted(plat))
                        .build(k),
                );

            let local_ip_control = row()
                .gap(6.0)
                .center_y()
                .opacity(if platform_enabled { 1.0 } else { 0.45 })
                .child(
                    text("Local IP")
                        .font(k.ty.small)
                        .color(if platform_enabled && local_on {
                            k.c.text_muted
                        } else {
                            k.c.text_faint
                        })
                        .single_line(),
                )
                .child(
                    Switch::new(local_on)
                        .key(local_toggle_key)
                        .label(format!("{} local IP fallback", plat.display_name()))
                        .hide_label()
                        .disabled(!platform_enabled)
                        .on_toggle(move |st: &mut AppState| st.toggle_local_scraper(plat))
                        .build(k),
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

            let trailing_controls = if s.monitoring_mode == MonitoringMode::Local {
                row()
                    .gap(12.0)
                    .center_y()
                    .child(alerts_control)
                    .child(el().w(1.0).h(16.0).fill(k.c.border_muted).a11y_hidden())
                    .child(enabled_control)
            } else {
                row()
                    .gap(12.0)
                    .center_y()
                    .child(alerts_control)
                    .child(el().w(1.0).h(16.0).fill(k.c.border_muted).a11y_hidden())
                    .child(local_ip_control)
                    .child(el().w(1.0).h(16.0).fill(k.c.border_muted).a11y_hidden())
                    .child(enabled_control)
            };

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
                        .child(trailing_controls),
                );

            if let Some(gap) = active_gap {
                let dismiss_btn = Button::new("Dismiss")
                    .variant(ButtonVariant::Neutral)
                    .control_size(ControlSize::Small)
                    .on_press(move |st: &mut AppState| st.dismiss_coverage_warning(plat))
                    .build(k)
                    .key(format!("src-dismiss-gap-{}", plat.as_str()));
                item = item.child(
                    Callout::warning()
                        .child(
                            row()
                                .w_full()
                                .min_w(0.0)
                                .gap(12.0)
                                .center_y()
                                .child(
                                    text(gap.message.clone())
                                        .font(k.ty.small)
                                        .color(k.c.warning.fg)
                                        .grow(1.0)
                                        .min_w(0.0)
                                        .wrap(),
                                )
                                .child(dismiss_btn),
                        )
                        .build(k)
                        .key(format!("src-gap-callout-{}", plat.as_str())),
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
}

fn storage_pane(s: &AppState, k: &Kit) -> El {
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
                "KWallet",
                Some("Secret Service keyring"),
                text(if s.kwallet_ready {
                    "Ready"
                } else {
                    "Unavailable"
                })
                .font(k.ty.caption().mono())
                .color(if s.kwallet_ready {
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

    let server_backup_enabled = s.monitoring_mode == MonitoringMode::Radar;
    let server_backup_desc = if server_backup_enabled {
        "Stream a consistent offline snapshot from the Radar server. Backups are unencrypted."
    } else {
        "Available only in Radar server mode."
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
        .position(|d| *d == s.cleanup_cutoff_days)
        .unwrap_or(2);
    let cutoff_seg = SegmentedControl::new(&["30d", "60d", "90d", "180d"], Some(selected_idx))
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
        .build(&pill_k);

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
            setting_row(
                "Settings transfer",
                Some(
                    "Export or import filter profiles, preferences, and alert rules as JSON. API keys, passwords, browser pairing, and server URLs are excluded. Importing resets proposal sync cursors.",
                ),
                transfer_btns,
                k,
            ),
            setting_row(
                "Desktop backup",
                Some(
                    "Save a consistent offline SQLite snapshot to a new file. Local backups are unencrypted.",
                ),
                desktop_backup_btn,
                k,
            ),
            setting_row(
                "Server backup",
                Some(server_backup_desc),
                server_backup_btn,
                k,
            ),
            setting_row(
                "Cleanup window",
                Some("Prune local listings scraped earlier than the selected age"),
                cutoff_seg,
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
                .child(section_header("Data", None, k))
                .child(data_card),
        )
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
        .build(&pill_k);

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
            Callout::warning()
                .role("alert")
                .title("Persona limit exceeded in Merge mode")
                .description("Merging these personas would exceed the 10-persona cap. Choose Replace mode instead.")
                .build(k)
                .key("import-settings-persona-limit-warning"),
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
    let modal_w = (win_w - 48.0).clamp(780.0, 960.0);
    let modal_h = (win_h - 48.0).clamp(540.0, 680.0);

    let conn_dot = match s.monitoring_mode {
        MonitoringMode::Radar => match &s.connection_state {
            ServerConnectionState::Connected { .. } => success_color(k),
            ServerConnectionState::Connecting { .. } => warning_color(k),
            ServerConnectionState::Error { .. } | ServerConnectionState::Disconnected => {
                danger_color(k)
            }
        },
        MonitoringMode::SignalR => match &s.signalr_state {
            SignalRConnectionState::Connected { .. } => success_color(k),
            SignalRConnectionState::Connecting { .. } => warning_color(k),
            SignalRConnectionState::Error { .. } => danger_color(k),
            SignalRConnectionState::NotConfigured | SignalRConnectionState::Disconnected => {
                k.c.icon_faint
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

    let mut nav = col()
        .key("settings-nav")
        .w(196.0)
        .h_full()
        .fill(k.c.page)
        .px(12.0)
        .py(16.0)
        .gap(4.0)
        .child(
            row()
                .w_full()
                .px(8.0)
                .pb(12.0)
                .center_y()
                .child(text("Settings").font(k.ty.body_medium).color(k.c.text_base))
                .child(spacer())
                .child(Keybind::new(&["Esc"]).build(k)),
        );

    for tab in SettingsTab::ALL {
        let selected = s.settings_tab == tab;
        let key = match tab {
            SettingsTab::Appearance => "settings-tab-appearance",
            SettingsTab::Notifications => "settings-tab-notifications",
            SettingsTab::Server => "settings-tab-server",
            SettingsTab::Sources => "settings-tab-sources",
            SettingsTab::Storage => "settings-tab-storage",
            SettingsTab::Templates => "settings-tab-templates",
            SettingsTab::Drafting => "settings-tab-drafting",
        };
        let mut r = row()
            .key(key)
            .role("tab")
            .label(tab.label())
            .w_full()
            .h(30.0)
            .px(8.0)
            .gap(8.0)
            .center_y()
            .radius(k.radius.md)
            .cursor(rune::Cursor::Pointer)
            .on_press(move |st: &mut AppState| st.request_switch_settings_tab(tab))
            .child(icon(tab_icon(tab), 14.0).color(if selected {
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
        let item = if selected {
            r.fill(k.c.layer_03)
        } else {
            k.hover_surface(r, rune::Color::TRANSPARENT, k.c.hover, false, true)
        };
        nav = nav.child(item);
    }

    let pane = match s.settings_tab {
        SettingsTab::Appearance => appearance_pane(s, k).key("settings-pane-appearance"),
        SettingsTab::Notifications => notifications_pane(s, k).key("settings-pane-notifications"),
        SettingsTab::Server => server_pane(s, k).key("settings-pane-server"),
        SettingsTab::Sources => sources_pane(s, k, now_ms).key("settings-pane-sources"),
        SettingsTab::Storage => storage_pane(s, k).key("settings-pane-storage"),
        SettingsTab::Templates => {
            crate::ui::settings_templates::pane(s, k).key("settings-pane-templates")
        }
        SettingsTab::Drafting => {
            crate::ui::settings_ai::pane(s, k, layer).key("settings-pane-drafting")
        }
    };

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
                        .pt(20.0)
                        .pb(16.0)
                        .gap(12.0)
                        .center_y()
                        .child(
                            col()
                                .gap(2.0)
                                .grow(1.0)
                                .min_w(0.0)
                                .child(
                                    text(s.settings_tab.title())
                                        .font(k.ty.body_medium)
                                        .color(k.c.text_base),
                                )
                                .child(
                                    text(s.settings_tab.description())
                                        .font(k.ty.small)
                                        .color(k.c.text_faint),
                                ),
                        )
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
                        .child(col().w_full().padding(20.0).child(pane))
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

use crate::engine::ServerConnectionState;
use crate::ui::state::{AppState, SettingsTab};
use crate::ui::theme::{
    danger_color, health_dot_color, pill_kit, platform_status_indicator, platform_tile, status_dot,
    success_color, warning_color,
};
use radar_core::{HealthStatus, Platform, PlatformHealth, ThemeMode, is_within_eet_window};
use rune::{El, ScrollSpec, TextEdit, Tx, col, el, icon, row, spacer, text};
use rune_kit::{
    Button, ButtonVariant, Callout, ControlSize, Dialog, Divider, IconButton, IconButtonVariant,
    Keybind, Kit, ScrollBar, SegmentedControl, Spinner, Switch, TextInput,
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
                    && !is_within_eet_window(
                        snap.server_time,
                        &snap.config.window_start_eet,
                        &snap.config.window_end_eet,
                    )
                {
                    return (
                        "Idle".into(),
                        format!(
                            "Waiting for {}–{} EET",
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
    let mut backoff = false;
    for plat in Platform::ALL {
        if !s.is_platform_enabled(plat) {
            continue;
        }
        let local_entry = s.local_fallbacks.iter().find(|e| e.platform == plat);
        let st = if local_entry.is_some_and(|e| e.enabled) {
            local_entry
                .map(|e| e.health.status)
                .unwrap_or(HealthStatus::Idle)
        } else {
            s.server_health
                .as_ref()
                .and_then(|snap| snap.platforms.iter().find(|h| h.platform == plat))
                .map(|h| h.status)
                .unwrap_or(HealthStatus::Idle)
        };
        match st {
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

    group_card(
        k,
        vec![
            setting_row(
                "Desktop alerts",
                Some("OS popups for new jobs (or matched jobs when filters are active)"),
                Switch::new(!s.alerts_paused)
                    .key("settings-alerts-toggle")
                    .label("Desktop alerts")
                    .hide_label()
                    .on_toggle(|st: &mut AppState| st.toggle_alerts_paused())
                    .build(k),
                k,
            ),
            setting_row(
                "Quiet hours (EET)",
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
            "Window start (EET)",
            &s.server_start_input,
            k,
            |st| &mut st.server_start_input,
            |st, _| st.save_server_schedule(),
        ))
        .child(text("–").font(k.ty.ui).color(k.c.text_faint))
        .child(time_input(
            "server-end",
            "Window end (EET)",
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
        && !is_within_eet_window(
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
                    "Scheduled for {}–{} EET",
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
            setting_row("12h EET window", None, schedule_controls, k),
        ],
    ))
}

fn sources_pane(s: &AppState, k: &Kit) -> El {
    let rows = Platform::ALL
        .into_iter()
        .map(|plat| {
            let platform_enabled = s.is_platform_enabled(plat);
            let local_entry = s.local_fallbacks.iter().find(|e| e.platform == plat);
            let local_on = local_entry.is_some_and(|e| e.enabled);
            let health = if local_on {
                local_entry.map(|e| &e.health)
            } else {
                s.server_health
                    .as_ref()
                    .and_then(|snap| snap.platforms.iter().find(|h| h.platform == plat))
            };
            let status = if !platform_enabled
                || (!local_on
                    && matches!(s.connection_state, ServerConnectionState::Connected { .. })
                    && s.server_health
                        .as_ref()
                        .is_some_and(|snap| !snap.config.is_platform_enabled(plat)))
            {
                HealthStatus::Disabled
            } else {
                health.map(|h| h.status).unwrap_or(HealthStatus::Idle)
            };
            let (code, detail) =
                format_source_line(s, plat, platform_enabled, local_on, health, status);
            let dot_color = health_dot_color(status, k);
            let indicator_key = if status == HealthStatus::Disabled {
                format!("status-ring-{}", plat.as_str())
            } else {
                format!("status-dot-{}", plat.as_str())
            };
            let (local_toggle_key, enabled_toggle_key) = match plat {
                Platform::Mostaql => ("fb-mostaql", "src-enabled-mostaql"),
                Platform::Khamsat => ("fb-khamsat", "src-enabled-khamsat"),
                Platform::Nafezly => ("fb-nafezly", "src-enabled-nafezly"),
                Platform::Kafiil => ("fb-kafiil", "src-enabled-kafiil"),
            };

            let info_cluster = row()
                .grow(1.0)
                .min_w(0.0)
                .gap(12.0)
                .center_y()
                .opacity(if platform_enabled { 1.0 } else { 0.55 })
                .child(platform_tile(plat, 18.0, k))
                .child(
                    col()
                        .gap(1.0)
                        .grow(1.0)
                        .min_w(0.0)
                        .child(
                            row()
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
                                ),
                        )
                        .child(
                            text(detail)
                                .font(k.ty.small)
                                .color(k.c.text_faint)
                                .truncate(),
                        ),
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
                        .on_toggle(move |st: &mut AppState| st.toggle_local_fallback(plat))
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

            row()
                .key(format!("health-row-{}", plat.as_str()))
                .w_full()
                .min_w(0.0)
                .px(16.0)
                .py(14.0)
                .gap(12.0)
                .center_y()
                .child(info_cluster)
                .child(
                    row()
                        .gap(12.0)
                        .center_y()
                        .child(local_ip_control)
                        .child(el().w(1.0).h(16.0).fill(k.c.border_muted).a11y_hidden())
                        .child(enabled_control),
                )
        })
        .collect();

    group_card(k, rows)
}

fn storage_pane(s: &AppState, k: &Kit) -> El {
    group_card(
        k,
        vec![
            setting_row(
                "SQLite WAL",
                Some("Local offline archive"),
                text("Active")
                    .font(k.ty.caption().mono())
                    .color(success_color(k)),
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
    )
}

/// Builds the T3 Code–style 2-pane modal Settings dialog (`rune_kit::Dialog`).
pub fn build_dialog(s: &AppState, k: &Kit, win_w: f32, win_h: f32, layer: &mut Vec<El>) {
    if !s.settings_open {
        return;
    }
    let modal_w = (win_w - 48.0).clamp(780.0, 960.0);
    let modal_h = (win_h - 48.0).clamp(540.0, 680.0);

    let conn_dot = match &s.connection_state {
        ServerConnectionState::Connected { .. } => success_color(k),
        ServerConnectionState::Connecting { .. } => warning_color(k),
        ServerConnectionState::Error { .. } | ServerConnectionState::Disconnected => {
            danger_color(k)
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
            .on_press(move |st: &mut AppState| st.settings_tab = tab)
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
        SettingsTab::Sources => sources_pane(s, k).key("settings-pane-sources"),
        SettingsTab::Storage => storage_pane(s, k).key("settings-pane-storage"),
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
                                .on_press(|st: &mut AppState| st.settings_open = false)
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
        .on_close(|st: &mut AppState| st.settings_open = false)
        .child(body)
        .build(k, layer);
}

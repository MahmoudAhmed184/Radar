use crate::ui::state::AppState;
use crate::ui::theme::{MONO_XS, PAGE_TITLE, health_badge_variant, platform_tile, section_card};
use radar_core::{HealthStatus, Platform};
use rune::{El, GridTrack, TextEdit, col, el, icon, row, text};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Kit, Switch, TextInput};
use rune_theme_opencode::icons as ic;

fn time_input(
    key: &'static str,
    label: &'static str,
    width: f32,
    edit: &TextEdit,
    k: &Kit,
    accessor: impl for<'a> Fn(&'a mut AppState) -> &'a mut TextEdit + 'static,
) -> El {
    TextInput::new(edit)
        .label(label)
        .width(Some(width))
        .on_edit(accessor)
        .build(k)
        .key(key)
}

pub fn view(s: &AppState, k: &Kit, hair: f32, compact: bool) -> El {
    let server_paused = s
        .server_health
        .as_ref()
        .is_some_and(|h| h.config.global_paused);

    let header = col()
        .w_full()
        .gap(2.0)
        .child(
            text("Settings & Health")
                .font(PAGE_TITLE)
                .color(k.c.text_base),
        )
        .child(
            text("Quiet hours, Tailscale server controls, platform scraper health, and local storage.")
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .w_full()
                .wrap(),
        );

    let time_w = if compact { 66.0 } else { 74.0 };
    let field_gap = if compact { 6.0 } else { 8.0 };
    let label_pr = if compact { 2.0 } else { 4.0 };

    let quiet_card = section_card(
        k,
        hair,
        "section-quiet",
        "Desktop Quiet Hours (EET)",
        None,
        vec![
            row()
                .key("quiet-toggle-row")
                .w_full()
                .py(12.0)
                .gap(12.0)
                .center_y()
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text("Suppress popups")
                                .font(k.ty.ui_medium)
                                .color(k.c.text_base),
                        )
                        .child(
                            text("Matched jobs still save to Unread and update the tray badge without replay.")
                                .font(k.ty.small)
                                .color(k.c.text_muted)
                                .w_full()
                                .wrap(),
                        ),
                )
                .child(
                    Switch::new(s.quiet_hours.enabled)
                        .label("Quiet Hours Enabled")
                        .hide_label()
                        .on_toggle(|st: &mut AppState| {
                            st.quiet_hours.enabled = !st.quiet_hours.enabled;
                            st.save_quiet_hours();
                        })
                        .build(k)
                        .key("quiet-toggle"),
                ),
            row()
                .key("quiet-window-row")
                .w_full()
                .py(12.0)
                .gap(8.0)
                .center_y()
                .justify_between()
                .child(
                    row()
                        .gap(field_gap)
                        .center_y()
                        .child(
                            text("Window")
                                .key("quiet-window-label")
                                .font(k.ty.ui_medium)
                                .color(k.c.text_muted)
                                .single_line()
                                .pr(label_pr),
                        )
                        .child(time_input(
                            "quiet-start",
                            "Quiet Hours Start",
                            time_w,
                            &s.quiet_start_input,
                            k,
                            |st| &mut st.quiet_start_input,
                        ))
                        .child(text("–").font(k.ty.ui).color(k.c.text_faint))
                        .child(time_input(
                            "quiet-end",
                            "Quiet Hours End",
                            time_w,
                            &s.quiet_end_input,
                            k,
                            |st| &mut st.quiet_end_input,
                        )),
                )
                .child(
                    Button::new("Save")
                        .variant(ButtonVariant::Neutral)
                        .control_size(ControlSize::Regular)
                        .on_press(|st: &mut AppState| st.save_quiet_hours())
                        .build(k)
                        .key("quiet-save"),
                ),
        ],
    );

    let remote_card = section_card(
        k,
        hair,
        "section-remote",
        "Remote Server (Tailscale)",
        Some(
            Button::new(if server_paused {
                "Resume Scraping"
            } else {
                "Pause Scraping"
            })
            .variant(if server_paused {
                ButtonVariant::Contrast
            } else {
                ButtonVariant::Neutral
            })
            .control_size(ControlSize::Small)
            .on_press(|st: &mut AppState| st.toggle_server_pause())
            .build(k)
            .key("server-pause-toggle"),
        ),
        vec![
            row()
                .key("server-url-row")
                .w_full()
                .py(12.0)
                .gap(8.0)
                .center_y()
                .child(
                    col().grow(1.0).min_w(0.0).child(
                        TextInput::new(&s.server_url_input)
                            .label("Tailscale Server URL")
                            .leading_icon(&ic::SERVER)
                            .width(None)
                            .on_edit(|st: &mut AppState| &mut st.server_url_input)
                            .build(k)
                            .key("server-url"),
                    ),
                )
                .child(
                    Button::new("Connect")
                        .variant(ButtonVariant::Neutral)
                        .control_size(ControlSize::Regular)
                        .on_press(|st: &mut AppState| st.save_server_url())
                        .build(k)
                        .key("server-url-save"),
                ),
            row()
                .key("server-window-row")
                .w_full()
                .py(12.0)
                .gap(8.0)
                .center_y()
                .justify_between()
                .child(
                    row()
                        .gap(field_gap)
                        .center_y()
                        .child(
                            text("12h Window")
                                .key("server-window-label")
                                .font(k.ty.ui_medium)
                                .color(k.c.text_muted)
                                .single_line()
                                .pr(label_pr),
                        )
                        .child(time_input(
                            "server-start",
                            "Window Start (EET)",
                            time_w,
                            &s.server_start_input,
                            k,
                            |st| &mut st.server_start_input,
                        ))
                        .child(text("–").font(k.ty.ui).color(k.c.text_faint))
                        .child(time_input(
                            "server-end",
                            "Window End (EET)",
                            time_w,
                            &s.server_end_input,
                            k,
                            |st| &mut st.server_end_input,
                        )),
                )
                .child(
                    Button::new("Update")
                        .variant(ButtonVariant::Contrast)
                        .control_size(ControlSize::Regular)
                        .on_press(|st: &mut AppState| st.save_server_schedule())
                        .build(k)
                        .key("server-schedule-save"),
                ),
        ],
    );

    let health_rows: Vec<El> = Platform::ALL
        .into_iter()
        .map(|plat| {
            let local_entry = s.local_fallbacks.iter().find(|e| e.platform == plat);
            let local_on = local_entry.is_some_and(|e| e.enabled);
            let health = if local_on {
                local_entry.map(|e| &e.health)
            } else {
                s.server_health
                    .as_ref()
                    .and_then(|snap| snap.platforms.iter().find(|h| h.platform == plat))
            };
            let status = health.map(|h| h.status).unwrap_or(HealthStatus::Idle);
            let http_str = health
                .and_then(|h| h.last_http_status)
                .map(|c| format!("HTTP {c}"))
                .unwrap_or_else(|| "No probe yet".into());
            let err_str = health
                .and_then(|h| h.last_error.as_deref())
                .unwrap_or("Operating normally");
            let counts = health
                .map(|h| {
                    format!(
                        "blocks: {} · zeros: {} · saved: {}",
                        h.consecutive_http_failures, h.consecutive_zero_parses, h.total_inserted
                    )
                })
                .unwrap_or_else(|| "—".into());

            let toggle_key = match plat {
                Platform::Mostaql => "fb-mostaql",
                Platform::Khamsat => "fb-khamsat",
                Platform::Nafezly => "fb-nafezly",
                Platform::Kafiil => "fb-kafiil",
            };

            row()
                .key(format!("health-row-{}", plat.as_str()))
                .w_full()
                .py(11.0)
                .gap(14.0)
                .center_y()
                .child(platform_tile(plat, 20.0, k))
                .child(
                    col()
                        .w(110.0)
                        .gap(1.0)
                        .child(
                            text(plat.display_name())
                                .font(k.ty.ui_medium)
                                .color(k.c.text_base),
                        )
                        .child(
                            text(if local_on { "Local IP" } else { "Azure Server" })
                                .font(k.ty.small)
                                .color(if local_on {
                                    k.c.info.fg
                                } else {
                                    k.c.text_faint
                                }),
                        ),
                )
                .child(
                    row().w(84.0).center_y().child(
                        Badge::new(status.as_str().to_uppercase())
                            .variant(health_badge_variant(status))
                            .mono()
                            .build(k),
                    ),
                )
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text(format!("{http_str} — {err_str}"))
                                .font(k.ty.ui_compact)
                                .color(k.c.text_base)
                                .w_full()
                                .wrap(),
                        )
                        .child(text(counts).font(MONO_XS).color(k.c.text_faint)),
                )
                .child(
                    row()
                        .center_y()
                        .gap(8.0)
                        .child(text("Local IP").font(k.ty.small).color(k.c.text_muted))
                        .child(
                            Switch::new(local_on)
                                .label(format!("Local Fallback {}", plat.display_name()))
                                .hide_label()
                                .on_toggle(move |st: &mut AppState| st.toggle_local_fallback(plat))
                                .build(k)
                                .key(toggle_key),
                        ),
                )
        })
        .collect();

    let health_card = section_card(
        k,
        hair,
        "section-health",
        "Platform Health & Local Residential-IP Fallback",
        Some(
            Badge::new(format!("seq {}", s.last_synced_seq_id))
                .variant(BadgeVariant::Subtle)
                .mono()
                .build(k),
        ),
        health_rows,
    );

    let storage_card = section_card(
        k,
        hair,
        "section-storage",
        "Local Storage & V2 Readiness",
        None,
        vec![
            row()
                .w_full()
                .py(12.0)
                .gap(12.0)
                .center_y()
                .child(
                    row()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(10.0)
                        .center_y()
                        .child(icon(&ic::LOCK, 16.0).color(k.c.icon_muted).a11y_hidden())
                        .child(
                            col()
                                .grow(1.0)
                                .min_w(0.0)
                                .gap(2.0)
                                .child(
                                    text("SQLite WAL active")
                                        .font(k.ty.ui_medium)
                                        .color(k.c.text_base),
                                )
                                .child(
                                    text("Reserved v2 tables: past_proposals, default_templates, system_prompts, drafts")
                                        .font(MONO_XS)
                                        .color(k.c.text_faint)
                                        .w_full()
                                        .wrap(),
                                ),
                        ),
                )
                .child(
                    row()
                        .gap(6.0)
                        .center_y()
                        .child(
                            Badge::new(if s.kwallet_ready {
                                "KWallet Ready"
                            } else {
                                "KWallet Unavailable"
                            })
                            .icon(&ic::SHIELD)
                            .variant(if s.kwallet_ready {
                                BadgeVariant::Success
                            } else {
                                BadgeVariant::Warning
                            })
                            .build(k),
                        )
                        .child(
                            Badge::new(if s.kwallet_has_gemini_key {
                                "v2 key stored"
                            } else {
                                "v1 scope"
                            })
                            .variant(BadgeVariant::Subtle)
                            .build(k),
                        ),
                ),
        ],
    );

    col()
        .key("view-settings")
        .w_full()
        .h_full()
        .min_w(0.0)
        .px(if compact { 16.0 } else { 24.0 })
        .py(18.0)
        .gap(16.0)
        .child(header)
        .child(
            el().key("settings-top-grid")
                .w_full()
                .min_w(0.0)
                .grid_columns(&[GridTrack::new(0.0, 1.0), GridTrack::new(0.0, 1.0)])
                .items_stretch()
                .gap(16.0)
                .child(quiet_card)
                .child(remote_card),
        )
        .child(health_card)
        .child(storage_card)
}

use crate::ui::state::AppState;
use crate::ui::theme::{PAGE_TITLE, health_badge_variant, platform_tile, section_card};
use radar_core::{HealthStatus, Platform};
use rune::{El, GridTrack, ScrollSpec, TextEdit, Tx, col, el, icon, row, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Kit, ListRow, ScrollBar, Switch,
    TextInput,
};
use rune_theme_opencode::icons as ic;

fn time_input(
    key: &'static str,
    label: &'static str,
    width: f32,
    edit: &TextEdit,
    k: &Kit,
    accessor: impl for<'a> Fn(&'a mut AppState) -> &'a mut TextEdit + 'static,
    on_submit: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    TextInput::new(edit)
        .label(label)
        .width(Some(width))
        .on_edit(accessor)
        .on_submit(on_submit)
        .build(k)
        .key(key)
}

pub fn view(s: &AppState, k: &Kit, compact: bool) -> El {
    let server_paused = s
        .server_health
        .as_ref()
        .is_some_and(|h| h.config.global_paused);

    let header = col()
        .w_full()
        .gap(2.0)
        .child(text("Settings").font(PAGE_TITLE).color(k.c.text_base))
        .child(
            text("Quiet hours, Tailscale server controls, platform scraper health, and local storage.")
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .w_full()
                .wrap(),
        );

    let time_w = if compact { 58.0 } else { 72.0 };
    let field_gap = if compact { 6.0 } else { 8.0 };
    let label_pr = if compact { 2.0 } else { 4.0 };

    let quiet_card = section_card(
        k,
        "section-quiet",
        "Desktop Quiet Hours (EET)",
        None,
        vec![
            ListRow::new("Suppress popups")
                .key("quiet-toggle-row")
                .control_size(ControlSize::Large)
                .description(
                    "Matched jobs still save to Unread and update the tray badge without replay.",
                )
                .trailing(
                    Switch::new(s.quiet_hours.enabled)
                        .key("quiet-toggle")
                        .label("Quiet Hours Enabled")
                        .hide_label()
                        .on_toggle(|st: &mut AppState| {
                            st.quiet_hours.enabled = !st.quiet_hours.enabled;
                            st.save_quiet_hours();
                        })
                        .build(k),
                )
                .build(k),
            row()
                .key("quiet-window-row")
                .w_full()
                .px(12.0)
                .py(10.0)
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
                            |st, _| st.save_quiet_hours(),
                        ))
                        .child(text("–").font(k.ty.ui).color(k.c.text_faint))
                        .child(time_input(
                            "quiet-end",
                            "Quiet Hours End",
                            time_w,
                            &s.quiet_end_input,
                            k,
                            |st| &mut st.quiet_end_input,
                            |st, _| st.save_quiet_hours(),
                        )),
                )
                .child(
                    Button::new("Save")
                        .variant(ButtonVariant::Contrast)
                        .control_size(ControlSize::Large)
                        .on_press(|st: &mut AppState| st.save_quiet_hours())
                        .build(k)
                        .key("quiet-save"),
                ),
        ],
    );

    let remote_card = section_card(
        k,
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
            .on_press(|st: &mut AppState| st.toggle_server_pause())
            .build(k)
            .key("server-pause-toggle"),
        ),
        vec![
            el().key("server-url-row")
                .w_full()
                .px(12.0)
                .py(10.0)
                .grid_columns(&[GridTrack::new(0.0, 1.0), GridTrack::auto()])
                .grid_rows(&[GridTrack::fr(1.0)])
                .gaps(0.0, 8.0)
                .items_center()
                .child(
                    TextInput::new(&s.server_url_input)
                        .label("Tailscale Server URL")
                        .leading_icon(&ic::SERVER)
                        .width(None)
                        .on_edit(|st: &mut AppState| &mut st.server_url_input)
                        .on_submit(|st: &mut AppState, _| st.save_server_url())
                        .build(k)
                        .key("server-url"),
                )
                .child(
                    Button::new("Connect")
                        .variant(ButtonVariant::Neutral)
                        .control_size(ControlSize::Large)
                        .on_press(|st: &mut AppState| st.save_server_url())
                        .build(k)
                        .key("server-url-save"),
                ),
            row()
                .key("server-window-row")
                .w_full()
                .px(12.0)
                .py(10.0)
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
                            |st, _| st.save_server_schedule(),
                        ))
                        .child(text("–").font(k.ty.ui).color(k.c.text_faint))
                        .child(time_input(
                            "server-end",
                            "Window End (EET)",
                            time_w,
                            &s.server_end_input,
                            k,
                            |st| &mut st.server_end_input,
                            |st, _| st.save_server_schedule(),
                        )),
                )
                .child(
                    Button::new("Update")
                        .variant(ButtonVariant::Contrast)
                        .control_size(ControlSize::Large)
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

            let status_badge = Badge::new(status.as_str().to_uppercase())
                .variant(health_badge_variant(status))
                .mono()
                .build(k);
            let origin_badge = Badge::new(if local_on { "Local IP" } else { "Azure Server" })
                .variant(if local_on {
                    BadgeVariant::Accent
                } else {
                    BadgeVariant::Subtle
                })
                .build(k);

            ListRow::new(plat.display_name())
                .key(format!("health-row-{}", plat.as_str()))
                .control_size(ControlSize::Large)
                .leading(platform_tile(plat, 20.0, k))
                .title_with(move |font, ink| {
                    row()
                        .center_y()
                        .gap(8.0)
                        .flex_wrap()
                        .child(text(plat.display_name()).font(font).color(ink))
                        .child(status_badge)
                        .child(origin_badge)
                })
                .description(format!("{http_str} — {err_str}  ·  {counts}"))
                .trailing(
                    Switch::new(local_on)
                        .key(toggle_key)
                        .label("Local IP")
                        .on_toggle(move |st: &mut AppState| st.toggle_local_fallback(plat))
                        .build(k),
                )
                .build(k)
        })
        .collect();

    let health_card = section_card(
        k,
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

    let kwallet_badge = Badge::new(if s.kwallet_ready {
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
    .build(k);

    let scope_badge = Badge::new(if s.kwallet_has_gemini_key {
        "v2 key stored"
    } else {
        "v1 scope"
    })
    .variant(BadgeVariant::Subtle)
    .build(k);

    let storage_card = section_card(
        k,
        "section-storage",
        "Local Storage & V2 Readiness",
        None,
        vec![
            ListRow::new("SQLite WAL active")
                .key("storage-wal-row")
                .control_size(ControlSize::Large)
                .leading(icon(&ic::LOCK, 16.0).color(k.c.icon_muted))
                .description(
                    "Reserved v2 tables: past_proposals, default_templates, system_prompts, drafts",
                )
                .trailing_accessory(kwallet_badge)
                .trailing_accessory(scope_badge)
                .build(k),
        ],
    );

    let content = col()
        .w_full()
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
        .child(storage_card);

    col()
        .key("view-settings")
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(content)
        .scroll_bar(k)
}

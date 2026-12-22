use crate::ui::state::AppState;
use crate::ui::theme::Palette;
use radar_core::{HealthStatus, Platform};
use rune::tok::{radius, type_};
use rune::{El, TextEdit, col, el, row, text, text_input};

fn small_input(
    label: &'static str,
    key: &'static str,
    width: f32,
    edit: &TextEdit,
    p: Palette,
    accessor: impl Fn(&mut AppState) -> &mut TextEdit + 'static,
) -> El {
    col()
        .w(width)
        .gap(4.0)
        .child(
            text(label)
                .font(crate::ui::theme::MICRO)
                .color(p.theme.text_secondary),
        )
        .child(
            el().w_full()
                .h(34.0)
                .px(8.0)
                .radius(radius::MD)
                .fill(p.surface_alt)
                .border(1.0, p.border_subtle)
                .center_y()
                .child(
                    text_input(edit, type_::BODY)
                        .key(key)
                        .label(label)
                        .color(p.theme.text)
                        .on_edit(accessor),
                ),
        )
}

fn action_btn(
    key: &'static str,
    label: &'static str,
    primary: bool,
    p: Palette,
    on_press: impl Fn(&mut AppState) + 'static,
) -> El {
    row()
        .key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .h(34.0)
        .px(16.0)
        .items_center()
        .justify_center()
        .radius(radius::MD)
        .fill(if primary { p.accent } else { p.surface_alt })
        .border(1.0, if primary { p.accent } else { p.border_subtle })
        .on_press(on_press)
        .child(text(label).font(type_::LABEL).color(if primary {
            p.on_accent
        } else {
            p.theme.text
        }))
}

pub fn view(s: &AppState, p: Palette) -> El {
    let server_paused = s
        .server_health
        .as_ref()
        .is_some_and(|h| h.config.global_paused);

    // Top row: Quiet Hours + Remote Server Controls
    let quiet_card = col()
        .grow(1.0)
        .padding(16.0)
        .gap(12.0)
        .radius(radius::LG)
        .fill(p.theme.card)
        .border(1.0, p.border_subtle)
        .child(
            row()
                .w_full()
                .items_center()
                .child(text("Desktop Quiet Hours (EET)").font(type_::TITLE).color(p.theme.text))
                .child(el().grow(1.0))
                .child(
                    row()
                        .key("quiet-toggle")
                        .role("switch")
                        .label("Quiet Hours Enabled")
                        .checked(s.quiet_hours.enabled)
                        .focusable(true)
                        .h(28.0)
                        .px(12.0)
                        .items_center()
                        .radius(radius::MD)
                        .fill(if s.quiet_hours.enabled { p.accent_soft } else { p.muted_soft })
                        .on_press(|st: &mut AppState| {
                            st.quiet_hours.enabled = !st.quiet_hours.enabled;
                            st.save_quiet_hours();
                        })
                        .child(
                            text(if s.quiet_hours.enabled { "Enabled" } else { "Off" })
                                .font(type_::LABEL)
                                .color(if s.quiet_hours.enabled { p.accent } else { p.theme.text_secondary }),
                        ),
                ),
        )
        .child(
            text("Suppresses desktop popups only. Matched jobs still save to Unread and update the tray badge without replay.")
                .font(crate::ui::theme::MICRO)
                .color(p.theme.text_secondary)
                .w_full()
                .wrap(),
        )
        .child(
            row()
                .w_full()
                .items_end()
                .gap(10.0)
                .child(small_input("Start (HH:MM)", "quiet-start", 120.0, &s.quiet_start_input, p, |st| &mut st.quiet_start_input))
                .child(small_input("End (HH:MM)", "quiet-end", 120.0, &s.quiet_end_input, p, |st| &mut st.quiet_end_input))
                .child(action_btn("quiet-save", "Save Quiet Hours", true, p, |st| st.save_quiet_hours())),
        );

    let remote_card = col()
        .grow(1.0)
        .padding(16.0)
        .gap(12.0)
        .radius(radius::LG)
        .fill(p.theme.card)
        .border(1.0, p.border_subtle)
        .child(
            row()
                .w_full()
                .items_center()
                .child(
                    text("Remote Server Control (Tailscale)")
                        .font(type_::TITLE)
                        .color(p.theme.text),
                )
                .child(el().grow(1.0))
                .child(action_btn(
                    "server-pause-toggle",
                    if server_paused {
                        "Resume Scraping"
                    } else {
                        "Pause Scraping"
                    },
                    !server_paused,
                    p,
                    |st| st.toggle_server_pause(),
                )),
        )
        .child(
            row()
                .w_full()
                .items_end()
                .gap(10.0)
                .child(small_input(
                    "Tailscale Server URL",
                    "server-url",
                    270.0,
                    &s.server_url_input,
                    p,
                    |st| &mut st.server_url_input,
                ))
                .child(action_btn("server-url-save", "Connect", false, p, |st| {
                    st.save_server_url()
                })),
        )
        .child(
            row()
                .w_full()
                .items_end()
                .gap(10.0)
                .child(small_input(
                    "Window Start (EET)",
                    "server-start",
                    130.0,
                    &s.server_start_input,
                    p,
                    |st| &mut st.server_start_input,
                ))
                .child(small_input(
                    "Window End (EET)",
                    "server-end",
                    130.0,
                    &s.server_end_input,
                    p,
                    |st| &mut st.server_end_input,
                ))
                .child(action_btn(
                    "server-schedule-save",
                    "Update 12h Window",
                    true,
                    p,
                    |st| st.save_server_schedule(),
                )),
        );

    // Platform health & local residential-IP fallback table
    let rows = Platform::ALL
        .into_iter()
        .fold(col().w_full().gap(8.0), |c, plat| {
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
            let (st_fg, st_bg) = p.health_colors(status);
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

            c.child(
                row()
                    .key(format!("health-row-{}", plat.as_str()))
                    .w_full()
                    .padding(12.0)
                    .items_center()
                    .gap(16.0)
                    .radius(radius::MD)
                    .fill(p.surface_alt)
                    .border(1.0, p.border_subtle)
                    .child(
                        col()
                            .w(140.0)
                            .gap(3.0)
                            .child(
                                text(plat.display_name())
                                    .font(type_::BODY)
                                    .color(p.theme.text),
                            )
                            .child(
                                text(if local_on {
                                    "Mode: Local IP"
                                } else {
                                    "Mode: Azure Server"
                                })
                                .font(crate::ui::theme::MICRO)
                                .color(if local_on {
                                    p.accent
                                } else {
                                    p.theme.text_secondary
                                }),
                            ),
                    )
                    .child(
                        row()
                            .w(92.0)
                            .h(24.0)
                            .items_center()
                            .justify_center()
                            .radius(radius::SM)
                            .fill(st_bg)
                            .child(
                                text(status.as_str().to_uppercase())
                                    .font(crate::ui::theme::MICRO)
                                    .color(st_fg),
                            ),
                    )
                    .child(
                        col()
                            .grow(1.0)
                            .gap(2.0)
                            .child(
                                text(format!("{http_str} — {err_str}"))
                                    .font(type_::LABEL)
                                    .color(p.theme.text)
                                    .w_full()
                                    .wrap(),
                            )
                            .child(
                                text(counts)
                                    .font(crate::ui::theme::MICRO)
                                    .color(p.theme.text_secondary),
                            ),
                    )
                    .child(
                        row()
                            .key(toggle_key)
                            .role("switch")
                            .label(format!("Local Fallback {}", plat.display_name()))
                            .checked(local_on)
                            .focusable(true)
                            .h(30.0)
                            .px(12.0)
                            .items_center()
                            .justify_center()
                            .radius(radius::MD)
                            .fill(if local_on { p.accent } else { p.theme.card })
                            .border(1.0, if local_on { p.accent } else { p.border_subtle })
                            .on_press(move |st: &mut AppState| st.toggle_local_fallback(plat))
                            .child(
                                text(if local_on {
                                    "Local Fallback ON"
                                } else {
                                    "Use Local IP"
                                })
                                .font(type_::LABEL)
                                .color(if local_on {
                                    p.on_accent
                                } else {
                                    p.theme.text
                                }),
                            ),
                    ),
            )
        });

    let health_card = col()
        .w_full()
        .padding(16.0)
        .gap(12.0)
        .radius(radius::LG)
        .fill(p.theme.card)
        .border(1.0, p.border_subtle)
        .child(
            row()
                .w_full()
                .items_center()
                .child(
                    text("Platform Health & Local Residential-IP Fallback")
                        .font(type_::TITLE)
                        .color(p.theme.text),
                )
                .child(el().grow(1.0))
                .child(
                    text(format!("Synced seq_id: {}", s.last_synced_seq_id))
                        .font(crate::ui::theme::MICRO)
                        .color(p.theme.text_secondary),
                ),
        )
        .child(rows);

    let storage_card = row()
        .w_full()
        .padding(16.0)
        .items_center()
        .gap(16.0)
        .radius(radius::LG)
        .fill(p.theme.card)
        .border(1.0, p.border_subtle)
        .child(
            col().grow(1.0).gap(2.0)
                .child(text("Local Storage & V2 Readiness").font(type_::LABEL).color(p.theme.text))
                .child(
                    text("SQLite WAL active. Reserved v2 tables ready: past_proposals, default_templates, system_prompts, drafts.")
                        .font(crate::ui::theme::MICRO)
                        .color(p.theme.text_secondary),
                ),
        )
        .child(
            col().gap(2.0)
                .child(
                    text(if s.kwallet_ready {
                        "KWallet Hook: Ready"
                    } else {
                        "KWallet Hook: Unavailable"
                    })
                    .font(type_::LABEL)
                    .color(if s.kwallet_ready { p.success } else { p.warning }),
                )
                .child(
                    text(if s.kwallet_has_gemini_key {
                        "Reserved v2 Gemini key stored"
                    } else {
                        "No v2 API key stored (v1 scope)"
                    })
                    .font(crate::ui::theme::MICRO)
                    .color(p.theme.text_secondary),
                ),
        );

    col()
        .key("view-settings")
        .w_full()
        .h_full()
        .gap(16.0)
        .child(
            row()
                .w_full()
                .gap(16.0)
                .child(quiet_card)
                .child(remote_card),
        )
        .child(health_card)
        .child(storage_card)
}

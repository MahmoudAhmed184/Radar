use crate::ui::state::{AppState, ApplicationsTab, NoteSaveState};
use crate::ui::theme::{
    CardActionSpec, DETAIL_TITLE, accent_amber, accent_blue, bookmark_icon, card_action_btn,
    danger_color, emit_row_key, empty_state, empty_state_card, filter_chip, filter_menu_trigger,
    filter_popover_shell, filter_section_label, filter_switch_card, kpi_cell, kpi_strip, meter_bar,
    note_icon_button, note_save_status_el, paragraph_prose, platform_tile, rail_kv, rail_kv_text,
    rail_section_label, split_inspector_body, status_dot, success_color, tab_pill, warning_color,
};
use chrono::{DateTime, Utc};
use radar_core::{
    ApplyDecisionKind, DesktopJob, ExecutionMode, Platform, PrefillFormLimits, ProposalDraft,
    ProposalOutcome, ProposalRecord, ProposalStatus, ProposalSyncAuthStatus,
    compute_applications_summary, compute_mostaql_quota_summary, compute_prefill_numbers,
    format_countdown_minutes, rank_drafts_for_review,
};
use rune::{Cx, Direction, El, GridTrack, GrowthSpec, ScrollSpec, Tx, col, el, row, spacer, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Dialog, Divider, IconButton,
    IconButtonVariant, Kit, Loader, Placement, Popover, ScrollBar, Spinner, TextArea, TextInput,
};
use rune_theme_opencode::icons as ic;
use std::sync::Arc;

const ALL_PROPOSAL_STATUSES: [ProposalStatus; 8] = [
    ProposalStatus::Pending,
    ProposalStatus::InProgress,
    ProposalStatus::Completed,
    ProposalStatus::Excluded,
    ProposalStatus::Closed,
    ProposalStatus::Cancelled,
    ProposalStatus::Withdrawn,
    ProposalStatus::Unknown,
];

/// Formats a timestamp at minute granularity so Applications never schedules 1-second wakes.
fn format_relative_minutes(dt: DateTime<Utc>, now_ms: i64) -> String {
    let diff_ms = now_ms.saturating_sub(dt.timestamp_millis());
    if diff_ms < 60_000 {
        return "just now".to_string();
    }
    let mins = diff_ms / 60_000;
    if mins < 60 {
        return format!("{mins}m ago");
    }
    let hours = mins / 60;
    if hours < 24 {
        return format!("{hours}h ago");
    }
    let days = hours / 24;
    if days < 30 {
        return format!("{days}d ago");
    }
    dt.format("%Y-%m-%d").to_string()
}

fn status_badge_variant(status: ProposalStatus) -> BadgeVariant {
    match status {
        ProposalStatus::Pending => BadgeVariant::Subtle,
        ProposalStatus::InProgress => BadgeVariant::Warning,
        ProposalStatus::Completed => BadgeVariant::Success,
        ProposalStatus::Excluded | ProposalStatus::Cancelled | ProposalStatus::Withdrawn => {
            BadgeVariant::Danger
        }
        ProposalStatus::Closed | ProposalStatus::Unknown => BadgeVariant::Subtle,
    }
}

fn status_badge(status: ProposalStatus, k: &Kit) -> El {
    Badge::new(status.display_name())
        .variant(status_badge_variant(status))
        .build(k)
}

fn outcome_badge(outcome: ProposalOutcome, k: &Kit) -> El {
    let variant = match outcome {
        ProposalOutcome::Won => BadgeVariant::Success,
        ProposalOutcome::Lost => BadgeVariant::Danger,
        ProposalOutcome::Withdrawn => BadgeVariant::Warning,
    };
    Badge::new(outcome.display_name()).variant(variant).build(k)
}

fn format_bid(p: &ProposalRecord, unset: &str) -> String {
    match (p.bid_amount, p.currency.as_deref()) {
        (Some(amt), Some(cur)) if cur.eq_ignore_ascii_case("USD") => format!("${amt:.0}"),
        (Some(amt), Some(cur)) => format!("{amt:.0} {cur}"),
        (Some(amt), None) => format!("${amt:.0}"),
        _ => unset.to_string(),
    }
}

fn sync_status_meta(
    s: &AppState,
    now_ms: i64,
    k: &Kit,
) -> (bool, rune::Color, String, Option<String>) {
    let connected =
        s.auth_fetch_port.as_ref().is_some_and(|p| p.is_connected()) || s.bridge_status.connected;
    let scope_platforms: Vec<Platform> = if !s.platform_filters.is_empty() {
        s.platform_filters.clone()
    } else {
        Platform::ALL.to_vec()
    };
    let active_in_flight: Vec<Platform> = scope_platforms
        .iter()
        .copied()
        .filter(|p| s.proposal_sync_in_flight.contains(p))
        .collect();
    if !active_in_flight.is_empty() {
        let label = if active_in_flight.len() == 1 {
            format!("Syncing {}…", active_in_flight[0].display_name())
        } else {
            "Syncing…".to_string()
        };
        return (true, k.c.text_muted, label, None);
    }
    if let Some(platform) = s.single_platform_filter() {
        if let Some(st) = s.proposal_sync_states.get(&platform) {
            return match st.auth_status {
                ProposalSyncAuthStatus::Ok => {
                    let label = st
                        .last_synced_at
                        .map(|ts| format!("Synced {}", format_relative_minutes(ts, now_ms)))
                        .unwrap_or_else(|| "Connected".to_string());
                    (false, success_color(k), label, st.last_error.clone())
                }
                ProposalSyncAuthStatus::Expired => (
                    false,
                    danger_color(k),
                    format!("{} session expired", platform.display_name()),
                    st.last_error.clone(),
                ),
                ProposalSyncAuthStatus::Error => (
                    false,
                    danger_color(k),
                    format!("{} sync failed", platform.display_name()),
                    st.last_error.clone(),
                ),
                ProposalSyncAuthStatus::NotConnected => {
                    if connected {
                        (false, k.c.text_muted, "Ready to sync".to_string(), None)
                    } else {
                        (
                            false,
                            k.c.icon_faint,
                            "Extension not connected".to_string(),
                            st.last_error.clone(),
                        )
                    }
                }
            };
        }
        return if connected {
            (false, k.c.text_muted, "Ready to sync".to_string(), None)
        } else {
            (
                false,
                k.c.icon_faint,
                "Extension not connected".to_string(),
                None,
            )
        };
    }

    let states: Vec<&radar_core::ProposalSyncState> = scope_platforms
        .iter()
        .filter_map(|p| s.proposal_sync_states.get(p))
        .collect();
    let expired: Vec<_> = states
        .iter()
        .copied()
        .filter(|st| st.auth_status == ProposalSyncAuthStatus::Expired)
        .collect();
    let errored: Vec<_> = states
        .iter()
        .copied()
        .filter(|st| st.auth_status == ProposalSyncAuthStatus::Error)
        .collect();
    let synced_ok: Vec<_> = states
        .iter()
        .copied()
        .filter(|st| st.auth_status == ProposalSyncAuthStatus::Ok)
        .collect();

    if !expired.is_empty() {
        let names: Vec<_> = expired
            .iter()
            .map(|st| st.platform.display_name())
            .collect();
        (
            false,
            danger_color(k),
            format!("Session expired ({})", names.join(", ")),
            expired.iter().find_map(|st| st.last_error.clone()),
        )
    } else if !errored.is_empty() {
        let names: Vec<_> = errored
            .iter()
            .map(|st| st.platform.display_name())
            .collect();
        (
            false,
            danger_color(k),
            format!("Sync failed ({})", names.join(", ")),
            errored.iter().find_map(|st| st.last_error.clone()),
        )
    } else if !synced_ok.is_empty() {
        let latest_ts = synced_ok.iter().filter_map(|st| st.last_synced_at).max();
        let label = latest_ts
            .map(|ts| format!("Synced {}", format_relative_minutes(ts, now_ms)))
            .unwrap_or_else(|| "Connected".to_string());
        (
            false,
            success_color(k),
            label,
            synced_ok.iter().find_map(|st| st.last_error.clone()),
        )
    } else if connected {
        (false, k.c.text_muted, "Ready to sync".to_string(), None)
    } else {
        (
            false,
            k.c.icon_faint,
            "Extension not connected".to_string(),
            None,
        )
    }
}

fn build_sync_rail_section(s: &AppState, now_utc: DateTime<Utc>, now_ms: i64, k: &Kit) -> El {
    let (in_flight, dot_color, primary_label, error_detail) = sync_status_meta(s, now_ms, k);
    let summary = if s.platform_filters.is_empty() {
        compute_applications_summary(&s.sent_applications, None, now_utc)
    } else {
        let scoped: Vec<_> = s
            .sent_applications
            .iter()
            .filter(|p| s.matches_platform_filter(p.platform))
            .cloned()
            .collect();
        compute_applications_summary(&scoped, None, now_utc)
    };

    let mut summary_chips = row()
        .key("applications-summary-strip")
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .flex_wrap()
        .center_y()
        .child(
            row()
                .key("applications-summary-last-24h")
                .px(7.0)
                .py(2.0)
                .gap(4.0)
                .radius(k.radius.sm)
                .fill(k.c.layer_02)
                .center_y()
                .child(
                    text("24h")
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .single_line(),
                )
                .child(
                    text(summary.last_24h.to_string())
                        .font(k.ty.small_medium.mono())
                        .color(k.c.text_base)
                        .single_line(),
                ),
        );
    for status in ALL_PROPOSAL_STATUSES {
        let count = summary.counts.get(status.as_str()).copied().unwrap_or(0);
        let active = s.sent_status_filters.contains(&status);
        if count == 0 && !active {
            continue;
        }
        summary_chips = summary_chips.child(
            Button::new(format!("{} {count}", status.display_name()))
                .variant(if active {
                    ButtonVariant::Neutral
                } else {
                    ButtonVariant::GhostMuted
                })
                .control_size(ControlSize::Mini)
                .pressed(active)
                .on_press(move |st: &mut AppState| {
                    st.toggle_sent_status_filter(status);
                })
                .build(k)
                .key(format!("applications-summary-status-{}", status.as_str())),
        );
    }

    let mut sec = col()
        .key("applications-sync-bar")
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .child(rail_section_label("SYNC", k))
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(6.0)
                .center_y()
                .child(if in_flight {
                    Loader::new().size(11.0).color(k.c.text_muted).build(k)
                } else {
                    status_dot(dot_color, 6.0)
                })
                .child(
                    text(primary_label)
                        .key("applications-sync-label")
                        .font(k.ty.small_medium)
                        .color(k.c.text_base)
                        .single_line()
                        .truncate(),
                ),
        );
    if let Some(err) = error_detail.filter(|e| !e.trim().is_empty()) {
        sec = sec.child(
            text(err)
                .key("applications-sync-error")
                .font(k.ty.small)
                .color(danger_color(k))
                .w_full()
                .wrap()
                .max_lines(2),
        );
    }
    sec.child(summary_chips).child(
        Button::new(if in_flight { "Syncing…" } else { "Sync now" })
            .icon(&ic::REFRESH)
            .variant(ButtonVariant::Neutral)
            .control_size(ControlSize::Small)
            .disabled(in_flight)
            .on_press(|st: &mut AppState| st.sync_proposals_now())
            .build(k)
            .w_full()
            .key("applications-sync-now-btn"),
    )
}

fn build_quota_rail_section(
    s: &AppState,
    now_utc: DateTime<Utc>,
    now_ms: i64,
    k: &Kit,
) -> (El, bool) {
    let sync_state = s.proposal_sync_states.get(&Platform::Mostaql);
    let quota = compute_mostaql_quota_summary(&s.sent_applications, sync_state, now_utc);
    let available_text = match (quota.available_bids, quota.quota_fetched_at) {
        (Some(avail), Some(fetched)) => {
            format!("{avail} ({})", format_relative_minutes(fetched, now_ms))
        }
        (Some(avail), None) => avail.to_string(),
        (None, _) => "—".to_string(),
    };
    let next_slot_text = quota
        .next_slot_at
        .map(|target| format_countdown_minutes(target, now_utc))
        .unwrap_or_else(|| "—".to_string());
    let denom = quota
        .available_bids
        .map(|avail| (quota.used_30d as f32 + avail as f32).max(1.0))
        .unwrap_or(30.0);
    let ratio = quota.used_30d as f32 / denom;
    let bar_color = if ratio >= 0.85 {
        warning_color(k)
    } else {
        success_color(k)
    };

    let mut sec = col()
        .key("applications-mostaql-quota-strip")
        .w_full()
        .min_w(0.0)
        .gap(7.0)
        .child(rail_section_label("MOSTAQL 30D QUOTA", k))
        .child(meter_bar(ratio, bar_color, k))
        .child(
            rail_kv(
                "Used (30d)",
                text(quota.used_30d.to_string())
                    .font(k.ty.small.mono())
                    .color(k.c.text_base)
                    .single_line(),
                k,
            )
            .key("mostaql-quota-used"),
        )
        .child(
            rail_kv(
                "Available",
                text(available_text)
                    .font(k.ty.small.mono())
                    .color(k.c.text_base)
                    .single_line(),
                k,
            )
            .key("mostaql-quota-available"),
        )
        .child(
            rail_kv(
                "Next slot",
                text(next_slot_text)
                    .font(k.ty.small.mono())
                    .color(k.c.text_base)
                    .single_line(),
                k,
            )
            .key("mostaql-quota-next-slot"),
        );

    if let Some(warning) = quota.quota_warning.filter(|w| !w.trim().is_empty()) {
        sec = sec.child(
            text(warning)
                .key("mostaql-quota-warning")
                .font(k.ty.small)
                .color(warning_color(k))
                .w_full()
                .wrap()
                .max_lines(2),
        );
    }

    (sec, quota.next_slot_at.is_some())
}

fn outcome_rail_section(pid: i64, current: Option<ProposalOutcome>, k: &Kit) -> El {
    let options: [(Option<ProposalOutcome>, &'static str, &'static str); 4] = [
        (None, "submitted-outcome-none", "None"),
        (Some(ProposalOutcome::Won), "submitted-outcome-won", "Won"),
        (
            Some(ProposalOutcome::Lost),
            "submitted-outcome-lost",
            "Lost",
        ),
        (
            Some(ProposalOutcome::Withdrawn),
            "submitted-outcome-withdrawn",
            "Withdrawn",
        ),
    ];
    let mut grid = el()
        .key("submitted-outcome-selector")
        .w_full()
        .min_w(0.0)
        .grid_columns(&[GridTrack::new(0.0, 1.0), GridTrack::new(0.0, 1.0)])
        .gap(4.0);
    for (val, key, label) in options {
        let active = current == val;
        grid = grid.child(
            Button::new(label)
                .variant(if active {
                    ButtonVariant::Neutral
                } else {
                    ButtonVariant::GhostMuted
                })
                .control_size(ControlSize::Small)
                .pressed(active)
                .on_press(move |st: &mut AppState| st.set_sent_proposal_outcome(pid, val))
                .build(k)
                .w_full()
                .key(key),
        );
    }
    col()
        .w_full()
        .min_w(0.0)
        .gap(7.0)
        .child(rail_section_label("OUTCOME", k))
        .child(grid)
}

/// Floating sticky-note popover anchored to `submitted-note-btn` (reusing Inbox's A2 pattern).
fn build_proposal_note_popover(s: &AppState, p: &ProposalRecord, k: &Kit, layer: &mut Vec<El>) {
    if !s.proposal_note_popover_open {
        return;
    }
    let pid = p.id;
    let header_status = note_save_status_el(
        s.proposal_note_save_state,
        if p.job_id.is_some() {
            "Linked with job note"
        } else {
            "Local only"
        },
        "submitted-note-status",
        "submitted-note-retry-btn",
        k,
        |st: &mut AppState| {
            st.flush_active_proposal_note();
        },
    );

    let editor = TextArea::new(&s.proposal_note_editor)
        .label("Private notes")
        .placeholder("Write a private note for this application…")
        .width(None)
        .rows(5)
        .max_height(200.0)
        .scroll_bar(true)
        .return_inserts_newline(true)
        .on_edit(|st: &mut AppState| &mut st.proposal_note_editor)
        .on_change(|st: &mut AppState, tx: &mut Tx| {
            st.on_proposal_note_editor_changed();
            tx.request_poll();
        })
        .on_submit(|st: &mut AppState, _| {
            st.flush_active_proposal_note();
        })
        .on_blur(|st: &mut AppState, _| {
            st.flush_active_proposal_note();
        })
        .on_focus_change(|st: &mut AppState, focused, _| {
            st.inline_editor_focused = focused;
        })
        .build(k)
        .dir(Direction::Auto)
        .key("submitted-private-notes-input");

    let mut body = col()
        .key("submitted-private-notes")
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .child(
            row()
                .w_full()
                .center_y()
                .child(
                    text("Note")
                        .font(k.ty.ui_medium)
                        .color(k.c.text_base)
                        .single_line(),
                )
                .child(spacer())
                .child(header_status),
        )
        .child(editor);

    if s.proposal_note_save_state == NoteSaveState::SaveFailed
        && let Some(ref err) = s.proposal_note_save_error
    {
        body = body.child(
            text(format!("Could not save note: {err}"))
                .font(k.ty.small)
                .color(danger_color(k))
                .w_full()
                .wrap(),
        );
    }

    body = body.child(
        row()
            .w_full()
            .center_y()
            .child(
                text("Auto-saves on close")
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .single_line(),
            )
            .child(spacer())
            .child(
                Button::new("View all notes")
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Mini)
                    .on_press(move |st: &mut AppState| st.open_notes_for_proposal(pid))
                    .build(k)
                    .key("submitted-view-all-notes-btn"),
            ),
    );

    Popover::new("submitted-note-popover")
        .open(true)
        .anchor_key("submitted-note-btn")
        .placement(Placement::BottomEnd)
        .gutter(6.0)
        .padding(12.0)
        .min_width(300.0)
        .max_width(340.0)
        .label("Private note")
        .close_on_escape(true)
        .exclude_dismiss_key("submitted-note-btn")
        .on_close(|st: &mut AppState| st.close_proposal_note_popover())
        .child(body)
        .build_overlay(k, layer);
}

fn proposal_status_dot_color(status: ProposalStatus, k: &Kit) -> rune::Color {
    match status {
        ProposalStatus::Pending => warning_color(k),
        ProposalStatus::InProgress => accent_blue(k),
        ProposalStatus::Completed => success_color(k),
        ProposalStatus::Excluded | ProposalStatus::Closed | ProposalStatus::Unknown => {
            k.c.icon_faint
        }
        ProposalStatus::Cancelled => danger_color(k),
        ProposalStatus::Withdrawn => accent_amber(k),
    }
}

fn build_applications_filter_menu(s: &AppState, k: &Kit, layer: &mut Vec<El>) -> El {
    let active_count = s.applications_active_filter_count();
    let chip_row = |statuses: &[ProposalStatus]| {
        statuses.iter().copied().fold(
            row().w_full().min_w(0.0).gap(5.0).center_y(),
            |r, status| {
                let active = s.sent_status_filters.contains(&status);
                r.child(filter_chip(
                    format!("applications-status-{}", status.as_str()),
                    status.display_name(),
                    Some(proposal_status_dot_color(status, k)),
                    active,
                    k,
                    move |st: &mut AppState| st.toggle_sent_status_filter(status),
                ))
            },
        )
    };
    let status_rows = col()
        .w_full()
        .min_w(0.0)
        .gap(5.0)
        .child(chip_row(&[
            ProposalStatus::Pending,
            ProposalStatus::InProgress,
            ProposalStatus::Completed,
        ]))
        .child(chip_row(&[
            ProposalStatus::Excluded,
            ProposalStatus::Closed,
            ProposalStatus::Cancelled,
            ProposalStatus::Withdrawn,
        ]));
    let inner = col()
        .child(
            col()
                .w_full()
                .gap(6.0)
                .child(filter_section_label("STATUS", true, k))
                .child(status_rows),
        )
        .child(Divider::horizontal().build(k))
        .child(filter_switch_card(
            "applications-show-hidden-toggle",
            "Show hidden",
            Some("Proposals you hid from this list"),
            s.sent_show_hidden,
            k,
            |st: &mut AppState| st.toggle_sent_show_hidden(),
        ))
        .child(filter_switch_card(
            "applications-pinned-only-toggle",
            "Pinned only",
            Some("Proposals you pinned"),
            s.sent_pinned_only,
            k,
            |st: &mut AppState| st.toggle_sent_pinned_only(),
        ));
    let menu_body = filter_popover_shell(
        inner,
        active_count,
        "applications-filter-clear",
        k,
        |st: &mut AppState| st.clear_applications_filters(),
    );
    filter_menu_trigger(
        "applications-filter-trigger",
        "applications-filter-menu",
        "Filter applications",
        active_count,
        s.applications_filter_menu_open,
        340.0,
        k,
        layer,
        |st: &mut AppState| st.toggle_applications_filter_menu(),
        |st: &mut AppState| st.applications_filter_menu_open = false,
        menu_body,
    )
}

/// Renders the **Applications** page using Concept A (**Unified Split Inspector**),
/// sharing Inbox's 2-pane + collapsible `232px` right rail, filter popover, KPI strip,
/// toolbar sticky-note popover, and bare titlebar panel toggle.
fn draft_title(d: &ProposalDraft, jobs: &[DesktopJob]) -> String {
    d.job_id
        .and_then(|jid| jobs.iter().find(|j| j.id == jid))
        .map(|j| j.job.title.clone())
        .unwrap_or_else(|| {
            format!(
                "{} #{}",
                d.platform.display_name(),
                d.external_job_id.as_deref().unwrap_or("-")
            )
        })
}

fn draft_mode_label(d: &ProposalDraft) -> String {
    match d.execution_mode {
        Some(ExecutionMode::DirectApi) => "Gemini API".to_string(),
        Some(ExecutionMode::WebBridge) => d
            .provider
            .as_deref()
            .map(|p| format!("Bridge · {p}"))
            .unwrap_or_else(|| "Bridge".to_string()),
        Some(ExecutionMode::Prefill) => "Prefill".to_string(),
        None => "Draft".to_string(),
    }
}

fn build_draft_card(d: &ProposalDraft, s: &AppState, active: bool, k: &Kit) -> El {
    let did = d.id;
    let title = draft_title(d, &s.jobs);
    let mode = draft_mode_label(d);
    let dec = d.job_id.and_then(|jid| s.apply_decisions.get(&jid));
    let bg = if active {
        k.c.layer_03
    } else {
        rune::Color::TRANSPARENT
    };
    let border_color = if active {
        k.c.border_muted
    } else {
        rune::Color::TRANSPARENT
    };

    let mut top_row = row()
        .w_full()
        .gap(5.0)
        .center_y()
        .child(platform_tile(d.platform, 14.0, k))
        .child(
            text(d.platform.display_name())
                .font(k.ty.small)
                .color(k.c.text_faint)
                .single_line(),
        );
    if let Some(decision) = dec {
        let variant = match decision.decision {
            ApplyDecisionKind::Apply => BadgeVariant::Success,
            ApplyDecisionKind::Review => BadgeVariant::Warning,
            ApplyDecisionKind::Skip => BadgeVariant::Danger,
        };
        let lbl = decision
            .score
            .map(|sc| format!("{} · {sc}", decision.decision.display_name()))
            .unwrap_or_else(|| decision.decision.display_name().to_string());
        top_row = top_row.child(
            Badge::new(lbl)
                .variant(variant)
                .build(k)
                .key(format!("draft-row-score-{did}")),
        );
    }
    top_row = top_row
        .child(spacer())
        .child(Badge::new(mode).variant(BadgeVariant::Subtle).build(k));

    let draft_acts = row()
        .gap(2.0)
        .center_y()
        .group_opacity(if active { 1.0 } else { 0.0 }, 1.0)
        .child(card_action_btn(
            CardActionSpec {
                key: format!("draft-delete-{did}"),
                glyph: &ic::TRASH,
                label: "Delete draft",
                tint: None,
                bright: active,
                danger: true,
            },
            k,
            move |st: &mut AppState| st.delete_draft(did),
        ));

    let mut meta_foot = row().w_full().min_w(0.0).gap(6.0).center_y();
    if let Some(bid) = d.suggested_bid {
        meta_foot = meta_foot.child(
            text(format!("${bid:.0}"))
                .font(k.ty.small.mono())
                .color(if active {
                    k.c.text_base
                } else {
                    k.c.text_muted
                })
                .single_line(),
        );
    }
    if !d.linter_flags.is_empty() {
        let c = d.linter_flags.len();
        let label = if c == 1 {
            "1 lint flag".to_string()
        } else {
            format!("{c} lint flags")
        };
        meta_foot = meta_foot.child(
            Badge::new(label)
                .variant(BadgeVariant::Warning)
                .build(k)
                .key(format!("draft-row-lint-{did}")),
        );
    }
    if d.user_edited {
        meta_foot = meta_foot.child(
            Badge::new("Edited")
                .variant(BadgeVariant::Subtle)
                .build(k)
                .key(format!("draft-row-edited-{did}")),
        );
    }
    meta_foot = meta_foot.child(spacer()).child(draft_acts);

    let card = col()
        .key(format!("draft-row-{did}"))
        .role("button")
        .label(title.clone())
        .w_full()
        .min_w(0.0)
        .px(12.0)
        .pt(10.0)
        .pb(8.0)
        .gap(6.0)
        .radius(k.radius.lg)
        .fill(bg)
        .border(0.5, border_color)
        .hover_group()
        .cursor(rune::Cursor::Pointer)
        .on_press(move |st: &mut AppState| st.select_draft_in_applications(did))
        .child(top_row)
        .child(
            text(title)
                .font(if active {
                    k.ty.text_xsmall_medium
                } else {
                    k.ty.text_xsmall
                })
                .color(if active {
                    k.c.text_base
                } else {
                    k.c.text_muted
                })
                .w_full()
                .wrap()
                .max_lines(2)
                .dir(Direction::Auto),
        )
        .child(meta_foot);
    if active {
        card
    } else {
        k.hover_surface(card, bg, k.c.hover, false, true)
    }
}

pub fn view(
    s: &AppState,
    cx: &mut Cx<AppState>,
    k: &Kit,
    compact: bool,
    layer: &mut Vec<El>,
) -> El {
    let list_w = if compact { 280.0 } else { 324.0 };
    let is_sent = s.applications_tab == ApplicationsTab::Sent;
    let now_ms = cx.unix_ms();
    let now_utc = DateTime::from_timestamp_millis(now_ms).unwrap_or_else(Utc::now);
    let is_searching = s.applications_search_results_sent.is_some()
        || s.applications_search_results_drafts.is_some();

    let sent_source = s
        .applications_search_results_sent
        .as_deref()
        .unwrap_or(&s.sent_applications);
    let drafts_source = s
        .applications_search_results_drafts
        .as_deref()
        .unwrap_or(&s.all_drafts);

    let (visible_sent_indices, sent_count) = if s.applications_search_error.is_some() {
        (Vec::new(), 0)
    } else if is_sent {
        let v: Vec<usize> = sent_source
            .iter()
            .enumerate()
            .filter(|(_, p)| {
                s.matches_sent_filters(p)
                    && s.proposal_matches_profile_filter(
                        p.job_id,
                        p.platform,
                        p.external_job_id.as_deref(),
                    )
            })
            .map(|(i, _)| i)
            .collect();
        let len = v.len();
        (v, len)
    } else {
        let len = sent_source
            .iter()
            .filter(|p| {
                s.matches_sent_filters(p)
                    && s.proposal_matches_profile_filter(
                        p.job_id,
                        p.platform,
                        p.external_job_id.as_deref(),
                    )
            })
            .count();
        (Vec::new(), len)
    };

    let draft_matches = |d: &ProposalDraft| -> bool {
        (s.applications_search_results_drafts.is_some() || s.matches_platform_filter(d.platform))
            && s.proposal_matches_profile_filter(d.job_id, d.platform, d.external_job_id.as_deref())
    };
    let (visible_draft_indices, draft_count) = if s.applications_search_error.is_some() {
        (Vec::new(), 0)
    } else if !is_sent {
        let raw: Vec<&ProposalDraft> = drafts_source.iter().filter(|d| draft_matches(d)).collect();
        let ranked = rank_drafts_for_review(&raw, &s.apply_decisions);
        let id_to_idx: std::collections::HashMap<i64, usize> = drafts_source
            .iter()
            .enumerate()
            .map(|(i, d)| (d.id, i))
            .collect();
        let indices: Vec<usize> = ranked
            .into_iter()
            .filter_map(|d| id_to_idx.get(&d.id).copied())
            .collect();
        let len = indices.len();
        (indices, len)
    } else {
        let len = drafts_source.iter().filter(|d| draft_matches(d)).count();
        (Vec::new(), len)
    };

    let mut search_builder = TextInput::new(&s.applications_search_query)
        .label("Search applications")
        .placeholder(if is_sent {
            "Search sent applications"
        } else {
            "Search drafts"
        })
        .leading_icon(&ic::MAGNIFYING_GLASS)
        .width(None)
        .on_edit(|st: &mut AppState| &mut st.applications_search_query)
        .on_change(|st: &mut AppState, _| {
            st.refresh_applications_search();
        });
    if !s.applications_search_query.text.is_empty() {
        search_builder = search_builder.trailing(
            IconButton::new(&ic::CLOSE_SMALL)
                .variant(IconButtonVariant::Ghost)
                .control_size(ControlSize::Mini)
                .side(20.0)
                .label("Clear search")
                .help("Clear search")
                .on_press(|st: &mut AppState| st.clear_applications_search())
                .build(k)
                .key("applications-search-clear"),
        );
    }
    let search_input = search_builder.build(k).key("applications-search-input");

    let mut search_row = row()
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .center_y()
        .child(el().grow(1.0).min_w(0.0).child(search_input));
    if is_sent {
        search_row = search_row.child(build_applications_filter_menu(s, k, layer));
    }

    let pills_row = row()
        .key("applications-header")
        .w_full()
        .gap(6.0)
        .center_y()
        .child(tab_pill(
            "applications-tab-sent",
            "Sent",
            Some(sent_count.to_string()),
            is_sent,
            k,
            |st: &mut AppState| st.set_applications_tab(ApplicationsTab::Sent),
        ))
        .child(tab_pill(
            "applications-tab-drafts",
            "Drafts",
            Some(draft_count.to_string()),
            !is_sent,
            k,
            |st: &mut AppState| st.set_applications_tab(ApplicationsTab::Drafts),
        ));

    let list_header = col()
        .key("applications-list-top")
        .w_full()
        .px(12.0)
        .pt(12.0)
        .pb(10.0)
        .gap(12.0)
        .child(search_row)
        .child(pills_row);

    let mut list_body: Option<El> = None;
    let mut list_items = col()
        .key(if is_sent {
            "applications-sent-list"
        } else {
            "applications-drafts-list"
        })
        .w_full()
        .padding(8.0)
        .gap(4.0);

    let detail_pane = if is_sent {
        let selected = s
            .selected_sent_id
            .and_then(|id| {
                visible_sent_indices
                    .iter()
                    .filter_map(|&idx| sent_source.get(idx))
                    .find(|p| p.id == id)
            })
            .or_else(|| {
                visible_sent_indices
                    .first()
                    .and_then(|&idx| sent_source.get(idx))
            });
        let selected_sent_id = selected.map(|p| p.id);

        if let Some(err) = &s.applications_search_error {
            list_body = Some(
                col()
                    .key("applications-search-error")
                    .w_full()
                    .grow(1.0)
                    .min_h(0.0)
                    .padding(12.0)
                    .gap(10.0)
                    .child(
                        text(format!("Search failed: {err}"))
                            .font(k.ty.small)
                            .color(k.c.text_muted)
                            .w_full()
                            .wrap(),
                    )
                    .child(
                        row().w_full().gap(8.0).child(
                            Button::new("Clear search")
                                .variant(ButtonVariant::Neutral)
                                .control_size(ControlSize::Small)
                                .on_press(|st: &mut AppState| st.clear_applications_search())
                                .build(k)
                                .key("applications-search-error-clear"),
                        ),
                    ),
            );
        } else if visible_sent_indices.is_empty() {
            let filtered = is_searching
                || !s.platform_filters.is_empty()
                || s.applications_active_filter_count() > 0
                || s.active_profile_filter.is_some();
            let (title, desc) = if filtered {
                (
                    "No matching applications",
                    "Try a different keyword or clear the active filters.",
                )
            } else {
                (
                    "No sent applications",
                    "Synced automatically from your logged-in browser.",
                )
            };
            list_body = Some(col().w_full().grow(1.0).min_h(0.0).child(empty_state(
                "applications-sent-list-empty",
                if filtered {
                    &ic::MAGNIFYING_GLASS
                } else {
                    &ic::CIRCLE_CHECK
                },
                title,
                desc,
                k,
            )));
        } else {
            let sent_indices = Arc::new(visible_sent_indices);
            let count = sent_indices.len();
            let dark = k.dark;
            let key_indices = Arc::clone(&sent_indices);
            let build_indices = Arc::clone(&sent_indices);
            list_items = list_items
                .growth(GrowthSpec::default())
                .virtual_overscan(1.0, 0.5)
                .virtual_rows_key_with(
                    count,
                    86.0,
                    move |st: &AppState, i, emit| {
                        let src = st
                            .applications_search_results_sent
                            .as_deref()
                            .unwrap_or(&st.sent_applications);
                        if let Some(&idx) = key_indices.get(i)
                            && let Some(p) = src.get(idx)
                        {
                            emit_row_key("submitted-row-", p.id, emit);
                        }
                    },
                    move |st: &AppState, i| {
                        let src = st
                            .applications_search_results_sent
                            .as_deref()
                            .unwrap_or(&st.sent_applications);
                        let Some(&idx) = build_indices.get(i) else {
                            return el().size(0.0, 0.0);
                        };
                        let Some(p) = src.get(idx) else {
                            return el().size(0.0, 0.0);
                        };
                        let k = crate::ui::theme::kit(dark);
                        let pid = p.id;
                        let active = selected_sent_id == Some(pid);
                        let bid_text = format_bid(p, "—");
                        let age_text = p
                            .submitted_at
                            .map(|ts| format_relative_minutes(ts, now_ms))
                            .unwrap_or_else(|| "—".to_string());
                        let bg = if active {
                            k.c.layer_03
                        } else {
                            rune::Color::TRANSPARENT
                        };
                        let border_color = if active {
                            k.c.border_muted
                        } else {
                            rune::Color::TRANSPARENT
                        };

                        let mut top_row = row()
                            .w_full()
                            .min_w(0.0)
                            .gap(5.0)
                            .center_y()
                            .child(platform_tile(p.platform, 14.0, k))
                            .child(
                                text(p.platform.display_name())
                                    .font(k.ty.small)
                                    .color(k.c.text_faint)
                                    .single_line(),
                            );
                        if p.notes.is_some() {
                            top_row = top_row.child(
                                status_dot(accent_amber(k), 5.0)
                                    .key(format!("submitted-note-indicator-{pid}"))
                                    .role("img")
                                    .label("Has private note"),
                            );
                        }
                        if p.is_hidden {
                            top_row = top_row
                                .child(Badge::new("Hidden").variant(BadgeVariant::Subtle).build(k));
                        }
                        top_row = top_row.child(spacer()).child(status_badge(p.status, k));
                        if let Some(outcome) = p.outcome {
                            top_row = top_row.child(outcome_badge(outcome, k));
                        }

                        let pinned = p.is_pinned;
                        let hidden = p.is_hidden;
                        let amber = accent_amber(k);
                        let acts = row()
                            .gap(2.0)
                            .center_y()
                            .group_opacity(if active { 1.0 } else { 0.0 }, 1.0)
                            .child(card_action_btn(
                                CardActionSpec {
                                    key: format!("submitted-pin-{pid}"),
                                    glyph: bookmark_icon(pinned),
                                    label: if pinned { "Unpin" } else { "Pin" },
                                    tint: pinned.then_some(amber),
                                    bright: pinned || active,
                                    danger: false,
                                },
                                k,
                                move |st: &mut AppState| st.toggle_sent_proposal_pinned(pid),
                            ))
                            .child(if hidden {
                                card_action_btn(
                                    CardActionSpec {
                                        key: format!("submitted-restore-{pid}"),
                                        glyph: &ic::OUTLINE_EYE,
                                        label: "Restore",
                                        tint: None,
                                        bright: active,
                                        danger: false,
                                    },
                                    k,
                                    move |st: &mut AppState| st.restore_sent_proposal(pid),
                                )
                            } else {
                                card_action_btn(
                                    CardActionSpec {
                                        key: format!("submitted-hide-{pid}"),
                                        glyph: &ic::OUTLINE_EYE_SLASH,
                                        label: "Hide",
                                        tint: None,
                                        bright: active,
                                        danger: false,
                                    },
                                    k,
                                    move |st: &mut AppState| st.hide_sent_proposal(pid),
                                )
                            });

                        let foot_row = row()
                            .w_full()
                            .min_w(0.0)
                            .gap(6.0)
                            .center_y()
                            .child(
                                text(bid_text)
                                    .font(k.ty.small.mono())
                                    .color(if active {
                                        k.c.text_base
                                    } else {
                                        k.c.text_muted
                                    })
                                    .single_line(),
                            )
                            .child(spacer())
                            .child(acts)
                            .child(
                                text(age_text)
                                    .font(k.ty.small.mono())
                                    .color(k.c.text_faint)
                                    .single_line()
                                    .shrink_by(0.0),
                            );

                        let card = col()
                            .key(format!("submitted-row-{pid}"))
                            .role("button")
                            .label(p.project_title.clone())
                            .w_full()
                            .min_w(0.0)
                            .px(12.0)
                            .pt(10.0)
                            .pb(8.0)
                            .gap(6.0)
                            .radius(k.radius.lg)
                            .fill(bg)
                            .border(0.5, border_color)
                            .hover_group()
                            .cursor(rune::Cursor::Pointer)
                            .on_press(move |st: &mut AppState| st.select_sent_proposal(pid))
                            .child(top_row)
                            .child(
                                text(p.project_title.clone())
                                    .font(if active {
                                        k.ty.text_xsmall_medium
                                    } else {
                                        k.ty.text_xsmall
                                    })
                                    .color(if active {
                                        k.c.text_base
                                    } else {
                                        k.c.text_muted
                                    })
                                    .w_full()
                                    .wrap()
                                    .max_lines(2)
                                    .dir(Direction::Auto),
                            )
                            .child(foot_row);
                        if active {
                            card
                        } else {
                            k.hover_surface(card, bg, k.c.hover, false, true)
                        }
                    },
                );
        }

        let build_sent_rail_sections = |cx: &mut Cx<AppState>| -> (Option<El>, El) {
            let show_mostaql_quota = s.matches_platform_filter(Platform::Mostaql);
            let quota_section = if show_mostaql_quota {
                let (sec, needs_wake) = build_quota_rail_section(s, now_utc, now_ms, k);
                if needs_wake {
                    let next_minute_ms = ((now_ms / 60_000) + 1) * 60_000;
                    cx.wake_at_unix(next_minute_ms);
                }
                Some(sec)
            } else {
                None
            };
            let sync_section = build_sync_rail_section(s, now_utc, now_ms, k);
            (quota_section, sync_section)
        };

        if let Some(p) = selected {
            let pid = p.id;
            let open_url = p.project_url.clone();
            let has_url = !open_url.trim().is_empty();
            let bid_text = format_bid(p, "Unset");
            let duration_text = p
                .duration_days
                .map(|d| format!("{d}d"))
                .unwrap_or_else(|| "—".to_string());
            let age_text = p
                .submitted_at
                .map(|ts| format_relative_minutes(ts, now_ms))
                .unwrap_or_default();
            let submitted_text = p
                .submitted_at
                .map(|ts| ts.format("%Y-%m-%d").to_string())
                .unwrap_or_else(|| "Unknown".to_string());
            let linked_text = p
                .job_id
                .map(|jid| format!("Job #{jid}"))
                .unwrap_or_else(|| "Not linked".to_string());
            let (sync_in_flight, _, _, _) = sync_status_meta(s, now_ms, k);

            let mut detail_top = row()
                .key("applications-detail-top-bar")
                .w_full()
                .h(48.0)
                .px(if compact { 12.0 } else { 20.0 })
                .gap(if compact { 4.0 } else { 6.0 })
                .center_y()
                .child(platform_tile(p.platform, 16.0, k))
                .child(
                    text(p.platform.display_name())
                        .font(k.ty.ui_medium)
                        .color(k.c.text_base)
                        .single_line(),
                );
            if !compact && !age_text.is_empty() {
                detail_top = detail_top.child(
                    text(age_text)
                        .font(k.ty.small.mono())
                        .color(k.c.text_faint)
                        .single_line(),
                );
            }
            if p.is_hidden {
                detail_top =
                    detail_top.child(Badge::new("Hidden").variant(BadgeVariant::Subtle).build(k));
            }
            detail_top = detail_top.child(spacer());

            let note_btn = note_icon_button(
                "submitted-note-btn",
                p.notes.is_some(),
                s.proposal_note_popover_open,
                k,
                |st: &mut AppState| st.toggle_proposal_note_popover(),
            );
            build_proposal_note_popover(s, p, k, layer);

            let sync_icon_btn = if sync_in_flight {
                IconButton::from_el(Loader::new().size(13.0).color(k.c.text_muted).build(k))
                    .variant(IconButtonVariant::Ghost)
                    .control_size(ControlSize::Regular)
                    .label("Syncing applications")
                    .disabled(true)
                    .build(k)
                    .key("submitted-sync-icon-btn")
            } else {
                IconButton::new(&ic::REFRESH)
                    .variant(IconButtonVariant::Ghost)
                    .control_size(ControlSize::Regular)
                    .label("Sync applications")
                    .help("Sync applications now")
                    .on_press(|st: &mut AppState| st.sync_proposals_now())
                    .build(k)
                    .key("submitted-sync-icon-btn")
            };

            detail_top = detail_top.child(sync_icon_btn).child(note_btn);
            if has_url {
                detail_top = detail_top.child(
                    IconButton::new(&ic::SQUARE_ARROW_TOP_RIGHT)
                        .variant(IconButtonVariant::Ghost)
                        .control_size(ControlSize::Regular)
                        .label("Open in browser")
                        .help("Open in browser")
                        .on_press(move |st: &mut AppState| {
                            if let Err(err) = st.url_launcher.open_url(&open_url) {
                                st.push_toast(err, None);
                            } else {
                                st.push_toast("Opened in browser", None);
                            }
                        })
                        .build(k)
                        .key("submitted-open-url"),
                );
            }

            let meta_strip = kpi_strip(
                "applications-meta-strip",
                vec![
                    kpi_cell(
                        "Bid",
                        bid_text,
                        text("Submitted")
                            .font(k.ty.small)
                            .color(k.c.text_faint)
                            .single_line(),
                        compact,
                        k,
                    ),
                    kpi_cell(
                        "Duration",
                        duration_text,
                        text("")
                            .font(k.ty.small)
                            .color(k.c.text_faint)
                            .single_line(),
                        compact,
                        k,
                    ),
                    kpi_cell(
                        "Status",
                        p.status.display_name().to_string(),
                        p.raw_status
                            .as_deref()
                            .map(str::trim)
                            .filter(|r| !r.is_empty())
                            .map(|r| {
                                text(r.to_string())
                                    .key("submitted-raw-status")
                                    .font(k.ty.small)
                                    .color(k.c.text_faint)
                                    .single_line()
                                    .truncate()
                                    .dir(Direction::Auto)
                            })
                            .unwrap_or_else(|| {
                                text("")
                                    .font(k.ty.small)
                                    .color(k.c.text_faint)
                                    .single_line()
                            }),
                        compact,
                        k,
                    ),
                    kpi_cell(
                        "Outcome",
                        p.outcome
                            .map(|o| o.display_name().to_string())
                            .unwrap_or_else(|| "None".to_string()),
                        text(if p.outcome.is_some() {
                            "Recorded"
                        } else {
                            "Pending"
                        })
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .single_line(),
                        compact,
                        k,
                    ),
                ],
                k,
            );

            let proposal_body = match p.body.as_deref().map(str::trim).filter(|b| !b.is_empty()) {
                Some(body) => paragraph_prose(body, "submitted-body", "prop", true, k),
                None => text("No proposal text saved for this application.")
                    .font(k.ty.body)
                    .color(k.c.text_faint)
                    .w_full()
                    .wrap(),
            };

            let reading_col = col()
                .w_full()
                .min_w(0.0)
                .gap(16.0)
                .child(
                    text(p.project_title.clone())
                        .font(DETAIL_TITLE)
                        .color(k.c.text_base)
                        .w_full()
                        .wrap()
                        .dir(Direction::Auto),
                )
                .child(meta_strip)
                .child(proposal_body);

            let rail_content = s.inspector_open.then(|| {
                let (quota_section, sync_section) = build_sent_rail_sections(cx);
                let mut details_group = col()
                    .w_full()
                    .min_w(0.0)
                    .gap(7.0)
                    .child(rail_section_label("DETAILS", k))
                    .child(rail_kv_text("Submitted", submitted_text, true, k))
                    .child(rail_kv_text(
                        "Source",
                        p.source.as_str().to_string(),
                        false,
                        k,
                    ))
                    .child(rail_kv_text("Linked", linked_text, true, k));
                if let Some(raw_st) = p
                    .raw_status
                    .as_deref()
                    .map(str::trim)
                    .filter(|r| !r.is_empty())
                {
                    details_group =
                        details_group.child(rail_kv_text("Platform", raw_st.to_string(), false, k));
                }

                let mut rail_content = col()
                    .w_full()
                    .min_w(0.0)
                    .gap(14.0)
                    .child(outcome_rail_section(pid, p.outcome, k))
                    .child(Divider::horizontal().build(k))
                    .child(details_group);
                if let Some(qsec) = quota_section {
                    rail_content = rail_content
                        .child(Divider::horizontal().build(k))
                        .child(qsec);
                }
                rail_content
                    .child(Divider::horizontal().build(k))
                    .child(sync_section)
            });

            let body_scroll = split_inspector_body(
                format!("applications-detail-scroll-{pid}"),
                format!("applications-inspector-rail-{pid}"),
                reading_col,
                rail_content,
                compact,
                k,
            );

            col()
                .w_full()
                .grow(1.0)
                .min_w(0.0)
                .min_h(0.0)
                .child(detail_top)
                .child(Divider::horizontal().build(k))
                .child(body_scroll)
        } else {
            let empty_rail = s.inspector_open.then(|| {
                let (quota_section, sync_section) = build_sent_rail_sections(cx);
                let mut r = col().w_full().min_w(0.0).gap(14.0);
                if let Some(qsec) = quota_section {
                    r = r.child(qsec).child(Divider::horizontal().build(k));
                }
                r.child(sync_section)
            });
            let empty_msg = empty_state_card(
                "applications-sent-empty",
                if s.applications_search_error.is_some() {
                    &ic::MAGNIFYING_GLASS
                } else {
                    &ic::CIRCLE_CHECK
                },
                if s.applications_search_error.is_some() {
                    "Search unavailable"
                } else {
                    "No sent applications yet"
                },
                if s.applications_search_error.is_some() {
                    "Clear search to view your saved applications."
                } else {
                    "Sent applications sync automatically from your logged-in browser via the Radar Companion extension."
                },
                k,
            );
            split_inspector_body(
                "applications-detail-scroll-empty".to_string(),
                "applications-inspector-rail-empty".to_string(),
                col().w_full().min_w(0.0).child(empty_msg),
                empty_rail,
                compact,
                k,
            )
        }
    } else {
        let selected = s
            .selected_draft_id
            .and_then(|id| {
                visible_draft_indices
                    .iter()
                    .filter_map(|&idx| drafts_source.get(idx))
                    .find(|d| d.id == id)
            })
            .or_else(|| {
                visible_draft_indices
                    .first()
                    .and_then(|&idx| drafts_source.get(idx))
            });
        let selected_draft_id = selected.map(|d| d.id);

        if let Some(err) = &s.applications_search_error {
            list_body = Some(
                col()
                    .key("applications-search-error")
                    .w_full()
                    .grow(1.0)
                    .min_h(0.0)
                    .padding(12.0)
                    .gap(10.0)
                    .child(
                        text(format!("Search failed: {err}"))
                            .font(k.ty.small)
                            .color(k.c.text_muted)
                            .w_full()
                            .wrap(),
                    )
                    .child(
                        row().w_full().gap(8.0).child(
                            Button::new("Clear search")
                                .variant(ButtonVariant::Neutral)
                                .control_size(ControlSize::Small)
                                .on_press(|st: &mut AppState| st.clear_applications_search())
                                .build(k)
                                .key("applications-search-error-clear"),
                        ),
                    ),
            );
        } else if visible_draft_indices.is_empty() {
            let (title, desc) = if is_searching {
                (
                    "No matching drafts",
                    "Try a different keyword or clear the search filter.",
                )
            } else {
                ("No drafts yet", "Draft a proposal from any job in Inbox.")
            };
            list_body = Some(col().w_full().grow(1.0).min_h(0.0).child(empty_state(
                "applications-drafts-list-empty",
                if is_searching {
                    &ic::MAGNIFYING_GLASS
                } else {
                    &ic::EDIT
                },
                title,
                desc,
                k,
            )));
        } else {
            let draft_indices = Arc::new(visible_draft_indices);
            let count = draft_indices.len();
            let dark = k.dark;
            let key_indices = Arc::clone(&draft_indices);
            let build_indices = Arc::clone(&draft_indices);
            list_items = list_items
                .growth(GrowthSpec::default())
                .virtual_overscan(1.0, 0.5)
                .virtual_rows_key_with(
                    count,
                    82.0,
                    move |st: &AppState, i, emit| {
                        let src = st
                            .applications_search_results_drafts
                            .as_deref()
                            .unwrap_or(&st.all_drafts);
                        if let Some(&idx) = key_indices.get(i)
                            && let Some(d) = src.get(idx)
                        {
                            emit_row_key("draft-row-", d.id, emit);
                        }
                    },
                    move |st: &AppState, i| {
                        let src = st
                            .applications_search_results_drafts
                            .as_deref()
                            .unwrap_or(&st.all_drafts);
                        let Some(&idx) = build_indices.get(i) else {
                            return el().size(0.0, 0.0);
                        };
                        let Some(d) = src.get(idx) else {
                            return el().size(0.0, 0.0);
                        };
                        let kit_ref = crate::ui::theme::kit(dark);
                        build_draft_card(d, st, selected_draft_id == Some(d.id), kit_ref)
                    },
                );
        }

        if let Some(d) = selected {
            let did = d.id;
            let job_id = d.job_id;
            let title = draft_title(d, &s.jobs);
            let mode = draft_mode_label(d);
            let decision = job_id.and_then(|jid| s.apply_decisions.get(&jid));
            let linked_job = job_id.and_then(|jid| s.jobs.iter().find(|j| j.id == jid));
            let prefill_enabled = linked_job.is_some();
            let regenerating = job_id.is_some_and(|jid| s.scoring_in_flight_jobs.contains(&jid));

            let computed_nums = linked_job.map(|j| {
                compute_prefill_numbers(&j.job, s.prefill_settings, PrefillFormLimits::default())
            });
            let eff_bid_text = d
                .suggested_bid
                .map(|b| format!("${b:.0}"))
                .or_else(|| computed_nums.and_then(|n| n.bid_usd.map(|b| format!("${b}"))))
                .unwrap_or_else(|| "Blank".to_string());
            let eff_days_text = d
                .suggested_days
                .map(|days| format!("{days}d"))
                .or_else(|| {
                    computed_nums.and_then(|n| n.delivery_days.map(|days| format!("{days}d")))
                })
                .unwrap_or_else(|| "—".to_string());

            let mut top_bar = row()
                .w_full()
                .h(48.0)
                .px(if compact { 12.0 } else { 20.0 })
                .gap(6.0)
                .center_y()
                .child(platform_tile(d.platform, 16.0, k))
                .child(
                    text(d.platform.display_name())
                        .font(k.ty.ui_medium)
                        .color(k.c.text_base)
                        .single_line(),
                );
            let regen_btn = if regenerating {
                IconButton::from_el(Spinner::new().size(13.0).color(k.c.text_muted).build(k))
                    .variant(IconButtonVariant::Ghost)
                    .control_size(ControlSize::Regular)
                    .label("Regenerating…")
                    .disabled(true)
                    .build(k)
                    .key(format!("draft-regenerate-{did}"))
            } else {
                IconButton::new(&ic::REFRESH)
                    .variant(IconButtonVariant::Ghost)
                    .control_size(ControlSize::Regular)
                    .label("Regenerate")
                    .help("Regenerate draft")
                    .disabled(job_id.is_none())
                    .on_press(move |st: &mut AppState| st.request_regenerate_draft(did))
                    .build(k)
                    .key(format!("draft-regenerate-{did}"))
            };
            top_bar = top_bar.child(spacer()).child(regen_btn);
            if let Some(jid) = job_id {
                top_bar = top_bar.child(
                    IconButton::new(&ic::PENCIL_LINE)
                        .variant(IconButtonVariant::Ghost)
                        .control_size(ControlSize::Regular)
                        .label("Open in composer")
                        .help("Open in composer")
                        .on_press(move |st: &mut AppState| st.open_composer_for_job_draft(jid, did))
                        .build(k)
                        .key(format!("draft-open-{did}")),
                );
            }
            top_bar = top_bar.child(
                Button::new("Prefill")
                    .icon(&ic::CIRCLE_CHECK)
                    .variant(ButtonVariant::Contrast)
                    .control_size(ControlSize::Small)
                    .disabled(!prefill_enabled)
                    .on_press(move |st: &mut AppState| st.prefill_draft_in_browser(did))
                    .build(k)
                    .key(format!("draft-prefill-{did}")),
            );

            let meta_strip = kpi_strip(
                "draft-meta-strip",
                vec![
                    kpi_cell(
                        "Bid",
                        eff_bid_text,
                        text("USD")
                            .font(k.ty.small)
                            .color(k.c.text_faint)
                            .single_line(),
                        compact,
                        k,
                    ),
                    kpi_cell(
                        "Delivery",
                        eff_days_text,
                        text("")
                            .font(k.ty.small)
                            .color(k.c.text_faint)
                            .single_line(),
                        compact,
                        k,
                    ),
                    kpi_cell(
                        "Persona",
                        d.persona_name.clone().unwrap_or_else(|| "Default".into()),
                        text("")
                            .font(k.ty.small)
                            .color(k.c.text_faint)
                            .single_line(),
                        compact,
                        k,
                    ),
                    kpi_cell(
                        "Length",
                        format!("{} ch", d.draft_text.chars().count()),
                        text(if d.user_edited { "Edited" } else { "Generated" })
                            .font(k.ty.small)
                            .color(k.c.text_faint)
                            .single_line(),
                        compact,
                        k,
                    ),
                ],
                k,
            );

            let editor_matches = s.draft_editor_id == Some(did);
            let editor_dirty = editor_matches && s.draft_editor_body.text != d.draft_text;
            let draft_editor_box = if editor_matches {
                col()
                    .key("draft-inline-editor-card")
                    .w_full()
                    .min_w(0.0)
                    .gap(8.0)
                    .child(
                        row()
                            .w_full()
                            .center_y()
                            .gap(8.0)
                            .child(
                                text("Proposal draft")
                                    .font(k.ty.small_medium)
                                    .color(k.c.text_muted),
                            )
                            .child(spacer())
                            .child(
                                Button::new("Save edit")
                                    .variant(ButtonVariant::Neutral)
                                    .control_size(ControlSize::Small)
                                    .disabled(!editor_dirty)
                                    .on_press(|st: &mut AppState| {
                                        st.save_selected_draft_inline_edit()
                                    })
                                    .build(k)
                                    .key("draft-save-edit-btn"),
                            ),
                    )
                    .child(
                        TextArea::new(&s.draft_editor_body)
                            .label("Edit proposal draft")
                            .placeholder("Edit your proposal text before prefilling…")
                            .width(None)
                            .auto_grow(6, 14)
                            .max_height(320.0)
                            .scroll_bar(true)
                            .return_inserts_newline(true)
                            .on_edit(|st: &mut AppState| &mut st.draft_editor_body)
                            .on_focus_change(|st: &mut AppState, focused, _| {
                                st.inline_editor_focused = focused;
                            })
                            .build(k)
                            .dir(Direction::Auto)
                            .key("draft-inline-editor"),
                    )
            } else {
                let body_text = if d.draft_text.trim().is_empty() {
                    text("No draft text yet. Click Regenerate or Composer to write a proposal.")
                        .font(k.ty.body)
                        .color(k.c.text_faint)
                        .w_full()
                        .wrap()
                } else {
                    paragraph_prose(d.draft_text.trim(), "draft-body", "dft", true, k)
                };
                col().w_full().gap(8.0).child(body_text).child(
                    row().w_full().child(
                        Button::new("Edit inline")
                            .icon(&ic::EDIT_SMALL_2)
                            .variant(ButtonVariant::Neutral)
                            .control_size(ControlSize::Small)
                            .on_press(move |st: &mut AppState| {
                                st.select_draft_in_applications(did);
                            })
                            .build(k)
                            .key("draft-start-edit-btn"),
                    ),
                )
            };

            let reading_col = col()
                .w_full()
                .min_w(0.0)
                .gap(16.0)
                .child(
                    text(title)
                        .font(DETAIL_TITLE)
                        .color(k.c.text_base)
                        .w_full()
                        .wrap()
                        .dir(Direction::Auto),
                )
                .child(meta_strip)
                .child(draft_editor_box);

            let rail_content = s.inspector_open.then(|| {
                let mut rail_content = col().w_full().min_w(0.0).gap(14.0);
                if let Some(dec) = decision {
                    let dec_variant = match dec.decision {
                        ApplyDecisionKind::Apply => BadgeVariant::Success,
                        ApplyDecisionKind::Review => BadgeVariant::Warning,
                        ApplyDecisionKind::Skip => BadgeVariant::Danger,
                    };
                    let mut dec_header = row()
                        .w_full()
                        .gap(6.0)
                        .center_y()
                        .flex_wrap()
                        .child(rail_section_label("SCORE", k))
                        .child(spacer())
                        .child(
                            Badge::new(dec.decision.display_name())
                                .variant(dec_variant)
                                .build(k)
                                .key("draft-detail-decision-badge"),
                        );
                    if let Some(sc) = dec.score {
                        dec_header = dec_header.child(
                            Badge::new(format!("{sc}/100"))
                                .variant(if sc >= 80 {
                                    BadgeVariant::Success
                                } else if sc >= 65 {
                                    BadgeVariant::Warning
                                } else {
                                    BadgeVariant::Subtle
                                })
                                .build(k)
                                .key("draft-detail-score-badge"),
                        );
                    }
                    let mut score_group = col()
                        .key("draft-score-breakdown")
                        .w_full()
                        .min_w(0.0)
                        .gap(7.0)
                        .child(dec_header);
                    if let Some(sub) = &dec.sub_scores {
                        score_group = score_group.child(
                            text(format!(
                                "Client {} · Fit {} · Budget {}",
                                sub.client_trust, sub.fit, sub.budget
                            ))
                            .font(k.ty.small.mono())
                            .color(k.c.text_faint)
                            .w_full()
                            .wrap(),
                        );
                    }
                    if let Some(rat) = dec.rationale.as_deref().filter(|r| !r.trim().is_empty()) {
                        score_group = score_group.child(
                            text(rat.to_string())
                                .font(k.ty.small)
                                .color(k.c.text_base)
                                .w_full()
                                .wrap()
                                .dir(Direction::Auto),
                        );
                    }
                    if !dec.gate_failures.is_empty() {
                        let mut g_row = row().w_full().gap(6.0).flex_wrap();
                        for f in &dec.gate_failures {
                            g_row = g_row.child(
                                Badge::new(f.summary())
                                    .variant(BadgeVariant::Danger)
                                    .build(k),
                            );
                        }
                        score_group = score_group.child(g_row);
                    }
                    rail_content = rail_content
                        .child(score_group)
                        .child(Divider::horizontal().build(k));
                }
                let details_group = col()
                    .w_full()
                    .min_w(0.0)
                    .gap(7.0)
                    .child(rail_section_label("DETAILS", k))
                    .child(rail_kv_text("Mode", mode, false, k))
                    .child(rail_kv_text(
                        "Model",
                        d.model_name.clone().unwrap_or_else(|| "—".to_string()),
                        true,
                        k,
                    ))
                    .child(rail_kv_text(
                        "Status",
                        if d.user_edited {
                            "Manually edited".to_string()
                        } else {
                            "Generated".to_string()
                        },
                        false,
                        k,
                    ));
                rail_content = rail_content.child(details_group);

                if !d.linter_flags.is_empty() {
                    let mut flag_badges = row().w_full().gap(6.0).flex_wrap();
                    for flag in &d.linter_flags {
                        flag_badges = flag_badges.child(
                            Badge::new(AppState::format_linter_flag_label(flag))
                                .variant(BadgeVariant::Neutral)
                                .build(k)
                                .key(format!("draft-lint-flag-{flag}")),
                        );
                    }
                    rail_content = rail_content.child(Divider::horizontal().build(k)).child(
                        col()
                            .w_full()
                            .min_w(0.0)
                            .gap(7.0)
                            .child(rail_section_label("LINTER", k))
                            .child(flag_badges.key("draft-linter-flags")),
                    );
                }
                rail_content
            });

            let body_scroll = split_inspector_body(
                format!("draft-detail-scroll-{did}"),
                format!("draft-inspector-rail-{did}"),
                reading_col,
                rail_content,
                compact,
                k,
            );

            col()
                .w_full()
                .h_full()
                .min_w(0.0)
                .min_h(0.0)
                .child(top_bar)
                .child(Divider::horizontal().build(k))
                .child(body_scroll)
        } else if s.applications_search_error.is_some() {
            empty_state(
                "applications-drafts-empty",
                &ic::MAGNIFYING_GLASS,
                "Search unavailable",
                "Clear search to view your saved drafts.",
                k,
            )
        } else {
            empty_state(
                "applications-drafts-empty",
                &ic::EDIT,
                "No drafts yet",
                "Open any job in the Inbox and click Propose to generate or write a reply.",
                k,
            )
        }
    };

    let list_content = list_body.unwrap_or_else(|| {
        col()
            .w_full()
            .grow(1.0)
            .min_w(0.0)
            .min_h(0.0)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .child(list_items)
            .scroll_bar(k)
    });

    let list_pane = col()
        .key("applications-list-pane")
        .w(list_w)
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .child(list_header)
        .child(Divider::horizontal().build(k))
        .child(list_content);

    let detail_container = col()
        .key("applications-detail")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .child(detail_pane);

    row()
        .key("view-applications")
        .w_full()
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .child(list_pane)
        .child(Divider::vertical().build(k))
        .child(detail_container)
}

/// Overwrite confirmation modal when regenerating a manually edited draft (`user_edited == true`, `#23`).
pub fn build_draft_regenerate_confirm_dialog(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    if s.draft_regenerate_confirm.is_none() {
        return;
    }
    let body = text("Regenerating will replace your manual edits in this draft. Continue?")
        .font(k.ty.ui)
        .color(k.c.text_muted)
        .w_full()
        .wrap()
        .key("draft-regenerate-warning");
    let footer = row()
        .w_full()
        .gap(8.0)
        .child(spacer())
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Neutral)
                .on_press(|st: &mut AppState| st.draft_regenerate_confirm = None)
                .build(k)
                .key("draft-regenerate-cancel"),
        )
        .child(
            Button::new("Overwrite & regenerate")
                .icon(&ic::REFRESH)
                .variant(ButtonVariant::Danger)
                .on_press(|st: &mut AppState| st.confirm_regenerate_draft_overwrite())
                .build(k)
                .key("draft-regenerate-confirm"),
        );

    Dialog::alert("draft-regenerate-confirm-dialog", "Overwrite manual edits?")
        .open(true)
        .width(420.0)
        .fit()
        .body_padded(true)
        .on_close(|st: &mut AppState| st.draft_regenerate_confirm = None)
        .child(body)
        .footer(footer)
        .build(k, layer);
}

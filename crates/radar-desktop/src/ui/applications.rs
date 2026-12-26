use crate::ui::state::{AppState, ApplicationsTab, NoteSaveState};
use crate::ui::theme::{
    DETAIL_TITLE, bookmark_icon, danger_color, empty_state, platform_tile, status_dot,
    success_color, tab_pill, warning_color,
};
use chrono::{DateTime, Utc};
use radar_core::{
    ApplyDecisionKind, ExecutionMode, Platform, PrefillFormLimits, ProposalOutcome, ProposalRecord,
    ProposalStatus, ProposalSyncAuthStatus, compute_applications_summary,
    compute_mostaql_quota_summary, compute_prefill_numbers, format_countdown_minutes,
    prefill_capability, rank_drafts_for_review,
};
use rune::{Cx, Direction, El, ScrollSpec, Tx, col, el, icon, row, spacer, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Collapsible, ControlSize, Dialog, Divider,
    IconButton, IconButtonVariant, Keybind, Kit, ScrollBar, Select, SelectAppearance, SelectOption,
    Spinner, Switch, TextArea, TextInput,
};
use rune_theme_opencode::icons as ic;
use std::str::FromStr;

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

fn meta_cell(label: &'static str, value: String, mono: bool, k: &Kit) -> El {
    col()
        .gap(2.0)
        .min_w(0.0)
        .child(
            text(label)
                .font(k.ty.small_medium)
                .color(k.c.text_faint)
                .single_line(),
        )
        .child(
            text(value)
                .font(if mono { k.ty.ui.mono() } else { k.ty.ui })
                .color(k.c.text_base)
                .single_line(),
        )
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

fn build_sync_status_bar(s: &AppState, now_ms: i64, k: &Kit, compact: bool) -> El {
    let connected =
        s.auth_fetch_port.as_ref().is_some_and(|p| p.is_connected()) || s.bridge_status.connected;

    let scope_platforms: Vec<Platform> = if let Some(p) = s.platform_filter {
        vec![p]
    } else {
        Platform::ALL.to_vec()
    };

    let active_in_flight: Vec<Platform> = scope_platforms
        .iter()
        .copied()
        .filter(|p| s.proposal_sync_in_flight.contains(p))
        .collect();
    let in_flight = !active_in_flight.is_empty();

    let (dot_color, primary_label, error_detail) = if in_flight {
        let label = if active_in_flight.len() == 1 {
            format!("Syncing {}…", active_in_flight[0].display_name())
        } else {
            "Syncing marketplaces…".to_string()
        };
        (k.c.text_muted, label, None)
    } else if let Some(platform) = s.platform_filter {
        let sync_state = s.proposal_sync_states.get(&platform);
        if let Some(st) = sync_state {
            match st.auth_status {
                ProposalSyncAuthStatus::Ok => {
                    let label = st
                        .last_synced_at
                        .map(|ts| format!("Synced {}", format_relative_minutes(ts, now_ms)))
                        .unwrap_or_else(|| "Connected".to_string());
                    (success_color(k), label, st.last_error.clone())
                }
                ProposalSyncAuthStatus::Expired => (
                    danger_color(k),
                    format!("{} session expired", platform.display_name()),
                    st.last_error.clone(),
                ),
                ProposalSyncAuthStatus::Error => (
                    danger_color(k),
                    format!("{} sync failed", platform.display_name()),
                    st.last_error.clone(),
                ),
                ProposalSyncAuthStatus::NotConnected => {
                    if connected {
                        (k.c.text_muted, "Ready to sync".to_string(), None)
                    } else {
                        (
                            k.c.icon_faint,
                            "Extension not connected".to_string(),
                            st.last_error.clone(),
                        )
                    }
                }
            }
        } else if connected {
            (k.c.text_muted, "Ready to sync".to_string(), None)
        } else {
            (k.c.icon_faint, "Extension not connected".to_string(), None)
        }
    } else {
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
            let err = expired.iter().find_map(|st| st.last_error.clone());
            (
                danger_color(k),
                format!("Session expired ({})", names.join(", ")),
                err,
            )
        } else if !errored.is_empty() {
            let names: Vec<_> = errored
                .iter()
                .map(|st| st.platform.display_name())
                .collect();
            let err = errored.iter().find_map(|st| st.last_error.clone());
            (
                danger_color(k),
                format!("Sync failed ({})", names.join(", ")),
                err,
            )
        } else if !synced_ok.is_empty() {
            let latest_ts = synced_ok.iter().filter_map(|st| st.last_synced_at).max();
            let label = latest_ts
                .map(|ts| format!("Synced {}", format_relative_minutes(ts, now_ms)))
                .unwrap_or_else(|| "Connected".to_string());
            let warn_err = synced_ok.iter().find_map(|st| st.last_error.clone());
            (success_color(k), label, warn_err)
        } else if connected {
            (k.c.text_muted, "Ready to sync".to_string(), None)
        } else {
            (k.c.icon_faint, "Extension not connected".to_string(), None)
        }
    };

    let mut status_col = col().min_w(0.0).grow(1.0).gap(2.0).child(
        row()
            .gap(6.0)
            .center_y()
            .child(if in_flight {
                Spinner::new().size(10.0).color(k.c.text_muted).build(k)
            } else {
                status_dot(dot_color, 7.0)
            })
            .child(
                text(primary_label)
                    .key("applications-sync-label")
                    .font(k.ty.small_medium)
                    .color(k.c.text_base)
                    .single_line(),
            ),
    );
    if let Some(err) = error_detail.filter(|e| !e.trim().is_empty()) {
        status_col = status_col.child(
            text(err)
                .key("applications-sync-error")
                .font(k.ty.small)
                .color(danger_color(k))
                .w_full()
                .wrap()
                .max_lines(2),
        );
    }

    let sync_btn = Button::new(if in_flight { "Syncing…" } else { "Sync now" })
        .icon(&ic::REFRESH)
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Small)
        .disabled(in_flight)
        .on_press(|st: &mut AppState| st.sync_proposals_now())
        .build(k)
        .key("applications-sync-now-btn");

    row()
        .key("applications-sync-bar")
        .w_full()
        .min_w(0.0)
        .px(if compact { 14.0 } else { 20.0 })
        .py(8.0)
        .gap(10.0)
        .center_y()
        .fill(k.c.layer_01)
        .child(status_col)
        .child(sync_btn)
}

fn build_summary_strip(s: &AppState, now_utc: DateTime<Utc>, k: &Kit, compact: bool) -> El {
    let summary = compute_applications_summary(&s.sent_applications, s.platform_filter, now_utc);
    let mut strip = row()
        .key("applications-summary-strip")
        .w_full()
        .min_w(0.0)
        .px(if compact { 14.0 } else { 20.0 })
        .py(8.0)
        .gap(6.0)
        .flex_wrap()
        .center_y()
        .child(
            row()
                .key("applications-summary-last-24h")
                .px(8.0)
                .py(3.0)
                .gap(5.0)
                .radius(k.radius.sm)
                .fill(k.c.layer_02)
                .center_y()
                .child(
                    text("Last 24h")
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
        let active = s.sent_status_filter == Some(status);
        if count == 0 && !active {
            continue;
        }
        let chip_label = format!("{} {}", status.display_name(), count);
        let btn = Button::new(chip_label)
            .variant(if active {
                ButtonVariant::Neutral
            } else {
                ButtonVariant::GhostMuted
            })
            .control_size(ControlSize::Small)
            .pressed(active)
            .on_press(move |st: &mut AppState| {
                let next = if st.sent_status_filter == Some(status) {
                    None
                } else {
                    Some(status)
                };
                st.set_sent_status_filter(next);
            })
            .build(k)
            .key(format!("applications-summary-status-{}", status.as_str()));
        strip = strip.child(btn);
    }

    strip
}

fn build_mostaql_quota_strip(
    s: &AppState,
    now_utc: DateTime<Utc>,
    now_ms: i64,
    k: &Kit,
    compact: bool,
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
    let needs_minute_wake = quota.next_slot_at.is_some();

    let mut content = col()
        .key("applications-mostaql-quota-strip")
        .w_full()
        .min_w(0.0)
        .px(if compact { 14.0 } else { 20.0 })
        .py(8.0)
        .gap(4.0)
        .fill(k.c.layer_01)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(18.0)
                .flex_wrap()
                .center_y()
                .child(
                    text("Mostaql 30d quota")
                        .font(k.ty.small_medium)
                        .color(k.c.text_muted)
                        .single_line(),
                )
                .child(
                    row()
                        .key("mostaql-quota-used")
                        .gap(5.0)
                        .center_y()
                        .child(
                            text("Used (30d)")
                                .font(k.ty.small)
                                .color(k.c.text_faint)
                                .single_line(),
                        )
                        .child(
                            text(quota.used_30d.to_string())
                                .font(k.ty.small_medium.mono())
                                .color(k.c.text_base)
                                .single_line(),
                        ),
                )
                .child(
                    row()
                        .key("mostaql-quota-available")
                        .gap(5.0)
                        .center_y()
                        .child(
                            text("Available")
                                .font(k.ty.small)
                                .color(k.c.text_faint)
                                .single_line(),
                        )
                        .child(
                            text(available_text)
                                .font(k.ty.small_medium.mono())
                                .color(k.c.text_base)
                                .single_line(),
                        ),
                )
                .child(
                    row()
                        .key("mostaql-quota-next-slot")
                        .gap(5.0)
                        .center_y()
                        .child(
                            text("Next slot")
                                .font(k.ty.small)
                                .color(k.c.text_faint)
                                .single_line(),
                        )
                        .child(
                            text(next_slot_text)
                                .font(k.ty.small_medium.mono())
                                .color(k.c.text_base)
                                .single_line(),
                        ),
                ),
        );

    if let Some(warning) = quota.quota_warning.filter(|w| !w.trim().is_empty()) {
        content = content.child(
            text(warning)
                .key("mostaql-quota-warning")
                .font(k.ty.small)
                .color(warning_color(k))
                .w_full()
                .wrap()
                .max_lines(2),
        );
    }

    (content, needs_minute_wake)
}

fn build_proposal_notes_section(s: &AppState, p: &ProposalRecord, k: &Kit) -> El {
    let has_saved_note = p.notes.is_some();
    let mut header_trailing = row().gap(6.0).center_y();
    match s.proposal_note_save_state {
        NoteSaveState::Clean => {
            if !s.proposal_notes_expanded && has_saved_note {
                header_trailing = header_trailing.child(
                    Badge::new("Has note")
                        .variant(BadgeVariant::Subtle)
                        .build(k)
                        .key("submitted-private-notes-badge"),
                );
            } else {
                header_trailing = header_trailing.child(
                    text(if p.job_id.is_some() {
                        "Linked with job note"
                    } else {
                        "Local only"
                    })
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .single_line(),
                );
            }
        }
        NoteSaveState::Unsaved => {
            header_trailing = header_trailing.child(
                row()
                    .key("submitted-note-status-unsaved")
                    .role("status")
                    .label("Unsaved")
                    .gap(5.0)
                    .center_y()
                    .child(status_dot(warning_color(k), 6.0))
                    .child(
                        text("Unsaved")
                            .font(k.ty.small_medium)
                            .color(warning_color(k))
                            .single_line(),
                    ),
            );
        }
        NoteSaveState::Saving => {
            header_trailing = header_trailing.child(
                row()
                    .key("submitted-note-status-saving")
                    .role("status")
                    .label("Saving…")
                    .gap(5.0)
                    .center_y()
                    .child(Spinner::new().size(10.0).color(k.c.text_muted).build(k))
                    .child(
                        text("Saving…")
                            .font(k.ty.small_medium)
                            .color(k.c.text_muted)
                            .single_line(),
                    ),
            );
        }
        NoteSaveState::Saved => {
            header_trailing = header_trailing.child(
                row()
                    .key("submitted-note-status-saved")
                    .role("status")
                    .label("Saved")
                    .gap(4.0)
                    .center_y()
                    .child(icon(&ic::CHECK, 11.0).color(success_color(k)))
                    .child(
                        text("Saved")
                            .font(k.ty.small_medium)
                            .color(success_color(k))
                            .single_line(),
                    ),
            );
        }
        NoteSaveState::SaveFailed => {
            header_trailing = header_trailing
                .child(
                    row()
                        .key("submitted-note-status-failed")
                        .role("status")
                        .label("Save failed")
                        .gap(5.0)
                        .center_y()
                        .child(status_dot(danger_color(k), 6.0))
                        .child(
                            text("Save failed")
                                .font(k.ty.small_medium)
                                .color(danger_color(k))
                                .single_line(),
                        ),
                )
                .child(
                    Button::new("Retry")
                        .variant(ButtonVariant::Neutral)
                        .control_size(ControlSize::Small)
                        .on_press(|st: &mut AppState| {
                            st.flush_active_proposal_note();
                        })
                        .build(k)
                        .key("submitted-note-retry-btn"),
                );
        }
    }

    let editor = TextArea::new(&s.proposal_note_editor)
        .label("Private notes")
        .placeholder("Write private notes for this application…")
        .width(None)
        .auto_grow(3, 8)
        .max_height(220.0)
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

    let mut body = col().w_full().min_w(0.0).pt(6.0).gap(6.0).child(editor);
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
            .min_w(0.0)
            .gap(8.0)
            .center_y()
            .child(
                text(if p.job_id.is_some() {
                    "Shared with the linked job note. Excluded from server sync and AI prompts."
                } else {
                    "Stored locally only. Excluded from server sync and AI prompts."
                })
                .font(k.ty.small)
                .color(k.c.text_faint)
                .grow(1.0)
                .min_w(0.0)
                .wrap(),
            )
            .child(
                row()
                    .gap(4.0)
                    .center_y()
                    .child(Keybind::new(&["Ctrl", "Enter"]).build(k))
                    .child(
                        text("save")
                            .font(k.ty.small)
                            .color(k.c.text_faint)
                            .single_line(),
                    ),
            ),
    );

    let collapsible = Collapsible::new("Private notes", s.proposal_notes_expanded)
        .key("submitted-private-notes-toggle")
        .ghost()
        .arrow_start()
        .arrow_always()
        .control_size(ControlSize::Small)
        .leading(icon(&ic::FILE_DOCUMENT, 13.0).color(k.c.icon_muted))
        .trailing(header_trailing)
        .on_toggle(|st: &mut AppState| st.toggle_proposal_notes_expanded())
        .child(body)
        .build(k);

    col()
        .key("submitted-private-notes")
        .w_full()
        .min_w(0.0)
        .px(12.0)
        .py(8.0)
        .radius(k.radius.lg)
        .fill(k.c.layer_01)
        .border(0.5, k.c.border_muted)
        .child(collapsible)
}

fn outcome_selector(pid: i64, current: Option<ProposalOutcome>, k: &Kit) -> El {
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
    let mut r = row()
        .key("submitted-outcome-selector")
        .gap(6.0)
        .flex_wrap()
        .center_y()
        .child(
            text("Outcome")
                .font(k.ty.small_medium)
                .color(k.c.text_faint)
                .single_line(),
        );
    for (val, key, label) in options {
        let active = current == val;
        r = r.child(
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
                .key(key),
        );
    }
    r
}

/// Renders the persistent two-column Applications view (`Sent` default, `Drafts`), matching Inbox:
/// switching pills swaps only rows and detail content inside the exact same split-pane tree.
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

    let visible_sent: Vec<_> = if s.applications_search_error.is_some() {
        Vec::new()
    } else if let Some(results) = &s.applications_search_results_sent {
        results
            .iter()
            .filter(|p| s.sent_show_hidden || !p.is_hidden)
            .filter(|p| s.platform_filter.is_none_or(|pf| pf == p.platform))
            .filter(|p| s.sent_status_filter.is_none_or(|sf| sf == p.status))
            .filter(|p| {
                s.proposal_matches_profile_filter(
                    p.job_id,
                    p.platform,
                    p.external_job_id.as_deref(),
                )
            })
            .collect()
    } else {
        s.sent_applications
            .iter()
            .filter(|p| s.sent_show_hidden || !p.is_hidden)
            .filter(|p| s.platform_filter.is_none_or(|pf| pf == p.platform))
            .filter(|p| s.sent_status_filter.is_none_or(|sf| sf == p.status))
            .filter(|p| {
                s.proposal_matches_profile_filter(
                    p.job_id,
                    p.platform,
                    p.external_job_id.as_deref(),
                )
            })
            .collect()
    };
    let visible_drafts: Vec<_> = if s.applications_search_error.is_some() {
        Vec::new()
    } else if let Some(results) = &s.applications_search_results_drafts {
        let raw: Vec<_> = results
            .iter()
            .filter(|d| {
                s.proposal_matches_profile_filter(
                    d.job_id,
                    d.platform,
                    d.external_job_id.as_deref(),
                )
            })
            .collect();
        rank_drafts_for_review(&raw, &s.apply_decisions)
    } else {
        let raw: Vec<_> = s
            .all_drafts
            .iter()
            .filter(|d| s.platform_filter.is_none_or(|pf| pf == d.platform))
            .filter(|d| {
                s.proposal_matches_profile_filter(
                    d.job_id,
                    d.platform,
                    d.external_job_id.as_deref(),
                )
            })
            .collect();
        rank_drafts_for_review(&raw, &s.apply_decisions)
    };

    let count = if is_sent {
        visible_sent.len()
    } else {
        visible_drafts.len()
    };

    let draft_title = |d: &radar_core::ProposalDraft| -> String {
        d.job_id
            .and_then(|jid| s.jobs.iter().find(|j| j.id == jid))
            .map(|j| j.job.title.clone())
            .unwrap_or_else(|| {
                format!(
                    "{} #{}",
                    d.platform.display_name(),
                    d.external_job_id.as_deref().unwrap_or("-")
                )
            })
    };

    let draft_mode_label = |d: &radar_core::ProposalDraft| -> String {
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

    let pills_row = row()
        .key("applications-header")
        .w_full()
        .gap(6.0)
        .center_y()
        .child(tab_pill(
            "applications-tab-sent",
            "Sent",
            is_sent,
            k,
            |s: &mut AppState| s.set_applications_tab(ApplicationsTab::Sent),
        ))
        .child(tab_pill(
            "applications-tab-drafts",
            "Drafts",
            !is_sent,
            k,
            |s: &mut AppState| s.set_applications_tab(ApplicationsTab::Drafts),
        ))
        .child(spacer())
        .child(
            text(count.to_string())
                .font(k.ty.small.mono())
                .color(k.c.text_faint),
        );

    let mut list_header = col()
        .key("applications-list-top")
        .w_full()
        .px(12.0)
        .pt(12.0)
        .pb(10.0)
        .gap(10.0)
        .child(el().w_full().min_w(0.0).child(search_input))
        .child(pills_row);

    if is_sent {
        let mut platform_opts = vec![SelectOption::new("all", "All platforms")];
        for plat in Platform::ALL {
            platform_opts.push(SelectOption::new(plat.as_str(), plat.display_name()));
        }
        let current_platform_val = s.platform_filter.map(|p| p.as_str()).unwrap_or("all");
        let platform_select = Select::options("applications-platform-select", platform_opts)
            .label("Platform filter")
            .appearance(SelectAppearance::Field)
            .control_size(ControlSize::Small)
            .width(124.0)
            .current(Some(current_platform_val))
            .open_state(&s.applications_platform_select, |st: &mut AppState| {
                &mut st.applications_platform_select
            })
            .on_choose(|st: &mut AppState, id, _: &mut Tx| {
                let next = if id == "all" {
                    None
                } else {
                    Platform::from_str(id).ok()
                };
                st.set_applications_platform_filter(next);
            })
            .build(k, layer);

        let mut status_opts = vec![SelectOption::new("all", "All statuses")];
        for status in ALL_PROPOSAL_STATUSES {
            status_opts.push(SelectOption::new(status.as_str(), status.display_name()));
        }
        let current_status_val = s.sent_status_filter.map(|st| st.as_str()).unwrap_or("all");
        let status_select = Select::options("applications-status-select", status_opts)
            .label("Status filter")
            .appearance(SelectAppearance::Field)
            .control_size(ControlSize::Small)
            .width(124.0)
            .current(Some(current_status_val))
            .open_state(&s.applications_status_select, |st: &mut AppState| {
                &mut st.applications_status_select
            })
            .on_choose(|st: &mut AppState, id, _: &mut Tx| {
                let next = if id == "all" {
                    None
                } else {
                    ProposalStatus::from_str(id).ok()
                };
                st.set_sent_status_filter(next);
            })
            .build(k, layer);

        let show_hidden_row = row()
            .w_full()
            .min_w(0.0)
            .gap(8.0)
            .center_y()
            .child(
                text("Show hidden")
                    .font(k.ty.small)
                    .color(k.c.text_muted)
                    .single_line(),
            )
            .child(spacer())
            .child(
                Switch::new(s.sent_show_hidden)
                    .key("applications-show-hidden-toggle")
                    .label("Show hidden")
                    .hide_label()
                    .on_toggle(|st: &mut AppState| st.toggle_sent_show_hidden())
                    .build(k),
            );

        list_header = list_header.child(
            col()
                .key("applications-sent-filters")
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .child(
                    row()
                        .w_full()
                        .min_w(0.0)
                        .gap(6.0)
                        .flex_wrap()
                        .center_y()
                        .child(platform_select)
                        .child(status_select),
                )
                .child(show_hidden_row),
        );
    }

    let mut list_body: Option<El> = None;

    let mut list_items = col()
        .key(if is_sent {
            "applications-sent-list"
        } else {
            "applications-drafts-list"
        })
        .w_full()
        .px(8.0)
        .py(8.0)
        .gap(2.0);

    let detail_pane = if is_sent {
        let selected = s
            .selected_sent_id
            .and_then(|id| visible_sent.iter().copied().find(|p| p.id == id))
            .or_else(|| visible_sent.first().copied());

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
        } else if visible_sent.is_empty() {
            let filtered =
                is_searching || s.platform_filter.is_some() || s.sent_status_filter.is_some();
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
            for p in &visible_sent {
                let pid = p.id;
                let active = selected.is_some_and(|sel| sel.id == pid);
                let bid_text = format_bid(p, "-");
                let age_text = p
                    .submitted_at
                    .map(|ts| format_relative_minutes(ts, now_ms))
                    .unwrap_or_else(|| "—".to_string());

                let mut top_row = row()
                    .w_full()
                    .gap(5.0)
                    .center_y()
                    .child(platform_tile(p.platform, 15.0, k))
                    .child(
                        text(p.platform.display_name())
                            .font(k.ty.small_medium)
                            .color(k.c.text_faint)
                            .single_line(),
                    );
                if p.is_pinned {
                    top_row = top_row.child(
                        icon(bookmark_icon(true), 12.0)
                            .color(warning_color(k))
                            .key(format!("submitted-pin-indicator-{pid}")),
                    );
                }
                if p.is_hidden {
                    top_row =
                        top_row.child(Badge::new("Hidden").variant(BadgeVariant::Subtle).build(k));
                }
                top_row = top_row.child(spacer()).child(status_badge(p.status, k));
                if let Some(outcome) = p.outcome {
                    top_row = top_row.child(outcome_badge(outcome, k));
                }

                let mut meta_row = row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .child(
                        text(bid_text)
                            .font(k.ty.small.mono())
                            .color(k.c.text_faint)
                            .single_line(),
                    )
                    .child(
                        text(age_text)
                            .font(k.ty.small.mono())
                            .color(k.c.text_faint)
                            .single_line(),
                    )
                    .child(spacer());
                if p.notes.is_some() {
                    meta_row = meta_row.child(
                        icon(&ic::FILE_DOCUMENT, 12.0)
                            .color(k.c.icon_muted)
                            .key(format!("submitted-note-indicator-{pid}")),
                    );
                }

                let item = col()
                    .key(format!("submitted-row-{pid}"))
                    .role("button")
                    .label(p.project_title.clone())
                    .w_full()
                    .min_w(0.0)
                    .px(10.0)
                    .py(10.0)
                    .gap(5.0)
                    .radius(k.radius.md)
                    .cursor(rune::Cursor::Pointer)
                    .on_press(move |st: &mut AppState| st.select_sent_proposal(pid))
                    .child(top_row)
                    .child(
                        text(p.project_title.clone())
                            .font(if active { k.ty.ui_medium } else { k.ty.ui })
                            .color(k.c.text_base)
                            .w_full()
                            .wrap()
                            .max_lines(2)
                            .dir(Direction::Auto),
                    )
                    .child(meta_row);
                let styled = if active {
                    item.fill(k.c.layer_03)
                } else {
                    k.hover_surface(item, rune::Color::TRANSPARENT, k.c.hover, false, true)
                };
                list_items = list_items.child(styled);
            }
        }

        let sync_bar = build_sync_status_bar(s, now_ms, k, compact);
        let summary_strip = build_summary_strip(s, now_utc, k, compact);
        let show_mostaql_quota =
            s.platform_filter.is_none() || s.platform_filter == Some(Platform::Mostaql);
        let quota_strip = if show_mostaql_quota {
            let (strip, needs_wake) = build_mostaql_quota_strip(s, now_utc, now_ms, k, compact);
            if needs_wake {
                let next_minute_ms = ((now_ms / 60_000) + 1) * 60_000;
                cx.wake_at_unix(next_minute_ms);
            }
            Some(strip)
        } else {
            None
        };

        let mut header_stack = col()
            .w_full()
            .min_w(0.0)
            .child(sync_bar)
            .child(Divider::horizontal().build(k))
            .child(summary_strip);
        if let Some(qstrip) = quota_strip {
            header_stack = header_stack
                .child(Divider::horizontal().build(k))
                .child(qstrip);
        }
        header_stack = header_stack.child(Divider::horizontal().build(k));

        let sent_body = if let Some(p) = selected {
            let pid = p.id;
            let open_url = p.project_url.clone();
            let has_url = !open_url.trim().is_empty();
            let bid_text = format_bid(p, "Unset");
            let duration_text = p
                .duration_days
                .map(|d| format!("{d} days"))
                .unwrap_or_else(|| "Unset".to_string());
            let submitted_text = p
                .submitted_at
                .map(|ts| {
                    let date_str = ts.format("%Y-%m-%d").to_string();
                    let rel = format_relative_minutes(ts, now_ms);
                    if rel == date_str {
                        date_str
                    } else {
                        format!("{date_str} ({rel})")
                    }
                })
                .unwrap_or_else(|| "Unknown".to_string());
            let linked_text = p
                .job_id
                .map(|jid| format!("Job #{jid}"))
                .unwrap_or_else(|| "Not linked".to_string());

            let mut top_bar = row()
                .w_full()
                .min_w(0.0)
                .h(48.0)
                .px(if compact { 14.0 } else { 24.0 })
                .gap(8.0)
                .center_y()
                .child(platform_tile(p.platform, 16.0, k))
                .child(
                    text(p.platform.display_name())
                        .font(k.ty.ui_medium)
                        .color(k.c.text_muted)
                        .single_line(),
                )
                .child(status_badge(p.status, k));
            if p.is_hidden {
                top_bar =
                    top_bar.child(Badge::new("Hidden").variant(BadgeVariant::Subtle).build(k));
            }
            top_bar = top_bar.child(spacer()).child(
                IconButton::new(bookmark_icon(p.is_pinned))
                    .variant(if p.is_pinned {
                        IconButtonVariant::Neutral
                    } else {
                        IconButtonVariant::Ghost
                    })
                    .control_size(ControlSize::Regular)
                    .label(if p.is_pinned { "Unpin" } else { "Pin" })
                    .help(if p.is_pinned {
                        "Unpin proposal"
                    } else {
                        "Pin as style example"
                    })
                    .on_press(move |st: &mut AppState| st.toggle_sent_proposal_pinned(pid))
                    .build(k)
                    .key(format!("submitted-pin-{pid}")),
            );
            if p.is_hidden {
                top_bar = top_bar.child(
                    Button::new("Restore")
                        .icon(&ic::OUTLINE_EYE)
                        .variant(ButtonVariant::Neutral)
                        .control_size(ControlSize::Small)
                        .on_press(move |st: &mut AppState| st.restore_sent_proposal(pid))
                        .build(k)
                        .key(format!("submitted-restore-{pid}")),
                );
            } else {
                top_bar = top_bar.child(
                    Button::new("Hide")
                        .icon(&ic::OUTLINE_EYE_SLASH)
                        .variant(ButtonVariant::GhostMuted)
                        .control_size(ControlSize::Small)
                        .on_press(move |st: &mut AppState| st.hide_sent_proposal(pid))
                        .build(k)
                        .key(format!("submitted-hide-{pid}")),
                );
            }
            if has_url {
                top_bar = top_bar.child(
                    Button::new("Open")
                        .icon(&ic::SQUARE_ARROW_TOP_RIGHT)
                        .variant(ButtonVariant::Contrast)
                        .control_size(ControlSize::Small)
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

            let meta_strip = row()
                .w_full()
                .min_w(0.0)
                .py(12.0)
                .gap(20.0)
                .flex_wrap()
                .child(meta_cell("Bid", bid_text, true, k))
                .child(meta_cell("Duration", duration_text, true, k))
                .child(meta_cell("Submitted", submitted_text, true, k))
                .child(meta_cell("Source", p.source.as_str().to_string(), false, k))
                .child(meta_cell("Linked", linked_text, true, k));

            let proposal_body = match p.body.as_deref().map(str::trim).filter(|b| !b.is_empty()) {
                Some(body) => text(body.to_string())
                    .font(k.ty.body)
                    .color(k.c.text_base)
                    .w_full()
                    .wrap()
                    .dir(Direction::Auto),
                None => text("No proposal text saved for this application.")
                    .font(k.ty.body)
                    .color(k.c.text_faint)
                    .w_full()
                    .wrap(),
            };

            let mut content = col()
                .w_full()
                .min_w(0.0)
                .px(if compact { 16.0 } else { 28.0 })
                .py(18.0)
                .gap(14.0)
                .child(
                    text(p.project_title.clone())
                        .font(DETAIL_TITLE)
                        .color(k.c.text_base)
                        .w_full()
                        .wrap()
                        .dir(Direction::Auto),
                );
            if let Some(raw_st) = p
                .raw_status
                .as_deref()
                .map(str::trim)
                .filter(|r| !r.is_empty())
            {
                content = content.child(
                    text(format!("Platform status: {raw_st}"))
                        .key("submitted-raw-status")
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .w_full()
                        .wrap()
                        .dir(Direction::Auto),
                );
            }
            content = content
                .child(
                    col()
                        .w_full()
                        .child(Divider::horizontal().build(k))
                        .child(meta_strip)
                        .child(Divider::horizontal().build(k)),
                )
                .child(outcome_selector(pid, p.outcome, k))
                .child(proposal_body)
                .child(build_proposal_notes_section(s, p, k));

            col()
                .w_full()
                .grow(1.0)
                .min_w(0.0)
                .min_h(0.0)
                .child(top_bar)
                .child(Divider::horizontal().build(k))
                .child(
                    col()
                        .w_full()
                        .grow(1.0)
                        .min_h(0.0)
                        .scroll(ScrollSpec {
                            stick_bottom: false,
                        })
                        .child(content)
                        .scroll_bar(k),
                )
        } else if s.applications_search_error.is_some() {
            col().w_full().grow(1.0).min_h(0.0).child(empty_state(
                "applications-sent-empty",
                &ic::MAGNIFYING_GLASS,
                "Search unavailable",
                "Clear search to view your saved applications.",
                k,
            ))
        } else {
            col().w_full().grow(1.0).min_h(0.0).child(empty_state(
                "applications-sent-empty",
                &ic::CIRCLE_CHECK,
                "No sent applications yet",
                "Sent applications are detected automatically from your logged-in browser via the Radar Companion extension.",
                k,
            ))
        };

        col()
            .w_full()
            .h_full()
            .min_w(0.0)
            .min_h(0.0)
            .child(header_stack)
            .child(sent_body)
    } else {
        let selected = s
            .selected_draft_id
            .and_then(|id| visible_drafts.iter().copied().find(|d| d.id == id))
            .or_else(|| visible_drafts.first().copied());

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
        } else if visible_drafts.is_empty() {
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
            for d in &visible_drafts {
                let did = d.id;
                let active = selected.is_some_and(|sel| sel.id == did);
                let title = draft_title(d);
                let mode = draft_mode_label(d);
                let dec = d.job_id.and_then(|jid| s.apply_decisions.get(&jid));

                let mut top_row = row()
                    .w_full()
                    .gap(6.0)
                    .center_y()
                    .child(platform_tile(d.platform, 15.0, k))
                    .child(
                        text(d.platform.display_name())
                            .font(k.ty.small_medium)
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

                let mut meta_foot = row().w_full().gap(6.0).center_y().flex_wrap();
                if !d.linter_flags.is_empty() {
                    let count = d.linter_flags.len();
                    let label = if count == 1 {
                        "1 lint flag".to_string()
                    } else {
                        format!("{count} lint flags")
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
                if let Some(bid) = d.suggested_bid {
                    meta_foot = meta_foot.child(
                        text(format!("${bid:.0}"))
                            .font(k.ty.small.mono())
                            .color(k.c.text_faint)
                            .single_line(),
                    );
                }

                let mut item = col()
                    .key(format!("draft-row-{did}"))
                    .role("button")
                    .label(title.clone())
                    .w_full()
                    .min_w(0.0)
                    .px(10.0)
                    .py(10.0)
                    .gap(5.0)
                    .radius(k.radius.md)
                    .cursor(rune::Cursor::Pointer)
                    .on_press(move |st: &mut AppState| st.select_draft_in_applications(did))
                    .child(top_row)
                    .child(
                        text(title)
                            .font(if active { k.ty.ui_medium } else { k.ty.ui })
                            .color(k.c.text_base)
                            .w_full()
                            .wrap()
                            .max_lines(2)
                            .dir(Direction::Auto),
                    );
                if !d.linter_flags.is_empty() || d.user_edited || d.suggested_bid.is_some() {
                    item = item.child(meta_foot);
                }
                let styled = if active {
                    item.fill(k.c.layer_03)
                } else {
                    k.hover_surface(item, rune::Color::TRANSPARENT, k.c.hover, false, true)
                };
                list_items = list_items.child(styled);
            }
        }

        if let Some(d) = selected {
            let did = d.id;
            let job_id = d.job_id;
            let title = draft_title(d);
            let mode = draft_mode_label(d);
            let decision = job_id.and_then(|jid| s.apply_decisions.get(&jid));
            let linked_job = job_id.and_then(|jid| s.jobs.iter().find(|j| j.id == jid));
            let prefill_cap = prefill_capability(d.platform);
            let prefill_enabled = prefill_cap.is_enabled() && linked_job.is_some();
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
                .map(|days| format!("{days} days"))
                .or_else(|| {
                    computed_nums.and_then(|n| n.delivery_days.map(|days| format!("{days} days")))
                })
                .unwrap_or_else(|| "Blank".to_string());

            let mut top_bar = row()
                .w_full()
                .h(48.0)
                .px(if compact { 14.0 } else { 24.0 })
                .gap(6.0)
                .center_y()
                .child(platform_tile(d.platform, 16.0, k))
                .child(
                    text(d.platform.display_name())
                        .font(k.ty.ui_medium)
                        .color(k.c.text_muted)
                        .single_line(),
                );
            if !compact {
                top_bar = top_bar.child(
                    Badge::new(mode.clone())
                        .variant(BadgeVariant::Subtle)
                        .build(k),
                );
            }
            let regen_btn = if compact {
                let icon_el = if regenerating {
                    Spinner::new().size(13.0).color(k.c.text_muted).build(k)
                } else {
                    icon(&ic::REFRESH, 15.0).color(k.c.icon_muted)
                };
                IconButton::from_el(icon_el)
                    .variant(IconButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .label(if regenerating {
                        "Regenerating…"
                    } else {
                        "Regenerate"
                    })
                    .help("Regenerate draft")
                    .disabled(regenerating || job_id.is_none())
                    .on_press(move |st: &mut AppState| st.request_regenerate_draft(did))
                    .build(k)
                    .key(format!("draft-regenerate-{did}"))
            } else {
                Button::new(if regenerating {
                    "Regenerating…"
                } else {
                    "Regenerate"
                })
                .icon(&ic::REFRESH)
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Small)
                .disabled(regenerating || job_id.is_none())
                .on_press(move |st: &mut AppState| st.request_regenerate_draft(did))
                .build(k)
                .key(format!("draft-regenerate-{did}"))
            };
            top_bar = top_bar.child(spacer()).child(regen_btn).child(
                Button::new(if compact {
                    "Prefill"
                } else {
                    "Pre-fill in Browser"
                })
                .icon(&ic::CIRCLE_CHECK)
                .variant(ButtonVariant::Contrast)
                .control_size(ControlSize::Small)
                .disabled(!prefill_enabled)
                .on_press(move |st: &mut AppState| st.prefill_draft_in_browser(did))
                .build(k)
                .key(format!("draft-prefill-{did}")),
            );
            if let Some(jid) = job_id {
                let open_btn = if compact {
                    IconButton::new(&ic::PENCIL_LINE)
                        .variant(IconButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .label("Open in composer")
                        .help("Open in composer")
                        .on_press(move |st: &mut AppState| st.open_composer_for_job_draft(jid, did))
                        .build(k)
                        .key(format!("draft-open-{did}"))
                } else {
                    Button::new("Composer")
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .on_press(move |st: &mut AppState| st.open_composer_for_job_draft(jid, did))
                        .build(k)
                        .key(format!("draft-open-{did}"))
                };
                top_bar = top_bar.child(open_btn);
            }
            top_bar = top_bar.child(
                IconButton::new(&ic::TRASH)
                    .variant(IconButtonVariant::GhostDanger)
                    .control_size(ControlSize::Small)
                    .label("Delete draft")
                    .on_press(move |st: &mut AppState| st.delete_draft(did))
                    .build(k)
                    .key(format!("draft-delete-{did}")),
            );

            let meta_strip = row()
                .w_full()
                .min_w(0.0)
                .py(12.0)
                .gap(20.0)
                .flex_wrap()
                .child(meta_cell("Bid", eff_bid_text, true, k))
                .child(meta_cell("Delivery", eff_days_text, true, k))
                .child(meta_cell(
                    "Persona",
                    d.persona_name.clone().unwrap_or_else(|| "Default".into()),
                    false,
                    k,
                ))
                .child(meta_cell(
                    "Model",
                    d.model_name.clone().unwrap_or_else(|| "-".to_string()),
                    true,
                    k,
                ))
                .child(meta_cell(
                    "Length",
                    format!("{} chars", d.draft_text.chars().count()),
                    true,
                    k,
                ));

            let mut content = col()
                .w_full()
                .min_w(0.0)
                .px(if compact { 16.0 } else { 28.0 })
                .py(18.0)
                .gap(14.0)
                .child(
                    text(title)
                        .font(DETAIL_TITLE)
                        .color(k.c.text_base)
                        .w_full()
                        .wrap()
                        .dir(Direction::Auto),
                )
                .child(
                    col()
                        .w_full()
                        .child(Divider::horizontal().build(k))
                        .child(meta_strip)
                        .child(Divider::horizontal().build(k)),
                );

            // Stage 1 / Stage 2a score & gate breakdown card.
            if let Some(dec) = decision {
                let dec_variant = match dec.decision {
                    ApplyDecisionKind::Apply => BadgeVariant::Success,
                    ApplyDecisionKind::Review => BadgeVariant::Warning,
                    ApplyDecisionKind::Skip => BadgeVariant::Danger,
                };
                let mut dec_header = row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .flex_wrap()
                    .child(
                        text("Score & gates")
                            .font(k.ty.small_medium)
                            .color(k.c.text_muted),
                    )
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
                            } else {
                                BadgeVariant::Warning
                            })
                            .build(k)
                            .key("draft-detail-score-badge"),
                    );
                }
                if let Some(sub) = &dec.sub_scores {
                    dec_header = dec_header.child(
                        text(format!(
                            "Client {} · Fit {} · Budget {}",
                            sub.client_trust, sub.fit, sub.budget
                        ))
                        .font(k.ty.small.mono())
                        .color(k.c.text_faint)
                        .single_line(),
                    );
                }
                let mut score_card = col()
                    .key("draft-score-breakdown")
                    .w_full()
                    .min_w(0.0)
                    .padding(12.0)
                    .gap(8.0)
                    .radius(k.radius.lg)
                    .fill(k.c.layer_01)
                    .border(0.5, k.c.border_muted)
                    .child(dec_header);
                if let Some(rat) = dec.rationale.as_deref().filter(|r| !r.trim().is_empty()) {
                    score_card = score_card.child(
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
                    score_card = score_card.child(g_row);
                }
                content = content.child(score_card);
            }

            // Deterministic pre-submit linter flags (compact badges, no warning box).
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
                content = content.child(flag_badges.key("draft-linter-flags"));
            }

            // Inline editable draft body (marks `user_edited = true` on Save).
            let editor_matches = s.draft_editor_id == Some(did);
            let editor_ref = &s.draft_editor_body;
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
                            .child(if d.user_edited {
                                Badge::new("Manually edited")
                                    .variant(BadgeVariant::Subtle)
                                    .build(k)
                            } else {
                                Badge::new("Generated")
                                    .variant(BadgeVariant::Subtle)
                                    .build(k)
                            })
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
                        TextArea::new(editor_ref)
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
                    text(d.draft_text.trim().to_string())
                        .font(k.ty.body)
                        .color(k.c.text_base)
                        .w_full()
                        .wrap()
                        .dir(Direction::Auto)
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

            content = content.child(draft_editor_box);

            col()
                .w_full()
                .h_full()
                .min_w(0.0)
                .min_h(0.0)
                .child(top_bar)
                .child(Divider::horizontal().build(k))
                .child(
                    col()
                        .w_full()
                        .grow(1.0)
                        .min_h(0.0)
                        .scroll(ScrollSpec {
                            stick_bottom: false,
                        })
                        .child(content)
                        .scroll_bar(k),
                )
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
                .variant(ButtonVariant::Contrast)
                .on_press(|st: &mut AppState| st.draft_regenerate_confirm = None)
                .build(k)
                .key("draft-regenerate-cancel"),
        )
        .child(
            Button::new("Overwrite & regenerate")
                .variant(ButtonVariant::Danger)
                .on_press(|st: &mut AppState| st.confirm_regenerate_draft_overwrite())
                .build(k)
                .key("draft-regenerate-confirm"),
        );

    Dialog::alert("draft-regenerate-confirm", "Overwrite edited draft?")
        .open(true)
        .width(440.0)
        .fit()
        .body_padded(true)
        .on_close(|st: &mut AppState| st.draft_regenerate_confirm = None)
        .child(body)
        .footer(footer)
        .build(k, layer);
}

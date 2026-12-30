pub mod ai_actions;
pub mod ai_prefill;
pub mod analytics;
pub mod analytics_applications;
pub mod applications;
pub mod composer;
pub mod filters;
pub mod inbox;
pub mod notes;
pub mod prefill;
pub mod profile_detect;
pub mod recovery;
pub mod scoring_actions;
pub mod settings;
pub mod settings_advanced;
pub mod settings_ai;
pub mod settings_apply_rules;
pub mod settings_templates;
pub mod state;
pub mod theme;
pub mod unsaved;

use crate::engine::ServerConnectionState;
use crate::ui::state::{AlertDeliveryStatus, AppState, SettingsTab, SidebarView};
use crate::ui::theme::{
    ConfirmDeleteSpec, bookmark_icon, confirm_delete_dialog, danger_color, health_dot_color,
    hollow_status_ring, platform_tile, resolve_dark, status_dot, success_color, track_icon,
    warning_color,
};
use chrono::{DateTime, Utc};
use radar_core::{HealthStatus, MonitoringMode, Platform};
use rune::{Anim, Cx, El, Key, KeyEvent, Spring, Transition, Tx, col, el, row, spacer, text};
use rune_kit::shell::{
    RowStatus, SIDEBAR, Sidebar, SidebarPeek, SidebarRow, SidebarSection, SidebarToggle, SplitView,
    WindowTitlebar,
};
use rune_kit::{
    Badge, BadgeVariant, ButtonVariant, ControlSize, Dialog, Divider, IconButton,
    IconButtonVariant, Keybind, Kit, Menu, MenuItem, Toast, ToastRegion, root,
};
use rune_theme_opencode::icons as ic;
use std::time::Duration;

/// Selects an OS-appropriate command shortcut label (`⌘` on macOS, `Ctrl+` elsewhere).
pub const fn platform_shortcut_label(mac: &'static str, other: &'static str) -> &'static str {
    if cfg!(target_os = "macos") {
        mac
    } else {
        other
    }
}

/// Selects an OS-appropriate `Keybind` slice (`⌘` on macOS, `Ctrl+` elsewhere).
pub const fn platform_keybind(
    mac: &'static [&'static str],
    other: &'static [&'static str],
) -> &'static [&'static str] {
    if cfg!(target_os = "macos") {
        mac
    } else {
        other
    }
}

/// Formats a command chord for `is_macos` (`⌘K` / `⇧⌘B` on macOS, `Ctrl+K` / `Ctrl+Shift+B` elsewhere).
pub fn format_command_shortcut(is_macos: bool, shift: bool, key: &str) -> String {
    if is_macos {
        if shift {
            format!("⇧⌘{key}")
        } else {
            format!("⌘{key}")
        }
    } else if shift {
        format!("Ctrl+Shift+{key}")
    } else {
        format!("Ctrl+{key}")
    }
}

pub const SHORTCUT_CMD_K: &[&str] = platform_keybind(&["⌘K"], &["Ctrl+K"]);
pub const SHORTCUT_CMD_N: &[&str] = platform_keybind(&["⌘N"], &["Ctrl+N"]);
pub const SHORTCUT_CMD_COMMA: &[&str] = platform_keybind(&["⌘,"], &["Ctrl+,"]);
pub const SHORTCUT_SIDEBAR_TOGGLE: &str = platform_shortcut_label("⇧⌘B", "Ctrl+Shift+B");

/// Handles single-key reading shortcuts (`J`, `K`, `B`, `O`, `A`, `P`, `T`, `N`) and `Escape`
/// overlay dismissal without needing a window `Tx` handle (#21, #63).
pub fn handle_shortcut_key(s: &mut AppState, ev: &KeyEvent) -> bool {
    if matches!(ev.key, Key::Escape) {
        if ev.mods.ctrl || ev.mods.alt || ev.mods.cmd || ev.mods.logo || ev.mods.shift {
            return false;
        }
        return s.dismiss_topmost_overlay();
    }

    // Single-key reading shortcuts apply only when no modal/menu/input is capturing typing.
    if s.should_block_single_key_shortcuts() {
        return false;
    }
    if ev.mods.ctrl || ev.mods.alt || ev.mods.cmd || ev.mods.logo {
        return false;
    }
    let in_job_view = matches!(
        s.sidebar_view,
        SidebarView::Inbox | SidebarView::Bookmarked | SidebarView::Tracked
    );
    match &ev.key {
        Key::Text(ch) if ch.eq_ignore_ascii_case("a") => {
            if ev.mods.shift || !in_job_view {
                return false;
            }
            if let Some(id) = s.selected_job_id {
                s.trigger_apply(id);
                return true;
            }
            false
        }
        Key::Text(ch) if ch.eq_ignore_ascii_case("p") => {
            if ev.mods.shift || !in_job_view {
                return false;
            }
            if let Some(id) = s.selected_job_id {
                s.open_composer_for_job(id);
                return true;
            }
            false
        }
        Key::Text(ch) if ch.eq_ignore_ascii_case("j") => {
            if !in_job_view {
                return false;
            }
            s.move_selection(1);
            true
        }
        Key::Text(ch) if ch.eq_ignore_ascii_case("k") => {
            if !in_job_view {
                return false;
            }
            s.move_selection(-1);
            true
        }
        Key::Text(ch) if ch.eq_ignore_ascii_case("b") => {
            if !in_job_view {
                return false;
            }
            if let Some(id) = s.selected_job_id {
                s.toggle_job_bookmarked(id);
                return true;
            }
            false
        }
        Key::Text(ch) if ch.eq_ignore_ascii_case("t") => {
            // Ignore `T` when Shift is held or no job is selected (#18).
            if ev.mods.shift || !in_job_view {
                return false;
            }
            if let Some(id) = s.selected_job_id {
                s.toggle_job_tracked(id);
                return true;
            }
            false
        }
        Key::Text(ch) if ch.eq_ignore_ascii_case("o") => {
            if !in_job_view {
                return false;
            }
            s.open_selected_job();
            true
        }
        Key::Text(ch) if ch.eq_ignore_ascii_case("n") => {
            if ev.mods.shift {
                return false;
            }
            if matches!(
                s.sidebar_view,
                SidebarView::Inbox | SidebarView::Bookmarked | SidebarView::Tracked
            ) {
                if s.selected_job_id.is_some() {
                    s.toggle_note_popover();
                    return true;
                }
                return false;
            }
            if s.sidebar_view == SidebarView::Applications
                && s.applications_tab == crate::ui::state::ApplicationsTab::Sent
                && s.selected_sent_id.is_some()
            {
                s.toggle_proposal_note_popover();
                return true;
            }
            false
        }
        _ => false,
    }
}

/// Top-level window key handler combining command chords with `handle_shortcut_key`.
pub fn handle_key(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if rune_kit::shell::is_sidebar_toggle(ev) {
        s.toggle_sidebar();
        return true;
    }
    match ev.key {
        Key::Command('w') => {
            s.flush_active_note();
            s.flush_active_proposal_note();
            tx.close_window();
            return true;
        }
        Key::Command('q') => {
            tx.request_quit();
            return true;
        }
        Key::Command('k') => {
            s.cmd_query = rune::TextEdit::new("");
            s.cmd_palette_open = !s.cmd_palette_open;
            return true;
        }
        Key::Command(',') => {
            s.open_settings(SettingsTab::General);
            return true;
        }
        Key::Command('n') => {
            s.open_new_filter();
            return true;
        }
        _ => {}
    }

    handle_shortcut_key(s, ev)
}

fn platform_row_status(plat: Platform, st: HealthStatus, k: &Kit) -> RowStatus {
    match st {
        HealthStatus::Backoff => RowStatus::Attention,
        HealthStatus::Disabled => RowStatus::Other(
            hollow_status_ring(health_dot_color(st, k), 7.0)
                .key(format!("sidebar-status-ring-{}", plat.as_str())),
        ),
        other => RowStatus::Other(
            status_dot(health_dot_color(other, k), 7.0)
                .key(format!("sidebar-status-dot-{}", plat.as_str())),
        ),
    }
}

pub fn poll(s: &mut AppState, now: f64, tx: &mut Tx) -> bool {
    let drained = s.drain_test_notification_result();
    let detail_drained = s.drain_detail_refresh_results();
    let tracked_drained = s.drain_tracked_async_results();
    let ai_drained = s.drain_ai_async_result();
    let analytics_drained = s.drain_analytics_async_result();
    let bridge_drained = s.drain_bridge_async_result();
    let ai_prefill_drained = s.drain_ai_prefill_async_results();
    let prefill_drained = s.drain_prefill_async_results();
    let offer_estimate_drained = s.drain_offer_estimate_async_result();
    let detect_drained = s.drain_profile_detect_result();
    let test_drained = s.drain_gemini_test_async_result();
    let storage_drained = s.drain_storage_async_results();
    let proposals_synced = s.drain_proposal_sync_results();
    let scoring_drained = s.drain_scoring_async_results();
    let updater_outcome = s.poll_updater();
    let toasts_dirty = s.poll_toasts(now, tx);
    let note_dirty = s.poll_note_autosave(now, tx);
    s.poll_window_state(now, tx);
    if let Some(mode) = s.take_pending_color_scheme() {
        tx.set_color_scheme(theme::theme_mode_to_color_scheme(mode));
    }
    if s.take_pending_inbox_scroll_top() {
        tx.scroll_to("inbox-list-scroll", 0.0, 0.0);
    }
    if updater_outcome.cancel_quit || s.take_cancel_quit_request() {
        tx.cancel_quit();
    }
    if updater_outcome.handoff_quit {
        if updater_outcome.relaunch {
            tx.relaunch();
        } else {
            tx.quit();
        }
    } else if s.take_quit_now_request() {
        tx.quit();
    }
    drained
        || detail_drained
        || tracked_drained
        || ai_drained
        || analytics_drained
        || bridge_drained
        || ai_prefill_drained
        || prefill_drained
        || offer_estimate_drained
        || detect_drained
        || test_drained
        || storage_drained
        || proposals_synced
        || scoring_drained
        || updater_outcome.changed
        || toasts_dirty
        || note_dirty
}

fn build_delete_confirm_dialog(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    let Some((_, ref name)) = s.confirm_delete_filter else {
        return;
    };
    let body = text(format!(
        "This permanently removes the filter profile \"{name}\". Existing jobs remain in your local archive."
    ))
    .font(k.ty.ui)
    .color(k.c.text_muted)
    .w_full()
    .wrap();
    confirm_delete_dialog(
        ConfirmDeleteSpec {
            dialog_key: "confirm-delete-filter",
            title: format!("Delete \"{name}\"?"),
            width: 400.0,
            cancel_key: "confirm-delete-cancel",
            cancel_variant: ButtonVariant::Neutral,
            confirm_label: "Delete",
            confirm_key: "confirm-delete-ok",
        },
        body,
        k,
        layer,
        |st: &mut AppState| st.confirm_delete_filter = None,
        |st: &mut AppState| st.confirm_delete_filter_now(),
    );
}

fn build_command_palette(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    if !s.cmd_palette_open {
        return;
    }
    let q = s.cmd_query.text.trim().to_lowercase();
    struct CmdEntry {
        key: &'static str,
        label: &'static str,
        glyph: &'static rune::Icon,
        keys: &'static [&'static str],
        action: fn(&mut AppState),
    }
    let entries = [
        CmdEntry {
            key: "cmd-apply",
            label: "Apply",
            glyph: &ic::CIRCLE_CHECK,
            keys: &["A"],
            action: |st| {
                st.cmd_palette_open = false;
                if let Some(id) = st.selected_job_id {
                    st.trigger_apply(id);
                } else {
                    st.push_toast("Select a job to Apply.", None);
                }
            },
        },
        CmdEntry {
            key: "cmd-ai-prefill",
            label: "Propose with AI",
            glyph: &ic::PROMPT,
            keys: &[],
            action: |st| {
                st.cmd_palette_open = false;
                if let Some(id) = st.selected_job_id {
                    st.trigger_ai_prefill(id);
                } else {
                    st.push_toast("Select a job for Propose with AI.", None);
                }
            },
        },
        CmdEntry {
            key: "cmd-open-composer",
            label: "Open Composer",
            glyph: &ic::PENCIL_LINE,
            keys: &["P"],
            action: |st| {
                st.cmd_palette_open = false;
                if let Some(id) = st.selected_job_id {
                    st.open_composer_for_job(id);
                } else {
                    st.push_toast("Select a job to open Composer.", None);
                }
            },
        },
        CmdEntry {
            key: "cmd-apply-rules",
            label: "Edit Apply Rules…",
            glyph: &ic::CHECKLIST,
            keys: &[],
            action: |st| {
                st.cmd_palette_open = false;
                st.open_settings(SettingsTab::ApplyRules);
            },
        },
        CmdEntry {
            key: "cmd-new-filter",
            label: "New filter profile",
            glyph: &ic::PLUS,
            keys: SHORTCUT_CMD_N,
            action: |st| st.open_new_filter(),
        },
        CmdEntry {
            key: "cmd-manage-prompts",
            label: "Manage prompts…",
            glyph: &ic::SLIDERS,
            keys: &[],
            action: |st| {
                st.cmd_palette_open = false;
                st.open_settings(SettingsTab::Drafting);
            },
        },
        CmdEntry {
            key: "cmd-open-settings",
            label: "Open settings",
            glyph: &ic::SETTINGS_GEAR,
            keys: SHORTCUT_CMD_COMMA,
            action: |st| st.open_settings(SettingsTab::General),
        },
        CmdEntry {
            key: "cmd-go-inbox",
            label: "Go to Inbox",
            glyph: &ic::BULLET_LIST,
            keys: &["G", "I"],
            action: |st| {
                st.cmd_palette_open = false;
                st.set_sidebar_view(SidebarView::Inbox);
            },
        },
        CmdEntry {
            key: "cmd-go-bookmarked",
            label: "Go to Bookmarked",
            glyph: bookmark_icon(false),
            keys: &["G", "B"],
            action: |st| {
                st.cmd_palette_open = false;
                st.set_sidebar_view(SidebarView::Bookmarked);
            },
        },
        CmdEntry {
            key: "cmd-go-notes",
            label: "Go to Notes",
            glyph: &ic::FILE_DOCUMENT,
            keys: &["G", "N"],
            action: |st| {
                st.cmd_palette_open = false;
                st.set_sidebar_view(SidebarView::Notes);
            },
        },
        CmdEntry {
            key: "cmd-go-applications",
            label: "Go to Applications",
            glyph: &ic::CIRCLE_CHECK,
            keys: &["G", "P"],
            action: |st| {
                st.cmd_palette_open = false;
                st.set_sidebar_view(SidebarView::Applications);
            },
        },
        CmdEntry {
            key: "cmd-go-tracked",
            label: "Go to Tracked",
            glyph: track_icon(false),
            keys: &["G", "T"],
            action: |st| {
                st.cmd_palette_open = false;
                st.set_sidebar_view(SidebarView::Tracked);
            },
        },
        CmdEntry {
            key: "cmd-go-analytics",
            label: "Go to Analytics",
            glyph: &ic::WINDOW_ANALYTICS,
            keys: &["G", "A"],
            action: |st| {
                st.open_analytics();
            },
        },
    ];

    let mut list = col().w_full().gap(2.0).padding(8.0);
    for entry in entries {
        if !q.is_empty() && !entry.label.to_lowercase().contains(&q) {
            continue;
        }
        let act = entry.action;
        list = list.child(
            k.hover_surface(
                row()
                    .key(entry.key)
                    .role("menuitem")
                    .label(entry.label)
                    .w_full()
                    .h(32.0)
                    .px(10.0)
                    .gap(8.0)
                    .center_y()
                    .radius(k.radius.md)
                    .cursor(rune::Cursor::Pointer)
                    .on_press(move |st: &mut AppState| act(st))
                    .child(rune::icon(entry.glyph, 16.0).color(k.c.icon_muted))
                    .child(text(entry.label).font(k.ty.ui).color(k.c.text_base))
                    .child(spacer())
                    .child(Keybind::new(entry.keys).build(k)),
                rune::Color::TRANSPARENT,
                k.c.layer_03,
                false,
                true,
            ),
        );
    }

    let search = row()
        .w_full()
        .px(12.0)
        .py(10.0)
        .gap(8.0)
        .center_y()
        .child(
            el().grow(1.0).min_w(0.0).child(
                rune_kit::TextInput::new(&s.cmd_query)
                    .label("Command search")
                    .placeholder("Type a command or view")
                    .leading_icon(&ic::MAGNIFYING_GLASS)
                    .plain()
                    .width(None)
                    .on_edit(|st: &mut AppState| &mut st.cmd_query)
                    .build(k)
                    .key("cmd-search-input"),
            ),
        )
        .child(Keybind::new(&["Esc"]).build(k));

    Dialog::new("cmd-palette", "Command palette")
        .open(true)
        .width(440.0)
        .fit()
        .header(false)
        .on_close(|st: &mut AppState| st.cmd_palette_open = false)
        .child(
            col()
                .w_full()
                .child(search)
                .child(Divider::horizontal().build(k))
                .child(list),
        )
        .build(k, layer);
}

fn build_toasts(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    if s.toasts.entries().is_empty() {
        return;
    }
    let mut region = ToastRegion::new().pin(None, None, Some(16.0), Some(42.0));
    for entry in s.toasts.entries() {
        let tid = entry.id;
        let toast_width = if entry.options.open_composer_for_job.is_some()
            && entry.options.copy_and_open.is_some()
        {
            430.0
        } else {
            380.0
        };
        let mut toast = Toast::new(format!("toast-{tid}"), entry.options.message.clone())
            .width(toast_width)
            .wrap_title(true)
            .on_close(move |st: &mut AppState| st.dismiss_toast(tid));
        if let Some(undo_id) = entry.options.undo_job_id {
            toast = toast.action(k, "Undo", true, move |st: &mut AppState, _| {
                st.undo_hide_job(undo_id);
            });
        }
        if let Some(undo_pid) = entry.options.undo_proposal_id {
            toast = toast.action(k, "Undo", true, move |st: &mut AppState, _| {
                st.restore_sent_proposal(undo_pid);
            });
        }
        if let Some((job_id, draft_id)) = entry.options.open_composer_for_job {
            toast = toast.action(k, "Open in Composer", true, move |st: &mut AppState, _| {
                st.dismiss_toast(tid);
                if let Some(did) = draft_id {
                    st.open_composer_for_job_draft(job_id, did);
                } else {
                    st.open_composer_for_job(job_id);
                }
            });
        }
        if let Some((ref body, ref url)) = entry.options.copy_and_open {
            let body_c = body.clone();
            let url_c = url.clone();
            toast = toast.action(k, "Copy and Open", true, move |st: &mut AppState, _| {
                st.copy_and_open_fallback(&body_c, &url_c);
            });
        }
        if entry.options.open_templates_tab {
            toast = toast.action(k, "Open Templates", true, move |st: &mut AppState, _| {
                st.dismiss_all_toasts();
                st.open_settings(SettingsTab::Prefill);
            });
        }
        if let Some(plat) = entry.options.coverage_warning_platform {
            toast = toast.action(k, "Dismiss", true, move |st: &mut AppState, _| {
                st.dismiss_coverage_warning(plat);
            });
        }
        region = region.toast(
            toast
                .build(k)
                .transition(Transition::none())
                .motion(Spring::NONE),
        );
    }
    layer.push(region.build(k));
}

fn brand_mark(k: &Kit) -> El {
    el().size(18.0, 18.0)
        .radius(k.radius.sm)
        .fill(rune_theme_opencode::brand(k.dark))
        .center()
        .a11y_hidden()
        .child(el().size(6.0, 6.0).radius(3.0).fill(k.c.white))
}

fn build_titlebar_sidebar_toggle(open: bool, unread: bool, k: &Kit) -> El {
    let label = if open { "Hide sidebar" } else { "Show sidebar" };
    let shortcut = SHORTCUT_SIDEBAR_TOGGLE;
    let mut btn = IconButton::new(&SIDEBAR)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Regular)
        .label(label)
        .help(label)
        .shortcut(shortcut)
        .on_press(|st: &mut AppState| st.toggle_sidebar())
        .build(k)
        .key("sidebar-toggle")
        .expanded(open);
    if !open && unread {
        let d = k.text_size(7.0);
        let offset = 1.5 - d * 0.5;
        btn = btn.child(
            el().key("sidebar-toggle-unread")
                .size(d, d)
                .radius(d * 0.5)
                .fill(k.c.bg_accent)
                .pin(None, Some(offset), Some(offset), None)
                .a11y_hidden(),
        );
    }
    btn
}

fn build_titlebar_inspector_toggle(open: bool, k: &Kit) -> El {
    let label = if open {
        "Hide details panel"
    } else {
        "Show details panel"
    };
    IconButton::new(&rune_kit::shell::INSPECTOR)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Regular)
        .label(label)
        .help(label)
        .on_press(|st: &mut AppState| st.toggle_inspector())
        .build(k)
        .key("detail-inspector-toggle-btn")
        .expanded(open)
}

pub const UI_ZOOM: f32 = radar_core::DEFAULT_UI_ZOOM;

pub fn view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    cx.zoom(radar_core::clamp_ui_zoom(s.ui_zoom));
    cx.reduced_motion(true);
    s.sync_sidebar_persistence();
    let dark = resolve_dark(s.theme_mode, cx.system_dark());
    let k = theme::kit(dark);
    cx.caption_color(k.c.text_base);
    let chrome_insets = cx.chrome_insets();
    let integrated = chrome_insets.height > 0.0;
    let (win_w, _) = cx.window_size();
    let sidebar_w = if s.sidebar.is_open() { 244.0 } else { 0.0 };
    let fallback_main_w = if win_w > 1.0 {
        (win_w - sidebar_w).max(0.0)
    } else {
        1068.0
    };
    let main_w = cx
        .layout_size("main-pane")
        .filter(|&[w, _]| w > 1.0)
        .map_or(fallback_main_w, |[w, _]| w);
    let compact = main_w < 840.0;
    let mono_meta = k.ty.caption().mono();
    let mut layer: Vec<El> = Vec::new();

    // Brand row for fallback mode (right side reserved for SplitView's in_header SidebarToggle).
    let brand_row = (!integrated).then(|| {
        row()
            .key("sidebar-brand")
            .w_full()
            .h(38.0)
            .pl(8.0)
            .pr(34.0)
            .gap(8.0)
            .center_y()
            .child(brand_mark(k))
            .child(
                text("Radar")
                    .font(k.ty.body_medium)
                    .color(k.c.text_base)
                    .single_line(),
            )
    });

    let count_badge = |n: usize| -> RowStatus {
        RowStatus::Other(text(n.to_string()).font(mono_meta).color(k.c.text_faint))
    };

    let mut inbox_row = SidebarRow::new("Inbox")
        .icon(&ic::BULLET_LIST)
        .selected(
            s.sidebar_view == SidebarView::Inbox
                && s.platform_filters.is_empty()
                && s.active_profile_filter.is_none(),
        )
        .on_select(|st: &mut AppState, _| {
            st.platform_filters.clear();
            st.active_profile_filter = None;
            st.set_sidebar_view(SidebarView::Inbox);
        });
    if s.unread_inbox_count > 0 {
        inbox_row = inbox_row.status(RowStatus::Other(
            Badge::new(s.unread_inbox_count.to_string())
                .variant(BadgeVariant::Subtle)
                .mono()
                .build(k),
        ));
    }

    let (bookmarked_count, applications_count) = s.sidebar_counts();

    let bookmarked_row = SidebarRow::new("Bookmarked")
        .icon(bookmark_icon(false))
        .selected(s.sidebar_view == SidebarView::Bookmarked)
        .status(count_badge(bookmarked_count))
        .on_select(|st: &mut AppState, _| {
            st.set_sidebar_view(SidebarView::Bookmarked);
        });

    let notes_count = s.notes_count();
    let mut notes_row = SidebarRow::new("Notes")
        .icon(&ic::FILE_DOCUMENT)
        .selected(s.sidebar_view == SidebarView::Notes)
        .on_select(|st: &mut AppState, _| {
            st.set_sidebar_view(SidebarView::Notes);
        });
    if notes_count > 0 {
        notes_row = notes_row.status(count_badge(notes_count));
    }

    let applications_row = SidebarRow::new("Applications")
        .icon(&ic::CIRCLE_CHECK)
        .selected(s.sidebar_view == SidebarView::Applications)
        .status(count_badge(applications_count))
        .on_select(|st: &mut AppState, _| {
            st.set_sidebar_view(SidebarView::Applications);
        });

    let unread_tracked = s.unread_tracked_count();
    let active_tracked = s.active_tracked_count();
    let mut tracked_row = SidebarRow::new("Tracked")
        .icon(track_icon(unread_tracked > 0))
        .selected(s.sidebar_view == SidebarView::Tracked)
        .on_select(|st: &mut AppState, _| {
            st.set_sidebar_view(SidebarView::Tracked);
        });
    if unread_tracked > 0 {
        tracked_row = tracked_row.status(RowStatus::Other(
            Badge::new(unread_tracked.to_string())
                .variant(BadgeVariant::Warning)
                .mono()
                .build(k)
                .key("tracked-unread-badge"),
        ));
    } else if active_tracked > 0 {
        tracked_row = tracked_row.status(count_badge(active_tracked));
    }

    let analytics_row = SidebarRow::new("Analytics")
        .icon(&ic::WINDOW_ANALYTICS)
        .selected(s.sidebar_view == SidebarView::Analytics)
        .on_select(|st: &mut AppState, _| {
            st.open_analytics();
        });

    // Collapsible Filters section with + button and per-row ⋯ native Menu.
    let add_filter_btn = IconButton::new(&ic::PLUS)
        .variant(IconButtonVariant::Ghost)
        .control_size(ControlSize::Mini)
        .side(20.0)
        .label("New filter profile")
        .help("New filter profile")
        .on_press(|st: &mut AppState| st.open_new_filter())
        .build(k)
        .key("btn-new-filter");

    let make_filter_menu = |pid: i64, name: &str, enabled: bool, menu_open: bool| {
        Menu::new(format!("filter-menu-{pid}"))
            .label(format!("{name} actions"))
            .open(menu_open)
            .min_width(136.0)
            .item(
                MenuItem::new(if enabled { "Disable" } else { "Enable" })
                    .key(format!("fm-toggle-{pid}"))
                    .icon(if enabled {
                        &ic::OUTLINE_EYE_SLASH
                    } else {
                        &ic::OUTLINE_EYE
                    })
                    .on_select(move |st: &mut AppState| st.toggle_filter_enabled(pid)),
            )
            .item(
                MenuItem::new("Edit")
                    .key(format!("fm-edit-{pid}"))
                    .icon(&ic::SLIDERS)
                    .on_select(move |st: &mut AppState| st.open_edit_filter(pid)),
            )
            .separator()
            .item(
                MenuItem::new("Delete")
                    .key(format!("fm-delete-{pid}"))
                    .icon(&ic::TRASH)
                    .danger(true)
                    .on_select(move |st: &mut AppState| st.request_delete_filter(pid)),
            )
            .on_close(|st: &mut AppState| st.filter_menu_id = None)
    };

    let mut filter_rows = Vec::with_capacity(s.profiles.len());
    for prof in &s.profiles {
        let pid = prof.id;
        let enabled = prof.enabled;
        let menu_open = s.filter_menu_id == Some(pid);

        let dots_btn = IconButton::new(&ic::OUTLINE_DOTS)
            .variant(IconButtonVariant::Ghost)
            .control_size(ControlSize::Mini)
            .side(20.0)
            .label(format!("{} options", prof.name))
            .on_press(move |st: &mut AppState| {
                st.filter_menu_id = if st.filter_menu_id == Some(pid) {
                    None
                } else {
                    Some(pid)
                };
            })
            .build(k)
            .key(format!("filter-more-{pid}"))
            .opacity(if menu_open { 1.0 } else { 0.6 });

        let dots_trigger = if menu_open {
            make_filter_menu(pid, &prof.name, enabled, true)
                .trigger(dots_btn)
                .build_trigger(k)
        } else {
            Menu::new(format!("filter-menu-{pid}"))
                .open(false)
                .trigger(dots_btn)
                .build_trigger(k)
        };
        // Only build the overlay menu onto the root layer when this row's menu is actually open.
        if menu_open {
            make_filter_menu(pid, &prof.name, enabled, true).build_overlay(k, &mut layer);
        }

        // Match SidebarRow's leading column (pl=8, 16px icon box, gap=6) and trailing 20px slot
        // (pr=8 on row, side=20 dots button) so dots, counts, +, and health dots share one axis.
        let is_active = s.active_profile_filter == Some(pid);
        let row_bg = if is_active {
            k.c.layer_03
        } else {
            rune::Color::TRANSPARENT
        };
        let name_btn = k.hover_surface(
            row()
                .key(format!("filter-row-toggle-{pid}"))
                .role("button")
                .label(format!("Filter by profile {}", prof.name))
                .grow(1.0)
                .min_w(0.0)
                .h(28.0)
                .pl(8.0)
                .pr(4.0)
                .gap(6.0)
                .center_y()
                .radius(k.radius.md)
                .cursor(rune::Cursor::Pointer)
                .opacity(if enabled || is_active { 1.0 } else { 0.55 })
                .on_press(move |st: &mut AppState| st.toggle_profile_filter(pid))
                .child(
                    el().size(16.0, 16.0)
                        .center()
                        .a11y_hidden()
                        .child(status_dot(
                            if enabled {
                                success_color(k)
                            } else {
                                k.c.icon_faint
                            },
                            6.0,
                        )),
                )
                .child(
                    text(prof.name.clone())
                        .font(if is_active { k.ty.ui_medium } else { k.ty.ui })
                        .color(if is_active {
                            k.c.text_base
                        } else {
                            k.c.text_muted
                        })
                        .min_w(0.0)
                        .shrink()
                        .nowrap()
                        .truncate(),
                ),
            row_bg,
            k.c.hover,
            false,
            true,
        );

        filter_rows.push(
            row()
                .key(format!("filter-row-{pid}"))
                .w_full()
                .h(28.0)
                .min_w(0.0)
                .pr(8.0)
                .gap(2.0)
                .center_y()
                .child(name_btn)
                .child(dots_trigger),
        );
    }

    let filters_section = SidebarSection::new("Filters")
        .key("sidebar-filters")
        .collapsed(!s.filters_expanded)
        .action(add_filter_btn)
        .on_toggle(|st: &mut AppState, _| {
            st.filter_menu_id = None;
            st.filters_expanded = !st.filters_expanded;
        })
        .rows(filter_rows);

    let mut source_rows = Vec::with_capacity(Platform::ALL.len());
    for plat in Platform::ALL {
        let key = match plat {
            Platform::Mostaql => "plat-mostaql",
            Platform::Khamsat => "plat-khamsat",
            Platform::Nafezly => "plat-nafezly",
            Platform::Kafiil => "plat-kafiil",
        };
        let enabled = s.is_platform_enabled(plat);
        let st = s.platform_effective_health(plat);
        let tile = platform_tile(plat, 16.0, k);
        let row_el = SidebarRow::new(plat.display_name())
            .avatar(if enabled { tile } else { tile.opacity(0.45) })
            .selected(s.platform_filters.contains(&plat))
            .status(platform_row_status(plat, st, k))
            .on_select(move |app: &mut AppState, tx: &mut Tx| {
                tx.settle();
                app.toggle_platform_filter(plat);
            })
            .build(k)
            .key(key);
        source_rows.push(if enabled { row_el } else { row_el.opacity(0.6) });
    }

    let sources_section = SidebarSection::new("Sources")
        .key("sidebar-sources")
        .rows(source_rows);

    // Single connection indicator + Settings button + Alerts mute bell in sidebar footer.
    let (conn_label, conn_color) = match s.monitoring_mode {
        MonitoringMode::Radar => match &s.connection_state {
            ServerConnectionState::Connected { sse_live: true, .. } => (
                format!("Live · seq {}", s.last_synced_seq_id),
                success_color(k),
            ),
            ServerConnectionState::Connected { .. } => (
                format!("Connected · seq {}", s.last_synced_seq_id),
                success_color(k),
            ),
            ServerConnectionState::Connecting { .. } => {
                ("Connecting".to_string(), warning_color(k))
            }
            ServerConnectionState::Error { .. } => ("Unreachable".to_string(), danger_color(k)),
            ServerConnectionState::Disconnected => ("Offline".to_string(), k.c.icon_faint),
        },
        MonitoringMode::Local => {
            if s.local_paused {
                ("Local · Paused".to_string(), k.c.icon_faint)
            } else {
                ("Local · Active".to_string(), success_color(k))
            }
        }
    };

    let now_utc = DateTime::from_timestamp_millis(cx.unix_ms()).unwrap_or_else(Utc::now);
    let alert_status = s.alert_delivery_status(now_utc);
    let (alert_icon, alert_variant, alert_label, alert_help) = match alert_status {
        AlertDeliveryStatus::Active => (
            &ic::NOTIFICATIONS,
            IconButtonVariant::Ghost,
            "Mute alerts",
            "Desktop alerts on. Click to pause".to_string(),
        ),
        AlertDeliveryStatus::Paused => (
            &ic::CIRCLE_BAN_SIGN,
            IconButtonVariant::Neutral,
            "Enable alerts",
            "Desktop alerts paused. Click to resume".to_string(),
        ),
        AlertDeliveryStatus::QuietHours => (
            &ic::NOTIFICATIONS,
            IconButtonVariant::Outline,
            "Mute alerts (quiet hours active)",
            format!(
                "Quiet hours active ({}–{} Cairo time). Click to pause alerts",
                s.quiet_hours.start_eet, s.quiet_hours.end_eet
            ),
        ),
        AlertDeliveryStatus::PausedAndQuietHours => (
            &ic::CIRCLE_BAN_SIGN,
            IconButtonVariant::Danger,
            "Enable alerts (quiet hours active)",
            format!(
                "Alerts paused and quiet hours active ({}–{} Cairo time). Click to resume",
                s.quiet_hours.start_eet, s.quiet_hours.end_eet
            ),
        ),
    };

    let footer_actions = row()
        .w_full()
        .pl(4.0)
        .pr(6.0)
        .gap(4.0)
        .center_y()
        .child(
            IconButton::new(&ic::SETTINGS_GEAR)
                .variant(IconButtonVariant::Ghost)
                .control_size(ControlSize::Regular)
                .label("Settings")
                .help("Settings")
                .on_press(|st: &mut AppState| st.open_settings(SettingsTab::General))
                .build(k)
                .key("btn-settings"),
        )
        .child(spacer())
        .child(
            IconButton::new(alert_icon)
                .variant(alert_variant)
                .control_size(ControlSize::Regular)
                .label(alert_label)
                .help(alert_help)
                .on_press(|st: &mut AppState| st.toggle_alerts_paused())
                .build(k)
                .key("alerts-mute-btn"),
        );

    let sidebar_footer = col()
        .w_full()
        .gap(6.0)
        .child(Divider::horizontal().build(k))
        .child(
            row()
                .key("sidebar-conn-status")
                .px(8.0)
                .gap(6.0)
                .center_y()
                .child(status_dot(conn_color, 6.0))
                .child(
                    text(conn_label)
                        .font(mono_meta)
                        .color(k.c.text_faint)
                        .single_line(),
                ),
        )
        .child(footer_actions);

    let mut sidebar_builder = Sidebar::new()
        .label("Navigation")
        .inset(0.0)
        .header_gap(0.0)
        .header_padding(6.0, 6.0)
        .row_gap(2.0);
    if let Some(brand) = brand_row {
        sidebar_builder = sidebar_builder.header(brand);
    }
    let sidebar = sidebar_builder
        .child(inbox_row.build(k).key("nav-inbox"))
        .child(bookmarked_row.build(k).key("nav-bookmarked"))
        .child(notes_row.build(k).key("nav-notes"))
        .child(applications_row.build(k).key("nav-applications"))
        .child(tracked_row.build(k).key("nav-tracked"))
        .child(analytics_row.build(k).key("nav-analytics"))
        .child(el().h(12.0).a11y_hidden())
        .section(filters_section)
        .child(el().h(12.0).a11y_hidden())
        .section(sources_section)
        .footer(sidebar_footer)
        .build(k);
    let sidebar = if integrated {
        sidebar.pt(12.0)
    } else {
        sidebar
    };

    let workspace = match s.sidebar_view {
        SidebarView::Notes => notes::view(s, cx, k, compact),
        SidebarView::Applications => applications::view(s, cx, k, compact, &mut layer),
        SidebarView::Analytics => analytics::view(s, k, compact, &mut layer),
        SidebarView::Inbox | SidebarView::Bookmarked | SidebarView::Tracked => {
            inbox::view(s, cx, k, compact, integrated, &mut layer)
        }
    };

    let mut split_builder = SplitView::new(workspace)
        .key("radar-root")
        .sidebar(&s.sidebar, |s: &mut AppState| &mut s.sidebar, sidebar)
        .titlebar(false)
        .titlebar_inset(if integrated || !cfg!(target_os = "macos") {
            0.0
        } else {
            cx.titlebar_inset()
        })
        .frame_inset(8.0)
        .sidebar_padding(8.0, 8.0)
        .background(Some(k.c.page));
    split_builder = if integrated {
        split_builder.hide_sidebar_toggle()
    } else {
        split_builder.sidebar_toggle(
            SidebarToggle::new()
                .size(ControlSize::Regular)
                .past_lights(12.0)
                .edge(14.0)
                .gap(6.0)
                .in_header()
                .unread(s.unread_inbox_count > 0),
        )
    };
    let split = split_builder
        .sidebar_peek(
            SidebarPeek::new()
                .edge(16.0, Duration::from_millis(40))
                .toggle_delay(Duration::from_millis(80))
                .below(56.0)
                .hold(15.0, Duration::from_millis(100))
                .spring(Spring::NONE)
                .reduced_motion_fade(0.0),
        )
        .reduced_motion(true)
        .build(k);

    let shell = if integrated {
        let titlebar_brand = row()
            .key("titlebar-brand")
            .gap(8.0)
            .center_y()
            .child(brand_mark(k))
            .child(
                text("Radar")
                    .key("titlebar-brand-label")
                    .font(k.ty.body_medium)
                    .color(k.c.text_base)
                    .single_line(),
            );
        let mut titlebar = WindowTitlebar::from_insets(chrome_insets)
            .fill(k.c.page)
            .leading(titlebar_brand)
            .leading(build_titlebar_sidebar_toggle(
                s.sidebar.is_open(),
                s.unread_inbox_count > 0,
                k,
            ));
        if matches!(
            s.sidebar_view,
            SidebarView::Inbox
                | SidebarView::Bookmarked
                | SidebarView::Tracked
                | SidebarView::Applications
        ) {
            titlebar = titlebar.trailing(build_titlebar_inspector_toggle(s.inspector_open, k));
        }
        let titlebar = titlebar.build(k);
        col()
            .key("window-shell")
            .w_full()
            .h_full()
            .min_h(0.0)
            .fill(k.c.page)
            .child(titlebar)
            .child(Divider::horizontal().build(k).key("titlebar-divider"))
            .child(split.grow(1.0).min_h(0.0))
    } else {
        split
    };

    // Mount modal dialogs, confirm alert, command palette, and toast stack at the window root.
    let (win_w, win_h) = cx.window_size();
    settings::build_dialog(s, k, win_w, win_h, cx.unix_ms(), &mut layer);
    settings::build_license_dialog(s, k, &mut layer);
    settings::build_import_settings_dialog(s, k, &mut layer);
    settings::build_cleanup_history_dialog(s, k, &mut layer);
    settings::build_restore_backup_dialog(s, k, &mut layer);
    recovery::build_dialog(s, k, &mut layer);
    settings_ai::build_system_prompt_editor(s, k, &mut layer);
    settings_ai::build_template_editor(s, k, &mut layer);
    settings_ai::build_delete_system_prompt_dialog(s, k, &mut layer);
    settings_ai::build_delete_prompt_template_dialog(s, k, &mut layer);
    settings_templates::build_editor_dialog(s, k, &mut layer);
    settings_templates::build_delete_default_dialog(s, k, &mut layer);
    settings_templates::build_persona_editor_dialog(s, k, &mut layer);
    settings_apply_rules::build_editor_dialog(s, k, &mut layer);
    settings_apply_rules::build_auto_submit_confirm_dialog(s, k, &mut layer);
    settings_apply_rules::build_auto_apply_confirm_dialog(s, k, &mut layer);
    prefill::build_preview_dialog(s, k, &mut layer);
    prefill::build_already_applied_dialog(s, k, &mut layer);
    prefill::build_overwrite_user_edited_dialog(s, k, &mut layer);
    profile_detect::build_dialog(s, k, &mut layer);
    applications::build_draft_regenerate_confirm_dialog(s, k, &mut layer);
    filters::build_dialog(s, k, win_w, win_h, &mut layer);
    composer::build_dialog(s, k, win_w, win_h, &mut layer);
    composer::build_privacy_dialog(s, k, &mut layer);
    build_delete_confirm_dialog(s, k, &mut layer);
    unsaved::build_dialog(s, k, &mut layer);
    build_command_palette(s, k, &mut layer);
    build_toasts(s, k, &mut layer);

    root(shell, layer)
        .instant_changes()
        .instant_entrances()
        .hover_motion_within(Anim::INSTANT, Anim::INSTANT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcut_labels_adapt_to_macos_vs_other_oses() {
        assert_eq!(format_command_shortcut(true, false, "K"), "⌘K");
        assert_eq!(format_command_shortcut(true, false, "N"), "⌘N");
        assert_eq!(format_command_shortcut(true, false, ","), "⌘,");
        assert_eq!(format_command_shortcut(true, true, "B"), "⇧⌘B");

        assert_eq!(format_command_shortcut(false, false, "K"), "Ctrl+K");
        assert_eq!(format_command_shortcut(false, false, "N"), "Ctrl+N");
        assert_eq!(format_command_shortcut(false, false, ","), "Ctrl+,");
        assert_eq!(format_command_shortcut(false, true, "B"), "Ctrl+Shift+B");

        if cfg!(target_os = "macos") {
            assert_eq!(SHORTCUT_CMD_K, &["⌘K"]);
            assert_eq!(SHORTCUT_CMD_N, &["⌘N"]);
            assert_eq!(SHORTCUT_CMD_COMMA, &["⌘,"]);
            assert_eq!(SHORTCUT_SIDEBAR_TOGGLE, "⇧⌘B");
        } else {
            assert_eq!(SHORTCUT_CMD_K, &["Ctrl+K"]);
            assert_eq!(SHORTCUT_CMD_N, &["Ctrl+N"]);
            assert_eq!(SHORTCUT_CMD_COMMA, &["Ctrl+,"]);
            assert_eq!(SHORTCUT_SIDEBAR_TOGGLE, "Ctrl+Shift+B");
        }
    }

    #[test]
    fn settings_search_haystacks_are_os_neutral_and_discover_autostart() {
        assert!(SettingsTab::Appearance.matches_search("system preference"));
        assert!(SettingsTab::General.matches_search("autostart"));
        assert!(SettingsTab::General.matches_search("launch"));
        assert!(!SettingsTab::General.matches_search("kde"));
        assert!(!SettingsTab::General.matches_search("plasma"));

        assert!(SettingsTab::Maintenance.matches_search("keyring"));
        assert!(SettingsTab::Maintenance.matches_search("credential"));
        assert!(SettingsTab::Maintenance.matches_search("keychain"));
        assert!(!SettingsTab::Maintenance.matches_search("kwallet"));
    }

    #[test]
    fn autostart_toggle_updates_state_via_port() {
        let mut s = AppState::empty();
        assert!(!s.autostart_status.is_enabled());
        s.toggle_autostart();
        assert!(s.autostart_status.is_enabled());
        s.toggle_autostart();
        assert!(!s.autostart_status.is_enabled());
    }
}

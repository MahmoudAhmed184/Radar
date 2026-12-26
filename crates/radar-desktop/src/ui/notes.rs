use crate::ui::inbox::{format_relative_time, next_relative_wake_ms};
use crate::ui::state::{AppState, NoteEntryRef, NoteEntrySummary, NoteSaveState};
use crate::ui::theme::{
    DETAIL_TITLE, emit_row_key, empty_state, note_save_status_el, platform_tile,
};
use rune::{Cx, Direction, El, GrowthSpec, ScrollSpec, col, el, row, spacer, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Divider, IconButton,
    IconButtonVariant, Kit, ScrollBar, TextArea, TextInput,
};
use rune_theme_opencode::icons as ic;
use std::sync::Arc;

fn note_list_row(entry: &NoteEntrySummary, selected: bool, when: &str, k: &Kit) -> El {
    let entry_id = entry.id;
    let snippet = entry
        .note_text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
        .to_string();
    let bg = if selected {
        k.c.layer_03
    } else {
        rune::Color::TRANSPARENT
    };
    let border_color = if selected {
        k.c.border_muted
    } else {
        rune::Color::TRANSPARENT
    };

    let top = row()
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .center_y()
        .child(platform_tile(entry.platform, 15.0, k))
        .child(
            text(format!("{} · {when}", entry.platform.display_name()))
                .font(k.ty.small)
                .color(k.c.text_faint)
                .single_line()
                .shrink(),
        )
        .child(spacer())
        .child(
            Badge::new(if entry.is_sent { "Sent" } else { "Job" })
                .variant(BadgeVariant::Subtle)
                .build(k),
        );

    let card = col()
        .key(match entry_id {
            NoteEntryRef::Job(id) => format!("note-row-job-{id}"),
            NoteEntryRef::Proposal(id) => format!("note-row-sent-{id}"),
        })
        .w_full()
        .min_w(0.0)
        .px(12.0)
        .py(9.0)
        .gap(4.0)
        .radius(k.radius.lg)
        .fill(bg)
        .border(0.5, border_color)
        .cursor(rune::Cursor::Pointer)
        .on_press(move |st: &mut AppState| st.select_note_entry(entry_id))
        .child(top)
        .child(
            text(entry.title.clone())
                .font(k.ty.text_xsmall_medium)
                .color(k.c.text_base)
                .w_full()
                .truncate()
                .dir(Direction::Auto),
        )
        .child(
            text(snippet)
                .font(k.ty.small)
                .color(k.c.text_muted)
                .w_full()
                .truncate()
                .dir(Direction::Auto),
        );

    if selected {
        card
    } else {
        k.hover_surface(card, bg, k.c.hover, false, true)
    }
}

fn save_state_indicator(state: NoteSaveState, is_job: bool, k: &Kit) -> El {
    note_save_status_el(
        state,
        "Auto-saved locally",
        "notes-page-status",
        "notes-page-retry-btn",
        k,
        move |st: &mut AppState| {
            if is_job {
                st.flush_active_note();
            } else {
                st.flush_active_proposal_note();
            }
        },
    )
}

/// Dedicated left-sidebar **Notes** page (N1 chrome matching Inbox/Applications + N2 minimal
/// writing canvas; intentionally omits **Propose**).
pub fn view(s: &AppState, cx: &mut Cx<AppState>, k: &Kit, compact: bool) -> El {
    let entries = Arc::new(s.visible_note_entries());
    let list_w = if compact { 280.0 } else { 324.0 };
    let now_ms = cx.unix_ms();
    let mut next_wake_ms: Option<i64> = None;

    let search_trailing = (!s.notes_search_query.text.is_empty()).then(|| {
        IconButton::new(&ic::CLOSE_SMALL)
            .variant(IconButtonVariant::Ghost)
            .control_size(ControlSize::Mini)
            .side(20.0)
            .label("Clear search")
            .help("Clear search")
            .on_press(|st: &mut AppState| st.clear_notes_search())
            .build(k)
            .key("notes-search-clear")
    });
    let mut search_builder = TextInput::new(&s.notes_search_query)
        .label("Search notes")
        .placeholder("Search notes…")
        .leading_icon(&ic::MAGNIFYING_GLASS)
        .width(None)
        .on_edit(|st: &mut AppState| &mut st.notes_search_query)
        .on_change(|st: &mut AppState, _| st.ensure_notes_selection_synced());
    if let Some(tr) = search_trailing {
        search_builder = search_builder.trailing(tr);
    }

    let search_row = row()
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .center_y()
        .child(
            el().grow(1.0)
                .min_w(0.0)
                .child(search_builder.build(k).key("notes-search-input")),
        )
        .child(
            Button::new(if s.notes_sort_newest {
                "Newest"
            } else {
                "Oldest"
            })
            .variant(ButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
            .on_press(|st: &mut AppState| st.toggle_notes_sort())
            .build(k)
            .key("notes-sort-toggle"),
        );

    let list_header = col()
        .key("notes-list-top")
        .w_full()
        .px(12.0)
        .pt(12.0)
        .pb(12.0)
        .child(search_row);

    let list_body = if entries.is_empty() {
        let (title, desc) = if !s.notes_search_query.text.trim().is_empty() {
            (
                "No matching notes",
                "Try a different keyword or clear search.",
            )
        } else {
            (
                "No notes yet",
                "Click the note icon on any job or proposal to save private local notes.",
            )
        };
        empty_state("notes-empty", &ic::FILE_DOCUMENT, title, desc, k)
    } else {
        for entry in entries.iter() {
            if let Some(deadline) = next_relative_wake_ms(entry.sort_ts, now_ms) {
                next_wake_ms = Some(next_wake_ms.map_or(deadline, |cur| cur.min(deadline)));
            }
        }
        let count = entries.len();
        let dark = k.dark;
        let key_entries = Arc::clone(&entries);
        let build_entries = Arc::clone(&entries);
        let rows = col()
            .key("notes-list")
            .w_full()
            .min_w(0.0)
            .padding(8.0)
            .gap(4.0)
            .growth(GrowthSpec::default())
            .virtual_overscan(1.0, 0.5)
            .virtual_rows_key_with(
                count,
                74.0,
                move |_: &AppState, i, emit| {
                    if let Some(entry) = key_entries.get(i) {
                        match entry.id {
                            NoteEntryRef::Job(id) => emit_row_key("note-row-job-", id, emit),
                            NoteEntryRef::Proposal(id) => emit_row_key("note-row-sent-", id, emit),
                        }
                    }
                },
                move |st: &AppState, i| {
                    let Some(entry) = build_entries.get(i) else {
                        return el().size(0.0, 0.0);
                    };
                    let kit_ref = crate::ui::theme::kit(dark);
                    let (when, _) = format_relative_time(entry.sort_ts, now_ms);
                    note_list_row(
                        entry,
                        st.selected_note_ref == Some(entry.id),
                        &when,
                        kit_ref,
                    )
                },
            );
        col()
            .key("notes-list-scroll")
            .w_full()
            .grow(1.0)
            .min_w(0.0)
            .min_h(0.0)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .child(rows)
            .scroll_bar(k)
    };

    let list_pane = col()
        .key("notes-list-pane")
        .w(list_w)
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .child(list_header)
        .child(Divider::horizontal().build(k))
        .child(list_body);

    let selected = s
        .selected_note_ref
        .and_then(|id| entries.iter().find(|e| e.id == id))
        .or_else(|| entries.first());

    let detail_pane = if let Some(entry) = selected {
        let entry_id = entry.id;
        let is_job = !entry.is_sent;
        let open_label = if is_job { "Open job" } else { "Open sent" };

        let mut actions = row()
            .gap(6.0)
            .center_y()
            .child(
                IconButton::new(&ic::TRASH)
                    .variant(IconButtonVariant::GhostDanger)
                    .control_size(ControlSize::Regular)
                    .label("Delete note")
                    .help("Delete note")
                    .on_press(|st: &mut AppState| st.delete_selected_note())
                    .build(k)
                    .key("notes-delete-btn"),
            )
            .child(
                IconButton::new(if is_job {
                    &ic::BULLET_LIST
                } else {
                    &ic::CIRCLE_CHECK
                })
                .variant(IconButtonVariant::Ghost)
                .control_size(ControlSize::Regular)
                .label(open_label)
                .help(open_label)
                .on_press(move |st: &mut AppState| st.open_note_source(entry_id))
                .build(k)
                .key("notes-open-source-btn"),
            );
        if let Some(url) = entry.open_url.clone() {
            actions = actions.child(
                IconButton::new(&ic::SQUARE_ARROW_TOP_RIGHT)
                    .variant(IconButtonVariant::Ghost)
                    .control_size(ControlSize::Regular)
                    .label("Open in browser")
                    .help("Open in browser")
                    .on_press(move |st: &mut AppState| {
                        if let Err(err) = st.url_launcher.open_url(&url) {
                            st.push_toast(err, None);
                        } else {
                            st.push_toast("Opened in browser", None);
                        }
                    })
                    .build(k)
                    .key("notes-open-external-btn"),
            );
        }

        let detail_top = row()
            .key("notes-detail-top")
            .w_full()
            .h(48.0)
            .px(if compact { 12.0 } else { 24.0 })
            .gap(8.0)
            .center_y()
            .child(platform_tile(entry.platform, 16.0, k))
            .child(
                text(entry.platform.display_name())
                    .font(k.ty.ui_medium)
                    .color(k.c.text_base)
                    .single_line(),
            )
            .child(spacer())
            .child(actions);

        // N2 minimal writing canvas: title -> hairline -> plain borderless editor -> hairline footer.
        let (editor_el, save_state) = match entry.id {
            NoteEntryRef::Job(_) => (
                TextArea::new(&s.note_editor)
                    .label("Private note")
                    .placeholder("Write a private note for this job…")
                    .plain()
                    .width(None)
                    .rows(14)
                    .on_edit(|st: &mut AppState| &mut st.note_editor)
                    .on_change(|st: &mut AppState, _| st.on_note_editor_changed())
                    .build(k)
                    .dir(Direction::Auto)
                    .key("notes-page-editor"),
                s.note_save_state,
            ),
            NoteEntryRef::Proposal(_) => (
                TextArea::new(&s.proposal_note_editor)
                    .label("Private note")
                    .placeholder("Write a private note for this proposal…")
                    .plain()
                    .width(None)
                    .rows(14)
                    .on_edit(|st: &mut AppState| &mut st.proposal_note_editor)
                    .on_change(|st: &mut AppState, _| st.on_proposal_note_editor_changed())
                    .build(k)
                    .dir(Direction::Auto)
                    .key("notes-page-editor"),
                s.proposal_note_save_state,
            ),
        };

        let canvas = col()
            .w_full()
            .grow(1.0)
            .min_w(0.0)
            .min_h(0.0)
            .px(if compact { 18.0 } else { 32.0 })
            .py(22.0)
            .gap(14.0)
            .child(
                text(entry.title.clone())
                    .font(DETAIL_TITLE)
                    .color(k.c.text_base)
                    .w_full()
                    .wrap()
                    .dir(Direction::Auto),
            )
            .child(Divider::horizontal().build(k))
            .child(
                col()
                    .w_full()
                    .grow(1.0)
                    .min_w(0.0)
                    .min_h(0.0)
                    .scroll(ScrollSpec {
                        stick_bottom: false,
                    })
                    .child(editor_el)
                    .scroll_bar(k),
            )
            .child(Divider::horizontal().build(k))
            .child(
                row()
                    .w_full()
                    .center_y()
                    .gap(12.0)
                    .child(
                        text(s.note_entry_meta_line(entry.id))
                            .font(k.ty.small.mono())
                            .color(k.c.text_faint)
                            .single_line(),
                    )
                    .child(spacer())
                    .child(save_state_indicator(save_state, is_job, k)),
            );

        col()
            .key("notes-detail")
            .grow(1.0)
            .min_w(0.0)
            .h_full()
            .min_h(0.0)
            .child(detail_top)
            .child(Divider::horizontal().build(k))
            .child(canvas)
    } else {
        col()
            .key("notes-detail")
            .grow(1.0)
            .min_w(0.0)
            .h_full()
            .min_h(0.0)
            .child(empty_state(
                "notes-detail-empty",
                &ic::FILE_DOCUMENT,
                "Select a note",
                "Pick any note on the left to read or edit it.",
                k,
            ))
    };

    if let Some(deadline_ms) = next_wake_ms {
        cx.wake_at_unix(deadline_ms);
    }

    row()
        .key("view-notes")
        .w_full()
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .child(list_pane)
        .child(Divider::vertical().build(k))
        .child(detail_pane)
}

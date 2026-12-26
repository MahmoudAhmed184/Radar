use crate::ui::inbox::format_relative_time;
use crate::ui::state::{AppState, NoteEntryRef, NoteEntrySummary, NoteSaveState, NotesFilterTab};
use crate::ui::theme::{
    DETAIL_TITLE, danger_color, empty_state, platform_tile, status_dot, success_color,
    warning_color,
};
use rune::{Cx, Direction, El, ScrollSpec, col, el, icon, row, spacer, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Divider, IconButton,
    IconButtonVariant, Kit, ScrollBar, Spinner, TextArea, TextInput,
};
use rune_theme_opencode::icons as ic;

fn note_tab_btn(
    key: &'static str,
    label: &'static str,
    active: bool,
    target: NotesFilterTab,
    k: &Kit,
) -> El {
    col()
        .key(key)
        .role("tab")
        .label(label)
        .cursor(rune::Cursor::Pointer)
        .on_press(move |st: &mut AppState| st.set_notes_tab(target))
        .gap(3.0)
        .child(
            text(label)
                .font(if active {
                    k.ty.small_medium
                } else {
                    k.ty.small
                })
                .color(if active {
                    k.c.text_base
                } else {
                    k.c.text_muted
                })
                .single_line(),
        )
        .child(el().w_full().h(1.5).radius(1.0).fill(if active {
            k.c.text_base
        } else {
            rune::Color::TRANSPARENT
        }))
}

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
    match state {
        NoteSaveState::Clean => text("Auto-saved locally")
            .font(k.ty.small)
            .color(k.c.text_faint)
            .single_line(),
        NoteSaveState::Unsaved => row()
            .key("notes-page-status-unsaved")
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
        NoteSaveState::Saving => row()
            .key("notes-page-status-saving")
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
        NoteSaveState::Saved => row()
            .key("notes-page-status-saved")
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
        NoteSaveState::SaveFailed => row()
            .key("notes-page-status-failed")
            .gap(6.0)
            .center_y()
            .child(status_dot(danger_color(k), 6.0))
            .child(
                text("Save failed")
                    .font(k.ty.small_medium)
                    .color(danger_color(k))
                    .single_line(),
            )
            .child(
                Button::new("Retry")
                    .variant(ButtonVariant::Neutral)
                    .control_size(ControlSize::Small)
                    .on_press(move |st: &mut AppState| {
                        if is_job {
                            st.flush_active_note();
                        } else {
                            st.flush_active_proposal_note();
                        }
                    })
                    .build(k),
            ),
    }
}

/// Dedicated left-sidebar **Notes** page (N1 chrome matching Inbox/Applications + N2 minimal
/// writing canvas; intentionally omits **Propose**).
pub fn view(s: &AppState, cx: &mut Cx<AppState>, k: &Kit, compact: bool) -> El {
    let entries = s.visible_note_entries();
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

    let tabs_row = row()
        .w_full()
        .gap(12.0)
        .center_y()
        .child(note_tab_btn(
            "notes-tab-all",
            "All",
            s.notes_tab == NotesFilterTab::All,
            NotesFilterTab::All,
            k,
        ))
        .child(note_tab_btn(
            "notes-tab-jobs",
            "Jobs",
            s.notes_tab == NotesFilterTab::Jobs,
            NotesFilterTab::Jobs,
            k,
        ))
        .child(note_tab_btn(
            "notes-tab-sent",
            "Sent",
            s.notes_tab == NotesFilterTab::Sent,
            NotesFilterTab::Sent,
            k,
        ))
        .child(spacer())
        .child(
            Button::new(if s.notes_sort_newest {
                "Newest"
            } else {
                "Oldest"
            })
            .variant(ButtonVariant::GhostMuted)
            .control_size(ControlSize::Mini)
            .on_press(|st: &mut AppState| st.toggle_notes_sort())
            .build(k)
            .key("notes-sort-toggle"),
        );

    let list_header = col()
        .key("notes-list-top")
        .w_full()
        .px(12.0)
        .pt(12.0)
        .pb(10.0)
        .gap(10.0)
        .child(search_builder.build(k).key("notes-search-input"))
        .child(tabs_row);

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
        let rows = entries.iter().fold(
            col()
                .key("notes-list")
                .w_full()
                .min_w(0.0)
                .padding(8.0)
                .gap(4.0),
            |c, entry| {
                let (when, wake_at) = format_relative_time(entry.sort_ts, now_ms);
                if let Some(deadline) = wake_at {
                    next_wake_ms = Some(next_wake_ms.map_or(deadline, |cur| cur.min(deadline)));
                }
                c.child(note_list_row(
                    entry,
                    s.selected_note_ref == Some(entry.id),
                    &when,
                    k,
                ))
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
        let kind_label = if is_job { "Job note" } else { "Sent note" };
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
                Button::new(open_label)
                    .variant(ButtonVariant::Neutral)
                    .control_size(ControlSize::Small)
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
            .child(
                text(format!("#{} · {kind_label}", entry.external_id))
                    .font(k.ty.small.mono())
                    .color(k.c.text_faint)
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
                        text(entry.meta_line.clone())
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

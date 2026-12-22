use crate::ui::state::{AppState, ProfileDraft};
use crate::ui::theme::Palette;
use radar_core::{FilterProfile, KeywordMode, Platform};
use rune::tok::{radius, type_};
use rune::{El, TextEdit, col, el, row, text, text_input};

fn labeled_input(
    label: &'static str,
    key: &'static str,
    edit: &TextEdit,
    p: Palette,
    accessor: impl Fn(&mut AppState) -> &mut TextEdit + 'static,
) -> El {
    col()
        .w_full()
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

fn toggle_pill(
    key: &'static str,
    label: &'static str,
    active: bool,
    p: Palette,
    on_press: impl Fn(&mut AppState) + 'static,
) -> El {
    row()
        .key(key)
        .role("checkbox")
        .label(label)
        .checked(active)
        .focusable(true)
        .h(28.0)
        .px(12.0)
        .items_center()
        .justify_center()
        .radius(radius::MD)
        .fill(if active { p.accent } else { p.surface_alt })
        .border(1.0, if active { p.accent } else { p.border_subtle })
        .on_press(on_press)
        .child(text(label).font(type_::LABEL).color(if active {
            p.on_accent
        } else {
            p.theme.text
        }))
}

pub fn view(s: &AppState, p: Palette) -> El {
    // Left sidebar: saved profiles + New button
    let profiles_list = s.profiles.iter().fold(col().w_full().gap(8.0), |c, prof| {
        let pid = prof.id;
        let selected = s.selected_profile_id == Some(pid);
        let prof_clone = prof.clone();
        c.child(
            row()
                .key(format!("profile-row-{pid}"))
                .role("button")
                .label(prof.name.clone())
                .focusable(true)
                .w_full()
                .padding(12.0)
                .items_center()
                .gap(8.0)
                .radius(radius::MD)
                .fill(if selected {
                    p.selected_bg
                } else {
                    p.theme.card
                })
                .border(1.0, if selected { p.accent } else { p.border_subtle })
                .on_press(move |st: &mut AppState| {
                    st.selected_profile_id = Some(pid);
                    st.draft = ProfileDraft::from_profile(&prof_clone);
                    st.recompute_dry_run();
                })
                .child(
                    col()
                        .grow(1.0)
                        .gap(2.0)
                        .child(
                            text(prof.name.clone())
                                .font(type_::BODY)
                                .color(p.theme.text),
                        )
                        .child(
                            text(format!(
                                "{} · {} keywords",
                                if prof.enabled { "Active" } else { "Disabled" },
                                prof.include_keywords.len()
                            ))
                            .font(crate::ui::theme::MICRO)
                            .color(if prof.enabled {
                                p.success
                            } else {
                                p.theme.text_secondary
                            }),
                        ),
                ),
        )
    });

    let left_col = col()
        .w(280.0)
        .h_full()
        .gap(10.0)
        .child(
            row()
                .w_full()
                .items_center()
                .child(
                    text("Filter Profiles")
                        .font(type_::TITLE)
                        .color(p.theme.text),
                )
                .child(el().grow(1.0))
                .child(
                    row()
                        .key("new-profile-btn")
                        .role("button")
                        .label("New Profile")
                        .focusable(true)
                        .h(30.0)
                        .px(12.0)
                        .items_center()
                        .justify_center()
                        .radius(radius::MD)
                        .fill(p.accent)
                        .on_press(|st: &mut AppState| {
                            st.selected_profile_id = None;
                            st.draft = ProfileDraft::from_profile(&FilterProfile::default());
                            st.recompute_dry_run();
                        })
                        .child(text("+ New").font(type_::LABEL).color(p.on_accent)),
                ),
        )
        .child(
            text("Matches are combined with logical OR across active profiles.")
                .font(crate::ui::theme::MICRO)
                .color(p.theme.text_secondary)
                .w_full()
                .wrap(),
        )
        .child(profiles_list);

    // Middle column: Editor form
    let platform_toggles = Platform::ALL.into_iter().fold(row().gap(6.0), |r, plat| {
        let active = s.draft.platforms.contains(&plat);
        let key = match plat {
            Platform::Mostaql => "fp-mostaql",
            Platform::Khamsat => "fp-khamsat",
            Platform::Nafezly => "fp-nafezly",
            Platform::Kafiil => "fp-kafiil",
        };
        r.child(toggle_pill(
            key,
            plat.display_name(),
            active,
            p,
            move |st: &mut AppState| {
                if let Some(pos) = st.draft.platforms.iter().position(|x| *x == plat) {
                    st.draft.platforms.remove(pos);
                } else {
                    st.draft.platforms.push(plat);
                }
                st.recompute_dry_run();
            },
        ))
    });

    let editor = col()
        .key("filter-editor")
        .grow(1.0)
        .h_full()
        .padding(16.0)
        .gap(12.0)
        .radius(radius::LG)
        .fill(p.theme.card)
        .border(1.0, p.border_subtle)
        .child(
            row()
                .w_full()
                .items_center()
                .gap(10.0)
                .child(text("Edit Profile").font(type_::TITLE).color(p.theme.text))
                .child(el().grow(1.0))
                .child(toggle_pill(
                    "fp-enabled",
                    if s.draft.enabled {
                        "Enabled"
                    } else {
                        "Disabled"
                    },
                    s.draft.enabled,
                    p,
                    |st: &mut AppState| st.draft.enabled = !st.draft.enabled,
                )),
        )
        .child(labeled_input(
            "Profile Name",
            "fp-name",
            &s.draft.name,
            p,
            |st| &mut st.draft.name,
        ))
        .child(
            col()
                .gap(4.0)
                .child(
                    text("Platforms")
                        .font(crate::ui::theme::MICRO)
                        .color(p.theme.text_secondary),
                )
                .child(platform_toggles),
        )
        .child(labeled_input(
            "Include Keywords (comma-separated, Arabic/English normalized)",
            "fp-include",
            &s.draft.include_keywords,
            p,
            |st| &mut st.draft.include_keywords,
        ))
        .child(
            row()
                .gap(8.0)
                .items_center()
                .child(
                    text("Include Mode:")
                        .font(crate::ui::theme::MICRO)
                        .color(p.theme.text_secondary),
                )
                .child(toggle_pill(
                    "fp-mode-any",
                    "Match ANY",
                    s.draft.include_mode == KeywordMode::Any,
                    p,
                    |st: &mut AppState| {
                        st.draft.include_mode = KeywordMode::Any;
                        st.recompute_dry_run();
                    },
                ))
                .child(toggle_pill(
                    "fp-mode-all",
                    "Match ALL",
                    s.draft.include_mode == KeywordMode::All,
                    p,
                    |st: &mut AppState| {
                        st.draft.include_mode = KeywordMode::All;
                        st.recompute_dry_run();
                    },
                )),
        )
        .child(labeled_input(
            "Exclude Keywords (comma-separated)",
            "fp-exclude",
            &s.draft.exclude_keywords,
            p,
            |st| &mut st.draft.exclude_keywords,
        ))
        .child(labeled_input(
            "Category / Skill Tags (comma-separated)",
            "fp-tags",
            &s.draft.tags,
            p,
            |st| &mut st.draft.tags,
        ))
        .child(
            row()
                .w_full()
                .gap(10.0)
                .child(col().grow(1.0).child(labeled_input(
                    "Min Budget (USD)",
                    "fp-min-budget",
                    &s.draft.min_budget,
                    p,
                    |st| &mut st.draft.min_budget,
                )))
                .child(col().grow(1.0).child(labeled_input(
                    "Max Budget (USD)",
                    "fp-max-budget",
                    &s.draft.max_budget,
                    p,
                    |st| &mut st.draft.max_budget,
                )))
                .child(col().grow(1.0).child(labeled_input(
                    "Max Offers",
                    "fp-max-offers",
                    &s.draft.max_offers,
                    p,
                    |st| &mut st.draft.max_offers,
                ))),
        )
        .child(
            toggle_pill(
                "fp-allow-missing-budget",
                "Allow missing budget (recommended for Khamsat)",
                s.draft.allow_missing_budget,
                p,
                |st: &mut AppState| {
                    st.draft.allow_missing_budget = !st.draft.allow_missing_budget;
                    st.recompute_dry_run();
                },
            )
            .self_start(),
        )
        .child(el().grow(1.0))
        .child(
            row()
                .w_full()
                .gap(10.0)
                .child(
                    row()
                        .key("fp-dry-run-btn")
                        .role("button")
                        .label("Run Dry-Run Preview")
                        .focusable(true)
                        .h(34.0)
                        .px(16.0)
                        .items_center()
                        .justify_center()
                        .radius(radius::MD)
                        .fill(p.surface_alt)
                        .border(1.0, p.border_subtle)
                        .on_press(|st: &mut AppState| {
                            st.recompute_dry_run();
                            st.status_message = format!(
                                "Dry-run matched {}/{} stored jobs",
                                st.dry_run.matched_count, st.dry_run.total_evaluated
                            );
                        })
                        .child(
                            text("Dry-Run Preview")
                                .font(type_::LABEL)
                                .color(p.theme.text),
                        ),
                )
                .child(
                    row()
                        .key("fp-save-btn")
                        .role("button")
                        .label("Save Profile")
                        .focusable(true)
                        .h(34.0)
                        .px(16.0)
                        .items_center()
                        .justify_center()
                        .radius(radius::MD)
                        .fill(p.accent)
                        .on_press(|st: &mut AppState| st.save_draft_profile())
                        .child(text("Save Profile").font(type_::LABEL).color(p.on_accent)),
                )
                .child(el().grow(1.0))
                .child(
                    row()
                        .key("fp-delete-btn")
                        .role("button")
                        .label("Delete Profile")
                        .focusable(true)
                        .h(34.0)
                        .px(12.0)
                        .items_center()
                        .justify_center()
                        .radius(radius::MD)
                        .fill(p.danger_soft)
                        .border(1.0, p.danger)
                        .on_press(|st: &mut AppState| st.delete_selected_profile())
                        .child(text("Delete").font(type_::LABEL).color(p.danger)),
                ),
        );

    // Right column: Live dry-run preview
    let sample_rows = s
        .dry_run
        .samples
        .iter()
        .fold(col().w_full().gap(8.0), |c, job| {
            let (fg, bg) = p.platform_colors(job.platform);
            c.child(
                col()
                    .w_full()
                    .padding(12.0)
                    .gap(6.0)
                    .radius(radius::MD)
                    .fill(p.surface_alt)
                    .border(1.0, p.border_subtle)
                    .child(
                        row()
                            .self_start()
                            .h(20.0)
                            .px(6.0)
                            .items_center()
                            .radius(radius::SM)
                            .fill(bg)
                            .child(
                                text(job.platform.display_name())
                                    .font(crate::ui::theme::MICRO)
                                    .color(fg),
                            ),
                    )
                    .child(
                        text(job.title.clone())
                            .font(type_::LABEL)
                            .color(p.theme.text)
                            .w_full()
                            .wrap()
                            .max_lines(2),
                    ),
            )
        });

    let preview_col = col()
        .key("filter-preview")
        .w(310.0)
        .h_full()
        .padding(16.0)
        .gap(12.0)
        .radius(radius::LG)
        .fill(p.theme.card)
        .border(1.0, p.border_subtle)
        .child(
            text("Live Dry-Run Preview")
                .font(type_::TITLE)
                .color(p.theme.text),
        )
        .child(
            row()
                .w_full()
                .padding(12.0)
                .items_center()
                .radius(radius::MD)
                .fill(p.accent_soft)
                .child(
                    text(format!(
                        "{} match(es) out of {} local jobs",
                        s.dry_run.matched_count, s.dry_run.total_evaluated
                    ))
                    .font(type_::LABEL)
                    .color(p.accent),
                ),
        )
        .child(if s.dry_run.samples.is_empty() {
            text("No local jobs matched this draft profile.")
                .font(type_::BODY)
                .color(p.theme.text_secondary)
        } else {
            sample_rows
        });

    row()
        .key("view-filters")
        .w_full()
        .h_full()
        .gap(16.0)
        .child(left_col)
        .child(editor)
        .child(preview_col)
}

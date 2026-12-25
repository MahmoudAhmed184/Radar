use crate::ui::state::AppState;
use crate::ui::theme::{pill_kit, platform_tile, status_dot, success_color};
use radar_core::{JobCategory, KeywordMode, Platform, ProjectTypeFilter};
use rune::{Direction, El, GridTrack, TextEdit, Tx, col, el, row, spacer, text};
use rune_kit::{
    Button, ButtonVariant, Callout, ControlSize, Dialog, Field, Kit, SegmentedControl, Switch,
    TextInput,
};

fn field_input(
    key: &'static str,
    label: &'static str,
    placeholder: &'static str,
    edit: &TextEdit,
    k: &Kit,
    accessor: impl for<'a> Fn(&'a mut AppState) -> &'a mut TextEdit + 'static,
) -> El {
    let input = TextInput::new(edit)
        .label(label)
        .placeholder(placeholder)
        .dir(Direction::Auto)
        .width(None)
        .on_edit(accessor)
        .on_change(|st: &mut AppState, _| st.recompute_dry_run());
    Field::new()
        .label(label)
        .control(input.build(k).key(key))
        .build(k)
}

/// Builds the modal Filter Profile popup form (`rune_kit::Dialog` with pinned footer).
/// NO Delete button inside the form — Delete lives in the sidebar `⋯` menu.
pub fn build_dialog(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    if !s.filter_form_open {
        return;
    }

    let is_new = s.draft.id == 0;
    let title = if is_new {
        "New filter profile"
    } else {
        "Edit filter profile"
    };

    let active_toggle = row()
        .gap(8.0)
        .center_y()
        .child(text("Active").font(k.ty.small).color(k.c.text_muted))
        .child(
            Switch::new(s.draft.enabled)
                .key("ff-enabled")
                .label("Active")
                .hide_label()
                .on_toggle(|st: &mut AppState| st.draft.enabled = !st.draft.enabled)
                .build(k),
        );

    let platform_toggles =
        Platform::ALL
            .into_iter()
            .fold(row().w_full().gap(8.0).center_y(), |r, plat| {
                let active = s.draft.platforms.contains(&plat);
                let key = match plat {
                    Platform::Mostaql => "ff-plat-mostaql",
                    Platform::Khamsat => "ff-plat-khamsat",
                    Platform::Nafezly => "ff-plat-nafezly",
                    Platform::Kafiil => "ff-plat-kafiil",
                };
                r.child(
                    el().grow(1.0).min_w(0.0).child(
                        Button::new(plat.display_name())
                            .leading(platform_tile(plat, 14.0, k))
                            .variant(if active {
                                ButtonVariant::Neutral
                            } else {
                                ButtonVariant::Outline
                            })
                            .control_size(ControlSize::Regular)
                            .pressed(active)
                            .help(plat.display_name())
                            .on_press(move |st: &mut AppState| {
                                if let Some(pos) =
                                    st.draft.platforms.iter().position(|x| *x == plat)
                                {
                                    st.draft.platforms.remove(pos);
                                } else {
                                    st.draft.platforms.push(plat);
                                }
                                st.recompute_dry_run();
                            })
                            .build(k)
                            .w_full()
                            .opacity(if active { 1.0 } else { 0.48 })
                            .key(key),
                    ),
                )
            });

    let has_categories = !s.draft.categories.is_empty();
    let mut categories_header = row().w_full().center_y().gap(8.0).child(
        text("Categories")
            .font(k.ty.small_medium)
            .color(k.c.text_muted),
    );
    if !has_categories {
        categories_header = categories_header.child(
            text("All categories")
                .font(k.ty.small)
                .color(k.c.text_faint),
        );
    }
    categories_header = categories_header.child(spacer());
    if has_categories {
        categories_header = categories_header.child(
            Button::new("Clear")
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .on_press(|st: &mut AppState| {
                    st.draft.categories.clear();
                    st.recompute_dry_run();
                })
                .build(k)
                .key("ff-cat-clear"),
        );
    }

    let category_grid = JobCategory::ALL.into_iter().fold(
        el().key("ff-categories-grid")
            .w_full()
            .min_w(0.0)
            .grid_columns(&[
                GridTrack::new(0.0, 1.0),
                GridTrack::new(0.0, 1.0),
                GridTrack::new(0.0, 1.0),
            ])
            .gap(8.0),
        |grid, cat| {
            let active = s.draft.categories.contains(&cat);
            let key = format!("ff-cat-{}", cat.as_str());
            grid.child(
                el().min_w(0.0).child(
                    Button::new(cat.display_name())
                        .variant(if active {
                            ButtonVariant::Neutral
                        } else {
                            ButtonVariant::Outline
                        })
                        .control_size(ControlSize::Regular)
                        .pressed(active)
                        .help(cat.display_name())
                        .on_press(move |st: &mut AppState| {
                            if let Some(pos) = st.draft.categories.iter().position(|x| *x == cat) {
                                st.draft.categories.remove(pos);
                            } else {
                                st.draft.categories.push(cat);
                            }
                            st.recompute_dry_run();
                        })
                        .build(k)
                        .w_full()
                        .opacity(if active { 1.0 } else { 0.48 })
                        .key(key),
                ),
            )
        },
    );

    let mut categories_group = col()
        .key("ff-categories-section")
        .w_full()
        .gap(6.0)
        .child(categories_header)
        .child(category_grid);
    if has_categories {
        categories_group = categories_group.child(
            row()
                .key("ff-uncategorized-row")
                .w_full()
                .pt(2.0)
                .gap(16.0)
                .center_y()
                .child(
                    col()
                        .gap(2.0)
                        .grow(1.0)
                        .min_w(0.0)
                        .child(
                            text("Include uncategorized")
                                .font(k.ty.ui_medium)
                                .color(k.c.text_base),
                        )
                        .child(
                            text("Jobs without a matched category (such as 'Other' or legacy uncategorized posts) are excluded unless enabled.")
                                .key("ff-uncategorized-note")
                                .font(k.ty.small)
                                .color(k.c.text_faint)
                                .w_full()
                                .wrap(),
                        ),
                )
                .child(
                    Switch::new(s.draft.allow_missing_category)
                        .key("ff-allow-missing-category")
                        .label("Include uncategorized")
                        .hide_label()
                        .on_toggle(|st: &mut AppState| {
                            st.draft.allow_missing_category = !st.draft.allow_missing_category;
                            st.recompute_dry_run();
                        })
                        .build(k),
                ),
        );
    }

    let kw_pill_k = pill_kit(k, 24.0, 10.0);
    let kw_mode_seg = SegmentedControl::new(
        &["Any", "All"],
        Some(match s.draft.include_mode {
            KeywordMode::Any => 0,
            KeywordMode::All => 1,
        }),
    )
    .key("ff-kw-mode")
    .label("Include keyword mode")
    .segment_key(0, "ff-mode-any")
    .segment_key(1, "ff-mode-all")
    .fit()
    .on_pick(|st: &mut AppState, i: usize, _: &mut Tx| {
        st.draft.include_mode = if i == 0 {
            KeywordMode::Any
        } else {
            KeywordMode::All
        };
        st.recompute_dry_run();
    })
    .build(&kw_pill_k);

    let include_group = col()
        .w_full()
        .gap(6.0)
        .child(
            row()
                .w_full()
                .center_y()
                .gap(8.0)
                .child(
                    text("Include keywords")
                        .font(k.ty.small_medium)
                        .color(k.c.text_muted),
                )
                .child(
                    text("Comma-separated")
                        .font(k.ty.small)
                        .color(k.c.text_faint),
                )
                .child(spacer())
                .child(kw_mode_seg),
        )
        .child(
            TextInput::new(&s.draft.include_keywords)
                .label("Include keywords")
                .placeholder("rust, إضافة, extension")
                .dir(Direction::Auto)
                .width(None)
                .on_edit(|st: &mut AppState| &mut st.draft.include_keywords)
                .on_change(|st: &mut AppState, _| st.recompute_dry_run())
                .build(k)
                .key("ff-include"),
        );

    let pt_pill_k = pill_kit(k, 26.0, 11.0);
    let project_type_seg = SegmentedControl::new(
        &["All", "Fixed", "Recurring"],
        Some(s.draft.project_type_filter.index()),
    )
    .key("ff-project-type")
    .label("Project type")
    .segment_key(0, "ff-pt-all")
    .segment_key(1, "ff-pt-fixed")
    .segment_key(2, "ff-pt-recurring")
    .fit()
    .on_pick(|st: &mut AppState, i: usize, _: &mut Tx| {
        st.draft.project_type_filter = ProjectTypeFilter::from_index(i);
        st.recompute_dry_run();
    })
    .build(&pt_pill_k);

    let project_type_group = col()
        .key("ff-project-type-section")
        .w_full()
        .gap(6.0)
        .child(
            row()
                .w_full()
                .center_y()
                .gap(12.0)
                .child(
                    text("Project type")
                        .font(k.ty.small_medium)
                        .color(k.c.text_muted),
                )
                .child(spacer())
                .child(project_type_seg),
        )
        .child(
            text("Fixed and Recurring match only Mostaql listings with a confirmed contract type.")
                .key("ff-project-type-hint")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .w_full()
                .wrap(),
        );

    let mut body = col()
        .w_full()
        .gap(16.0)
        .child(field_input(
            "ff-name",
            "Profile name",
            "Rust & Systems",
            &s.draft.name,
            k,
            |st| &mut st.draft.name,
        ))
        .child(
            Field::new()
                .label("Platforms")
                .control(platform_toggles)
                .build(k),
        )
        .child(project_type_group)
        .child(categories_group)
        .child(include_group)
        .child(
            el().w_full()
                .min_w(0.0)
                .grid_columns(&[GridTrack::new(0.0, 1.0), GridTrack::new(0.0, 1.0)])
                .gap(16.0)
                .child(field_input(
                    "ff-exclude",
                    "Exclude keywords",
                    "wordpress, unpaid",
                    &s.draft.exclude_keywords,
                    k,
                    |st| &mut st.draft.exclude_keywords,
                ))
                .child(field_input(
                    "ff-tags",
                    "Skills / tags",
                    "Rust, TypeScript",
                    &s.draft.tags,
                    k,
                    |st| &mut st.draft.tags,
                )),
        )
        .child(
            el().w_full()
                .min_w(0.0)
                .grid_columns(&[
                    GridTrack::new(0.0, 1.0),
                    GridTrack::new(0.0, 1.0),
                    GridTrack::new(0.0, 1.0),
                ])
                .gap(12.0)
                .child(field_input(
                    "ff-min-budget",
                    "Min budget ($)",
                    "Any",
                    &s.draft.min_budget,
                    k,
                    |st| &mut st.draft.min_budget,
                ))
                .child(field_input(
                    "ff-max-budget",
                    "Max budget ($)",
                    "Any",
                    &s.draft.max_budget,
                    k,
                    |st| &mut st.draft.max_budget,
                ))
                .child(field_input(
                    "ff-max-offers",
                    "Max offers",
                    "Any",
                    &s.draft.max_offers,
                    k,
                    |st| &mut st.draft.max_offers,
                )),
        )
        .child(
            row()
                .w_full()
                .pt(4.0)
                .gap(16.0)
                .center_y()
                .child(
                    col()
                        .gap(2.0)
                        .grow(1.0)
                        .min_w(0.0)
                        .child(
                            text("Allow missing budget")
                                .font(k.ty.ui_medium)
                                .color(k.c.text_base),
                        )
                        .child(
                            text("Include listings without a stated budget")
                                .font(k.ty.small)
                                .color(k.c.text_faint),
                        ),
                )
                .child(
                    Switch::new(s.draft.allow_missing_budget)
                        .key("ff-allow-missing-budget")
                        .label("Allow missing budget")
                        .hide_label()
                        .on_toggle(|st: &mut AppState| {
                            st.draft.allow_missing_budget = !st.draft.allow_missing_budget;
                            st.recompute_dry_run();
                        })
                        .build(k),
                ),
        );

    if let Some(ref err) = s.filter_form_error {
        body = body.child(
            Callout::danger()
                .role("alert")
                .title(err.clone())
                .build(k)
                .key("ff-error"),
        );
    }

    let match_color = if s.dry_run.matched_count > 0 {
        success_color(k)
    } else {
        k.c.icon_faint
    };
    let footer = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            row()
                .key("ff-match-indicator")
                .gap(8.0)
                .center_y()
                .child(status_dot(match_color, 6.0))
                .child(
                    text(format!(
                        "{}/{} local jobs match",
                        s.dry_run.matched_count, s.dry_run.total_evaluated
                    ))
                    .font(k.ty.caption().mono())
                    .color(if s.dry_run.matched_count > 0 {
                        match_color
                    } else {
                        k.c.text_faint
                    }),
                ),
        )
        .child(spacer())
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Regular)
                .on_press(|st: &mut AppState| st.close_filter_form())
                .build(k)
                .key("ff-cancel-btn"),
        )
        .child(
            Button::new("Save profile")
                .variant(ButtonVariant::Contrast)
                .control_size(ControlSize::Regular)
                .on_press(|st: &mut AppState| st.save_draft_profile())
                .build(k)
                .key("ff-save-btn"),
        );

    Dialog::new("filter-form", title)
        .open(true)
        .width(660.0)
        .fit()
        .body_padded(true)
        .body_scrollable(true)
        .header_action(active_toggle)
        .on_close(|st: &mut AppState| st.close_filter_form())
        .child(body)
        .footer(footer)
        .footer_fill(k.c.layer_01)
        .build(k, layer);
}

use crate::ui::state::AppState;
use crate::ui::theme::{
    filter_section_label, filter_segmented, filter_switch_card, meter_bar, platform_tile,
    status_dot, stepper_bar, still_kit, success_color,
};
use radar_core::{JobCategory, KeywordMode, Platform, ProjectTypeFilter};
use rune::{Cursor, Direction, El, GridTrack, Spring, TextEdit, col, el, icon, row, spacer, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Dialog, Divider, Field, IconButton,
    IconButtonVariant, Kit, ScrollBar, Switch, TextInput,
};
use rune_theme_opencode::icons as ic;

const WIZARD_STEPS: [(&str, &str); 3] = [
    ("ff-step-scope", "Scope"),
    ("ff-step-keywords", "Keywords"),
    ("ff-step-limits", "Limits & Review"),
];

fn platform_subtitle(plat: Platform) -> &'static str {
    match plat {
        Platform::Mostaql => "Fixed & recurring projects",
        Platform::Khamsat => "Service requests",
        Platform::Nafezly => "Freelance projects",
        Platform::Kafiil => "Marketplace jobs",
    }
}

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

fn marketplace_card<S: 'static>(
    plat: Platform,
    active: bool,
    k: &Kit,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    let key = match plat {
        Platform::Mostaql => "ff-plat-mostaql",
        Platform::Khamsat => "ff-plat-khamsat",
        Platform::Nafezly => "ff-plat-nafezly",
        Platform::Kafiil => "ff-plat-kafiil",
    };
    let active_border = k.c.border_base;
    let active_fill = k.c.layer_03;
    let card = row()
        .key(key)
        .role("checkbox")
        .label(plat.display_name())
        .w_full()
        .min_w(0.0)
        .px(10.0)
        .py(5.5)
        .gap(8.0)
        .center_y()
        .radius(k.radius.md)
        .cursor(Cursor::Pointer)
        .border(
            1.0,
            if active {
                active_border
            } else {
                k.c.border_muted
            },
        )
        .on_press(on_press)
        .child(platform_tile(plat, 22.0, k))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(
                    text(plat.display_name())
                        .font(if active { k.ty.ui_medium } else { k.ty.ui })
                        .color(if active {
                            k.c.text_base
                        } else {
                            k.c.text_muted
                        })
                        .single_line(),
                )
                .child(
                    text(platform_subtitle(plat))
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .single_line()
                        .truncate(),
                ),
        )
        .child(if active {
            el().size(18.0, 18.0)
                .radius(9.0)
                .fill(k.c.text_base)
                .center()
                .a11y_hidden()
                .child(icon(&ic::CHECK, 10.0).color(k.c.page))
        } else {
            el().size(18.0, 18.0).a11y_hidden()
        });
    k.hover_surface(
        card,
        if active { active_fill } else { k.c.layer_01 },
        k.c.hover,
        false,
        true,
    )
}

fn category_tile<S: 'static>(
    cat: JobCategory,
    active: bool,
    k: &Kit,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    let key = format!("ff-cat-{}", cat.as_str());
    let active_border = k.c.border_base;
    let chip = row()
        .key(key)
        .role("checkbox")
        .label(cat.display_name())
        .w_full()
        .min_w(0.0)
        .h(28.0)
        .px(8.0)
        .center()
        .radius(k.radius.sm)
        .border(
            1.0,
            if active {
                active_border
            } else {
                k.c.border_muted
            },
        )
        .cursor(Cursor::Pointer)
        .on_press(on_press)
        .child(
            text(cat.display_name())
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
                .single_line()
                .truncate(),
        );
    k.hover_surface(
        chip,
        if active { k.c.layer_03 } else { k.c.layer_01 },
        k.c.hover,
        false,
        true,
    )
}

fn build_step_scope(s: &AppState, k: &Kit) -> El {
    let market_grid = Platform::ALL.into_iter().fold(
        el().w_full()
            .min_w(0.0)
            .grid_columns(&[GridTrack::new(0.0, 1.0), GridTrack::new(0.0, 1.0)])
            .gap(8.0),
        |grid, plat| {
            let active = s.draft.platforms.contains(&plat);
            grid.child(marketplace_card(
                plat,
                active,
                k,
                move |st: &mut AppState| {
                    if let Some(pos) = st.draft.platforms.iter().position(|x| *x == plat) {
                        st.draft.platforms.remove(pos);
                    } else {
                        st.draft.platforms.push(plat);
                    }
                    st.recompute_dry_run();
                },
            ))
        },
    );

    let project_type_seg = filter_segmented(
        "ff-project-type",
        &["All", "Fixed", "Recurring"],
        &["ff-pt-all", "ff-pt-fixed", "ff-pt-recurring"],
        s.draft.project_type_filter.index(),
        k,
        |st: &mut AppState, i| {
            st.draft.project_type_filter = ProjectTypeFilter::from_index(i);
            st.recompute_dry_run();
        },
    );

    let has_categories = !s.draft.categories.is_empty();
    let mut categories_header = row().w_full().min_w(0.0).center_y().gap(8.0).child(
        el().grow(1.0)
            .min_w(0.0)
            .child(filter_section_label("CATEGORIES", !has_categories, k)),
    );
    if has_categories {
        categories_header = categories_header.child(
            Button::new("Clear")
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Mini)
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
            .gap(6.0),
        |grid, cat| {
            let active = s.draft.categories.contains(&cat);
            grid.child(el().min_w(0.0).child(category_tile(
                cat,
                active,
                k,
                move |st: &mut AppState| {
                    if let Some(pos) = st.draft.categories.iter().position(|x| *x == cat) {
                        st.draft.categories.remove(pos);
                    } else {
                        st.draft.categories.push(cat);
                    }
                    st.recompute_dry_run();
                },
            )))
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
            col()
                .key("ff-uncategorized-row")
                .w_full()
                .gap(4.0)
                .child(filter_switch_card(
                    "ff-allow-missing-category",
                    "Include uncategorized",
                    None,
                    s.draft.allow_missing_category,
                    k,
                    |st: &mut AppState| {
                        st.draft.allow_missing_category = !st.draft.allow_missing_category;
                        st.recompute_dry_run();
                    },
                ))
                .child(
                    text("Jobs without a matched category (such as 'Other' or legacy uncategorized posts) are excluded unless enabled.")
                        .key("ff-uncategorized-note")
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .w_full()
                        .wrap(),
                ),
        );
    }

    col()
        .key("ff-scope-body")
        .motion(Spring::NONE)
        .w_full()
        .gap(8.0)
        .child(
            el().key("ff-name-wrap")
                .w_full()
                .min_w(0.0)
                .child(field_input(
                    "ff-name",
                    "Profile name",
                    "Rust & Systems",
                    &s.draft.name,
                    k,
                    |st| &mut st.draft.name,
                )),
        )
        .child(
            col()
                .key("ff-marketplaces-section")
                .w_full()
                .gap(5.0)
                .child(filter_section_label("MARKETPLACES", true, k))
                .child(market_grid),
        )
        .child(
            col()
                .key("ff-project-type-section")
                .w_full()
                .gap(5.0)
                .child(filter_section_label("PROJECT TYPE", false, k))
                .child(project_type_seg)
                .child(
                    text("Fixed and Recurring match only Mostaql listings with a confirmed contract type.")
                        .key("ff-project-type-hint")
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .w_full()
                        .wrap(),
                ),
        )
        .child(categories_group)
}

fn build_step_keywords(s: &AppState, k: &Kit) -> El {
    let kw_mode_seg = filter_segmented(
        "ff-kw-mode",
        &["Any", "All"],
        &["ff-mode-any", "ff-mode-all"],
        match s.draft.include_mode {
            KeywordMode::Any => 0,
            KeywordMode::All => 1,
        },
        k,
        |st: &mut AppState, i| {
            st.draft.include_mode = if i == 0 {
                KeywordMode::Any
            } else {
                KeywordMode::All
            };
            st.recompute_dry_run();
        },
    );

    col()
        .key("ff-keywords-body")
        .motion(Spring::NONE)
        .w_full()
        .gap(14.0)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(10.0)
                .child(el().grow(1.0).min_w(0.0).child(field_input(
                    "ff-include",
                    "Include keywords",
                    "rust, إضافة, extension",
                    &s.draft.include_keywords,
                    k,
                    |st| &mut st.draft.include_keywords,
                )))
                .child(
                    el().w(112.0)
                        .child(Field::new().label("Match").control(kw_mode_seg).build(k)),
                ),
        )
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
        ))
}

fn build_step_limits(s: &AppState, k: &Kit) -> El {
    let total = s.dry_run.total_evaluated;
    let matched = s.dry_run.matched_count;
    let ratio = if total > 0 {
        (matched as f32 / total as f32).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let bar_color = if matched > 0 {
        success_color(k)
    } else {
        k.c.icon_faint
    };

    let mut summary_tags = Vec::<String>::new();
    if s.draft.platforms.is_empty() {
        summary_tags.push("All marketplaces".to_string());
    } else {
        let names = s
            .draft
            .platforms
            .iter()
            .map(|p| p.display_name())
            .collect::<Vec<_>>()
            .join(", ");
        summary_tags.push(names);
    }
    if s.draft.project_type_filter != ProjectTypeFilter::All {
        summary_tags.push(s.draft.project_type_filter.display_name().to_string());
    }
    if !s.draft.categories.is_empty() {
        summary_tags.push(format!("{} categories", s.draft.categories.len()));
    }
    summary_tags.push(match s.draft.include_mode {
        KeywordMode::Any => "Any keyword".to_string(),
        KeywordMode::All => "All keywords".to_string(),
    });
    if !s.draft.min_budget.text.trim().is_empty() {
        summary_tags.push(format!("≥ ${}", s.draft.min_budget.text.trim()));
    }
    if !s.draft.max_budget.text.trim().is_empty() {
        summary_tags.push(format!("≤ ${}", s.draft.max_budget.text.trim()));
    }
    if !s.draft.max_offers.text.trim().is_empty() {
        summary_tags.push(format!("≤ {} offers", s.draft.max_offers.text.trim()));
    }

    let tags_row = summary_tags
        .into_iter()
        .fold(row().w_full().min_w(0.0).gap(5.0).flex_wrap(), |r, tag| {
            r.child(Badge::new(tag).variant(BadgeVariant::Subtle).build(k))
        });

    let preview_card = col()
        .key("ff-preview-card")
        .w_full()
        .min_w(0.0)
        .padding(12.0)
        .gap(9.0)
        .radius(k.radius.md)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_muted)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .center_y()
                .child(el().grow(1.0).min_w(0.0).child(filter_section_label(
                    "LIVE MATCH PREVIEW",
                    false,
                    k,
                )))
                .child(
                    text(format!("{matched} / {total} jobs"))
                        .font(k.ty.ui_medium.mono())
                        .color(if matched > 0 {
                            success_color(k)
                        } else {
                            k.c.text_faint
                        })
                        .single_line(),
                ),
        )
        .child(meter_bar(ratio, bar_color, k))
        .child(tags_row);

    col()
        .key("ff-limits-body")
        .motion(Spring::NONE)
        .w_full()
        .gap(14.0)
        .child(
            el().w_full()
                .min_w(0.0)
                .grid_columns(&[
                    GridTrack::new(0.0, 1.0),
                    GridTrack::new(0.0, 1.0),
                    GridTrack::new(0.0, 1.0),
                ])
                .gap(10.0)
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
        .child(filter_switch_card(
            "ff-allow-missing-budget",
            "Allow missing budget",
            Some("Include listings without a stated budget"),
            s.draft.allow_missing_budget,
            k,
            |st: &mut AppState| {
                st.draft.allow_missing_budget = !st.draft.allow_missing_budget;
                st.recompute_dry_run();
            },
        ))
        .child(preview_card)
}

/// Builds the compact 3-step **New / Edit filter profile** wizard (`640px` wide) modeled after
/// T3 Code's setup wizard, reusing Radar's OpenCode tokens and shared `theme.rs` controls.
/// NO Delete button inside the form — Delete lives in the sidebar `⋯` menu.
pub fn build_dialog(s: &AppState, k: &Kit, win_w: f32, win_h: f32, layer: &mut Vec<El>) {
    if !s.filter_form_open {
        return;
    }

    let is_new = s.draft.id == 0;
    let step = s.filter_form_step.min(2);
    let title = if is_new {
        "New filter profile"
    } else {
        "Edit filter profile"
    };

    let fk = still_kit(k);
    let active_toggle = row()
        .gap(8.0)
        .center_y()
        .child(text("Active").font(fk.ty.small).color(fk.c.text_muted))
        .child(
            Switch::new(s.draft.enabled)
                .key("ff-enabled")
                .label("Active")
                .hide_label()
                .on_toggle(|st: &mut AppState| st.draft.enabled = !st.draft.enabled)
                .build(fk),
        );

    let header = col()
        .w_full()
        .px(18.0)
        .pt(12.0)
        .pb(10.0)
        .gap(9.0)
        .child(
            row()
                .w_full()
                .gap(10.0)
                .center_y()
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text(title)
                                .font(fk.ty.body_medium)
                                .color(fk.c.text_base)
                                .single_line(),
                        )
                        .child(
                            text("Match listings across your marketplaces in 3 quick steps.")
                                .font(fk.ty.small)
                                .color(fk.c.text_faint)
                                .single_line(),
                        ),
                )
                .child(active_toggle)
                .child(
                    IconButton::new(&ic::CLOSE)
                        .variant(IconButtonVariant::Ghost)
                        .control_size(ControlSize::Regular)
                        .label("Close filter profile")
                        .on_press(|st: &mut AppState| st.close_filter_form())
                        .build(fk)
                        .key("ff-close-btn"),
                ),
        )
        .child(stepper_bar(
            &WIZARD_STEPS,
            step,
            fk,
            |st: &mut AppState, i| st.set_filter_form_step(i),
        ));

    let step_body = match step {
        0 => build_step_scope(s, fk),
        1 => build_step_keywords(s, fk),
        _ => build_step_limits(s, fk),
    };

    let match_color = if s.dry_run.matched_count > 0 {
        success_color(fk)
    } else {
        fk.c.icon_faint
    };
    let mut footer = row()
        .w_full()
        .px(18.0)
        .py(11.0)
        .gap(8.0)
        .center_y()
        .fill(fk.c.layer_01)
        .motion(Spring::NONE)
        .child(
            row()
                .key("ff-match-indicator")
                .gap(7.0)
                .center_y()
                .child(status_dot(match_color, 6.0))
                .child(
                    text(format!(
                        "{}/{} local jobs match",
                        s.dry_run.matched_count, s.dry_run.total_evaluated
                    ))
                    .font(fk.ty.caption().mono())
                    .color(if s.dry_run.matched_count > 0 {
                        match_color
                    } else {
                        fk.c.text_faint
                    }),
                ),
        )
        .child(spacer());

    if step == 0 {
        footer = footer.child(
            Button::new("Cancel")
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Regular)
                .on_press(|st: &mut AppState| st.close_filter_form())
                .build(fk)
                .key("ff-cancel-btn"),
        );
    } else {
        footer = footer.child(
            Button::new("Back")
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Regular)
                .on_press(move |st: &mut AppState| st.set_filter_form_step(step - 1))
                .build(fk)
                .key("ff-back-btn"),
        );
    }

    if !is_new && step < 2 {
        footer = footer.child(
            Button::new("Save profile")
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Regular)
                .on_press(|st: &mut AppState| st.save_draft_profile())
                .build(fk)
                .key("ff-save-btn"),
        );
    }

    if step < 2 {
        footer = footer.child(
            Button::new("Next")
                .variant(ButtonVariant::Contrast)
                .control_size(ControlSize::Regular)
                .on_press(move |st: &mut AppState| st.set_filter_form_step(step + 1))
                .build(fk)
                .key("ff-next-btn"),
        );
    } else {
        footer = footer.child(
            Button::new("Save profile")
                .variant(ButtonVariant::Contrast)
                .control_size(ControlSize::Regular)
                .on_press(|st: &mut AppState| st.save_draft_profile())
                .build(fk)
                .key("ff-save-btn"),
        );
    }

    let modal_w = 640.0_f32.min((win_w - 48.0).max(0.0));
    let modal_h = (win_h - 48.0).clamp(360.0, 588.0);
    let shell = col()
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .child(header)
        .child(Divider::horizontal().build(fk))
        .child(
            col()
                .key("ff-body-scroll")
                .motion(Spring::NONE)
                .w_full()
                .grow(1.0)
                .min_w(0.0)
                .min_h(0.0)
                .scroll(rune::ScrollSpec {
                    stick_bottom: false,
                })
                .child(
                    el().w_full()
                        .min_w(0.0)
                        .px(18.0)
                        .py(10.0)
                        .motion(Spring::NONE)
                        .child(step_body),
                )
                .scroll_bar(fk),
        )
        .child(Divider::horizontal().build(fk))
        .child(footer);

    Dialog::new("filter-form", title)
        .open(true)
        .width(modal_w)
        .height(modal_h)
        .header(false)
        .on_close(|st: &mut AppState| st.close_filter_form())
        .child(shell)
        .build(k, layer);
}

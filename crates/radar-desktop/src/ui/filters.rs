use crate::ui::state::{AppState, ProfileDraft};
use crate::ui::theme::{PAGE_TITLE, SECTION_TITLE, platform_tile, status_dot};
use radar_core::{FilterProfile, KeywordMode, Platform};
use rune::{Color, Direction, El, TextEdit, Tx, col, el, icon, row, spacer, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Callout, Checkbox, ControlSize, Divider, Field,
    Kit, SegmentedControl, Switch, TextInput,
};
use rune_theme_opencode::icons as ic;

fn field_input(
    key: &'static str,
    label: &'static str,
    prefix: Option<&'static str>,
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
        .on_edit(accessor);
    let mut f = Field::new().label(label).control(input.build(k).key(key));
    if let Some(p) = prefix {
        f = f.prefix(p);
    }
    f.build(k)
}

pub fn view(s: &AppState, k: &Kit, hair: f32, compact: bool) -> El {
    let left_w = if compact { 196.0 } else { 228.0 };
    let preview_w = if compact { 216.0 } else { 276.0 };

    // Left sidebar: saved profiles
    let profiles_list = s.profiles.iter().fold(col().w_full().gap(2.0), |c, prof| {
        let pid = prof.id;
        let selected = s.selected_profile_id == Some(pid);
        let prof_clone = prof.clone();
        c.child(
            col()
                .key(format!("profile-row-{pid}"))
                .role("button")
                .label(prof.name.clone())
                .focusable(true)
                .w_full()
                .min_w(0.0)
                .px(10.0)
                .py(8.0)
                .gap(3.0)
                .radius(k.radius.md)
                .fill(if selected {
                    k.c.layer_02
                } else {
                    Color::TRANSPARENT
                })
                .hover(if selected {
                    Color::TRANSPARENT
                } else {
                    k.c.hover
                })
                .on_press(move |st: &mut AppState| {
                    st.selected_profile_id = Some(pid);
                    st.draft = ProfileDraft::from_profile(&prof_clone);
                    st.recompute_dry_run();
                })
                .child(
                    text(prof.name.clone())
                        .font(k.ty.ui_medium)
                        .color(k.c.text_base)
                        .single_line(),
                )
                .child(
                    row()
                        .center_y()
                        .gap(6.0)
                        .child(status_dot(
                            if prof.enabled {
                                k.c.success.icon
                            } else {
                                k.c.icon_faint
                            },
                            6.0,
                        ))
                        .child(
                            text(format!(
                                "{} · {} keywords",
                                if prof.enabled { "Active" } else { "Off" },
                                prof.include_keywords.len()
                            ))
                            .font(k.ty.small)
                            .color(k.c.text_muted),
                        ),
                ),
        )
    });

    let left_col = col()
        .w(left_w)
        .h_full()
        .min_w(0.0)
        .px(12.0)
        .py(16.0)
        .gap(10.0)
        .child(
            row()
                .w_full()
                .center_y()
                .gap(8.0)
                .child(text("Profiles").font(SECTION_TITLE).color(k.c.text_base))
                .child(spacer())
                .child(
                    Button::new("New")
                        .icon(&ic::PLUS)
                        .variant(ButtonVariant::Neutral)
                        .control_size(ControlSize::Small)
                        .on_press(|st: &mut AppState| {
                            st.selected_profile_id = None;
                            st.draft = ProfileDraft::from_profile(&FilterProfile::default());
                            st.recompute_dry_run();
                        })
                        .build(k)
                        .key("new-profile-btn"),
                ),
        )
        .child(
            text("Active profiles combine with logical OR.")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .w_full()
                .wrap(),
        )
        .child(profiles_list);

    // Middle column: Editor
    let platform_toggles =
        Platform::ALL
            .into_iter()
            .fold(row().w_full().gap(6.0).flex_wrap(), |r, plat| {
                let active = s.draft.platforms.contains(&plat);
                let key = match plat {
                    Platform::Mostaql => "fp-mostaql",
                    Platform::Khamsat => "fp-khamsat",
                    Platform::Nafezly => "fp-nafezly",
                    Platform::Kafiil => "fp-kafiil",
                };
                let mut btn = Button::new(plat.display_name())
                    .leading(platform_tile(plat, 14.0, k))
                    .variant(if active {
                        ButtonVariant::Neutral
                    } else {
                        ButtonVariant::GhostMuted
                    })
                    .control_size(ControlSize::Regular)
                    .pressed(active)
                    .on_press(move |st: &mut AppState| {
                        if let Some(pos) = st.draft.platforms.iter().position(|x| *x == plat) {
                            st.draft.platforms.remove(pos);
                        } else {
                            st.draft.platforms.push(plat);
                        }
                        st.recompute_dry_run();
                    });
                if active {
                    btn = btn.trailing(icon(&ic::CHECK_SMALL, 13.0).color(k.c.success.icon));
                }
                r.child(btn.build(k).key(key))
            });

    let mode_segmented = SegmentedControl::new(
        &["Match ANY", "Match ALL"],
        Some(match s.draft.include_mode {
            KeywordMode::Any => 0,
            KeywordMode::All => 1,
        }),
    )
    .label("Include Mode")
    .segment_key(0, "fp-mode-any")
    .segment_key(1, "fp-mode-all")
    .fit()
    .on_pick(|st: &mut AppState, i: usize, _: &mut Tx| {
        st.draft.include_mode = if i == 0 {
            KeywordMode::Any
        } else {
            KeywordMode::All
        };
        st.recompute_dry_run();
    })
    .build(k);

    let editor = col()
        .key("filter-editor")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .px(if compact { 16.0 } else { 24.0 })
        .py(18.0)
        .gap(12.0)
        .child(
            row()
                .w_full()
                .center_y()
                .gap(10.0)
                .child(text("Edit Profile").font(PAGE_TITLE).color(k.c.text_base))
                .child(spacer())
                .child(
                    Switch::new(s.draft.enabled)
                        .label(if s.draft.enabled {
                            "Enabled"
                        } else {
                            "Disabled"
                        })
                        .on_toggle(|st: &mut AppState| st.draft.enabled = !st.draft.enabled)
                        .build(k)
                        .key("fp-enabled"),
                ),
        )
        .child(field_input(
            "fp-name",
            "Profile Name",
            None,
            "e.g. Rust & Systems",
            &s.draft.name,
            k,
            |st| &mut st.draft.name,
        ))
        .child(
            col()
                .w_full()
                .gap(6.0)
                .child(text("Platforms").font(k.ty.ui_medium).color(k.c.text_base))
                .child(platform_toggles),
        )
        .child(field_input(
            "fp-include",
            "Include Keywords",
            Some("Comma-separated · Arabic and English normalized"),
            "rust, اضافه, extension",
            &s.draft.include_keywords,
            k,
            |st| &mut st.draft.include_keywords,
        ))
        .child(
            row()
                .w_full()
                .center_y()
                .gap(10.0)
                .child(
                    text("Include Mode")
                        .font(k.ty.ui_medium)
                        .color(k.c.text_muted),
                )
                .child(mode_segmented),
        )
        .child(
            row()
                .w_full()
                .gap(12.0)
                .child(col().grow(1.0).min_w(0.0).child(field_input(
                    "fp-exclude",
                    "Exclude Keywords",
                    None,
                    "wordpress, unpaid",
                    &s.draft.exclude_keywords,
                    k,
                    |st| &mut st.draft.exclude_keywords,
                )))
                .child(col().grow(1.0).min_w(0.0).child(field_input(
                    "fp-tags",
                    "Category / Skill Tags",
                    None,
                    "Rust, TypeScript",
                    &s.draft.tags,
                    k,
                    |st| &mut st.draft.tags,
                ))),
        )
        .child(
            row()
                .w_full()
                .gap(12.0)
                .child(col().grow(1.0).min_w(0.0).child(field_input(
                    "fp-min-budget",
                    "Min Budget (USD)",
                    None,
                    "Any",
                    &s.draft.min_budget,
                    k,
                    |st| &mut st.draft.min_budget,
                )))
                .child(col().grow(1.0).min_w(0.0).child(field_input(
                    "fp-max-budget",
                    "Max Budget (USD)",
                    None,
                    "Any",
                    &s.draft.max_budget,
                    k,
                    |st| &mut st.draft.max_budget,
                )))
                .child(col().grow(1.0).min_w(0.0).child(field_input(
                    "fp-max-offers",
                    "Max Offers",
                    None,
                    "Any",
                    &s.draft.max_offers,
                    k,
                    |st| &mut st.draft.max_offers,
                ))),
        )
        .child(
            Checkbox::new(s.draft.allow_missing_budget)
                .label("Allow missing budget")
                .description("Recommended for Khamsat community requests")
                .wrap()
                .on_toggle(|st: &mut AppState| {
                    st.draft.allow_missing_budget = !st.draft.allow_missing_budget;
                    st.recompute_dry_run();
                })
                .build(k)
                .key("fp-allow-missing-budget"),
        )
        .child(spacer())
        .child(Divider::horizontal().build(k))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    Button::new("Dry-Run Preview")
                        .icon(&ic::FLASK)
                        .variant(ButtonVariant::Neutral)
                        .on_press(|st: &mut AppState| {
                            st.recompute_dry_run();
                            st.status_message = format!(
                                "Dry-run matched {}/{} stored jobs",
                                st.dry_run.matched_count, st.dry_run.total_evaluated
                            );
                        })
                        .build(k)
                        .key("fp-dry-run-btn"),
                )
                .child(
                    Button::new("Save Profile")
                        .icon(&ic::CHECK)
                        .variant(ButtonVariant::Contrast)
                        .on_press(|st: &mut AppState| st.save_draft_profile())
                        .build(k)
                        .key("fp-save-btn"),
                )
                .child(spacer())
                .child(
                    Button::new("Delete")
                        .icon(&ic::TRASH)
                        .variant(ButtonVariant::Danger)
                        .on_press(|st: &mut AppState| st.delete_selected_profile())
                        .build(k)
                        .key("fp-delete-btn"),
                ),
        );

    // Right column: Live Dry-Run Preview
    let preview_body = if s.dry_run.samples.is_empty() {
        Callout::neutral()
            .title("No local matches")
            .description("No stored jobs satisfy this draft profile.")
            .build(k)
    } else {
        let mut inner = col().w_full().min_w(0.0);
        let total = s.dry_run.samples.len();
        for (idx, job) in s.dry_run.samples.iter().enumerate() {
            inner = inner.child(
                col()
                    .w_full()
                    .min_w(0.0)
                    .py(10.0)
                    .gap(4.0)
                    .child(
                        row()
                            .center_y()
                            .gap(6.0)
                            .child(platform_tile(job.platform, 15.0, k))
                            .child(
                                text(job.platform.display_name())
                                    .font(k.ty.small_medium)
                                    .color(k.c.text_muted),
                            ),
                    )
                    .child(
                        text(job.title.clone())
                            .font(k.ty.ui_compact)
                            .color(k.c.text_base)
                            .w_full()
                            .wrap()
                            .max_lines(2)
                            .dir(Direction::Auto),
                    ),
            );
            if idx + 1 < total {
                inner = inner.child(el().h(hair).w_full().fill(k.c.border_base).a11y_hidden());
            }
        }
        col()
            .w_full()
            .min_w(0.0)
            .px(12.0)
            .py(2.0)
            .radius(k.radius.lg)
            .fill(k.c.layer_01)
            .border(0.5, k.c.border_muted)
            .child(inner)
    };

    let preview_col = col()
        .key("filter-preview")
        .w(preview_w)
        .h_full()
        .min_w(0.0)
        .px(16.0)
        .py(18.0)
        .gap(12.0)
        .child(
            row()
                .w_full()
                .center_y()
                .gap(8.0)
                .child(
                    text("Dry-Run Preview")
                        .font(SECTION_TITLE)
                        .color(k.c.text_base),
                )
                .child(spacer())
                .child(
                    Badge::new(format!(
                        "{}/{}",
                        s.dry_run.matched_count, s.dry_run.total_evaluated
                    ))
                    .variant(if s.dry_run.matched_count > 0 {
                        BadgeVariant::Success
                    } else {
                        BadgeVariant::Neutral
                    })
                    .mono()
                    .build(k),
                ),
        )
        .child(preview_body);

    row()
        .key("view-filters")
        .w_full()
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .child(left_col)
        .child(Divider::vertical().build(k))
        .child(editor)
        .child(Divider::vertical().build(k))
        .child(preview_col)
}

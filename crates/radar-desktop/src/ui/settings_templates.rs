use crate::ui::settings::{group_card, section_header, setting_row};
use crate::ui::state::AppState;
use crate::ui::theme::danger_color;
use crate::ui::unsaved::{DirtyEditor, PendingAction, UnsavedEditorKind};
use chrono::Utc;
use radar_core::{
    DEFAULT_TEMPLATE_MAX_CHARS, DefaultTemplate, EXTRA_DAYS_MAX, PRICE_POSITION_PCT_MAX, Platform,
    ProjectType, QuickApplyFormLimits, QuickApplyPricingConfig, ScrapedJob,
    compute_quick_apply_prefill_numbers, normalize_template_category,
};
use rune::{Direction, El, TextEdit, col, row, spacer, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Callout, ControlSize, Dialog, Field, IconButton,
    IconButtonVariant, Kit, Switch, TextArea, TextInput,
};
use rune_theme_opencode::icons as ic;

/// Normalized snapshot of a static Quick Apply `DefaultTemplate` editor for `#35` dirty tracking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefaultTemplateSnapshot {
    pub name: String,
    pub category: String,
    pub body: String,
    pub is_default: bool,
}

/// Normalized snapshot of Quick Apply pricing/delivery settings for `#35` dirty tracking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickApplyPricingSnapshot {
    pub price_position_pct: String,
    pub extra_days: String,
}

impl QuickApplyPricingSnapshot {
    pub fn from_config(cfg: QuickApplyPricingConfig) -> Self {
        let c = cfg.clamped();
        Self {
            price_position_pct: c.price_position_pct.to_string(),
            extra_days: c.extra_days.to_string(),
        }
    }
}

/// Focused modal editor state for creating or editing a static `DefaultTemplate` (`#19`).
pub struct DefaultTemplateEditorState {
    pub id: Option<i64>,
    pub name: TextEdit,
    pub category: TextEdit,
    pub body: TextEdit,
    pub is_default: bool,
    pub error: Option<String>,
    pub dirty: DirtyEditor<DefaultTemplateSnapshot>,
}

impl DefaultTemplateEditorState {
    pub fn normalized_snapshot(&self) -> DefaultTemplateSnapshot {
        DefaultTemplateSnapshot {
            name: self.name.text.trim().to_string(),
            category: self.category.text.trim().to_string(),
            body: self.body.text.trim().to_string(),
            is_default: self.is_default,
        }
    }

    pub fn is_dirty(&self) -> bool {
        self.normalized_snapshot() != *self.dirty.saved()
    }

    pub fn discard_to_snapshot(&mut self) {
        let saved = self.dirty.saved().clone();
        self.name = TextEdit::new(&saved.name);
        self.category = TextEdit::new(&saved.category);
        self.body = TextEdit::new(&saved.body);
        self.is_default = saved.is_default;
        self.error = None;
        self.dirty.discard();
    }
}

/// Settings -> Templates pane (`#19`, ADR 0001 C3/C9).
/// Reuses `settings::{group_card, setting_row, section_header}` for OpenCode Rune parity.
pub fn pane(s: &AppState, k: &Kit) -> El {
    let info_notice = Callout::info()
        .title("Static Quick Apply templates")
        .description("Plain-text proposals reused directly by Quick Apply (max 16,000 characters; no {placeholder} interpolation). Category matches fall back to your single global default.")
        .build(k)
        .key("settings-templates-notice");

    let rows: Vec<El> = if s.default_templates.is_empty() {
        vec![setting_row(
            "No saved templates yet",
            Some(
                "Create your first static template — it will be set as your global default automatically.",
            ),
            Button::new("New template")
                .icon(&ic::PLUS)
                .variant(ButtonVariant::Contrast)
                .control_size(ControlSize::Small)
                .on_press(|st: &mut AppState| st.open_new_default_template_editor())
                .build(k)
                .key("default-tpl-empty-new-btn"),
            k,
        )]
    } else {
        s.default_templates
            .iter()
            .map(|tpl| {
                let tid = tpl.id;
                let preview = tpl
                    .body
                    .lines()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or("")
                    .trim();
                let mut trailing = row().gap(6.0).center_y();
                if let Some(cat) = tpl.category.as_deref().filter(|c| !c.trim().is_empty()) {
                    let badge_label = tpl
                        .normalized_category
                        .as_deref()
                        .and_then(|n| n.parse::<radar_core::JobCategory>().ok())
                        .map(|c| c.display_name())
                        .unwrap_or(cat);
                    trailing = trailing.child(
                        Badge::new(badge_label)
                            .variant(BadgeVariant::Subtle)
                            .build(k)
                            .key(format!("default-tpl-cat-{tid}")),
                    );
                }
                if tpl.is_default {
                    trailing = trailing.child(
                        Badge::new("Default")
                            .variant(BadgeVariant::Success)
                            .build(k)
                            .key(format!("default-tpl-default-badge-{tid}")),
                    );
                } else {
                    trailing = trailing.child(
                        Button::new("Set default")
                            .variant(ButtonVariant::Ghost)
                            .control_size(ControlSize::Small)
                            .on_press(move |st: &mut AppState| st.set_default_template_now(tid))
                            .build(k)
                            .key(format!("default-tpl-set-default-{tid}")),
                    );
                }
                trailing = trailing
                    .child(
                        Button::new("Edit")
                            .variant(ButtonVariant::Neutral)
                            .control_size(ControlSize::Small)
                            .on_press(move |st: &mut AppState| {
                                st.open_edit_default_template_editor(tid)
                            })
                            .build(k)
                            .key(format!("default-tpl-edit-{tid}")),
                    )
                    .child(
                        IconButton::new(&ic::TRASH)
                            .variant(IconButtonVariant::GhostDanger)
                            .control_size(ControlSize::Small)
                            .label("Delete template")
                            .on_press(move |st: &mut AppState| {
                                st.request_delete_default_template(tid)
                            })
                            .build(k)
                            .key(format!("default-tpl-delete-{tid}")),
                    );

                let desc = col()
                    .gap(2.0)
                    .grow(1.0)
                    .min_w(0.0)
                    .child(
                        text(tpl.name.clone())
                            .font(k.ty.ui_medium)
                            .color(k.c.text_base)
                            .w_full()
                            .wrap()
                            .dir(Direction::Auto),
                    )
                    .child(
                        text(preview.to_string())
                            .font(k.ty.small)
                            .color(k.c.text_faint)
                            .w_full()
                            .wrap()
                            .dir(Direction::Auto),
                    );
                row()
                    .key(format!("default-tpl-row-{tid}"))
                    .w_full()
                    .min_w(0.0)
                    .px(16.0)
                    .py(14.0)
                    .gap(16.0)
                    .center_y()
                    .child(desc)
                    .child(trailing)
            })
            .collect()
    };

    let pricing_dirty = s.is_quick_apply_settings_dirty();
    let live_example = format_pricing_example(
        &s.quick_apply_price_pct_input.text,
        &s.quick_apply_extra_days_input.text,
    );
    let mut pricing_trailing = row().gap(6.0).center_y();
    if pricing_dirty {
        pricing_trailing = pricing_trailing.child(
            Badge::new("Unsaved")
                .variant(BadgeVariant::Warning)
                .build(k)
                .key("qa-settings-unsaved-badge"),
        );
    }
    pricing_trailing = pricing_trailing
        .child(
            Button::new("Reset")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .disabled(!pricing_dirty)
                .on_press(|st: &mut AppState| st.discard_quick_apply_settings())
                .build(k)
                .key("qa-settings-reset-btn"),
        )
        .child(
            Button::new("Save")
                .variant(ButtonVariant::Contrast)
                .control_size(ControlSize::Small)
                .disabled(!pricing_dirty)
                .on_press(|st: &mut AppState| st.save_quick_apply_settings())
                .build(k)
                .key("qa-settings-save-btn"),
        );

    let pricing_card = group_card(
        k,
        vec![
            setting_row(
                "Price position (%)",
                Some(
                    "Where the prefilled USD bid lands between minimum and maximum budget (0–100%).",
                ),
                row()
                    .gap(6.0)
                    .center_y()
                    .child(
                        TextInput::new(&s.quick_apply_price_pct_input)
                            .label("Price position percent")
                            .placeholder("0")
                            .width(Some(72.0))
                            .on_edit(|st: &mut AppState| &mut st.quick_apply_price_pct_input)
                            .build(k)
                            .key("qa-price-pct-input"),
                    )
                    .child(
                        text("%")
                            .font(k.ty.small.mono())
                            .color(k.c.text_faint)
                            .w(28.0),
                    ),
                k,
            ),
            setting_row(
                "Extra delivery days",
                Some("Buffer days added to parsed project duration on non-recurring jobs (0–90)."),
                row()
                    .gap(6.0)
                    .center_y()
                    .child(
                        TextInput::new(&s.quick_apply_extra_days_input)
                            .label("Extra delivery days")
                            .placeholder("0")
                            .width(Some(72.0))
                            .on_edit(|st: &mut AppState| &mut st.quick_apply_extra_days_input)
                            .build(k)
                            .key("qa-extra-days-input"),
                    )
                    .child(text("days").font(k.ty.small).color(k.c.text_faint).w(28.0)),
                k,
            ),
            setting_row("Example prefill", Some(&live_example), pricing_trailing, k),
        ],
    );

    let mut pricing_section = col()
        .w_full()
        .gap(8.0)
        .child(section_header("Pricing & delivery defaults", None, k))
        .child(pricing_card);
    if let Some(ref err) = s.quick_apply_settings_error {
        pricing_section = pricing_section.child(
            Callout::danger()
                .role("alert")
                .title(err.clone())
                .build(k)
                .key("qa-settings-error"),
        );
    }

    let personas_card = group_card(
        k,
        vec![setting_row(
            "Freelancer personas",
            Some("Named freelancer personas will appear in this tab."),
            Badge::new("Planned").variant(BadgeVariant::Subtle).build(k),
            k,
        )],
    );

    col()
        .w_full()
        .gap(18.0)
        .child(info_notice)
        .child(
            col()
                .w_full()
                .gap(8.0)
                .child(section_header(
                    "Quick Apply templates",
                    Some(
                        Button::new("New template")
                            .icon(&ic::PLUS)
                            .variant(ButtonVariant::Neutral)
                            .control_size(ControlSize::Small)
                            .on_press(|st: &mut AppState| st.open_new_default_template_editor())
                            .build(k)
                            .key("new-default-tpl-open-btn"),
                    ),
                    k,
                ))
                .child(group_card(k, rows)),
        )
        .child(pricing_section)
        .child(
            col()
                .w_full()
                .gap(8.0)
                .child(section_header("Planned defaults", None, k))
                .child(personas_card),
        )
}

fn parse_clamped_pricing_inputs(
    pct_raw: &str,
    days_raw: &str,
) -> Result<QuickApplyPricingConfig, String> {
    let pct_str = pct_raw.trim();
    let pct_i64 = pct_str
        .parse::<i64>()
        .map_err(|_| "Price position (%) must be a whole number between 0 and 100.".to_string())?;
    let days_str = days_raw.trim();
    let days_i64 = days_str
        .parse::<i64>()
        .map_err(|_| "Extra delivery days must be a whole number between 0 and 90.".to_string())?;
    Ok(QuickApplyPricingConfig {
        price_position_pct: pct_i64.clamp(0, i64::from(PRICE_POSITION_PCT_MAX)) as u8,
        extra_days: days_i64.clamp(0, i64::from(EXTRA_DAYS_MAX)) as u16,
    })
}

fn format_pricing_example(pct_raw: &str, days_raw: &str) -> String {
    let Ok(cfg) = parse_clamped_pricing_inputs(pct_raw, days_raw) else {
        return "Enter whole numbers to preview the computed bid and delivery days.".to_string();
    };
    let sample = ScrapedJob {
        platform: Platform::Mostaql,
        external_id: "example".into(),
        title: "Example".into(),
        description: String::new(),
        url: "https://mostaql.com/project/example".into(),
        budget_min: Some(100.0),
        budget_max: Some(200.0),
        currency: Some("USD".into()),
        budget_raw: Some("$100 - $200".into()),
        category: None,
        skills: Vec::new(),
        offers_count: None,
        project_type: Some(ProjectType::Fixed),
        renew_every: None,
        renew_raw: None,
        duration_raw: Some("7 days".into()),
        duration_days: Some(7),
        project_status: None,
        client_metrics_json: None,
        posted_at: None,
        posted_raw: None,
        scraped_at: Utc::now(),
    };
    let nums = compute_quick_apply_prefill_numbers(&sample, cfg, QuickApplyFormLimits::default());
    let bid_str = nums
        .bid_usd
        .map(|b| format!("${b}"))
        .unwrap_or_else(|| "blank".to_string());
    let days_str = nums
        .delivery_days
        .map(|d| format!("{d} days"))
        .unwrap_or_else(|| "blank".to_string());
    format!(
        "$100–$200 at {}% → {bid_str} · 7 days + {} extra → {days_str}",
        cfg.price_position_pct, cfg.extra_days
    )
}

/// Focused modal editor dialog for static `DefaultTemplate` CRUD (`#19`, guarded by `#35`).
pub fn build_editor_dialog(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    let Some(ref ed) = s.default_tpl_editor else {
        return;
    };
    let title = if ed.id.is_some() {
        "Edit Quick Apply Template"
    } else {
        "New Quick Apply Template"
    };
    let (char_count, over_limit) = AppState::template_char_limit_hint(&ed.body.text);
    let cat_match_hint = AppState::normalize_category_preview(&ed.category.text);

    let mut body = col().w_full().gap(12.0).child(
        row()
            .w_full()
            .gap(10.0)
            .child(
                col().grow(1.0).min_w(0.0).child(
                    Field::new()
                        .label("Name")
                        .control(
                            TextInput::new(&ed.name)
                                .label("Template name")
                                .placeholder("e.g. Arabic Rust Proposal")
                                .width(None)
                                .on_edit(|st: &mut AppState| {
                                    &mut st
                                        .default_tpl_editor
                                        .as_mut()
                                        .expect("default template editor open")
                                        .name
                                })
                                .build(k)
                                .key("default-tpl-editor-name")
                                .dir(Direction::Auto),
                        )
                        .build(k),
                ),
            )
            .child(
                col().w(230.0).child(
                    Field::new()
                        .label("Category (optional)")
                        .control(
                            TextInput::new(&ed.category)
                                .label("Template category")
                                .placeholder("e.g. برمجة وتطوير or Programming")
                                .width(None)
                                .on_edit(|st: &mut AppState| {
                                    &mut st
                                        .default_tpl_editor
                                        .as_mut()
                                        .expect("default template editor open")
                                        .category
                                })
                                .build(k)
                                .key("default-tpl-editor-category")
                                .dir(Direction::Auto),
                        )
                        .build(k),
                ),
            ),
    );

    if let Some(hint) = cat_match_hint {
        body = body.child(
            text(format!("Category match key: {hint}"))
                .font(k.ty.small)
                .color(k.c.text_faint)
                .dir(Direction::Auto),
        );
    }

    body = body
        .child(
            Field::new()
                .label("Proposal text (static plain text)")
                .control(
                    TextArea::new(&ed.body)
                        .label("Quick Apply template text")
                        .placeholder("Write your static Arabic or English proposal text...")
                        .width(None)
                        .rows(9)
                        .max_height(280.0)
                        .on_edit(|st: &mut AppState| {
                            &mut st
                                .default_tpl_editor
                                .as_mut()
                                .expect("default template editor open")
                                .body
                        })
                        .build(k)
                        .key("default-tpl-editor-body")
                        .dir(Direction::Auto),
                )
                .build(k),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    Switch::new(ed.is_default)
                        .key("default-tpl-editor-default")
                        .label("Set as global default")
                        .hide_label()
                        .on_toggle(|st: &mut AppState| {
                            if let Some(e) = st.default_tpl_editor.as_mut() {
                                e.is_default = !e.is_default;
                            }
                        })
                        .build(k),
                )
                .child(
                    text("Use as global default when no category matches")
                        .font(k.ty.small)
                        .color(k.c.text_muted),
                )
                .child(spacer())
                .child(
                    text(format!("{char_count} / {DEFAULT_TEMPLATE_MAX_CHARS}"))
                        .font(k.ty.small.mono())
                        .color(if over_limit {
                            danger_color(k)
                        } else {
                            k.c.text_faint
                        })
                        .key("default-tpl-editor-count"),
                ),
        );

    if let Some(ref err) = ed.error {
        body = body.child(
            Callout::danger()
                .role("alert")
                .title(err.clone())
                .build(k)
                .key("default-tpl-editor-error"),
        );
    }

    let footer = row()
        .w_full()
        .gap(8.0)
        .child(spacer())
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Neutral)
                .on_press(|st: &mut AppState| st.request_close_default_template_editor())
                .build(k)
                .key("default-tpl-editor-cancel"),
        )
        .child(
            Button::new("Save template")
                .variant(ButtonVariant::Contrast)
                .on_press(|st: &mut AppState| st.save_default_template_editor())
                .build(k)
                .key("default-tpl-editor-save"),
        );

    Dialog::new("default-template-editor", title)
        .open(true)
        .width(680.0)
        .fit()
        .body_padded(true)
        .on_close(|st: &mut AppState| st.request_close_default_template_editor())
        .child(body)
        .footer(footer)
        .build(k, layer);
}

/// Warning confirmation dialog before deleting the current global default template (`#19`).
pub fn build_delete_default_dialog(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    let Some((_, ref name)) = s.confirm_delete_default_template else {
        return;
    };
    let body = col()
        .w_full()
        .gap(8.0)
        .child(
            text(format!(
                "\"{name}\" is currently your global default template. Deleting it leaves no default selected — Quick Apply will not auto-promote another template."
            ))
            .font(k.ty.ui)
            .color(k.c.text_muted)
            .w_full()
            .wrap()
            .dir(Direction::Auto),
        )
        .child(
            text("Existing draft history is preserved.")
                .font(k.ty.small)
                .color(k.c.text_faint),
        );

    let footer = row()
        .w_full()
        .gap(8.0)
        .child(spacer())
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Contrast)
                .on_press(|st: &mut AppState| st.confirm_delete_default_template = None)
                .build(k)
                .key("confirm-delete-default-tpl-cancel"),
        )
        .child(
            Button::new("Delete default")
                .icon(&ic::TRASH)
                .variant(ButtonVariant::Danger)
                .on_press(|st: &mut AppState| st.confirm_delete_default_template_now())
                .build(k)
                .key("confirm-delete-default-tpl-ok"),
        );

    Dialog::alert(
        "confirm-delete-default-template",
        format!("Delete default \"{name}\"?"),
    )
    .open(true)
    .width(440.0)
    .fit()
    .body_padded(true)
    .on_close(|st: &mut AppState| st.confirm_delete_default_template = None)
    .child(body)
    .footer(footer)
    .build(k, layer);
}

impl AppState {
    pub fn open_new_default_template_editor(&mut self) {
        if self
            .default_tpl_editor
            .as_ref()
            .is_some_and(DefaultTemplateEditorState::is_dirty)
        {
            self.open_unsaved_dialog(
                UnsavedEditorKind::DefaultTemplate,
                PendingAction::SwitchItem {
                    id: "new".to_string(),
                },
            );
            return;
        }
        self.open_new_default_template_editor_force();
    }

    pub(crate) fn open_new_default_template_editor_force(&mut self) {
        let auto_default = self.default_templates.is_empty();
        let snap = DefaultTemplateSnapshot {
            name: String::new(),
            category: String::new(),
            body: String::new(),
            is_default: auto_default,
        };
        self.default_tpl_editor = Some(DefaultTemplateEditorState {
            id: None,
            name: TextEdit::new(""),
            category: TextEdit::new(""),
            body: TextEdit::new(""),
            is_default: auto_default,
            error: None,
            dirty: DirtyEditor::new(snap),
        });
    }

    pub fn open_edit_default_template_editor(&mut self, id: i64) {
        if self
            .default_tpl_editor
            .as_ref()
            .is_some_and(|e| e.id != Some(id) && e.is_dirty())
        {
            self.open_unsaved_dialog(
                UnsavedEditorKind::DefaultTemplate,
                PendingAction::SwitchItem { id: id.to_string() },
            );
            return;
        }
        self.open_edit_default_template_editor_force(id);
    }

    pub(crate) fn open_edit_default_template_editor_force(&mut self, id: i64) {
        let Some(tpl) = self.default_templates.iter().find(|t| t.id == id).cloned() else {
            return;
        };
        let cat = tpl.category.unwrap_or_default();
        let snap = DefaultTemplateSnapshot {
            name: tpl.name.clone(),
            category: cat.clone(),
            body: tpl.body.clone(),
            is_default: tpl.is_default,
        };
        self.default_tpl_editor = Some(DefaultTemplateEditorState {
            id: Some(tpl.id),
            name: TextEdit::new(&tpl.name),
            category: TextEdit::new(&cat),
            body: TextEdit::new(&tpl.body),
            is_default: tpl.is_default,
            error: None,
            dirty: DirtyEditor::new(snap),
        });
    }

    pub fn request_close_default_template_editor(&mut self) {
        if self
            .default_tpl_editor
            .as_ref()
            .is_some_and(DefaultTemplateEditorState::is_dirty)
        {
            self.open_unsaved_dialog(
                UnsavedEditorKind::DefaultTemplate,
                PendingAction::CloseModal,
            );
            return;
        }
        self.default_tpl_editor = None;
    }

    pub fn is_default_template_dirty(&self) -> bool {
        self.default_tpl_editor
            .as_ref()
            .is_some_and(DefaultTemplateEditorState::is_dirty)
    }

    pub(crate) fn try_save_default_template_editor(&mut self) -> Result<(), String> {
        let Some(ed) = self.default_tpl_editor.as_ref() else {
            return Ok(());
        };
        let (clean_name, clean_body) =
            radar_core::validate_default_template(&ed.name.text, &ed.body.text)?;
        let clean_cat = {
            let trimmed = ed.category.text.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        };
        let edit_id = ed.id;
        let want_default = ed.is_default;

        if let Some(engine) = &self.engine {
            if let Some(id) = edit_id {
                engine
                    .store
                    .update_default_template(
                        id,
                        &clean_name,
                        clean_cat.as_deref(),
                        &clean_body,
                        want_default,
                    )
                    .map_err(|e| e.to_string())?;
            } else {
                engine
                    .store
                    .create_default_template(
                        &clean_name,
                        clean_cat.as_deref(),
                        &clean_body,
                        want_default,
                    )
                    .map_err(|e| e.to_string())?;
            }
            if let Ok(list) = engine.store.list_default_templates() {
                self.default_templates = list;
            }
        } else {
            let norm = normalize_template_category(clean_cat.as_deref());
            if let Some(ref n) = norm
                && self.default_templates.iter().any(|t| {
                    Some(t.id) != edit_id && t.normalized_category.as_deref() == Some(n.as_str())
                })
            {
                return Err("Another template is already assigned to this category.".to_string());
            }
            if self
                .default_templates
                .iter()
                .any(|t| Some(t.id) != edit_id && t.name == clean_name)
            {
                return Err("A template with this name already exists.".to_string());
            }
            let effective_default =
                want_default || (edit_id.is_none() && self.default_templates.is_empty());
            if effective_default {
                for t in &mut self.default_templates {
                    t.is_default = false;
                }
            }
            if let Some(id) = edit_id {
                if let Some(t) = self.default_templates.iter_mut().find(|t| t.id == id) {
                    t.name = clean_name;
                    t.category = clean_cat;
                    t.normalized_category = norm;
                    t.body = clean_body;
                    t.is_default = effective_default;
                    t.updated_at = Utc::now();
                }
            } else {
                let next_id = self
                    .default_templates
                    .iter()
                    .map(|t| t.id)
                    .max()
                    .unwrap_or(0)
                    + 1;
                self.default_templates.push(DefaultTemplate {
                    id: next_id,
                    name: clean_name,
                    category: clean_cat,
                    normalized_category: norm,
                    body: clean_body,
                    is_default: effective_default,
                    updated_at: Utc::now(),
                });
            }
            self.default_templates.sort_by(|a, b| {
                b.is_default
                    .cmp(&a.is_default)
                    .then_with(|| a.id.cmp(&b.id))
            });
        }
        self.default_tpl_editor = None;
        self.push_toast("Template saved", None);
        Ok(())
    }

    pub fn save_default_template_editor(&mut self) {
        if let Err(err) = self.try_save_default_template_editor()
            && let Some(ed) = self.default_tpl_editor.as_mut()
        {
            ed.error = Some(err);
        }
    }

    pub fn set_default_template_now(&mut self, id: i64) {
        if let Some(engine) = &self.engine {
            if let Err(err) = engine.store.set_default_template(id) {
                self.push_toast(err.to_string(), None);
                return;
            }
            if let Ok(list) = engine.store.list_default_templates() {
                self.default_templates = list;
            }
        } else {
            for t in &mut self.default_templates {
                t.is_default = t.id == id;
            }
            self.default_templates.sort_by(|a, b| {
                b.is_default
                    .cmp(&a.is_default)
                    .then_with(|| a.id.cmp(&b.id))
            });
        }
        self.push_toast("Default template updated", None);
    }

    pub fn request_delete_default_template(&mut self, id: i64) {
        let Some(tpl) = self.default_templates.iter().find(|t| t.id == id).cloned() else {
            return;
        };
        if tpl.is_default {
            self.confirm_delete_default_template = Some((id, tpl.name));
            return;
        }
        self.delete_default_template_force(id);
    }

    pub fn confirm_delete_default_template_now(&mut self) {
        if let Some((id, _)) = self.confirm_delete_default_template.take() {
            self.delete_default_template_force(id);
        }
    }

    fn delete_default_template_force(&mut self, id: i64) {
        if let Some(engine) = &self.engine {
            if let Err(err) = engine.store.delete_default_template(id) {
                self.push_toast(format!("Failed to delete template: {err}"), None);
                return;
            }
            if let Ok(list) = engine.store.list_default_templates() {
                self.default_templates = list;
            }
            if let Ok(drafts) = engine.store.list_drafts() {
                self.all_drafts = drafts;
            }
        } else {
            self.default_templates.retain(|t| t.id != id);
            for d in &mut self.all_drafts {
                if d.template_id == Some(id) {
                    d.template_id = None;
                }
            }
        }
        self.push_toast("Template deleted", None);
    }

    // --- `#32` Quick Apply pricing & delivery settings (`#35` dirty-tracked) ---

    pub fn current_quick_apply_settings_snapshot(&self) -> QuickApplyPricingSnapshot {
        QuickApplyPricingSnapshot {
            price_position_pct: self.quick_apply_price_pct_input.text.trim().to_string(),
            extra_days: self.quick_apply_extra_days_input.text.trim().to_string(),
        }
    }

    pub fn is_quick_apply_settings_dirty(&self) -> bool {
        self.current_quick_apply_settings_snapshot() != *self.quick_apply_settings_dirty.saved()
    }

    pub fn sync_quick_apply_settings_from_store(
        &mut self,
        cfg: QuickApplyPricingConfig,
        force: bool,
    ) {
        let clamped = cfg.clamped();
        self.quick_apply_settings = clamped;
        if force || !self.is_quick_apply_settings_dirty() {
            let snap = QuickApplyPricingSnapshot::from_config(clamped);
            self.quick_apply_price_pct_input = TextEdit::new(&snap.price_position_pct);
            self.quick_apply_extra_days_input = TextEdit::new(&snap.extra_days);
            self.quick_apply_settings_dirty.commit(snap);
            self.quick_apply_settings_error = None;
        }
    }

    pub fn discard_quick_apply_settings(&mut self) {
        let saved = self.quick_apply_settings_dirty.saved().clone();
        self.quick_apply_price_pct_input = TextEdit::new(&saved.price_position_pct);
        self.quick_apply_extra_days_input = TextEdit::new(&saved.extra_days);
        self.quick_apply_settings_dirty.discard();
        self.quick_apply_settings_error = None;
    }

    pub(crate) fn try_save_quick_apply_settings(&mut self) -> Result<(), String> {
        let parsed = parse_clamped_pricing_inputs(
            &self.quick_apply_price_pct_input.text,
            &self.quick_apply_extra_days_input.text,
        )?;
        let saved = if let Some(engine) = &self.engine {
            engine
                .store
                .set_quick_apply_settings(parsed)
                .map_err(|e| e.to_string())?
        } else {
            parsed.clamped()
        };
        self.quick_apply_settings = saved;
        let snap = QuickApplyPricingSnapshot::from_config(saved);
        self.quick_apply_price_pct_input = TextEdit::new(&snap.price_position_pct);
        self.quick_apply_extra_days_input = TextEdit::new(&snap.extra_days);
        self.quick_apply_settings_dirty.commit(snap);
        self.quick_apply_settings_error = None;
        self.push_toast("Quick Apply defaults saved", None);
        Ok(())
    }

    pub fn save_quick_apply_settings(&mut self) {
        if let Err(err) = self.try_save_quick_apply_settings() {
            self.quick_apply_settings_error = Some(err);
        }
    }
}

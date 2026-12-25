use crate::ui::settings::{group_card, section_header, setting_row};
use crate::ui::state::AppState;
use crate::ui::theme::{danger_color, empty_state, pill_kit};
use crate::ui::unsaved::{DirtyEditor, PendingAction, UnsavedEditorKind};
use chrono::Utc;
use radar_core::{
    DEFAULT_TEMPLATE_MAX_CHARS, DefaultTemplate, EXTRA_DAYS_MAX, FreelancerPersona,
    PERSONA_EXPERIENCE_MAX_CHARS, PERSONA_MAX_COUNT, PERSONA_NAME_MAX_CHARS,
    PERSONA_PORTFOLIO_MAX_CHARS, PERSONA_TONE_MAX_CHARS, PRICE_POSITION_PCT_MAX, PersonaFields,
    PersonaLanguage, Platform, PrefillFormLimits, PrefillPricingConfig, ProjectType, ScrapedJob,
    compute_prefill_numbers, generate_uuid_v4, normalize_template_category,
    validate_persona_fields,
};
use rune::{Direction, El, TextEdit, Tx, col, row, spacer, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Callout, ControlSize, Dialog, Field, IconButton,
    IconButtonVariant, Kit, SegmentedControl, Switch, TextArea, TextInput,
};
use rune_theme_opencode::icons as ic;

/// Normalized snapshot of a `#31` persona editor for `#35` dirty tracking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersonaSnapshot {
    pub name: String,
    pub experience: String,
    pub portfolio: String,
    pub tone: String,
    pub language: PersonaLanguage,
    pub is_default: bool,
}

/// Focused modal editor state for creating or editing a named `FreelancerPersona` (#31).
pub struct PersonaEditorState {
    pub id: Option<String>,
    pub name: TextEdit,
    pub experience: TextEdit,
    pub portfolio: TextEdit,
    pub tone: TextEdit,
    pub language: PersonaLanguage,
    pub is_default: bool,
    pub was_default: bool,
    pub error: Option<String>,
    pub dirty: DirtyEditor<PersonaSnapshot>,
}

impl PersonaEditorState {
    pub fn normalized_snapshot(&self) -> PersonaSnapshot {
        PersonaSnapshot {
            name: self.name.text.trim().to_string(),
            experience: self.experience.text.trim().to_string(),
            portfolio: self.portfolio.text.trim().to_string(),
            tone: self.tone.text.trim().to_string(),
            language: self.language,
            is_default: self.is_default,
        }
    }

    pub fn is_dirty(&self) -> bool {
        self.normalized_snapshot() != *self.dirty.saved()
    }

    pub fn discard_to_snapshot(&mut self) {
        let saved = self.dirty.saved().clone();
        self.name = TextEdit::new(&saved.name);
        self.experience = TextEdit::new(&saved.experience);
        self.portfolio = TextEdit::new(&saved.portfolio);
        self.tone = TextEdit::new(&saved.tone);
        self.language = saved.language;
        self.is_default = saved.is_default;
        self.error = None;
        self.dirty.discard();
    }
}

/// Normalized snapshot of a static Prefill `DefaultTemplate` editor for `#35` dirty tracking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefaultTemplateSnapshot {
    pub name: String,
    pub category: String,
    pub body: String,
    pub is_default: bool,
}

/// Normalized snapshot of Prefill pricing/delivery settings for `#35` dirty tracking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrefillPricingSnapshot {
    pub price_position_pct: String,
    pub extra_days: String,
}

impl PrefillPricingSnapshot {
    pub fn from_config(cfg: PrefillPricingConfig) -> Self {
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
        .title("Static Prefill templates")
        .description("Plain-text proposals reused directly by Prefill (max 16,000 characters; no {placeholder} interpolation). Category matches fall back to your single global default.")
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

    let pricing_dirty = s.is_prefill_settings_dirty();
    let live_example = format_pricing_example(
        &s.prefill_price_pct_input.text,
        &s.prefill_extra_days_input.text,
    );
    let mut pricing_trailing = row().gap(6.0).center_y();
    if pricing_dirty {
        pricing_trailing = pricing_trailing.child(
            Badge::new("Unsaved")
                .variant(BadgeVariant::Warning)
                .build(k)
                .key("prefill-settings-unsaved-badge"),
        );
    }
    pricing_trailing = pricing_trailing
        .child(
            Button::new("Reset")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .disabled(!pricing_dirty)
                .on_press(|st: &mut AppState| st.discard_prefill_settings())
                .build(k)
                .key("prefill-settings-reset-btn"),
        )
        .child(
            Button::new("Save")
                .variant(ButtonVariant::Contrast)
                .control_size(ControlSize::Small)
                .disabled(!pricing_dirty)
                .on_press(|st: &mut AppState| st.save_prefill_settings())
                .build(k)
                .key("prefill-settings-save-btn"),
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
                        TextInput::new(&s.prefill_price_pct_input)
                            .label("Price position percent")
                            .placeholder("0")
                            .width(Some(72.0))
                            .on_edit(|st: &mut AppState| &mut st.prefill_price_pct_input)
                            .build(k)
                            .key("prefill-price-pct-input"),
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
                        TextInput::new(&s.prefill_extra_days_input)
                            .label("Extra delivery days")
                            .placeholder("0")
                            .width(Some(72.0))
                            .on_edit(|st: &mut AppState| &mut st.prefill_extra_days_input)
                            .build(k)
                            .key("prefill-extra-days-input"),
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
    if let Some(ref err) = s.prefill_settings_error {
        pricing_section = pricing_section.child(
            Callout::danger()
                .role("alert")
                .title(err.clone())
                .build(k)
                .key("prefill-settings-error"),
        );
    }

    let persona_rows: Vec<El> = if s.personas.is_empty() {
        vec![empty_state(
            "personas-empty-state",
            &ic::PROMPT,
            "No personas yet",
            "Create a writing persona to personalize proposals.",
            k,
        )]
    } else {
        s.personas
            .iter()
            .map(|p| {
                let pid_for_default = p.id.clone();
                let pid_for_edit = p.id.clone();
                let pid_for_delete = p.id.clone();
                let preview = p
                    .tone
                    .lines()
                    .find(|l| !l.trim().is_empty())
                    .or_else(|| p.experience.lines().find(|l| !l.trim().is_empty()))
                    .unwrap_or("No experience or tone notes yet.")
                    .trim();

                let mut trailing = row().gap(6.0).center_y();
                trailing = trailing.child(
                    Badge::new(p.language.as_str().to_ascii_uppercase())
                        .variant(BadgeVariant::Subtle)
                        .build(k)
                        .key(format!("persona-lang-{}", p.id)),
                );
                if p.is_default {
                    trailing = trailing.child(
                        Badge::new("Default")
                            .variant(BadgeVariant::Success)
                            .build(k)
                            .key(format!("persona-default-badge-{}", p.id)),
                    );
                } else {
                    trailing = trailing.child(
                        Button::new("Set default")
                            .variant(ButtonVariant::Ghost)
                            .control_size(ControlSize::Small)
                            .on_press(move |st: &mut AppState| {
                                st.set_default_persona_now(&pid_for_default)
                            })
                            .build(k)
                            .key(format!("persona-set-default-{}", p.id)),
                    );
                }
                trailing = trailing
                    .child(
                        Button::new("Edit")
                            .variant(ButtonVariant::Neutral)
                            .control_size(ControlSize::Small)
                            .on_press(move |st: &mut AppState| {
                                st.open_edit_persona_editor(&pid_for_edit)
                            })
                            .build(k)
                            .key(format!("persona-edit-{}", p.id)),
                    )
                    .child(
                        IconButton::new(&ic::TRASH)
                            .variant(IconButtonVariant::GhostDanger)
                            .control_size(ControlSize::Small)
                            .label(format!("Delete persona {}", p.name))
                            .on_press(move |st: &mut AppState| {
                                st.delete_persona_now(&pid_for_delete)
                            })
                            .build(k)
                            .key(format!("persona-delete-{}", p.id)),
                    );

                let desc = col()
                    .gap(2.0)
                    .grow(1.0)
                    .min_w(0.0)
                    .child(
                        text(p.name.clone())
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
                            .max_lines(2)
                            .dir(Direction::Auto),
                    );

                row()
                    .key(format!("persona-row-{}", p.id))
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

    let personas_header_trailing = row()
        .gap(8.0)
        .center_y()
        .child(
            text(format!("{}/{PERSONA_MAX_COUNT}", s.personas.len()))
                .font(k.ty.small.mono())
                .color(k.c.text_faint)
                .key("personas-count-label"),
        )
        .child(
            Button::new("New persona")
                .icon(&ic::PLUS)
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Small)
                .disabled(s.personas.len() >= PERSONA_MAX_COUNT)
                .on_press(|st: &mut AppState| st.open_new_persona_editor())
                .build(k)
                .key("new-persona-open-btn"),
        );

    let mut personas_section = col()
        .key("settings-personas-section")
        .w_full()
        .gap(8.0)
        .child(section_header(
            "Personas",
            Some(personas_header_trailing),
            k,
        ))
        .child(group_card(k, persona_rows));
    if let Some(ref err) = s.persona_error {
        personas_section = personas_section.child(
            Callout::danger()
                .role("alert")
                .title(err.clone())
                .build(k)
                .key("personas-section-error"),
        );
    }

    col()
        .w_full()
        .gap(18.0)
        .child(info_notice)
        .child(
            col()
                .w_full()
                .gap(8.0)
                .child(section_header(
                    "Prefill templates",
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
        .child(personas_section)
}

fn parse_clamped_pricing_inputs(
    pct_raw: &str,
    days_raw: &str,
) -> Result<PrefillPricingConfig, String> {
    let pct_str = pct_raw.trim();
    let pct_i64 = pct_str
        .parse::<i64>()
        .map_err(|_| "Price position (%) must be a whole number between 0 and 100.".to_string())?;
    let days_str = days_raw.trim();
    let days_i64 = days_str
        .parse::<i64>()
        .map_err(|_| "Extra delivery days must be a whole number between 0 and 90.".to_string())?;
    Ok(PrefillPricingConfig {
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
    let nums = compute_prefill_numbers(&sample, cfg, PrefillFormLimits::default());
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
        "Edit Prefill Template"
    } else {
        "New Prefill Template"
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
                        .label("Prefill template text")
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
                "\"{name}\" is currently your global default template. Deleting it leaves no default selected — Prefill will not auto-promote another template."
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

    // --- `#32` Prefill pricing & delivery settings (`#35` dirty-tracked) ---

    pub fn current_prefill_settings_snapshot(&self) -> PrefillPricingSnapshot {
        PrefillPricingSnapshot {
            price_position_pct: self.prefill_price_pct_input.text.trim().to_string(),
            extra_days: self.prefill_extra_days_input.text.trim().to_string(),
        }
    }

    pub fn is_prefill_settings_dirty(&self) -> bool {
        self.current_prefill_settings_snapshot() != *self.prefill_settings_dirty.saved()
    }

    pub fn sync_prefill_settings_from_store(&mut self, cfg: PrefillPricingConfig, force: bool) {
        let clamped = cfg.clamped();
        self.prefill_settings = clamped;
        if force || !self.is_prefill_settings_dirty() {
            let snap = PrefillPricingSnapshot::from_config(clamped);
            self.prefill_price_pct_input = TextEdit::new(&snap.price_position_pct);
            self.prefill_extra_days_input = TextEdit::new(&snap.extra_days);
            self.prefill_settings_dirty.commit(snap);
            self.prefill_settings_error = None;
        }
    }

    pub fn discard_prefill_settings(&mut self) {
        let saved = self.prefill_settings_dirty.saved().clone();
        self.prefill_price_pct_input = TextEdit::new(&saved.price_position_pct);
        self.prefill_extra_days_input = TextEdit::new(&saved.extra_days);
        self.prefill_settings_dirty.discard();
        self.prefill_settings_error = None;
    }

    pub(crate) fn try_save_prefill_settings(&mut self) -> Result<(), String> {
        let parsed = parse_clamped_pricing_inputs(
            &self.prefill_price_pct_input.text,
            &self.prefill_extra_days_input.text,
        )?;
        let saved = if let Some(engine) = &self.engine {
            engine
                .store
                .set_prefill_settings(parsed)
                .map_err(|e| e.to_string())?
        } else {
            parsed.clamped()
        };
        self.prefill_settings = saved;
        let snap = PrefillPricingSnapshot::from_config(saved);
        self.prefill_price_pct_input = TextEdit::new(&snap.price_position_pct);
        self.prefill_extra_days_input = TextEdit::new(&snap.extra_days);
        self.prefill_settings_dirty.commit(snap);
        self.prefill_settings_error = None;
        self.push_toast("Prefill defaults saved", None);
        Ok(())
    }

    pub fn save_prefill_settings(&mut self) {
        if let Err(err) = self.try_save_prefill_settings() {
            self.prefill_settings_error = Some(err);
        }
    }

    // --- `#31` Named freelancer personas CRUD (`#35` dirty-tracked) ---

    pub fn default_persona(&self) -> Option<&FreelancerPersona> {
        self.personas
            .iter()
            .find(|p| p.is_default)
            .or_else(|| self.personas.first())
    }

    pub fn open_new_persona_editor(&mut self) {
        if self
            .persona_editor
            .as_ref()
            .is_some_and(PersonaEditorState::is_dirty)
        {
            self.open_unsaved_dialog(
                UnsavedEditorKind::Persona,
                PendingAction::SwitchItem {
                    id: "new".to_string(),
                },
            );
            return;
        }
        self.open_new_persona_editor_force();
    }

    pub(crate) fn open_new_persona_editor_force(&mut self) {
        if self.personas.len() >= PERSONA_MAX_COUNT {
            self.persona_error = Some(format!("Maximum of {PERSONA_MAX_COUNT} personas reached."));
            return;
        }
        let auto_default = self.personas.is_empty();
        let snap = PersonaSnapshot {
            name: String::new(),
            experience: String::new(),
            portfolio: String::new(),
            tone: String::new(),
            language: PersonaLanguage::Ar,
            is_default: auto_default,
        };
        self.persona_error = None;
        self.persona_editor = Some(PersonaEditorState {
            id: None,
            name: TextEdit::new(""),
            experience: TextEdit::new(""),
            portfolio: TextEdit::new(""),
            tone: TextEdit::new(""),
            language: PersonaLanguage::Ar,
            is_default: auto_default,
            was_default: false,
            error: None,
            dirty: DirtyEditor::new(snap),
        });
    }

    pub fn open_edit_persona_editor(&mut self, id: &str) {
        if self
            .persona_editor
            .as_ref()
            .is_some_and(|e| e.id.as_deref() != Some(id) && e.is_dirty())
        {
            self.open_unsaved_dialog(
                UnsavedEditorKind::Persona,
                PendingAction::SwitchItem { id: id.to_string() },
            );
            return;
        }
        self.open_edit_persona_editor_force(id);
    }

    pub(crate) fn open_edit_persona_editor_force(&mut self, id: &str) {
        let Some(p) = self.personas.iter().find(|p| p.id == id).cloned() else {
            return;
        };
        let snap = PersonaSnapshot {
            name: p.name.clone(),
            experience: p.experience.clone(),
            portfolio: p.portfolio.clone(),
            tone: p.tone.clone(),
            language: p.language,
            is_default: p.is_default,
        };
        self.persona_error = None;
        self.persona_editor = Some(PersonaEditorState {
            id: Some(p.id),
            name: TextEdit::new(&p.name),
            experience: TextEdit::new(&p.experience),
            portfolio: TextEdit::new(&p.portfolio),
            tone: TextEdit::new(&p.tone),
            language: p.language,
            is_default: p.is_default,
            was_default: p.is_default,
            error: None,
            dirty: DirtyEditor::new(snap),
        });
    }

    pub fn request_close_persona_editor(&mut self) {
        if self
            .persona_editor
            .as_ref()
            .is_some_and(PersonaEditorState::is_dirty)
        {
            self.open_unsaved_dialog(UnsavedEditorKind::Persona, PendingAction::CloseModal);
            return;
        }
        self.persona_editor = None;
    }

    pub fn is_persona_editor_dirty(&self) -> bool {
        self.persona_editor
            .as_ref()
            .is_some_and(PersonaEditorState::is_dirty)
    }

    pub(crate) fn try_save_persona_editor(&mut self) -> Result<(), String> {
        let Some(ed) = self.persona_editor.as_ref() else {
            return Ok(());
        };
        let (clean_name, clean_exp, clean_portfolio, clean_tone) = validate_persona_fields(
            &ed.name.text,
            &ed.experience.text,
            &ed.portfolio.text,
            &ed.tone.text,
        )?;
        let edit_id = ed.id.clone();
        let fields = PersonaFields {
            name: clean_name.clone(),
            experience: clean_exp.clone(),
            portfolio: clean_portfolio.clone(),
            tone: clean_tone.clone(),
            language: ed.language,
            is_default: ed.is_default,
        };

        if let Some(engine) = &self.engine {
            if let Some(ref pid) = edit_id {
                engine
                    .store
                    .update_persona(pid, &fields)
                    .map_err(|e| e.to_string())?;
            } else {
                engine
                    .store
                    .create_persona(&fields)
                    .map_err(|e| e.to_string())?;
            }
            if let Ok(list) = engine.store.list_personas() {
                self.personas = list;
            }
        } else {
            if self.personas.iter().any(|p| {
                edit_id.as_deref() != Some(p.id.as_str())
                    && p.name.to_lowercase() == clean_name.to_lowercase()
            }) {
                return Err(format!("A persona named '{clean_name}' already exists."));
            }
            if let Some(ref pid) = edit_id {
                let was_default = self
                    .personas
                    .iter()
                    .find(|p| p.id == *pid)
                    .is_some_and(|p| p.is_default);
                if was_default && !fields.is_default {
                    return Err("Mark another persona as default first.".to_string());
                }
                if fields.is_default {
                    for p in &mut self.personas {
                        p.is_default = false;
                    }
                }
                if let Some(p) = self.personas.iter_mut().find(|p| p.id == *pid) {
                    p.name = clean_name;
                    p.experience = clean_exp;
                    p.portfolio = clean_portfolio;
                    p.tone = clean_tone;
                    p.language = fields.language;
                    p.is_default = fields.is_default;
                    p.updated_at = Utc::now();
                }
            } else {
                if self.personas.len() >= PERSONA_MAX_COUNT {
                    return Err(format!("Maximum of {PERSONA_MAX_COUNT} personas reached."));
                }
                let effective_default = fields.is_default || self.personas.is_empty();
                if effective_default {
                    for p in &mut self.personas {
                        p.is_default = false;
                    }
                }
                let now = Utc::now();
                self.personas.push(FreelancerPersona {
                    id: generate_uuid_v4(),
                    name: clean_name,
                    experience: clean_exp,
                    portfolio: clean_portfolio,
                    tone: clean_tone,
                    language: fields.language,
                    is_default: effective_default,
                    created_at: now,
                    updated_at: now,
                });
            }
            self.personas.sort_by(|a, b| {
                b.is_default
                    .cmp(&a.is_default)
                    .then_with(|| a.created_at.cmp(&b.created_at))
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            });
        }
        self.persona_editor = None;
        self.persona_error = None;
        self.recompute_composer_preview();
        self.push_toast("Persona saved", None);
        Ok(())
    }

    pub fn save_persona_editor(&mut self) {
        if let Err(err) = self.try_save_persona_editor()
            && let Some(ed) = self.persona_editor.as_mut()
        {
            ed.error = Some(err);
        }
    }

    pub fn set_default_persona_now(&mut self, id: &str) {
        if let Some(engine) = &self.engine {
            if let Err(err) = engine.store.set_default_persona(id) {
                let msg = err.to_string();
                self.persona_error = Some(msg.clone());
                self.push_toast(msg, None);
                return;
            }
            if let Ok(list) = engine.store.list_personas() {
                self.personas = list;
            }
        } else {
            if !self.personas.iter().any(|p| p.id == id) {
                return;
            }
            for p in &mut self.personas {
                p.is_default = p.id == id;
            }
            self.personas.sort_by(|a, b| {
                b.is_default
                    .cmp(&a.is_default)
                    .then_with(|| a.created_at.cmp(&b.created_at))
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            });
        }
        self.persona_error = None;
        self.push_toast("Default persona updated", None);
    }

    pub fn delete_persona_now(&mut self, id: &str) {
        let Some(target) = self.personas.iter().find(|p| p.id == id).cloned() else {
            return;
        };
        if self.personas.len() <= 1 {
            let msg = "Cannot delete the last remaining persona.".to_string();
            self.persona_error = Some(msg.clone());
            self.push_toast(msg, None);
            return;
        }
        if target.is_default {
            let msg =
                "Cannot delete the active default persona. Mark another persona as default first."
                    .to_string();
            self.persona_error = Some(msg.clone());
            self.push_toast(msg, None);
            return;
        }

        if let Some(engine) = &self.engine {
            if let Err(err) = engine.store.delete_persona(id) {
                let msg = err.to_string();
                self.persona_error = Some(msg.clone());
                self.push_toast(msg, None);
                return;
            }
            if let Ok(list) = engine.store.list_personas() {
                self.personas = list;
            }
            if let Ok(drafts) = engine.store.list_drafts() {
                self.all_drafts = drafts;
            }
        } else {
            self.personas.retain(|p| p.id != id);
            for d in &mut self.all_drafts {
                if d.persona_id.as_deref() == Some(id) {
                    d.persona_id = None;
                }
            }
        }

        self.reset_deleted_persona_selectors(id);
        self.persona_error = None;
        self.push_toast("Persona deleted", None);
    }

    /// Resets any open composer or in-flight selector referencing a deleted persona ID
    /// back to the active default persona (#31).
    pub(crate) fn reset_deleted_persona_selectors(&mut self, deleted_id: &str) {
        if self.active_persona_override_id.as_deref() == Some(deleted_id) {
            self.active_persona_override_id = None;
        }
        let fallback_id = self.default_persona().map(|p| p.id.clone());
        if let Some(c) = self.composer.as_mut()
            && c.persona_id.as_deref() == Some(deleted_id)
        {
            c.persona_id = fallback_id.clone();
            self.recompute_composer_preview();
        }
        if let Some(meta) = self.in_flight_ai.as_mut()
            && meta.persona_id.as_deref() == Some(deleted_id)
        {
            meta.persona_id = None;
        }
        if let Some(meta) = self.in_flight_bridge.as_mut()
            && meta.persona_id.as_deref() == Some(deleted_id)
        {
            meta.persona_id = None;
        }
    }

    /// Ensures an open composer's selected persona still exists after reload/import.
    pub(crate) fn reconcile_composer_persona_selection(&mut self) {
        self.reconcile_active_persona_override();
        let fallback_id = self.default_persona().map(|p| p.id.clone());
        let valid = self
            .composer
            .as_ref()
            .and_then(|c| c.persona_id.as_deref())
            .is_some_and(|pid| self.personas.iter().any(|p| p.id == pid));
        if !valid && let Some(c) = self.composer.as_mut() {
            c.persona_id = fallback_id;
            self.recompute_composer_preview();
        }
    }
}

/// Focused modal editor dialog for `#31` named freelancer persona CRUD (guarded by `#35`).
pub fn build_persona_editor_dialog(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    let Some(ref ed) = s.persona_editor else {
        return;
    };
    let pill_k = pill_kit(k, 28.0, 12.0);
    let title = if ed.id.is_some() {
        "Edit Persona"
    } else {
        "New Persona"
    };
    let name_len = ed.name.text.trim().chars().count();
    let exp_len = ed.experience.text.trim().chars().count();
    let port_len = ed.portfolio.text.trim().chars().count();
    let tone_len = ed.tone.text.trim().chars().count();
    let lang_idx = match ed.language {
        PersonaLanguage::Ar => 0,
        PersonaLanguage::En => 1,
    };

    let mut body = col()
        .w_full()
        .gap(12.0)
        .child(
            row()
                .w_full()
                .gap(12.0)
                .child(
                    col().grow(1.0).min_w(0.0).child(
                        Field::new()
                            .label(format!("Name ({name_len}/{PERSONA_NAME_MAX_CHARS})"))
                            .control(
                                TextInput::new(&ed.name)
                                    .label("Persona name")
                                    .placeholder("e.g. Rust & Extensions")
                                    .width(None)
                                    .on_edit(|st: &mut AppState| {
                                        &mut st
                                            .persona_editor
                                            .as_mut()
                                            .expect("persona editor open")
                                            .name
                                    })
                                    .build(k)
                                    .key("persona-editor-name")
                                    .dir(Direction::Auto),
                            )
                            .build(k),
                    ),
                )
                .child(
                    col().w(180.0).child(
                        Field::new()
                            .label("Language")
                            .control(
                                SegmentedControl::new(&["Arabic", "English"], Some(lang_idx))
                                    .key("persona-editor-lang-seg")
                                    .label("Persona language")
                                    .segment_key(0, "persona-editor-lang-ar")
                                    .segment_key(1, "persona-editor-lang-en")
                                    .width(None)
                                    .on_pick(|st: &mut AppState, i: usize, _: &mut Tx| {
                                        if let Some(e) = st.persona_editor.as_mut() {
                                            e.language = if i == 1 {
                                                PersonaLanguage::En
                                            } else {
                                                PersonaLanguage::Ar
                                            };
                                        }
                                    })
                                    .build(&pill_k),
                            )
                            .build(k),
                    ),
                ),
        )
        .child(
            Field::new()
                .label(format!("Experience ({exp_len}/{PERSONA_EXPERIENCE_MAX_CHARS})"))
                .control(
                    TextArea::new(&ed.experience)
                        .label("Persona experience")
                        .placeholder("Summarize relevant projects, stack, and outcomes...")
                        .width(None)
                        .rows(4)
                        .max_height(150.0)
                        .on_edit(|st: &mut AppState| {
                            &mut st
                                .persona_editor
                                .as_mut()
                                .expect("persona editor open")
                                .experience
                        })
                        .build(k)
                        .key("persona-editor-experience")
                        .dir(Direction::Auto),
                )
                .build(k),
        )
        .child(
            Field::new()
                .label(format!("Portfolio ({port_len}/{PERSONA_PORTFOLIO_MAX_CHARS})"))
                .control(
                    TextArea::new(&ed.portfolio)
                        .label("Persona portfolio")
                        .placeholder("Relevant links, repositories, or case studies...")
                        .width(None)
                        .rows(3)
                        .max_height(120.0)
                        .on_edit(|st: &mut AppState| {
                            &mut st
                                .persona_editor
                                .as_mut()
                                .expect("persona editor open")
                                .portfolio
                        })
                        .build(k)
                        .key("persona-editor-portfolio")
                        .dir(Direction::Auto),
                )
                .build(k),
        )
        .child(
            Field::new()
                .label(format!("Tone ({tone_len}/{PERSONA_TONE_MAX_CHARS})"))
                .control(
                    TextInput::new(&ed.tone)
                        .label("Persona tone")
                        .placeholder("e.g. Concise, direct, and technical")
                        .width(None)
                        .on_edit(|st: &mut AppState| {
                            &mut st
                                .persona_editor
                                .as_mut()
                                .expect("persona editor open")
                                .tone
                        })
                        .build(k)
                        .key("persona-editor-tone")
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
                        .key("persona-editor-default")
                        .label("Use as default persona")
                        .hide_label()
                        .disabled(ed.was_default)
                        .on_toggle(|st: &mut AppState| {
                            if let Some(e) = st.persona_editor.as_mut()
                                && !e.was_default
                            {
                                e.is_default = !e.is_default;
                            }
                        })
                        .build(k),
                )
                .child(
                    text(if ed.was_default {
                        "Active default persona (mark another persona default to switch)"
                    } else {
                        "Use as default persona for new drafts"
                    })
                    .font(k.ty.small)
                    .color(k.c.text_muted),
                ),
        )
        .child(
            text("Only experience, portfolio, tone, and language are sent to LLMs — never the persona name or internal ID.")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .wrap(),
        );

    if let Some(ref err) = ed.error {
        body = body.child(
            Callout::danger()
                .role("alert")
                .title(err.clone())
                .build(k)
                .key("persona-editor-error"),
        );
    }

    let footer = row()
        .w_full()
        .gap(8.0)
        .child(spacer())
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Neutral)
                .on_press(|st: &mut AppState| st.request_close_persona_editor())
                .build(k)
                .key("persona-editor-cancel"),
        )
        .child(
            Button::new("Save persona")
                .variant(ButtonVariant::Contrast)
                .on_press(|st: &mut AppState| st.save_persona_editor())
                .build(k)
                .key("persona-editor-save"),
        );

    Dialog::new("persona-editor", title)
        .open(true)
        .width(680.0)
        .fit()
        .body_padded(true)
        .on_close(|st: &mut AppState| st.request_close_persona_editor())
        .child(body)
        .footer(footer)
        .build(k, layer);
}

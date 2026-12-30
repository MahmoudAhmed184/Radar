use crate::ui::settings::{group_card, section_header, setting_row};
use crate::ui::state::AppState;
use crate::ui::theme::{
    ARROW_DOWN, danger_color, empty_state_card, filter_section_label, filter_segmented, pill_kit,
};
use radar_core::{
    ApplyAction, ApplyRule, ApplySettingSource, AutoSubmitMode, DesktopJob, EXTRA_DAYS_MAX,
    JobCategory, KeywordMode, PRICE_POSITION_PCT_MAX, PersonaLanguage, Platform, ProjectType,
    validate_apply_rule,
};
use rune::{
    Cursor, Direction, El, GridTrack, ScrollSpec, TextEdit, Tx, col, el, row, spacer, text,
};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Dialog, Divider, Field, IconButton,
    IconButtonVariant, Kit, ScrollBar, SegmentedControl, Select, SelectAppearance, SelectOption,
    Switch, TextInput,
};
use rune_theme_opencode::icons as ic;

/// Focused modal editor state for creating or editing an ordered [`ApplyRule`] (`#63`).
pub struct ApplyRuleEditorState {
    pub id: Option<i64>,
    pub sort_order: i64,
    pub name: TextEdit,
    pub enabled: bool,
    // Match conditions
    pub platforms: Vec<Platform>,
    pub categories: Vec<JobCategory>,
    pub project_type_filter: Option<ProjectType>,
    pub language: Option<PersonaLanguage>,
    pub include_keywords: TextEdit,
    pub include_mode: KeywordMode,
    pub exclude_keywords: TextEdit,
    pub min_budget: TextEdit,
    pub max_budget: TextEdit,
    pub max_offers: TextEdit,
    pub min_score: TextEdit,
    pub filter_profile_id: Option<i64>,
    // Overrides (None = inherit)
    pub apply_action: Option<ApplyAction>,
    pub default_template_id: Option<i64>,
    pub persona_id: Option<String>,
    pub system_prompt_id: Option<i64>,
    pub prompt_template_id: Option<i64>,
    pub include_style_examples: Option<bool>,
    pub price_position_pct: TextEdit,
    pub extra_days: TextEdit,
    pub auto_submit: Option<bool>,
    pub auto_apply_on_arrival: Option<bool>,
    pub error: Option<String>,
}

impl ApplyRuleEditorState {
    pub fn new_empty() -> Self {
        Self::from_rule(&ApplyRule::default(), true)
    }

    pub fn from_rule(rule: &ApplyRule, is_new: bool) -> Self {
        Self {
            id: (!is_new && rule.id > 0).then_some(rule.id),
            sort_order: rule.sort_order,
            name: TextEdit::new(&rule.name),
            enabled: rule.enabled,
            platforms: rule.platforms.clone(),
            categories: rule.categories.clone(),
            project_type_filter: rule.project_type_filter,
            language: rule.language,
            include_keywords: TextEdit::new(rule.include_keywords.join(", ")),
            include_mode: rule.include_mode,
            exclude_keywords: TextEdit::new(rule.exclude_keywords.join(", ")),
            min_budget: TextEdit::new(
                rule.min_budget
                    .map(|v| {
                        if (v - v.round()).abs() < 1e-6 {
                            format!("{:.0}", v.round())
                        } else {
                            format!("{v:.2}")
                        }
                    })
                    .unwrap_or_default(),
            ),
            max_budget: TextEdit::new(
                rule.max_budget
                    .map(|v| {
                        if (v - v.round()).abs() < 1e-6 {
                            format!("{:.0}", v.round())
                        } else {
                            format!("{v:.2}")
                        }
                    })
                    .unwrap_or_default(),
            ),
            max_offers: TextEdit::new(rule.max_offers.map(|v| v.to_string()).unwrap_or_default()),
            min_score: TextEdit::new(rule.min_score.map(|v| v.to_string()).unwrap_or_default()),
            filter_profile_id: rule.filter_profile_id,
            apply_action: rule.apply_action,
            default_template_id: rule.default_template_id,
            persona_id: rule.persona_id.clone(),
            system_prompt_id: rule.system_prompt_id,
            prompt_template_id: rule.prompt_template_id,
            include_style_examples: rule.include_style_examples,
            price_position_pct: TextEdit::new(
                rule.price_position_pct
                    .map(|v| v.to_string())
                    .unwrap_or_default(),
            ),
            extra_days: TextEdit::new(rule.extra_days.map(|v| v.to_string()).unwrap_or_default()),
            auto_submit: rule.auto_submit,
            auto_apply_on_arrival: rule.auto_apply_on_arrival,
            error: None,
        }
    }

    pub fn to_apply_rule(&self) -> Result<ApplyRule, String> {
        let split_csv = |s: &str| -> Vec<String> {
            s.split(',')
                .map(|part| part.trim().to_string())
                .filter(|part| !part.is_empty())
                .collect()
        };
        let parse_opt_f64 = |raw: &str, label: &str| -> Result<Option<f64>, String> {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Ok(None);
            }
            trimmed
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite() && *v >= 0.0)
                .map(Some)
                .ok_or_else(|| format!("{label} must be a non-negative number."))
        };
        let parse_opt_u32 = |raw: &str, label: &str| -> Result<Option<u32>, String> {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Ok(None);
            }
            trimmed
                .parse::<u32>()
                .map(Some)
                .map_err(|_| format!("{label} must be a whole number."))
        };
        let parse_opt_u8 = |raw: &str, label: &str, max: u8| -> Result<Option<u8>, String> {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Ok(None);
            }
            match trimmed.parse::<u8>() {
                Ok(v) if v <= max => Ok(Some(v)),
                _ => Err(format!("{label} must be between 0 and {max}.")),
            }
        };
        let parse_opt_u16 = |raw: &str, label: &str, max: u16| -> Result<Option<u16>, String> {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Ok(None);
            }
            match trimmed.parse::<u16>() {
                Ok(v) if v <= max => Ok(Some(v)),
                _ => Err(format!("{label} must be between 0 and {max}.")),
            }
        };

        let candidate = ApplyRule {
            id: self.id.unwrap_or(0),
            name: self.name.text.clone(),
            enabled: self.enabled,
            sort_order: self.sort_order,
            platforms: self.platforms.clone(),
            categories: self.categories.clone(),
            project_type_filter: self.project_type_filter,
            include_keywords: split_csv(&self.include_keywords.text),
            include_mode: self.include_mode,
            exclude_keywords: split_csv(&self.exclude_keywords.text),
            language: self.language,
            min_budget: parse_opt_f64(&self.min_budget.text, "Min budget")?,
            max_budget: parse_opt_f64(&self.max_budget.text, "Max budget")?,
            max_offers: parse_opt_u32(&self.max_offers.text, "Max offers")?,
            min_score: parse_opt_u8(&self.min_score.text, "Min score", 100)?,
            filter_profile_id: self.filter_profile_id,
            apply_action: self.apply_action,
            default_template_id: self.default_template_id,
            persona_id: self.persona_id.clone(),
            system_prompt_id: self.system_prompt_id,
            prompt_template_id: self.prompt_template_id,
            include_style_examples: self.include_style_examples,
            price_position_pct: parse_opt_u8(
                &self.price_position_pct.text,
                "Price position",
                PRICE_POSITION_PCT_MAX,
            )?,
            extra_days: parse_opt_u16(&self.extra_days.text, "Extra days", EXTRA_DAYS_MAX)?,
            auto_submit: self.auto_submit,
            auto_apply_on_arrival: self.auto_apply_on_arrival,
        };
        validate_apply_rule(&candidate)
    }
}

fn summarize_conditions(rule: &ApplyRule, s: &AppState) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !rule.platforms.is_empty() {
        parts.push(
            rule.platforms
                .iter()
                .map(|p| p.display_name())
                .collect::<Vec<_>>()
                .join("/"),
        );
    }
    if !rule.categories.is_empty() {
        if rule.categories.len() == 1 {
            parts.push(rule.categories[0].display_name().to_string());
        } else {
            parts.push(format!("{} categories", rule.categories.len()));
        }
    }
    if let Some(pt) = rule.project_type_filter {
        parts.push(pt.display_name().to_string());
    }
    if let Some(lang) = rule.language {
        parts.push(match lang {
            PersonaLanguage::Ar => "Arabic".to_string(),
            PersonaLanguage::En => "English".to_string(),
        });
    }
    if let (Some(lo), Some(hi)) = (rule.min_budget, rule.max_budget) {
        parts.push(format!("${lo:.0}–${hi:.0}"));
    } else if let Some(lo) = rule.min_budget {
        parts.push(format!("≥ ${lo:.0}"));
    } else if let Some(hi) = rule.max_budget {
        parts.push(format!("≤ ${hi:.0}"));
    }
    if let Some(max_o) = rule.max_offers {
        parts.push(format!("≤ {max_o} offers"));
    }
    if let Some(min_s) = rule.min_score {
        parts.push(format!("score ≥ {min_s}"));
    }
    if let Some(pid) = rule.filter_profile_id {
        let name = s
            .profiles
            .iter()
            .find(|p| p.id == pid)
            .map(|p| p.name.as_str())
            .unwrap_or("Filter");
        parts.push(format!("Filter: {name}"));
    }
    if !rule.include_keywords.is_empty() {
        let joined = rule
            .include_keywords
            .iter()
            .take(2)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        let suffix = if rule.include_keywords.len() > 2 {
            "…"
        } else {
            ""
        };
        parts.push(format!("+{joined}{suffix}"));
    }
    if !rule.exclude_keywords.is_empty() {
        let joined = rule
            .exclude_keywords
            .iter()
            .take(2)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        parts.push(format!("-{joined}"));
    }
    if parts.is_empty() {
        "Matches all jobs".to_string()
    } else {
        parts.join(" · ")
    }
}

fn summarize_overrides(rule: &ApplyRule, s: &AppState) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(act) = rule.apply_action {
        parts.push(act.display_name().to_string());
    }
    if let Some(tid) = rule.default_template_id {
        let name = s
            .default_templates
            .iter()
            .find(|t| t.id == tid)
            .map(|t| t.name.as_str())
            .unwrap_or("Template");
        parts.push(format!("Template: {name}"));
    }
    if let Some(ref pid) = rule.persona_id {
        let name = s
            .personas
            .iter()
            .find(|p| p.id == *pid)
            .map(|p| p.name.as_str())
            .unwrap_or("Persona");
        parts.push(format!("Persona: {name}"));
    }
    if let Some(sid) = rule.system_prompt_id {
        let name = s
            .system_prompts
            .iter()
            .find(|p| p.id == sid)
            .map(|p| p.name.as_str())
            .unwrap_or("System prompt");
        parts.push(format!("System: {name}"));
    }
    if let Some(ptid) = rule.prompt_template_id {
        let name = s
            .prompt_templates
            .iter()
            .find(|t| t.id == ptid)
            .map(|t| t.name.as_str())
            .unwrap_or("Prompt");
        parts.push(format!("Prompt: {name}"));
    }
    if let Some(inc) = rule.include_style_examples {
        parts.push(if inc {
            "Style examples: On".to_string()
        } else {
            "Style examples: Off".to_string()
        });
    }
    if let Some(pct) = rule.price_position_pct {
        parts.push(format!("Bid {pct}%"));
    }
    if let Some(days) = rule.extra_days {
        parts.push(format!("+{days}d"));
    }
    if let Some(sub) = rule.auto_submit {
        parts.push(if sub {
            "Auto-submit: On".to_string()
        } else {
            "Auto-submit: Off".to_string()
        });
    }
    if let Some(arr) = rule.auto_apply_on_arrival {
        parts.push(if arr {
            "Auto-apply on arrival: On".to_string()
        } else {
            "Auto-apply on arrival: Off".to_string()
        });
    }
    if parts.is_empty() {
        "No overrides (inherits defaults)".to_string()
    } else {
        parts.join(" · ")
    }
}

fn source_badge(src: &ApplySettingSource, k: &Kit) -> El {
    let variant = match src {
        ApplySettingSource::Rule { .. } => BadgeVariant::Success,
        ApplySettingSource::CategoryDefault | ApplySettingSource::LanguageDefault => {
            BadgeVariant::Neutral
        }
        ApplySettingSource::GlobalDefault => BadgeVariant::Subtle,
    };
    Badge::new(src.display_label()).variant(variant).build(k)
}

fn preview_row(
    key: &'static str,
    label: &'static str,
    value: String,
    source: &ApplySettingSource,
    k: &Kit,
) -> El {
    row()
        .key(key)
        .w_full()
        .min_w(0.0)
        .px(16.0)
        .py(9.0)
        .gap(12.0)
        .center_y()
        .child(
            text(label)
                .font(k.ty.small_medium)
                .color(k.c.text_muted)
                .w(150.0)
                .single_line(),
        )
        .child(
            text(value)
                .font(k.ty.ui)
                .color(k.c.text_base)
                .grow(1.0)
                .min_w(0.0)
                .single_line()
                .truncate()
                .dir(Direction::Auto),
        )
        .child(source_badge(source, k))
}

fn preview_sample_jobs(s: &AppState) -> Vec<DesktopJob> {
    let mut list: Vec<DesktopJob> = s.jobs.iter().take(25).cloned().collect();
    if let Some(sel) = s.selected_job()
        && !list.iter().any(|j| j.id == sel.id)
    {
        list.insert(0, sel.clone());
    }
    list
}

/// Settings -> Apply Rules pane (`#63`, `#165`):
/// - Global default Apply action (`Prefill` | `Open Composer` | `AI Prefill`)
/// - Ordered Apply Rules list with create, edit, enable/disable, Move up/down, delete
/// - Live Quick Preview resolving all 8 effective settings on a sample job
pub fn pane(s: &AppState, k: &Kit, layer: &mut Vec<El>) -> El {
    let seg_k = pill_kit(k, 28.0, 14.0);
    let default_action_seg = SegmentedControl::new(
        &["Prefill", "Open Composer", "AI Prefill"],
        Some(s.default_apply_action.index()),
    )
    .key("settings-default-apply-action-seg")
    .label("Default Apply action")
    .segment_key(0, "default-apply-prefill")
    .segment_key(1, "default-apply-composer")
    .segment_key(2, "default-apply-ai-prefill")
    .fit()
    .on_pick(|st: &mut AppState, i: usize, _: &mut Tx| {
        st.set_default_apply_action_now(ApplyAction::from_index(i));
    })
    .build(seg_k);

    let default_card = group_card(
        k,
        vec![setting_row(
            "Default Apply action",
            Some(
                "What clicking Apply (or notification Prefill) does when no saved draft exists and no Apply Rule overrides the action.",
            ),
            default_action_seg,
            k,
        )],
    );

    let rules_len = s.apply_rules.len();
    let rule_rows: Vec<El> = if s.apply_rules.is_empty() {
        vec![empty_state_card(
            "apply-rules-empty-state",
            &ic::CHECKLIST,
            "No Apply Rules yet",
            "Create ordered rules to customize Apply action, templates, personas, prompts, or pricing by job conditions — completely separate from Inbox Filters.",
            k,
        )]
    } else {
        s.apply_rules
            .iter()
            .enumerate()
            .map(|(idx, rule)| {
                let rid = rule.id;
                let cond_summary = summarize_conditions(rule, s);
                let ov_summary = summarize_overrides(rule, s);
                let is_first = idx == 0;
                let is_last = idx + 1 == rules_len;

                let rank_badge = Badge::new(format!("#{}", idx + 1))
                    .variant(if rule.enabled {
                        BadgeVariant::Neutral
                    } else {
                        BadgeVariant::Subtle
                    })
                    .build(k)
                    .key(format!("apply-rule-rank-{rid}"));

                let mut title_line = row()
                    .w_full()
                    .min_w(0.0)
                    .gap(8.0)
                    .center_y()
                    .child(rank_badge)
                    .child(
                        text(rule.name.clone())
                            .font(k.ty.ui_medium)
                            .color(if rule.enabled {
                                k.c.text_base
                            } else {
                                k.c.text_faint
                            })
                            .grow(1.0)
                            .min_w(0.0)
                            .single_line()
                            .truncate()
                            .dir(Direction::Auto),
                    );
                if !rule.enabled {
                    title_line = title_line.child(
                        Badge::new("Disabled")
                            .variant(BadgeVariant::Subtle)
                            .build(k),
                    );
                }

                let info_col = col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(3.0)
                    .child(title_line)
                    .child(
                        text(cond_summary)
                            .font(k.ty.small)
                            .color(k.c.text_muted)
                            .w_full()
                            .wrap()
                            .dir(Direction::Auto),
                    )
                    .child(
                        text(ov_summary)
                            .font(k.ty.small)
                            .color(k.c.text_faint)
                            .w_full()
                            .wrap()
                            .dir(Direction::Auto),
                    );

                let controls = row()
                    .gap(4.0)
                    .center_y()
                    .child(
                        Switch::new(rule.enabled)
                            .key(format!("apply-rule-toggle-{rid}"))
                            .label(format!("Enable rule {}", rule.name))
                            .hide_label()
                            .on_toggle(move |st: &mut AppState| st.toggle_apply_rule_enabled(rid))
                            .build(k),
                    )
                    .child(
                        IconButton::new(&ic::ARROW_UP)
                            .variant(IconButtonVariant::Ghost)
                            .control_size(ControlSize::Small)
                            .label(format!("Move rule {} up", rule.name))
                            .disabled(is_first)
                            .on_press(move |st: &mut AppState| st.move_apply_rule_now(rid, true))
                            .build(k)
                            .key(format!("apply-rule-up-{rid}")),
                    )
                    .child(
                        IconButton::new(&ARROW_DOWN)
                            .variant(IconButtonVariant::Ghost)
                            .control_size(ControlSize::Small)
                            .label(format!("Move rule {} down", rule.name))
                            .disabled(is_last)
                            .on_press(move |st: &mut AppState| st.move_apply_rule_now(rid, false))
                            .build(k)
                            .key(format!("apply-rule-down-{rid}")),
                    )
                    .child(
                        Button::new("Edit")
                            .variant(ButtonVariant::Neutral)
                            .control_size(ControlSize::Small)
                            .on_press(move |st: &mut AppState| st.open_edit_apply_rule_editor(rid))
                            .build(k)
                            .key(format!("apply-rule-edit-{rid}")),
                    )
                    .child(
                        IconButton::new(&ic::TRASH)
                            .variant(IconButtonVariant::GhostDanger)
                            .control_size(ControlSize::Small)
                            .label(format!("Delete rule {}", rule.name))
                            .on_press(move |st: &mut AppState| st.delete_apply_rule_now(rid))
                            .build(k)
                            .key(format!("apply-rule-delete-{rid}")),
                    );

                row()
                    .key(format!("apply-rule-row-{rid}"))
                    .w_full()
                    .min_w(0.0)
                    .px(16.0)
                    .py(12.0)
                    .gap(12.0)
                    .center_y()
                    .child(info_col)
                    .child(controls)
            })
            .collect()
    };

    // Quick preview card
    let sample_jobs = preview_sample_jobs(s);
    let selected_sample = s
        .apply_rule_preview_job_id
        .and_then(|jid| sample_jobs.iter().find(|j| j.id == jid))
        .or_else(|| sample_jobs.first());

    let preview_card = if let Some(job) = selected_sample {
        let resolved = s.resolve_apply_settings_for_job(job);
        let opts: Vec<SelectOption> = sample_jobs
            .iter()
            .map(|j| {
                let short_title: String = j.job.title.chars().take(48).collect();
                let label = format!("{} · {}", j.job.platform.display_name(), short_title);
                SelectOption::new(j.id.to_string(), label)
            })
            .collect();
        let cur_id = job.id.to_string();
        let job_select = Select::options("apply-rule-preview-job-select", opts)
            .label("Preview job")
            .appearance(SelectAppearance::Field)
            .control_size(ControlSize::Small)
            .width(310.0)
            .current(Some(cur_id.as_str()))
            .open_state(&s.apply_rule_preview_job_select, |st: &mut AppState| {
                &mut st.apply_rule_preview_job_select
            })
            .on_choose(|st: &mut AppState, id, _: &mut Tx| {
                if let Ok(jid) = id.parse::<i64>() {
                    st.apply_rule_preview_job_id = Some(jid);
                }
            })
            .build(k, layer);

        let summary_text = resolved.summary_all();
        let summary_variant = if resolved.winning_rules.is_empty() {
            BadgeVariant::Subtle
        } else {
            BadgeVariant::Success
        };
        let lang_label = match resolved.detected_language {
            PersonaLanguage::Ar => "AR",
            PersonaLanguage::En => "EN",
        };
        let score_part = s
            .apply_decisions
            .get(&job.id)
            .and_then(|d| d.score)
            .map(|sc| format!(" · Score {sc}"))
            .unwrap_or_default();

        let header_row = row()
            .w_full()
            .min_w(0.0)
            .px(16.0)
            .py(12.0)
            .gap(10.0)
            .center_y()
            .flex_wrap()
            .child(job_select)
            .child(
                Badge::new(format!("{lang_label}{score_part}"))
                    .variant(BadgeVariant::Subtle)
                    .build(k),
            )
            .child(spacer())
            .child(
                Badge::new(summary_text)
                    .variant(summary_variant)
                    .build(k)
                    .key("apply-rule-preview-summary"),
            );

        let tpl_val = resolved
            .default_template
            .as_ref()
            .map(|r| r.value.name.clone())
            .unwrap_or_else(|| "None configured".to_string());
        let tpl_src = resolved
            .default_template
            .as_ref()
            .map(|r| &r.source)
            .unwrap_or(&ApplySettingSource::GlobalDefault);

        let persona_val = resolved
            .persona
            .as_ref()
            .map(|r| r.value.name.clone())
            .unwrap_or_else(|| "None configured".to_string());
        let persona_src = resolved
            .persona
            .as_ref()
            .map(|r| &r.source)
            .unwrap_or(&ApplySettingSource::GlobalDefault);

        let sys_val = resolved
            .system_prompt
            .as_ref()
            .map(|r| r.value.name.clone())
            .unwrap_or_else(|| "None configured".to_string());
        let sys_src = resolved
            .system_prompt
            .as_ref()
            .map(|r| &r.source)
            .unwrap_or(&ApplySettingSource::GlobalDefault);

        let prompt_val = resolved
            .prompt_template
            .as_ref()
            .map(|r| r.value.name.clone())
            .unwrap_or_else(|| "None configured".to_string());
        let prompt_src = resolved
            .prompt_template
            .as_ref()
            .map(|r| &r.source)
            .unwrap_or(&ApplySettingSource::GlobalDefault);

        group_card(
            k,
            vec![
                header_row,
                preview_row(
                    "ar-prev-action",
                    "Apply action",
                    resolved.apply_action.value.display_name().to_string(),
                    &resolved.apply_action.source,
                    k,
                ),
                preview_row("ar-prev-template", "Default template", tpl_val, tpl_src, k),
                preview_row("ar-prev-persona", "Persona", persona_val, persona_src, k),
                preview_row("ar-prev-sys-prompt", "System prompt", sys_val, sys_src, k),
                preview_row(
                    "ar-prev-prompt-tpl",
                    "Prompt template",
                    prompt_val,
                    prompt_src,
                    k,
                ),
                preview_row(
                    "ar-prev-style",
                    "Style examples",
                    if resolved.include_style_examples.value {
                        "Included".to_string()
                    } else {
                        "Off".to_string()
                    },
                    &resolved.include_style_examples.source,
                    k,
                ),
                preview_row(
                    "ar-prev-price",
                    "Price position",
                    format!("{}%", resolved.price_position_pct.value),
                    &resolved.price_position_pct.source,
                    k,
                ),
                preview_row(
                    "ar-prev-days",
                    "Extra delivery days",
                    format!("+{} days", resolved.extra_days.value),
                    &resolved.extra_days.source,
                    k,
                ),
                preview_row(
                    "ar-prev-auto-apply",
                    "Auto-apply on arrival",
                    if resolved.auto_apply_on_arrival.value {
                        "On".to_string()
                    } else {
                        "Off".to_string()
                    },
                    &resolved.auto_apply_on_arrival.source,
                    k,
                ),
            ],
        )
    } else {
        group_card(
            k,
            vec![empty_state_card(
                "apply-rule-preview-empty",
                &ic::OUTLINE_EYE,
                "No sample jobs loaded",
                "Once jobs arrive in your Inbox, pick any job here to inspect which Apply Rules match and win each setting.",
                k,
            )],
        )
    };

    let auto_submit_mode_seg = SegmentedControl::new(
        &["Off", "Rules only", "Default on"],
        Some(s.apply_policy.auto_submit_mode.index()),
    )
    .key("settings-auto-submit-mode-seg")
    .label("Auto-submit mode")
    .segment_key(0, "auto-submit-mode-off")
    .segment_key(1, "auto-submit-mode-rules-only")
    .segment_key(2, "auto-submit-mode-default-on")
    .fit()
    .on_pick(|st: &mut AppState, i: usize, _: &mut Tx| {
        st.request_auto_submit_mode(AutoSubmitMode::from_index(i));
    })
    .build(seg_k);

    let mut auto_submit_rows: Vec<El> = vec![
        row()
            .key("auto-submit-risk-warning")
            .w_full()
            .px(16.0)
            .py(11.0)
            .gap(8.0)
            .center_y()
            .fill(k.alpha(crate::ui::theme::warning_color(k), if k.dark { 0.14 } else { 0.10 }))
            .child(
                text("At your own risk: auto-submit clicks Submit irreversibly on marketplaces when guardrails pass. Account suspension or ToS flags are possible. Off by default — use Rules only to scope it narrowly.")
                    .font(k.ty.small)
                    .color(k.c.text_base)
                    .w_full()
                    .wrap(),
            ),
        setting_row(
            "Global auto-submit mode",
            Some(
                "Off acts as an instant kill switch overriding every rule. Rules only requires a rule with Auto-submit: On.",
            ),
            auto_submit_mode_seg,
            k,
        ),
        setting_row(
            "Minimum score for automation",
            Some(
                "Optional 0–100 threshold required before arrival auto-apply starts or auto-submit clicks Submit (blank = no minimum). Computes static score inline if missing.",
            ),
            row()
                .gap(8.0)
                .center_y()
                .child(
                    TextInput::new(&s.auto_submit_min_score_input)
                        .label("Auto-submit minimum score")
                        .placeholder("Any")
                        .width(Some(88.0))
                        .on_edit(|st: &mut AppState| &mut st.auto_submit_min_score_input)
                        .on_change(|st: &mut AppState, _| st.save_auto_submit_min_score(false))
                        .on_submit(|st: &mut AppState, _| st.save_auto_submit_min_score(true))
                        .build(k)
                        .key("auto-submit-min-score-input"),
                )
                .child(
                    text("/ 100")
                        .font(k.ty.small.mono())
                        .color(k.c.text_faint),
                ),
            k,
        ),
    ];

    if let Some(ref err) = s.auto_submit_min_score_error {
        auto_submit_rows.push(
            el().px(16.0).py(6.0).child(
                text(err.clone())
                    .font(k.ty.small)
                    .color(danger_color(k))
                    .key("auto-submit-min-score-error"),
            ),
        );
    }

    for plat in Platform::ALL {
        let supported = plat.supports_auto_submit();
        let enabled = supported && s.is_platform_auto_submit_enabled(plat);
        let desc = if supported {
            "Allow guarded auto-submit on verified proposal forms for this platform."
        } else {
            "Unavailable until Khamsat live form and submit selectors are verified (#48)."
        };
        auto_submit_rows.push(setting_row(
            plat.display_name(),
            Some(desc),
            Switch::new(enabled)
                .key(format!("auto-submit-plat-{}", plat.as_str()))
                .label(format!("Enable auto-submit for {}", plat.display_name()))
                .hide_label()
                .disabled(!supported)
                .on_toggle(move |st: &mut AppState| st.toggle_platform_auto_submit_enabled(plat))
                .build(k),
            k,
        ));
    }

    let auto_submit_card = group_card(k, auto_submit_rows).key("settings-auto-submit-card");

    let quiet_desc = if s.quiet_hours.enabled {
        format!(
            "Skip arriving jobs during quiet hours ({}–{} Cairo time).",
            s.quiet_hours.start_eet, s.quiet_hours.end_eet
        )
    } else {
        "Skip arriving jobs during configured quiet hours (currently disabled in General)."
            .to_string()
    };
    let cooldown_desc = format!(
        "Runs one job at a time per platform with {}s cooldown spacing (edit in Settings → Scoring).",
        s.apply_policy.cooldown_base_secs
    );
    let mut auto_apply_rows: Vec<El> = vec![
        row()
            .key("auto-apply-risk-warning")
            .w_full()
            .px(16.0)
            .py(11.0)
            .gap(8.0)
            .center_y()
            .fill(k.alpha(
                crate::ui::theme::warning_color(k),
                if k.dark { 0.14 } else { 0.10 },
            ))
            .child(
                text("At your own risk: auto-apply on arrival runs automatically whenever matching jobs arrive while Radar is running and the companion bridge is connected. It submits only when all guarded auto-submit checks pass; otherwise it prefills for review. Off by default.")
                    .font(k.ty.small)
                    .color(k.c.text_base)
                    .w_full()
                    .wrap(),
            ),
        setting_row(
            "Auto-apply on arrival",
            Some(&cooldown_desc),
            Switch::new(s.apply_policy.auto_apply_on_arrival_enabled)
                .key("auto-apply-global-toggle")
                .label("Enable auto-apply on arrival")
                .hide_label()
                .on_toggle(|st: &mut AppState| {
                    st.request_auto_apply_on_arrival(!st.apply_policy.auto_apply_on_arrival_enabled)
                })
                .build(k),
            k,
        ),
        setting_row(
            "Respect quiet hours",
            Some(&quiet_desc),
            Switch::new(s.apply_policy.auto_apply_respect_quiet_hours)
                .key("auto-apply-respect-quiet-hours")
                .label("Respect quiet hours for auto-apply on arrival")
                .hide_label()
                .on_toggle(|st: &mut AppState| st.toggle_auto_apply_respect_quiet_hours())
                .build(k),
            k,
        ),
    ];

    for plat in Platform::ALL {
        let supported = plat.supports_auto_submit();
        let enabled = supported && s.is_platform_auto_apply_on_arrival_enabled(plat);
        let desc = if supported {
            "Allow matching new jobs on this platform to run automatically on arrival."
        } else {
            "Unavailable until Khamsat live form and submit selectors are verified (#48)."
        };
        auto_apply_rows.push(setting_row(
            plat.display_name(),
            Some(desc),
            Switch::new(enabled)
                .key(format!("auto-apply-plat-{}", plat.as_str()))
                .label(format!(
                    "Enable auto-apply on arrival for {}",
                    plat.display_name()
                ))
                .hide_label()
                .disabled(!supported)
                .on_toggle(move |st: &mut AppState| {
                    st.toggle_platform_auto_apply_on_arrival_enabled(plat)
                })
                .build(k),
            k,
        ));
    }

    let auto_apply_card = group_card(k, auto_apply_rows).key("settings-auto-apply-card");

    let auto_submit_audit_card = if s.auto_submit_audit_log.is_empty() {
        group_card(
            k,
            vec![empty_state_card(
                "auto-submit-audit-empty",
                &ic::FILE_DOCUMENT,
                "No automation activity yet",
                "Every arrival decision (skipped, prefilled, submitted, failed) and click-triggered auto-submit attempt is logged here.",
                k,
            )],
        )
        .key("auto-submit-audit-log-empty")
    } else {
        let rows: Vec<El> = s
            .auto_submit_audit_log
            .iter()
            .take(15)
            .map(|entry| {
                let is_arrival = entry.stage_reached == radar_core::AUTO_APPLY_ARRIVAL_AUDIT_STAGE;
                let source_badge = Badge::new(if is_arrival { "Arrival" } else { "Click" })
                    .variant(if is_arrival {
                        BadgeVariant::Neutral
                    } else {
                        BadgeVariant::Subtle
                    })
                    .build(k);
                let title = format!("{} · {}", entry.job_key, entry.action_taken);
                let mut parts = Vec::new();
                if let Some(sc) = entry.score {
                    parts.push(format!("score {sc}"));
                }
                if let Some(ref code) = entry.error_code {
                    parts.push(format!("reason: {code}"));
                }
                if let Some(first_reason) = entry.gate_failure_reasons.first() {
                    parts.push(first_reason.clone());
                } else if let Some(rat) = entry.rationale.as_ref() {
                    parts.push(rat.clone());
                }
                let desc = parts.join(" · ");
                let ts_label = entry.occurred_at.format("%m-%d %H:%M").to_string();
                setting_row(
                    title,
                    Some(&desc),
                    row().gap(8.0).center_y().child(source_badge).child(
                        text(ts_label)
                            .font(k.ty.small.mono())
                            .color(k.c.text_faint)
                            .single_line(),
                    ),
                    k,
                )
            })
            .collect();
        group_card(k, rows).key("auto-submit-audit-log-list")
    };

    col()
        .w_full()
        .min_w(0.0)
        .gap(16.0)
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .child(section_header("Default behavior", None, k))
                .child(default_card),
        )
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .child(section_header(
                    "Apply Rules (top-to-bottom priority)",
                    Some(
                        Button::new("New rule")
                            .icon(&ic::PLUS)
                            .variant(ButtonVariant::Neutral)
                            .control_size(ControlSize::Small)
                            .on_press(|st: &mut AppState| st.open_new_apply_rule_editor())
                            .build(k)
                            .key("new-apply-rule-btn"),
                    ),
                    k,
                ))
                .child(
                    text("Rules stack field-by-field in priority order and never affect Inbox Filters or alerts. Blank overrides inherit from lower rules or global defaults.")
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .w_full()
                        .wrap(),
                )
                .child(group_card(k, rule_rows)),
        )
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .child(section_header("Quick preview", None, k))
                .child(preview_card),
        )
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .child(section_header(
                    "Auto-submit (at your own risk)",
                    Some(
                        Badge::new(s.apply_policy.auto_submit_mode.short_label())
                            .variant(match s.apply_policy.auto_submit_mode {
                                AutoSubmitMode::Off => BadgeVariant::Subtle,
                                AutoSubmitMode::RulesOnly | AutoSubmitMode::DefaultOn => {
                                    BadgeVariant::Warning
                                }
                            })
                            .build(k)
                            .key("auto-submit-mode-badge"),
                    ),
                    k,
                ))
                .child(auto_submit_card),
        )
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .child(section_header(
                    "Auto-apply on arrival (at your own risk)",
                    Some(
                        Badge::new(if s.apply_policy.auto_apply_on_arrival_enabled {
                            "On"
                        } else {
                            "Off"
                        })
                        .variant(if s.apply_policy.auto_apply_on_arrival_enabled {
                            BadgeVariant::Warning
                        } else {
                            BadgeVariant::Subtle
                        })
                        .build(k)
                        .key("auto-apply-mode-badge"),
                    ),
                    k,
                ))
                .child(auto_apply_card),
        )
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .child(section_header("Recent automation activity", None, k))
                .child(auto_submit_audit_card),
        )
}

fn toggle_chip<S: 'static>(
    key: impl Into<String>,
    label: impl Into<String>,
    active: bool,
    k: &Kit,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    let label_s = label.into();
    let active_fill = if k.dark { k.c.layer_01 } else { k.c.layer_03 };
    let chip = row()
        .key(key.into())
        .role("checkbox")
        .label(label_s.clone())
        .w_full()
        .min_w(0.0)
        .h(28.0)
        .px(8.0)
        .center()
        .radius(k.radius.sm)
        .border(
            0.5,
            if active {
                k.c.border_strong
            } else {
                k.c.border_muted
            },
        )
        .cursor(Cursor::Pointer)
        .on_press(on_press)
        .child(
            text(label_s)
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
        if active { active_fill } else { k.c.bg_base },
        k.c.hover,
        false,
        true,
    )
}

/// Renders the focused Create / Edit **Apply Rule** modal dialog (`#63`).
pub fn build_editor_dialog(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    let Some(ref ed) = s.apply_rule_editor else {
        return;
    };
    let is_new = ed.id.is_none();
    let title = if is_new {
        "New Apply Rule"
    } else {
        "Edit Apply Rule"
    };

    // Identity row
    let identity_row = row()
        .w_full()
        .min_w(0.0)
        .gap(12.0)
        .center_y()
        .child(
            el().grow(1.0).min_w(0.0).child(
                Field::new()
                    .label("Rule name")
                    .control(
                        TextInput::new(&ed.name)
                            .label("Rule name")
                            .placeholder("e.g., High-budget Rust projects")
                            .dir(Direction::Auto)
                            .width(None)
                            .on_edit(|st: &mut AppState| {
                                &mut st
                                    .apply_rule_editor
                                    .as_mut()
                                    .expect("apply rule editor open")
                                    .name
                            })
                            .build(k)
                            .key("ar-name"),
                    )
                    .build(k),
            ),
        )
        .child(
            col()
                .gap(4.0)
                .child(
                    text("Enabled")
                        .font(k.ty.small_medium)
                        .color(k.c.text_muted),
                )
                .child(
                    Switch::new(ed.enabled)
                        .key("ar-enabled")
                        .label("Rule enabled")
                        .hide_label()
                        .on_toggle(|st: &mut AppState| {
                            if let Some(e) = st.apply_rule_editor.as_mut() {
                                e.enabled = !e.enabled;
                            }
                        })
                        .build(k),
                ),
        );

    // Match Conditions: Platforms
    let platform_grid = Platform::ALL.into_iter().fold(
        el().w_full()
            .min_w(0.0)
            .grid_columns(&[
                GridTrack::new(0.0, 1.0),
                GridTrack::new(0.0, 1.0),
                GridTrack::new(0.0, 1.0),
                GridTrack::new(0.0, 1.0),
            ])
            .gap(6.0),
        |grid, plat| {
            let active = ed.platforms.contains(&plat);
            grid.child(toggle_chip(
                format!("ar-plat-{}", plat.as_str()),
                plat.display_name(),
                active,
                k,
                move |st: &mut AppState| {
                    if let Some(e) = st.apply_rule_editor.as_mut() {
                        if let Some(pos) = e.platforms.iter().position(|p| *p == plat) {
                            e.platforms.remove(pos);
                        } else {
                            e.platforms.push(plat);
                        }
                    }
                },
            ))
        },
    );

    // Match Conditions: Categories
    let category_grid = JobCategory::ALL.into_iter().fold(
        el().w_full()
            .min_w(0.0)
            .grid_columns(&[
                GridTrack::new(0.0, 1.0),
                GridTrack::new(0.0, 1.0),
                GridTrack::new(0.0, 1.0),
            ])
            .gap(6.0),
        |grid, cat| {
            let active = ed.categories.contains(&cat);
            grid.child(toggle_chip(
                format!("ar-cat-{}", cat.as_str()),
                cat.display_name(),
                active,
                k,
                move |st: &mut AppState| {
                    if let Some(e) = st.apply_rule_editor.as_mut() {
                        if let Some(pos) = e.categories.iter().position(|c| *c == cat) {
                            e.categories.remove(pos);
                        } else {
                            e.categories.push(cat);
                        }
                    }
                },
            ))
        },
    );

    // Project type & Language row
    let pt_idx = match ed.project_type_filter {
        None => 0,
        Some(ProjectType::Fixed) => 1,
        Some(ProjectType::Recurring) => 2,
    };
    let pt_seg = filter_segmented(
        "ar-project-type",
        &["Any", "Fixed", "Recurring"],
        &["ar-pt-any", "ar-pt-fixed", "ar-pt-recurring"],
        pt_idx,
        k,
        |st: &mut AppState, i| {
            if let Some(e) = st.apply_rule_editor.as_mut() {
                e.project_type_filter = match i {
                    1 => Some(ProjectType::Fixed),
                    2 => Some(ProjectType::Recurring),
                    _ => None,
                };
            }
        },
    );

    let lang_idx = match ed.language {
        None => 0,
        Some(PersonaLanguage::Ar) => 1,
        Some(PersonaLanguage::En) => 2,
    };
    let lang_seg = filter_segmented(
        "ar-language",
        &["Any", "Arabic", "English"],
        &["ar-lang-any", "ar-lang-ar", "ar-lang-en"],
        lang_idx,
        k,
        |st: &mut AppState, i| {
            if let Some(e) = st.apply_rule_editor.as_mut() {
                e.language = match i {
                    1 => Some(PersonaLanguage::Ar),
                    2 => Some(PersonaLanguage::En),
                    _ => None,
                };
            }
        },
    );

    let kw_mode_seg = filter_segmented(
        "ar-kw-mode",
        &["Any", "All"],
        &["ar-kw-any", "ar-kw-all"],
        match ed.include_mode {
            KeywordMode::Any => 0,
            KeywordMode::All => 1,
        },
        k,
        |st: &mut AppState, i| {
            if let Some(e) = st.apply_rule_editor.as_mut() {
                e.include_mode = if i == 1 {
                    KeywordMode::All
                } else {
                    KeywordMode::Any
                };
            }
        },
    );

    // Optional Filter Profile selector
    let mut fp_opts = vec![SelectOption::new("any", "Any Inbox job")];
    for p in &s.profiles {
        fp_opts.push(SelectOption::new(p.id.to_string(), p.name.clone()));
    }
    let fp_cur = ed
        .filter_profile_id
        .map(|id| id.to_string())
        .unwrap_or_else(|| "any".to_string());
    let fp_select = Select::options("ar-filter-profile-select", fp_opts)
        .label("Matched Filter Profile")
        .appearance(SelectAppearance::Field)
        .control_size(ControlSize::Regular)
        .width(240.0)
        .current(Some(fp_cur.as_str()))
        .open_state(&s.ar_filter_profile_select, |st: &mut AppState| {
            &mut st.ar_filter_profile_select
        })
        .on_choose(|st: &mut AppState, id, _: &mut Tx| {
            if let Some(e) = st.apply_rule_editor.as_mut() {
                e.filter_profile_id = if id == "any" { None } else { id.parse().ok() };
            }
        })
        .build(k, layer);

    // Numeric condition inputs
    let numeric_cond_grid = el()
        .w_full()
        .min_w(0.0)
        .grid_columns(&[
            GridTrack::new(0.0, 1.0),
            GridTrack::new(0.0, 1.0),
            GridTrack::new(0.0, 1.0),
            GridTrack::new(0.0, 1.0),
        ])
        .gap(8.0)
        .child(
            Field::new()
                .label("Min budget ($)")
                .control(
                    TextInput::new(&ed.min_budget)
                        .label("Min budget")
                        .placeholder("Any")
                        .width(None)
                        .on_edit(|st: &mut AppState| {
                            &mut st.apply_rule_editor.as_mut().expect("editor").min_budget
                        })
                        .build(k)
                        .key("ar-min-budget"),
                )
                .build(k),
        )
        .child(
            Field::new()
                .label("Max budget ($)")
                .control(
                    TextInput::new(&ed.max_budget)
                        .label("Max budget")
                        .placeholder("Any")
                        .width(None)
                        .on_edit(|st: &mut AppState| {
                            &mut st.apply_rule_editor.as_mut().expect("editor").max_budget
                        })
                        .build(k)
                        .key("ar-max-budget"),
                )
                .build(k),
        )
        .child(
            Field::new()
                .label("Max offers")
                .control(
                    TextInput::new(&ed.max_offers)
                        .label("Max offers")
                        .placeholder("Any")
                        .width(None)
                        .on_edit(|st: &mut AppState| {
                            &mut st.apply_rule_editor.as_mut().expect("editor").max_offers
                        })
                        .build(k)
                        .key("ar-max-offers"),
                )
                .build(k),
        )
        .child(
            Field::new()
                .label("Min score (0–100)")
                .control(
                    TextInput::new(&ed.min_score)
                        .label("Min score")
                        .placeholder("Any")
                        .width(None)
                        .on_edit(|st: &mut AppState| {
                            &mut st.apply_rule_editor.as_mut().expect("editor").min_score
                        })
                        .build(k)
                        .key("ar-min-score"),
                )
                .build(k),
        );

    // Overrides
    let action_idx = match ed.apply_action {
        None => 0,
        Some(ApplyAction::PrefillTemplate) => 1,
        Some(ApplyAction::OpenPropose) => 2,
        Some(ApplyAction::AiGenerateAndPrefill) => 3,
    };
    let action_seg = filter_segmented(
        "ar-apply-action",
        &["Inherit", "Prefill", "Open Composer", "AI Prefill"],
        &[
            "ar-act-inherit",
            "ar-act-prefill",
            "ar-act-composer",
            "ar-act-ai-prefill",
        ],
        action_idx,
        k,
        |st: &mut AppState, i| {
            if let Some(e) = st.apply_rule_editor.as_mut() {
                e.apply_action = match i {
                    1 => Some(ApplyAction::PrefillTemplate),
                    2 => Some(ApplyAction::OpenPropose),
                    3 => Some(ApplyAction::AiGenerateAndPrefill),
                    _ => None,
                };
            }
        },
    );

    let auto_sub_idx = match ed.auto_submit {
        None => 0,
        Some(true) => 1,
        Some(false) => 2,
    };
    let auto_sub_seg = filter_segmented(
        "ar-auto-submit",
        &["Inherit", "On", "Off"],
        &["ar-auto-sub-inherit", "ar-auto-sub-on", "ar-auto-sub-off"],
        auto_sub_idx,
        k,
        |st: &mut AppState, i| {
            if let Some(e) = st.apply_rule_editor.as_mut() {
                e.auto_submit = match i {
                    1 => Some(true),
                    2 => Some(false),
                    _ => None,
                };
            }
        },
    );

    let auto_apply_idx = match ed.auto_apply_on_arrival {
        None => 0,
        Some(true) => 1,
        Some(false) => 2,
    };
    let auto_apply_seg = filter_segmented(
        "ar-auto-apply-arrival",
        &["Inherit", "On", "Off"],
        &[
            "ar-auto-apply-inherit",
            "ar-auto-apply-on",
            "ar-auto-apply-off",
        ],
        auto_apply_idx,
        k,
        |st: &mut AppState, i| {
            if let Some(e) = st.apply_rule_editor.as_mut() {
                e.auto_apply_on_arrival = match i {
                    1 => Some(true),
                    2 => Some(false),
                    _ => None,
                };
            }
        },
    );

    let style_idx = match ed.include_style_examples {
        None => 0,
        Some(true) => 1,
        Some(false) => 2,
    };
    let style_seg = filter_segmented(
        "ar-style-examples",
        &["Inherit", "Include", "Off"],
        &["ar-style-inherit", "ar-style-on", "ar-style-off"],
        style_idx,
        k,
        |st: &mut AppState, i| {
            if let Some(e) = st.apply_rule_editor.as_mut() {
                e.include_style_examples = match i {
                    1 => Some(true),
                    2 => Some(false),
                    _ => None,
                };
            }
        },
    );

    let mut dt_opts = vec![SelectOption::new("inherit", "Inherit default")];
    for t in &s.default_templates {
        dt_opts.push(SelectOption::new(t.id.to_string(), t.name.clone()));
    }
    let dt_cur = ed
        .default_template_id
        .map(|id| id.to_string())
        .unwrap_or_else(|| "inherit".to_string());
    let dt_select = Select::options("ar-default-tpl-select", dt_opts)
        .label("Default template override")
        .appearance(SelectAppearance::Field)
        .control_size(ControlSize::Regular)
        .width(260.0)
        .current(Some(dt_cur.as_str()))
        .open_state(&s.ar_default_tpl_select, |st: &mut AppState| {
            &mut st.ar_default_tpl_select
        })
        .on_choose(|st: &mut AppState, id, _: &mut Tx| {
            if let Some(e) = st.apply_rule_editor.as_mut() {
                e.default_template_id = if id == "inherit" {
                    None
                } else {
                    id.parse().ok()
                };
            }
        })
        .build(k, layer);

    let mut persona_opts = vec![SelectOption::new("inherit", "Inherit default")];
    for p in &s.personas {
        persona_opts.push(SelectOption::new(
            p.id.clone(),
            format!("{} ({})", p.name, p.language.as_str().to_ascii_uppercase()),
        ));
    }
    let persona_cur = ed
        .persona_id
        .clone()
        .unwrap_or_else(|| "inherit".to_string());
    let persona_select = Select::options("ar-persona-select", persona_opts)
        .label("Persona override")
        .appearance(SelectAppearance::Field)
        .control_size(ControlSize::Regular)
        .width(260.0)
        .current(Some(persona_cur.as_str()))
        .open_state(&s.ar_persona_select, |st: &mut AppState| {
            &mut st.ar_persona_select
        })
        .on_choose(|st: &mut AppState, id, _: &mut Tx| {
            if let Some(e) = st.apply_rule_editor.as_mut() {
                e.persona_id = if id == "inherit" {
                    None
                } else {
                    Some(id.to_string())
                };
            }
        })
        .build(k, layer);

    let mut sys_opts = vec![SelectOption::new("inherit", "Inherit default")];
    for sp in &s.system_prompts {
        sys_opts.push(SelectOption::new(sp.id.to_string(), sp.name.clone()));
    }
    let sys_cur = ed
        .system_prompt_id
        .map(|id| id.to_string())
        .unwrap_or_else(|| "inherit".to_string());
    let sys_select = Select::options("ar-sys-prompt-select", sys_opts)
        .label("System prompt override")
        .appearance(SelectAppearance::Field)
        .control_size(ControlSize::Regular)
        .width(260.0)
        .current(Some(sys_cur.as_str()))
        .open_state(&s.ar_sys_prompt_select, |st: &mut AppState| {
            &mut st.ar_sys_prompt_select
        })
        .on_choose(|st: &mut AppState, id, _: &mut Tx| {
            if let Some(e) = st.apply_rule_editor.as_mut() {
                e.system_prompt_id = if id == "inherit" {
                    None
                } else {
                    id.parse().ok()
                };
            }
        })
        .build(k, layer);

    let mut ptpl_opts = vec![SelectOption::new("inherit", "Inherit default")];
    for pt in &s.prompt_templates {
        ptpl_opts.push(SelectOption::new(pt.id.to_string(), pt.name.clone()));
    }
    let ptpl_cur = ed
        .prompt_template_id
        .map(|id| id.to_string())
        .unwrap_or_else(|| "inherit".to_string());
    let ptpl_select = Select::options("ar-prompt-tpl-select", ptpl_opts)
        .label("Prompt template override")
        .appearance(SelectAppearance::Field)
        .control_size(ControlSize::Regular)
        .width(260.0)
        .current(Some(ptpl_cur.as_str()))
        .open_state(&s.ar_prompt_tpl_select, |st: &mut AppState| {
            &mut st.ar_prompt_tpl_select
        })
        .on_choose(|st: &mut AppState, id, _: &mut Tx| {
            if let Some(e) = st.apply_rule_editor.as_mut() {
                e.prompt_template_id = if id == "inherit" {
                    None
                } else {
                    id.parse().ok()
                };
            }
        })
        .build(k, layer);

    let pricing_overrides_grid = el()
        .w_full()
        .min_w(0.0)
        .grid_columns(&[GridTrack::new(0.0, 1.0), GridTrack::new(0.0, 1.0)])
        .gap(10.0)
        .child(
            Field::new()
                .label("Price position override (0–100%)")
                .control(
                    TextInput::new(&ed.price_position_pct)
                        .label("Price position override")
                        .placeholder("Inherit")
                        .width(None)
                        .on_edit(|st: &mut AppState| {
                            &mut st
                                .apply_rule_editor
                                .as_mut()
                                .expect("editor")
                                .price_position_pct
                        })
                        .build(k)
                        .key("ar-price-pct"),
                )
                .build(k),
        )
        .child(
            Field::new()
                .label("Extra delivery days override (0–90)")
                .control(
                    TextInput::new(&ed.extra_days)
                        .label("Extra days override")
                        .placeholder("Inherit")
                        .width(None)
                        .on_edit(|st: &mut AppState| {
                            &mut st.apply_rule_editor.as_mut().expect("editor").extra_days
                        })
                        .build(k)
                        .key("ar-extra-days"),
                )
                .build(k),
        );

    let mut form = col()
        .w_full()
        .min_w(0.0)
        .gap(12.0)
        .child(identity_row)
        .child(Divider::horizontal().build(k))
        .child(filter_section_label(
            "MATCH CONDITIONS (EMPTY = MATCH ANY)",
            false,
            k,
        ))
        .child(
            col()
                .w_full()
                .gap(5.0)
                .child(
                    text("Marketplaces")
                        .font(k.ty.small_medium)
                        .color(k.c.text_muted),
                )
                .child(platform_grid),
        )
        .child(
            col()
                .w_full()
                .gap(5.0)
                .child(
                    text("Categories")
                        .font(k.ty.small_medium)
                        .color(k.c.text_muted),
                )
                .child(category_grid),
        )
        .child(
            el().w_full()
                .min_w(0.0)
                .grid_columns(&[GridTrack::new(0.0, 1.0), GridTrack::new(0.0, 1.0)])
                .gap(10.0)
                .child(Field::new().label("Project type").control(pt_seg).build(k))
                .child(
                    Field::new()
                        .label("Job language")
                        .control(lang_seg)
                        .build(k),
                ),
        )
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(10.0)
                .child(
                    el().grow(1.0).min_w(0.0).child(
                        Field::new()
                            .label("Include keywords")
                            .control(
                                TextInput::new(&ed.include_keywords)
                                    .label("Include keywords")
                                    .placeholder("rust, typescript, api")
                                    .dir(Direction::Auto)
                                    .width(None)
                                    .on_edit(|st: &mut AppState| {
                                        &mut st
                                            .apply_rule_editor
                                            .as_mut()
                                            .expect("editor")
                                            .include_keywords
                                    })
                                    .build(k)
                                    .key("ar-include-kw"),
                            )
                            .build(k),
                    ),
                )
                .child(
                    el().w(116.0)
                        .child(Field::new().label("Match").control(kw_mode_seg).build(k)),
                ),
        )
        .child(
            Field::new()
                .label("Exclude keywords")
                .control(
                    TextInput::new(&ed.exclude_keywords)
                        .label("Exclude keywords")
                        .placeholder("wordpress, unpaid")
                        .dir(Direction::Auto)
                        .width(None)
                        .on_edit(|st: &mut AppState| {
                            &mut st
                                .apply_rule_editor
                                .as_mut()
                                .expect("editor")
                                .exclude_keywords
                        })
                        .build(k)
                        .key("ar-exclude-kw"),
                )
                .build(k),
        )
        .child(numeric_cond_grid)
        .child(
            Field::new()
                .label("Matched Inbox Filter Profile (optional)")
                .control(fp_select)
                .build(k),
        )
        .child(Divider::horizontal().build(k))
        .child(filter_section_label(
            "SETTING OVERRIDES (BLANK = INHERIT)",
            false,
            k,
        ))
        .child(
            Field::new()
                .label("Apply action")
                .control(action_seg)
                .build(k),
        )
        .child(
            Field::new()
                .label("Auto-submit override (requires global & per-platform toggle)")
                .control(auto_sub_seg)
                .build(k),
        )
        .child(
            Field::new()
                .label("Auto-apply on arrival (at your own risk; requires global & per-platform toggle)")
                .control(auto_apply_seg)
                .build(k),
        )
        .child(
            Field::new()
                .label("Style examples")
                .control(style_seg)
                .build(k),
        )
        .child(
            el().w_full()
                .min_w(0.0)
                .grid_columns(&[GridTrack::new(0.0, 1.0), GridTrack::new(0.0, 1.0)])
                .gap(10.0)
                .child(
                    Field::new()
                        .label("Default template (Prefill)")
                        .control(dt_select)
                        .build(k),
                )
                .child(
                    Field::new()
                        .label("Writing persona (AI / Composer)")
                        .control(persona_select)
                        .build(k),
                ),
        )
        .child(
            el().w_full()
                .min_w(0.0)
                .grid_columns(&[GridTrack::new(0.0, 1.0), GridTrack::new(0.0, 1.0)])
                .gap(10.0)
                .child(
                    Field::new()
                        .label("System prompt (AI / Composer)")
                        .control(sys_select)
                        .build(k),
                )
                .child(
                    Field::new()
                        .label("Prompt template (AI / Composer)")
                        .control(ptpl_select)
                        .build(k),
                ),
        )
        .child(pricing_overrides_grid);

    if let Some(ref err) = ed.error {
        form = form.child(
            text(err.clone())
                .font(k.ty.small)
                .color(danger_color(k))
                .w_full()
                .wrap()
                .key("ar-error"),
        );
    }

    let scroll_body = col()
        .key("ar-editor-scroll")
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(el().w_full().min_w(0.0).px(20.0).py(16.0).child(form))
        .scroll_bar(k);

    let footer = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            text("Editing rules never changes existing drafts or Inbox Filters.")
                .font(k.ty.small)
                .color(k.c.text_faint),
        )
        .child(spacer())
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Neutral)
                .on_press(|st: &mut AppState| st.close_apply_rule_editor())
                .build(k)
                .key("ar-cancel-btn"),
        )
        .child(
            Button::new(if is_new { "Create rule" } else { "Save rule" })
                .variant(ButtonVariant::Contrast)
                .on_press(|st: &mut AppState| st.save_apply_rule_editor())
                .build(k)
                .key("ar-save-btn"),
        );

    Dialog::new("apply-rule-editor", title)
        .open(true)
        .width(680.0)
        .height(620.0)
        .body_padded(false)
        .on_close(|st: &mut AppState| st.close_apply_rule_editor())
        .child(scroll_body)
        .footer(footer)
        .build(k, layer);
}

/// Confirmation dialog shown when leaving `AutoSubmitMode::Off` (`#166`).
/// Default focus stays on Cancel so accidental Enter never arms auto-submit.
pub fn build_auto_submit_confirm_dialog(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    let Some(target_mode) = s.pending_auto_submit_mode_confirm else {
        return;
    };
    let mode_name = target_mode.display_name();
    let body = col()
        .w_full()
        .gap(8.0)
        .child(
            text(format!(
                "Switch global auto-submit mode to \"{mode_name}\"?"
            ))
            .font(k.ty.ui_medium)
            .color(k.c.text_base)
            .w_full()
            .wrap(),
        )
        .child(
            text("Automated submission is irreversible and may violate marketplace Terms of Service or trigger account restrictions. You remain responsible for every bid sent. Enable per-platform toggles individually (Khamsat stays locked until #48). Switching back to Off disables all auto-submit immediately.")
                .font(k.ty.small)
                .color(k.c.text_muted)
                .w_full()
                .wrap(),
        );

    let footer = row()
        .w_full()
        .gap(8.0)
        .child(spacer())
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Contrast)
                .on_press(|st: &mut AppState| st.pending_auto_submit_mode_confirm = None)
                .build(k)
                .key("auto-submit-confirm-cancel"),
        )
        .child(
            Button::new("Enable at my own risk")
                .variant(ButtonVariant::Danger)
                .on_press(move |st: &mut AppState| {
                    st.pending_auto_submit_mode_confirm = None;
                    st.set_auto_submit_mode_now(target_mode);
                })
                .build(k)
                .key("auto-submit-confirm-accept"),
        );

    Dialog::alert("auto-submit-risk-confirm", "Enable Auto-submit?")
        .open(true)
        .width(460.0)
        .fit()
        .body_padded(true)
        .on_close(|st: &mut AppState| st.pending_auto_submit_mode_confirm = None)
        .child(body)
        .footer(footer)
        .build(k, layer);
}

/// Confirmation dialog shown when turning on background `auto_apply_on_arrival` (`#167`).
/// Default focus stays on Cancel so accidental Enter never enables unattended bidding.
pub fn build_auto_apply_confirm_dialog(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    if !s.pending_auto_apply_enable_confirm {
        return;
    }
    let body = col()
        .w_full()
        .gap(8.0)
        .child(
            text("Enable background Auto-apply on arrival?")
                .font(k.ty.ui_medium)
                .color(k.c.text_base)
                .w_full()
                .wrap(),
        )
        .child(
            text("When matching new jobs arrive and Radar Companion is connected, Radar will automatically generate/prefill proposals in the background — and submit them irreversibly if guarded auto-submit is also enabled and every check passes. Marketplace ToS restrictions or account flags are possible. Enable per-platform and per-rule toggles narrowly (Khamsat stays locked until #48). Switching this off stops all queued runs immediately.")
                .font(k.ty.small)
                .color(k.c.text_muted)
                .w_full()
                .wrap(),
        );

    let footer = row()
        .w_full()
        .gap(8.0)
        .child(spacer())
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Contrast)
                .on_press(|st: &mut AppState| st.pending_auto_apply_enable_confirm = false)
                .build(k)
                .key("auto-apply-confirm-cancel"),
        )
        .child(
            Button::new("Enable at my own risk")
                .variant(ButtonVariant::Danger)
                .on_press(|st: &mut AppState| {
                    st.pending_auto_apply_enable_confirm = false;
                    st.set_auto_apply_on_arrival_enabled_now(true);
                })
                .build(k)
                .key("auto-apply-confirm-accept"),
        );

    Dialog::alert("auto-apply-risk-confirm", "Enable Auto-apply on arrival?")
        .open(true)
        .width(460.0)
        .fit()
        .body_padded(true)
        .on_close(|st: &mut AppState| st.pending_auto_apply_enable_confirm = false)
        .child(body)
        .footer(footer)
        .build(k, layer);
}

impl AppState {
    pub(crate) fn sync_auto_submit_inputs_from_policy(&mut self, pol: &radar_core::ApplyPolicy) {
        if !self.auto_submit_min_score_input.focused && self.auto_submit_min_score_error.is_none() {
            let next = pol
                .auto_submit_min_score
                .map(|v| v.to_string())
                .unwrap_or_default();
            if self.auto_submit_min_score_input.text != next {
                self.auto_submit_min_score_input = TextEdit::new(next);
            }
        }
    }

    pub fn request_auto_submit_mode(&mut self, mode: AutoSubmitMode) {
        if mode == self.apply_policy.auto_submit_mode {
            return;
        }
        // Switching back to Off is always an instant 1-click kill switch.
        if mode == AutoSubmitMode::Off {
            self.pending_auto_submit_mode_confirm = None;
            self.set_auto_submit_mode_now(AutoSubmitMode::Off);
            return;
        }
        if self.apply_policy.auto_submit_mode == AutoSubmitMode::Off {
            self.pending_auto_submit_mode_confirm = Some(mode);
            return;
        }
        self.set_auto_submit_mode_now(mode);
    }

    pub fn set_auto_submit_mode_now(&mut self, mode: AutoSubmitMode) {
        let min_score = self.apply_policy.auto_submit_min_score;
        let now = self
            .engine
            .as_ref()
            .map(|e| e.now_utc())
            .unwrap_or_else(chrono::Utc::now);
        if let Some(engine) = &self.engine {
            match engine.store.set_auto_submit_settings(mode, min_score, now) {
                Ok(pol) => {
                    self.apply_policy = pol;
                }
                Err(err) => {
                    self.push_toast(format!("Failed to save auto-submit mode: {err}"), None);
                    return;
                }
            }
        } else {
            self.apply_policy.auto_submit_mode = mode;
        }
        self.push_toast(format!("Auto-submit mode: {}", mode.short_label()), None);
    }

    pub fn save_auto_submit_min_score(&mut self, show_toast: bool) {
        let trimmed = self.auto_submit_min_score_input.text.trim();
        let parsed = if trimmed.is_empty() {
            Ok(None)
        } else {
            match trimmed.parse::<u8>() {
                Ok(v) if v <= 100 => Ok(Some(v)),
                _ => Err("Enter a whole number between 0 and 100, or leave blank.".to_string()),
            }
        };
        let min_score = match parsed {
            Ok(v) => v,
            Err(err) => {
                self.auto_submit_min_score_error = Some(err);
                return;
            }
        };
        self.auto_submit_min_score_error = None;
        let mode = self.apply_policy.auto_submit_mode;
        let now = self
            .engine
            .as_ref()
            .map(|e| e.now_utc())
            .unwrap_or_else(chrono::Utc::now);
        if let Some(engine) = &self.engine {
            match engine.store.set_auto_submit_settings(mode, min_score, now) {
                Ok(pol) => {
                    self.apply_policy = pol;
                }
                Err(err) => {
                    self.auto_submit_min_score_error = Some(err.to_string());
                    return;
                }
            }
        } else {
            self.apply_policy.auto_submit_min_score = min_score;
        }
        if show_toast {
            self.push_toast("Auto-submit minimum score saved", None);
        }
    }

    pub fn request_auto_apply_on_arrival(&mut self, enable: bool) {
        if enable == self.apply_policy.auto_apply_on_arrival_enabled {
            return;
        }
        if !enable {
            self.pending_auto_apply_enable_confirm = false;
            self.set_auto_apply_on_arrival_enabled_now(false);
            return;
        }
        self.pending_auto_apply_enable_confirm = true;
    }

    pub fn set_auto_apply_on_arrival_enabled_now(&mut self, enabled: bool) {
        let respect_quiet = self.apply_policy.auto_apply_respect_quiet_hours;
        let now = self
            .engine
            .as_ref()
            .map(|e| e.now_utc())
            .unwrap_or_else(chrono::Utc::now);
        if let Some(engine) = &self.engine {
            match engine
                .store
                .set_auto_apply_settings(enabled, respect_quiet, now)
            {
                Ok(pol) => self.apply_policy = pol,
                Err(err) => {
                    self.push_toast(
                        format!("Failed to save auto-apply on arrival setting: {err}"),
                        None,
                    );
                    return;
                }
            }
        } else {
            self.apply_policy.auto_apply_on_arrival_enabled = enabled;
        }
        if let Some(h) = &self.auto_apply_handle {
            h.notify_policy_changed();
        }
        self.push_toast(
            if enabled {
                "Auto-apply on arrival enabled"
            } else {
                "Auto-apply on arrival disabled"
            },
            None,
        );
    }

    pub fn toggle_auto_apply_respect_quiet_hours(&mut self) {
        let next = !self.apply_policy.auto_apply_respect_quiet_hours;
        let enabled = self.apply_policy.auto_apply_on_arrival_enabled;
        let now = self
            .engine
            .as_ref()
            .map(|e| e.now_utc())
            .unwrap_or_else(chrono::Utc::now);
        if let Some(engine) = &self.engine {
            match engine.store.set_auto_apply_settings(enabled, next, now) {
                Ok(pol) => self.apply_policy = pol,
                Err(err) => {
                    self.push_toast(format!("Failed to save quiet-hours setting: {err}"), None);
                    return;
                }
            }
        } else {
            self.apply_policy.auto_apply_respect_quiet_hours = next;
        }
        if let Some(h) = &self.auto_apply_handle {
            h.notify_policy_changed();
        }
        self.push_toast(
            if next {
                "Auto-apply will pause during quiet hours"
            } else {
                "Auto-apply will ignore quiet hours"
            },
            None,
        );
    }

    pub fn seed_demo_auto_submit_audit_log(&mut self) {
        if !self.auto_submit_audit_log.is_empty() {
            return;
        }
        let now = chrono::Utc::now();
        self.auto_submit_audit_log = vec![
            radar_core::ApplyAuditEntry {
                id: 101,
                job_key: "mostaql:1301637".into(),
                stage_reached: radar_core::AUTO_SUBMIT_AUDIT_STAGE.into(),
                gate_failure_reasons: Vec::new(),
                client_metrics_snapshot_json: None,
                profile_version: 1,
                rules_version: 1,
                llm_model: Some("gemini-helium".into()),
                score: Some(88),
                rationale: Some(
                    "trigger=app · source=ai_generated · Rule: High-budget Rust".into(),
                ),
                prompt_excerpt: None,
                response_excerpt: None,
                system_prompt_id: None,
                style_example_ids: Vec::new(),
                linter_flags: Vec::new(),
                action_taken: radar_core::AUTO_SUBMIT_ACTION_SUBMITTED.into(),
                credit_balance_before: Some(12),
                credit_balance_after: None,
                error_code: None,
                occurred_at: now - chrono::Duration::minutes(12),
            },
            radar_core::ApplyAuditEntry {
                id: 102,
                job_key: "nafezly:60814".into(),
                stage_reached: radar_core::AUTO_SUBMIT_AUDIT_STAGE.into(),
                gate_failure_reasons: vec!["CAPTCHA or challenge detected".into()],
                client_metrics_snapshot_json: None,
                profile_version: 1,
                rules_version: 1,
                llm_model: None,
                score: Some(81),
                rationale: Some("trigger=notification · source=template · Default on".into()),
                prompt_excerpt: None,
                response_excerpt: None,
                system_prompt_id: None,
                style_example_ids: Vec::new(),
                linter_flags: Vec::new(),
                action_taken: radar_core::AUTO_SUBMIT_ACTION_BLOCKED_PREFILLED.into(),
                credit_balance_before: None,
                credit_balance_after: None,
                error_code: Some("captcha_detected".into()),
                occurred_at: now - chrono::Duration::minutes(47),
            },
            radar_core::ApplyAuditEntry {
                id: 103,
                job_key: "mostaql:1302104".into(),
                stage_reached: radar_core::AUTO_APPLY_ARRIVAL_AUDIT_STAGE.into(),
                gate_failure_reasons: vec![
                    "Skipped during quiet hours (23:00–07:00 Cairo time)".into(),
                ],
                client_metrics_snapshot_json: None,
                profile_version: 1,
                rules_version: 1,
                llm_model: None,
                score: Some(84),
                rationale: Some(
                    "trigger=arrival · source=ai_generated · Rule: High-budget Rust".into(),
                ),
                prompt_excerpt: None,
                response_excerpt: None,
                system_prompt_id: None,
                style_example_ids: Vec::new(),
                linter_flags: Vec::new(),
                action_taken: radar_core::AUTO_APPLY_ACTION_SKIPPED.into(),
                credit_balance_before: Some(11),
                credit_balance_after: None,
                error_code: Some("quiet_hours_active".into()),
                occurred_at: now - chrono::Duration::minutes(63),
            },
        ];
    }

    /// Persists the global default Apply action (`prefill_template` | `open_propose` | `ai_generate_and_prefill`) (`#63`, `#165`).
    pub fn set_default_apply_action_now(&mut self, action: ApplyAction) {
        if let Some(engine) = &self.engine
            && let Err(err) = engine.store.set_default_apply_action(action)
        {
            self.push_toast(format!("Failed to save default Apply action: {err}"), None);
            return;
        }
        self.default_apply_action = action;
    }

    pub fn open_new_apply_rule_editor(&mut self) {
        self.apply_rule_editor = Some(Box::new(ApplyRuleEditorState::new_empty()));
    }

    pub fn open_edit_apply_rule_editor(&mut self, id: i64) {
        let Some(rule) = self.apply_rules.iter().find(|r| r.id == id).cloned() else {
            return;
        };
        self.apply_rule_editor = Some(Box::new(ApplyRuleEditorState::from_rule(&rule, false)));
    }

    pub fn close_apply_rule_editor(&mut self) {
        self.apply_rule_editor = None;
    }

    pub fn save_apply_rule_editor(&mut self) {
        let Some(ed) = self.apply_rule_editor.as_ref() else {
            return;
        };
        let is_new = ed.id.is_none();
        let mut rule = match ed.to_apply_rule() {
            Ok(r) => r,
            Err(err) => {
                if let Some(e) = self.apply_rule_editor.as_mut() {
                    e.error = Some(err);
                }
                return;
            }
        };

        if let Some(engine) = &self.engine {
            let res = if is_new {
                engine.store.create_apply_rule(&rule)
            } else {
                engine.store.update_apply_rule(&rule)
            };
            match res {
                Ok(saved) => {
                    if let Ok(list) = engine.store.list_apply_rules() {
                        self.apply_rules = list;
                    } else if is_new {
                        self.apply_rules.push(saved);
                    } else if let Some(slot) =
                        self.apply_rules.iter_mut().find(|r| r.id == saved.id)
                    {
                        *slot = saved;
                    }
                    self.apply_rule_editor = None;
                    self.push_toast(
                        if is_new {
                            "Apply Rule created".to_string()
                        } else {
                            "Apply Rule updated".to_string()
                        },
                        None,
                    );
                }
                Err(err) => {
                    if let Some(e) = self.apply_rule_editor.as_mut() {
                        e.error = Some(err.to_string());
                    }
                }
            }
            return;
        }

        // In-memory / headless mode
        if is_new {
            let next_id = self.apply_rules.iter().map(|r| r.id).max().unwrap_or(0) + 1;
            let next_order = self
                .apply_rules
                .iter()
                .map(|r| r.sort_order)
                .max()
                .map(|m| m + 1)
                .unwrap_or(0);
            rule.id = next_id;
            rule.sort_order = next_order;
            self.apply_rules.push(rule);
        } else if let Some(slot) = self.apply_rules.iter_mut().find(|r| r.id == rule.id) {
            *slot = rule;
        }
        self.apply_rules.sort_by(|a, b| {
            a.sort_order
                .cmp(&b.sort_order)
                .then_with(|| a.id.cmp(&b.id))
        });
        self.apply_rule_editor = None;
        self.push_toast(
            if is_new {
                "Apply Rule created".to_string()
            } else {
                "Apply Rule updated".to_string()
            },
            None,
        );
    }

    pub fn toggle_apply_rule_enabled(&mut self, id: i64) {
        let Some(cur) = self
            .apply_rules
            .iter()
            .find(|r| r.id == id)
            .map(|r| r.enabled)
        else {
            return;
        };
        let next = !cur;
        if let Some(engine) = &self.engine {
            if let Err(err) = engine.store.set_apply_rule_enabled(id, next) {
                self.push_toast(format!("Failed to update Apply Rule: {err}"), None);
                return;
            }
            if let Ok(list) = engine.store.list_apply_rules() {
                self.apply_rules = list;
                return;
            }
        }
        if let Some(rule) = self.apply_rules.iter_mut().find(|r| r.id == id) {
            rule.enabled = next;
        }
    }

    pub fn move_apply_rule_now(&mut self, id: i64, move_up: bool) {
        if let Some(engine) = &self.engine {
            match engine.store.move_apply_rule(id, move_up) {
                Ok(list) => {
                    self.apply_rules = list;
                }
                Err(err) => {
                    self.push_toast(format!("Failed to reorder Apply Rules: {err}"), None);
                }
            }
            return;
        }

        // In-memory / headless mode: mirror atomic sort_order swap with tie normalization.
        self.apply_rules.sort_by(|a, b| {
            a.sort_order
                .cmp(&b.sort_order)
                .then_with(|| a.id.cmp(&b.id))
        });
        let Some(pos) = self.apply_rules.iter().position(|r| r.id == id) else {
            return;
        };
        let neighbor = if move_up {
            pos.checked_sub(1)
        } else if pos + 1 < self.apply_rules.len() {
            Some(pos + 1)
        } else {
            None
        };
        let Some(other_pos) = neighbor else {
            return;
        };
        for (idx, r) in self.apply_rules.iter_mut().enumerate() {
            r.sort_order = idx as i64;
        }
        let ord_a = self.apply_rules[pos].sort_order;
        let ord_b = self.apply_rules[other_pos].sort_order;
        self.apply_rules[pos].sort_order = ord_b;
        self.apply_rules[other_pos].sort_order = ord_a;
        self.apply_rules.sort_by(|a, b| {
            a.sort_order
                .cmp(&b.sort_order)
                .then_with(|| a.id.cmp(&b.id))
        });
    }

    pub fn delete_apply_rule_now(&mut self, id: i64) {
        if let Some(engine) = &self.engine {
            if let Err(err) = engine.store.delete_apply_rule(id) {
                self.push_toast(format!("Failed to delete Apply Rule: {err}"), None);
                return;
            }
            if let Ok(list) = engine.store.list_apply_rules() {
                self.apply_rules = list;
            } else {
                self.apply_rules.retain(|r| r.id != id);
            }
            if self.apply_rule_editor.as_ref().and_then(|e| e.id) == Some(id) {
                self.apply_rule_editor = None;
            }
            self.push_toast("Apply Rule deleted", None);
            return;
        }

        self.apply_rules.retain(|r| r.id != id);
        if self.apply_rule_editor.as_ref().and_then(|e| e.id) == Some(id) {
            self.apply_rule_editor = None;
        }
        self.push_toast("Apply Rule deleted", None);
    }

    /// Populates realistic sample Apply Rules for headless UI verification scenes (`#63`).
    pub fn seed_demo_apply_rules(&mut self) {
        if !self.apply_rules.is_empty() {
            return;
        }
        let first_tpl_id = self.default_templates.first().map(|t| t.id);
        let en_persona_id = self
            .personas
            .iter()
            .find(|p| p.language == PersonaLanguage::En)
            .map(|p| p.id.clone());
        let first_sys_id = self.system_prompts.first().map(|s| s.id);
        let short_prompt_id = self.prompt_templates.get(1).map(|p| p.id);

        self.apply_rules = vec![
            ApplyRule {
                id: 1,
                name: "High-budget Rust & Extensions".into(),
                enabled: true,
                sort_order: 0,
                platforms: vec![Platform::Mostaql, Platform::Nafezly],
                categories: vec![JobCategory::ProgrammingDevelopment],
                project_type_filter: Some(ProjectType::Fixed),
                include_keywords: vec!["rust".into(), "extension".into()],
                include_mode: KeywordMode::Any,
                exclude_keywords: vec!["wordpress".into()],
                language: None,
                min_budget: Some(400.0),
                max_budget: None,
                max_offers: Some(10),
                min_score: None,
                filter_profile_id: Some(1),
                apply_action: Some(ApplyAction::OpenPropose),
                default_template_id: None,
                persona_id: en_persona_id,
                system_prompt_id: first_sys_id,
                prompt_template_id: short_prompt_id,
                include_style_examples: Some(true),
                price_position_pct: Some(75),
                extra_days: Some(2),
                auto_submit: Some(true),
                auto_apply_on_arrival: Some(true),
            },
            ApplyRule {
                id: 2,
                name: "Quick Arabic Prefill".into(),
                enabled: true,
                sort_order: 1,
                platforms: vec![Platform::Khamsat, Platform::Kafiil],
                categories: Vec::new(),
                project_type_filter: None,
                include_keywords: Vec::new(),
                include_mode: KeywordMode::Any,
                exclude_keywords: Vec::new(),
                language: Some(PersonaLanguage::Ar),
                min_budget: None,
                max_budget: Some(250.0),
                max_offers: None,
                min_score: None,
                filter_profile_id: None,
                apply_action: Some(ApplyAction::PrefillTemplate),
                default_template_id: first_tpl_id,
                persona_id: None,
                system_prompt_id: None,
                prompt_template_id: None,
                include_style_examples: Some(false),
                price_position_pct: Some(35),
                extra_days: Some(1),
                auto_submit: None,
                auto_apply_on_arrival: None,
            },
            ApplyRule {
                id: 3,
                name: "Low-competition fallback".into(),
                enabled: false,
                sort_order: 2,
                platforms: Vec::new(),
                categories: Vec::new(),
                project_type_filter: None,
                include_keywords: Vec::new(),
                include_mode: KeywordMode::Any,
                exclude_keywords: Vec::new(),
                language: None,
                min_budget: None,
                max_budget: None,
                max_offers: Some(5),
                min_score: Some(70),
                filter_profile_id: None,
                apply_action: None,
                default_template_id: None,
                persona_id: None,
                system_prompt_id: None,
                prompt_template_id: None,
                include_style_examples: None,
                price_position_pct: Some(60),
                extra_days: Some(0),
                auto_submit: Some(false),
                auto_apply_on_arrival: Some(false),
            },
        ];
        if self.apply_rule_preview_job_id.is_none() {
            self.apply_rule_preview_job_id = self.jobs.first().map(|j| j.id);
        }
    }
}

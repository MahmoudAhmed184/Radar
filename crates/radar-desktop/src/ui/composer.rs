use crate::ui::state::{AppState, ProposalComposerState};
use crate::ui::theme::{pill_kit, platform_tile};
use radar_core::{BRIDGE_PROMPT_MAX_CHARS, BridgeTarget, ExecutionMode};
use rune::{Direction, El, ScrollSpec, Tx, col, row, spacer, text};
use rune_kit::{
    Button, ButtonVariant, Callout, Checkbox, ControlSize, Dialog, Divider, Field, IconButton,
    IconButtonVariant, Kit, ScrollBar, SegmentedControl, Select, SelectAppearance, SelectOption,
    Spinner, Switch, TextArea,
};
use rune_theme_opencode::icons as ic;

const GEMINI_PRIVACY_SHORT: &str =
    "Gemini Free Tier may use prompts to improve Google products. Avoid client NDAs or secrets.";

fn system_prompt_select(
    s: &AppState,
    comp: &ProposalComposerState,
    k: &Kit,
    layer: &mut Vec<El>,
) -> El {
    let opts: Vec<SelectOption> = s
        .system_prompts
        .iter()
        .map(|sp| SelectOption::new(sp.id.to_string(), sp.name.clone()))
        .collect();
    let current = comp.system_prompt_id.map(|id| id.to_string());
    Select::options("composer-sys-select", opts)
        .label("System prompt")
        .placeholder("No system prompt")
        .appearance(SelectAppearance::Field)
        .control_size(ControlSize::Regular)
        .fill()
        .current(current.as_deref())
        .open_state(&s.composer_sys_select, |st: &mut AppState| {
            &mut st.composer_sys_select
        })
        .on_choose(|st: &mut AppState, id, _: &mut Tx| {
            if let Ok(sid) = id.parse::<i64>() {
                if let Some(c) = st.composer.as_mut() {
                    c.system_prompt_id = Some(sid);
                }
                st.recompute_composer_preview();
            }
        })
        .build(k, layer)
}

fn template_select(s: &AppState, comp: &ProposalComposerState, k: &Kit, layer: &mut Vec<El>) -> El {
    let opts: Vec<SelectOption> = s
        .prompt_templates
        .iter()
        .map(|t| SelectOption::new(t.id.to_string(), t.name.clone()))
        .collect();
    let current = comp.template_id.map(|id| id.to_string());
    Select::options("composer-tpl-select", opts)
        .label("Prompt template")
        .placeholder("No template")
        .appearance(SelectAppearance::Field)
        .control_size(ControlSize::Regular)
        .fill()
        .current(current.as_deref())
        .open_state(&s.composer_tpl_select, |st: &mut AppState| {
            &mut st.composer_tpl_select
        })
        .on_choose(|st: &mut AppState, id, _: &mut Tx| {
            if let Ok(tid) = id.parse::<i64>() {
                st.set_composer_template(tid);
            }
        })
        .build(k, layer)
}

fn persona_select(s: &AppState, comp: &ProposalComposerState, k: &Kit, layer: &mut Vec<El>) -> El {
    let opts: Vec<SelectOption> = s
        .personas
        .iter()
        .map(|p| {
            let lang = p.language.as_str().to_ascii_uppercase();
            let label = if p.is_default && !p.name.eq_ignore_ascii_case("default") {
                format!("{} (Default · {lang})", p.name)
            } else {
                format!("{} ({lang})", p.name)
            };
            SelectOption::new(p.id.clone(), label)
        })
        .collect();
    Select::options("composer-persona-select", opts)
        .label("Persona")
        .placeholder("Default persona")
        .appearance(SelectAppearance::Field)
        .control_size(ControlSize::Regular)
        .fill()
        .current(comp.persona_id.as_deref())
        .open_state(&s.composer_persona_select, |st: &mut AppState| {
            &mut st.composer_persona_select
        })
        .on_choose(|st: &mut AppState, id, _: &mut Tx| {
            st.set_composer_persona(id.to_string());
        })
        .build(k, layer)
}

/// Renders the Propose modal bound to a single job.
/// Non-empty drafts auto-save on close; errors surface as toast notifications.
pub fn build_dialog(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    let Some(ref comp) = s.composer else {
        return;
    };
    let pill_k = pill_kit(k, 26.0, 12.0);

    let header = row()
        .w_full()
        .px(20.0)
        .py(12.0)
        .gap(10.0)
        .center_y()
        .child(platform_tile(comp.platform, 18.0, k))
        .child(
            text("Propose")
                .font(k.ty.body_medium)
                .color(k.c.text_base)
                .single_line(),
        )
        .child(spacer())
        .child(
            IconButton::new(&ic::CLOSE)
                .variant(IconButtonVariant::Ghost)
                .control_size(ControlSize::Regular)
                .label("Close composer")
                .on_press(|st: &mut AppState| st.close_composer())
                .build(k)
                .key("composer-close-btn"),
        );

    let job_strip = row().w_full().px(20.0).py(10.0).child(
        text(comp.job_title.clone())
            .font(k.ty.ui_medium)
            .color(k.c.text_base)
            .grow(1.0)
            .min_w(0.0)
            .wrap()
            .max_lines(2)
            .dir(Direction::Auto),
    );

    // Mode bar full width, with provider pills directly below (left-aligned, separate control).
    let mode_idx = match comp.mode {
        ExecutionMode::WebBridge | ExecutionMode::Prefill => 0,
        ExecutionMode::DirectApi => 1,
    };
    let mode_seg = SegmentedControl::new(&["Browser bridge", "Gemini API"], Some(mode_idx))
        .key("composer-mode-seg")
        .label("Drafting mode")
        .segment_key(0, "composer-mode-bridge")
        .segment_key(1, "composer-mode-direct")
        .width(None)
        .on_pick(|st: &mut AppState, i: usize, _: &mut Tx| {
            let next = if i == 1 {
                ExecutionMode::DirectApi
            } else {
                ExecutionMode::WebBridge
            };
            st.set_composer_mode(next);
        })
        .build(&pill_k);

    let mut delivery_strip = col()
        .key("composer-delivery-strip")
        .w_full()
        .gap(8.0)
        .child(mode_seg);

    if comp.mode != ExecutionMode::DirectApi {
        let target_idx = match comp.bridge_target {
            BridgeTarget::Claude => 0,
            BridgeTarget::Chatgpt => 1,
            BridgeTarget::Gemini => 2,
        };
        let target_seg = SegmentedControl::new(&["Claude", "ChatGPT", "Gemini"], Some(target_idx))
            .key("composer-target-seg")
            .label("Chat provider")
            .segment_key(0, "composer-target-claude")
            .segment_key(1, "composer-target-chatgpt")
            .segment_key(2, "composer-target-gemini")
            .fit()
            .on_pick(|st: &mut AppState, i: usize, _: &mut Tx| {
                if let Some(c) = st.composer.as_mut() {
                    c.bridge_target = BridgeTarget::ALL[i.min(2)];
                }
            })
            .build(&pill_k);
        delivery_strip = delivery_strip.child(
            row()
                .w_full()
                .child(spacer())
                .child(target_seg)
                .child(spacer()),
        );
    }

    // Row 2: Equal-width bordered Select fields for System prompt and Template.
    let prompt_fields = row()
        .key("composer-prompt-fields")
        .w_full()
        .gap(12.0)
        .child(
            col().grow(1.0).min_w(0.0).child(
                Field::new()
                    .label("System prompt")
                    .control(system_prompt_select(s, comp, k, layer))
                    .build(k),
            ),
        )
        .child(
            col().grow(1.0).min_w(0.0).child(
                Field::new()
                    .label("Template")
                    .control(template_select(s, comp, k, layer))
                    .build(k),
            ),
        );

    let persona_row = (!s.personas.is_empty()).then(|| {
        row().key("composer-persona-row").w_full().gap(12.0).child(
            col().grow(1.0).min_w(0.0).child(
                Field::new()
                    .label("Persona (this draft only)")
                    .control(persona_select(s, comp, k, layer))
                    .build(k),
            ),
        )
    });

    // Draft switcher when multiple drafts exist for this job.
    let job_drafts = s.drafts_for_job(comp.job_id);
    let switcher_row = if job_drafts.len() > 1 {
        let mut r = row()
            .key("composer-draft-switcher")
            .w_full()
            .gap(6.0)
            .center_y()
            .flex_wrap()
            .child(
                text(format!("Drafts ({})", job_drafts.len()))
                    .font(k.ty.small_medium)
                    .color(k.c.text_faint),
            );
        for (idx, d) in job_drafts.iter().enumerate() {
            let did = d.id;
            let active = comp.draft_id == Some(did);
            r = r.child(
                Button::new(format!("Draft #{}", idx + 1))
                    .variant(if active {
                        ButtonVariant::Neutral
                    } else {
                        ButtonVariant::GhostMuted
                    })
                    .control_size(ControlSize::Small)
                    .pressed(active)
                    .on_press(move |st: &mut AppState| st.select_composer_draft(did))
                    .build(k)
                    .key(format!("composer-draft-tab-{did}")),
            );
        }
        r = r.child(
            Button::new("New draft")
                .icon(&ic::PLUS)
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(|st: &mut AppState| st.start_new_composer_draft())
                .build(k)
                .key("composer-new-draft-btn"),
        );
        Some(r)
    } else {
        None
    };

    // Alerts: only live prompt truncation notice appears inline.
    // Generation errors are shown via toast notifications so the composer layout never shifts.
    let mut alerts = col().w_full().gap(8.0);
    let has_trunc = comp.preview_was_truncated && comp.mode != ExecutionMode::DirectApi;
    if has_trunc {
        alerts = alerts.child(
            Callout::warning()
                .role("status")
                .title(format!(
                    "Prompt exceeds {BRIDGE_PROMPT_MAX_CHARS} characters"
                ))
                .description(format!(
                    "Combined prompt is {} chars and will be safely truncated to {} chars with closing tags preserved.",
                    comp.preview_original_chars, BRIDGE_PROMPT_MAX_CHARS
                ))
                .build(k)
                .key("composer-truncation-warning"),
        );
    }

    // Proposal editor: compact while empty so Generate/Paste comes first clearly.
    let has_body = !comp.body.text.trim().is_empty();
    let placeholder = if comp.mode == ExecutionMode::DirectApi {
        "Click Generate with Gemini below to draft your proposal here, or paste a reply."
            .to_string()
    } else {
        format!(
            "Click Send to {} below (or Copy prompt / Paste reply) to fill this proposal.",
            comp.bridge_target.display_name()
        )
    };
    let editor_header = row()
        .w_full()
        .center_y()
        .gap(6.0)
        .child(
            text("Generated proposal")
                .font(k.ty.small_medium)
                .color(k.c.text_muted),
        )
        .child(spacer())
        .child(
            Button::new("Copy prompt")
                .icon(&ic::COPY)
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(|st: &mut AppState| st.copy_composer_prompt())
                .build(k)
                .key("composer-copy-prompt-btn"),
        )
        .child(
            Button::new("Paste reply")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(|st: &mut AppState| st.paste_composer_from_clipboard())
                .build(k)
                .key("composer-paste-btn"),
        )
        .child(Divider::vertical().build(k))
        .child(
            text(format!("{} chars", comp.body.text.chars().count()))
                .font(k.ty.small.mono())
                .color(k.c.text_faint),
        );

    let editor = col().w_full().gap(6.0).child(editor_header).child(
        TextArea::new(&comp.body)
            .label("Generated proposal body")
            .placeholder(placeholder)
            .width(None)
            .rows(if has_body { 11 } else { 5 })
            .max_height(if has_body { 300.0 } else { 150.0 })
            .on_edit(|st: &mut AppState| {
                &mut st
                    .composer
                    .as_mut()
                    .expect("composer open during edit")
                    .body
            })
            .on_change(|st: &mut AppState, _| {
                if let Some(c) = st.composer.as_mut() {
                    c.user_edited = true;
                }
            })
            .build(k)
            .dir(Direction::Auto)
            .key("composer-body-input"),
    );

    // Style examples: hidden completely when zero sent proposals have body text.
    let eligible_examples: Vec<_> = s
        .sent_applications
        .iter()
        .filter(|p| !p.is_hidden && p.body.as_deref().is_some_and(|b| !b.trim().is_empty()))
        .collect();

    let examples_box = (!eligible_examples.is_empty()).then(|| {
        let mut box_el = col()
            .w_full()
            .px(12.0)
            .py(9.0)
            .gap(8.0)
            .radius(k.radius.lg)
            .fill(k.c.bg_base)
            .border(0.5, k.c.border_muted)
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .child(
                        Switch::new(comp.include_style_examples)
                            .key("composer-include-examples")
                            .label("Use past winning bids as style")
                            .hide_label()
                            .on_toggle(|st: &mut AppState| st.toggle_composer_include_examples())
                            .build(k),
                    )
                    .child(
                        text("Use past winning bids as style")
                            .font(k.ty.small_medium)
                            .color(k.c.text_muted),
                    )
                    .child(spacer())
                    .child(
                        text(if comp.include_style_examples {
                            format!("{}/3", comp.selected_example_ids.len())
                        } else {
                            "Off".to_string()
                        })
                        .font(k.ty.small.mono())
                        .color(k.c.text_faint),
                    ),
            );

        if comp.include_style_examples {
            let mut list = col()
                .key("composer-examples-list")
                .w_full()
                .gap(5.0)
                .pl(2.0);
            for ex in eligible_examples.iter().take(6) {
                let ex_id = ex.id;
                let checked = comp.selected_example_ids.contains(&ex_id);
                let outcome = ex
                    .outcome
                    .map(|o| format!(" · {}", o.display_name()))
                    .unwrap_or_default();
                let label = format!(
                    "{}: {}{outcome}",
                    ex.platform.display_name(),
                    ex.project_title
                );
                list = list.child(
                    Checkbox::new(checked)
                        .label(label)
                        .on_toggle(move |st: &mut AppState| st.toggle_composer_example(ex_id))
                        .build(k)
                        .key(format!("composer-ex-{ex_id}")),
                );
            }
            box_el = box_el.child(list);
        }
        box_el
    });

    let mut content = col()
        .w_full()
        .min_w(0.0)
        .px(20.0)
        .py(14.0)
        .gap(12.0)
        .child(delivery_strip);
    if let Some(ref reason) = comp.preview_required_reason {
        content = content.child(
            Callout::info()
                .title("Preview required")
                .description(reason.clone())
                .build(k)
                .key("composer-preview-required-notice"),
        );
    }
    if comp.mode == ExecutionMode::DirectApi {
        content = content.child(
            text(GEMINI_PRIVACY_SHORT)
                .key("composer-gemini-privacy-note")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .wrap(),
        );
    }
    content = content.child(prompt_fields);
    if let Some(p_row) = persona_row {
        content = content.child(p_row);
    }
    if let Some(sw) = switcher_row {
        content = content.child(sw);
    }
    if has_trunc {
        content = content.child(alerts);
    }
    content = content.child(editor);
    if let Some(ex_box) = examples_box {
        content = content.child(ex_box);
    }

    let gen_label = if comp.generating {
        "Generating...".to_string()
    } else if comp.mode == ExecutionMode::DirectApi {
        "Generate with Gemini".to_string()
    } else {
        format!("Send to {}", comp.bridge_target.display_name())
    };
    let mut gen_btn = Button::new(gen_label)
        .variant(ButtonVariant::Contrast)
        .control_size(ControlSize::Regular)
        .disabled(comp.generating)
        .on_press(|st: &mut AppState| st.run_composer_generate());
    if comp.generating {
        gen_btn = gen_btn.leading(Spinner::new().size(11.0).color(k.c.text_muted).build(k));
    }

    let footer = row()
        .w_full()
        .px(20.0)
        .py(12.0)
        .gap(8.0)
        .center_y()
        .child(spacer())
        .child(gen_btn.build(k).key("composer-generate-btn"));

    let shell = col()
        .key("composer-modal-body")
        .w_full()
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .child(header)
        .child(Divider::horizontal().build(k))
        .child(job_strip)
        .child(Divider::horizontal().build(k))
        .child(
            col()
                .key("composer-scroll")
                .w_full()
                .grow(1.0)
                .min_w(0.0)
                .min_h(0.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(content)
                .scroll_bar(k),
        )
        .child(Divider::horizontal().build(k))
        .child(footer);

    Dialog::new("composer", "Propose")
        .open(true)
        .width(840.0)
        .height(640.0)
        .header(false)
        .on_close(|st: &mut AppState| st.close_composer())
        .child(shell)
        .build(k, layer);
}

/// One-time Gemini Free Tier privacy confirmation dialog.
pub fn build_privacy_dialog(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    if !s.gemini_privacy_dialog_open {
        return;
    }
    let body = col()
        .w_full()
        .gap(10.0)
        .child(
            text("Google's Gemini Free Tier terms permit prompts and generated responses to be used to improve Google products.")
                .font(k.ty.ui)
                .color(k.c.text_base)
                .w_full()
                .wrap(),
        )
        .child(
            text("Keep confidential client NDAs, private credentials, and sensitive personal data out of Free Tier prompts and templates. Your API key is stored only in KWallet and never enters SQLite.")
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
                .variant(ButtonVariant::Neutral)
                .on_press(|st: &mut AppState| st.cancel_gemini_privacy_dialog())
                .build(k)
                .key("gemini-privacy-cancel"),
        )
        .child(
            Button::new("I understand")
                .variant(ButtonVariant::Contrast)
                .on_press(|st: &mut AppState| st.confirm_gemini_privacy_dialog())
                .build(k)
                .key("gemini-privacy-confirm"),
        );

    Dialog::alert("gemini-privacy-confirm-dialog", "Gemini API Privacy Notice")
        .open(true)
        .width(460.0)
        .fit()
        .body_padded(true)
        .on_close(|st: &mut AppState| st.cancel_gemini_privacy_dialog())
        .child(body)
        .footer(footer)
        .build(k, layer);
}

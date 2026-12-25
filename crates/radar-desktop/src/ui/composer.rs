use crate::ui::state::{AppState, ProposalComposerState};
use crate::ui::theme::{CALCULATOR, pill_kit, platform_tile};
use radar_core::{BridgeTarget, ExecutionMode};
use rune::{Direction, El, ScrollSpec, Tx, col, el, row, spacer, text};
use rune_kit::{
    Button, ButtonVariant, Checkbox, ControlSize, Dialog, Divider, IconButton, IconButtonVariant,
    Kit, ScrollBar, SegmentedControl, Select, SelectAppearance, SelectOption, Spinner, Switch,
    TextArea, TextInput,
};
use rune_theme_opencode::icons as ic;

fn template_select(s: &AppState, comp: &ProposalComposerState, k: &Kit, layer: &mut Vec<El>) -> El {
    let opts: Vec<SelectOption> = s
        .prompt_templates
        .iter()
        .map(|t| SelectOption::new(t.id.to_string(), t.name.clone()))
        .collect();
    let current = comp.template_id.map(|id| id.to_string());
    Select::options("composer-tpl-select", opts)
        .label("Template")
        .placeholder("Template")
        .appearance(SelectAppearance::Field)
        .control_size(ControlSize::Small)
        .width(150.0)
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
            let label = format!("{} ({lang})", p.name);
            SelectOption::new(p.id.clone(), label)
        })
        .collect();
    Select::options("composer-persona-select", opts)
        .label("Persona")
        .placeholder("Persona")
        .appearance(SelectAppearance::Field)
        .control_size(ControlSize::Small)
        .width(142.0)
        .current(comp.persona_id.as_deref())
        .open_state(&s.composer_persona_select, |st: &mut AppState| {
            &mut st.composer_persona_select
        })
        .on_choose(|st: &mut AppState, id, _: &mut Tx| {
            st.set_composer_persona(id.to_string());
        })
        .build(k, layer)
}

/// Unified **Propose** modal (R2 layout):
/// - Header: platform badge + `Propose` + compact draft switcher pills + top-right close `×`.
/// - Job title strip (`Direction::Auto`).
/// - Offer row: editable `Bid (USD)`, `Delivery (days)`, and `Estimate` button.
/// - Source bar: `Gemini API | Browser bridge` toggle left, `Template` & `Persona` dropdowns right.
/// - Unified editor box: borderless `TextArea` + thin bottom bar with icon-only Copy, char count,
///   and **icon-only Generate** button.
/// - Footer: `Style bids` toggle switch left, green `Prefill` primary CTA right.
/// - Non-empty drafts auto-save silently on close or prefill.
pub fn build_dialog(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    let Some(ref comp) = s.composer else {
        return;
    };
    let pill_k = pill_kit(k, 26.0, 11.0);
    let job_drafts = s.drafts_for_job(comp.job_id);

    // Header with compact draft switcher and top-right close button.
    let mut title_row = row()
        .gap(8.0)
        .center_y()
        .child(platform_tile(comp.platform, 18.0, k))
        .child(
            text("Propose")
                .font(k.ty.body_medium)
                .color(k.c.text_base)
                .single_line(),
        );
    if !job_drafts.is_empty() {
        let mut pills = row()
            .key("composer-draft-switcher")
            .pl(4.0)
            .gap(4.0)
            .center_y();
        for (idx, d) in job_drafts.iter().enumerate() {
            let did = d.id;
            let active = comp.draft_id == Some(did);
            pills = pills.child(
                Button::new(format!("Draft #{}", idx + 1))
                    .variant(if active {
                        ButtonVariant::Neutral
                    } else {
                        ButtonVariant::GhostMuted
                    })
                    .control_size(ControlSize::Mini)
                    .pressed(active)
                    .on_press(move |st: &mut AppState| st.select_composer_draft(did))
                    .build(k)
                    .key(format!("composer-draft-tab-{did}")),
            );
        }
        pills = pills.child(
            IconButton::new(&ic::PLUS)
                .variant(IconButtonVariant::Ghost)
                .control_size(ControlSize::Mini)
                .side(22.0)
                .label("New draft")
                .help("Start a new draft")
                .on_press(|st: &mut AppState| st.start_new_composer_draft())
                .build(k)
                .key("composer-new-draft-btn"),
        );
        title_row = title_row.child(pills);
    }

    let header = row()
        .w_full()
        .px(18.0)
        .py(11.0)
        .gap(10.0)
        .center_y()
        .child(title_row)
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

    let job_strip = row().w_full().px(18.0).py(10.0).child(
        text(comp.job_title.clone())
            .font(k.ty.ui_medium)
            .color(k.c.text_base)
            .grow(1.0)
            .min_w(0.0)
            .wrap()
            .max_lines(2)
            .dir(Direction::Auto),
    );

    // Row 1: Editable Bid (USD), Delivery (days), and Estimate button.
    let bid_label_row = row()
        .w_full()
        .center_y()
        .child(
            text("Bid (USD)")
                .font(k.ty.small_medium)
                .color(k.c.text_muted),
        )
        .child(spacer())
        .child(if let Some(ref hint) = comp.formula_bid_hint {
            text(hint.clone())
                .font(k.ty.small.mono())
                .color(k.c.text_faint)
        } else {
            el().size(0.0, 0.0)
        });
    let days_label_row = row()
        .w_full()
        .center_y()
        .child(
            text("Delivery")
                .font(k.ty.small_medium)
                .color(k.c.text_muted),
        )
        .child(spacer())
        .child(if let Some(ref hint) = comp.formula_days_hint {
            text(hint.clone())
                .font(k.ty.small.mono())
                .color(k.c.text_faint)
        } else {
            el().size(0.0, 0.0)
        });

    let offer_row = row()
        .key("composer-offer-row")
        .w_full()
        .gap(10.0)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(5.0)
                .child(bid_label_row)
                .child(
                    TextInput::new(&comp.bid_input)
                        .label("Bid amount in USD")
                        .placeholder("150")
                        .width(None)
                        .trailing(text("USD").font(k.ty.small).color(k.c.text_faint).pr(4.0))
                        .on_edit(|st: &mut AppState| {
                            &mut st
                                .composer
                                .as_mut()
                                .expect("composer open during edit")
                                .bid_input
                        })
                        .build(k)
                        .key("composer-bid-input"),
                ),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(5.0)
                .child(days_label_row)
                .child(
                    TextInput::new(&comp.days_input)
                        .label("Delivery days")
                        .placeholder("7")
                        .width(None)
                        .trailing(text("days").font(k.ty.small).color(k.c.text_faint).pr(4.0))
                        .on_edit(|st: &mut AppState| {
                            &mut st
                                .composer
                                .as_mut()
                                .expect("composer open during edit")
                                .days_input
                        })
                        .build(k)
                        .key("composer-days-input"),
                ),
        )
        .child(
            col()
                .gap(5.0)
                .child(text(" ").font(k.ty.small_medium))
                .child(
                    Button::new("Estimate")
                        .icon(&CALCULATOR)
                        .variant(ButtonVariant::Neutral)
                        .control_size(ControlSize::Regular)
                        .help("Fill bid and delivery days from job budget and duration")
                        .on_press(|st: &mut AppState| st.estimate_composer_offer())
                        .build(k)
                        .key("composer-estimate-btn"),
                ),
        );

    // Row 2: Mode pill on the left, Template & Persona dropdowns on the right.
    let mode_idx = match comp.mode {
        ExecutionMode::WebBridge | ExecutionMode::Prefill => 0,
        ExecutionMode::DirectApi => 1,
    };
    let mode_seg = SegmentedControl::new(&["Browser bridge", "Gemini API"], Some(mode_idx))
        .key("composer-mode-seg")
        .label("Drafting mode")
        .segment_key(0, "composer-mode-bridge")
        .segment_key(1, "composer-mode-direct")
        .fit()
        .on_pick(|st: &mut AppState, i: usize, _: &mut Tx| {
            let next = if i == 1 {
                ExecutionMode::DirectApi
            } else {
                ExecutionMode::WebBridge
            };
            st.set_composer_mode(next);
        })
        .build(&pill_k);

    let mut selectors = row()
        .gap(6.0)
        .center_y()
        .child(template_select(s, comp, k, layer));
    if !s.personas.is_empty() {
        selectors = selectors.child(persona_select(s, comp, k, layer));
    }

    let mut source_bar = col()
        .key("composer-delivery-strip")
        .w_full()
        .px(9.0)
        .py(7.0)
        .gap(7.0)
        .radius(k.radius.lg)
        .fill(k.c.bg_base)
        .border(0.5, k.c.border_muted)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .flex_wrap()
                .child(mode_seg)
                .child(spacer())
                .child(selectors),
        );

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
        source_bar = source_bar.child(row().w_full().center_y().child(target_seg).child(spacer()));
    }

    // Row 3: Unified proposal editor box with thin docked footer bar (Copy icon, char count, icon-only Generate).
    let has_body = !comp.body.text.trim().is_empty();
    let placeholder = if comp.mode == ExecutionMode::DirectApi {
        "Write your proposal or click Generate below.".to_string()
    } else {
        format!(
            "Write your proposal or send to {}.",
            comp.bridge_target.display_name()
        )
    };
    let gen_help = if comp.generating {
        "Generating proposal…".to_string()
    } else if comp.mode == ExecutionMode::DirectApi {
        "Generate with Gemini".to_string()
    } else {
        format!("Send to {}", comp.bridge_target.display_name())
    };
    let gen_control = if comp.generating {
        el().key("composer-generate-btn")
            .size(26.0, 26.0)
            .radius(k.radius.sm)
            .fill(k.c.layer_03)
            .center()
            .label(gen_help.clone())
            .help(gen_help)
            .child(Spinner::new().size(12.0).color(k.c.text_muted).build(k))
    } else {
        Button::new("")
            .icon(&ic::ARROW_UP)
            .variant(ButtonVariant::Contrast)
            .control_size(ControlSize::Small)
            .help(gen_help.clone())
            .on_press(|st: &mut AppState| st.run_composer_generate())
            .build(k)
            .key("composer-generate-btn")
            .label(gen_help)
            .w(26.0)
            .h(26.0)
            .px(0.0)
    };

    let editor_footer = row()
        .w_full()
        .px(8.0)
        .py(6.0)
        .gap(8.0)
        .center_y()
        .fill(k.c.layer_01)
        .child(
            IconButton::new(&ic::COPY)
                .variant(IconButtonVariant::Ghost)
                .control_size(ControlSize::Mini)
                .side(24.0)
                .label("Copy prompt")
                .help("Copy prompt")
                .on_press(|st: &mut AppState| st.copy_composer_prompt())
                .build(k)
                .key("composer-copy-prompt-btn"),
        )
        .child(
            text(format!("{} chars", comp.body.text.chars().count()))
                .font(k.ty.small.mono())
                .color(k.c.text_faint),
        )
        .child(spacer())
        .child(gen_control);

    let editor_box = col()
        .key("composer-editor-box")
        .w_full()
        .radius(k.radius.lg)
        .fill(k.c.bg_base)
        .border(0.5, k.c.border_muted)
        .clip_rounded(k.radius.lg)
        .child(
            el().w_full().px(4.0).py(4.0).child(
                TextArea::new(&comp.body)
                    .label("Proposal body")
                    .placeholder(placeholder)
                    .plain()
                    .width(None)
                    .rows(if has_body { 9 } else { 5 })
                    .max_height(260.0)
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
            ),
        )
        .child(Divider::horizontal().build(k))
        .child(editor_footer);

    // Optional expandable past-winning-bids picker when Style bids toggle is on.
    let eligible_examples: Vec<_> = s
        .sent_applications
        .iter()
        .filter(|p| !p.is_hidden && p.body.as_deref().is_some_and(|b| !b.trim().is_empty()))
        .collect();

    let examples_list = (comp.include_style_examples && !eligible_examples.is_empty()).then(|| {
        let mut list = col()
            .key("composer-examples-list")
            .w_full()
            .px(12.0)
            .py(8.0)
            .gap(5.0)
            .radius(k.radius.md)
            .fill(k.c.bg_base)
            .border(0.5, k.c.border_muted);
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
        list
    });

    let mut content = col()
        .w_full()
        .min_w(0.0)
        .px(18.0)
        .py(14.0)
        .gap(12.0)
        .child(offer_row)
        .child(source_bar)
        .child(editor_box);
    if let Some(list) = examples_list {
        content = content.child(list);
    }

    // Modal footer: Style bids toggle on left, Prefill primary CTA on right.
    let style_toggle =
        row()
            .gap(8.0)
            .center_y()
            .child(
                Switch::new(comp.include_style_examples)
                    .key("composer-include-examples")
                    .label("Style bids")
                    .hide_label()
                    .disabled(eligible_examples.is_empty())
                    .on_toggle(|st: &mut AppState| st.toggle_composer_include_examples())
                    .build(k),
            )
            .child(text("Style bids").font(k.ty.small_medium).color(
                if eligible_examples.is_empty() {
                    k.c.text_faint
                } else {
                    k.c.text_muted
                },
            ));

    let prefill_palette = crate::ui::theme::SplitButtonPalette::success(k, true);
    let prefill_btn = Button::new("Prefill")
        .icon(&ic::CHECK)
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Regular)
        .skin_with(move |mut skin| {
            skin.fill = prefill_palette.fill;
            skin.hover = prefill_palette.hover;
            skin.pressed = prefill_palette.pressed;
            skin.ink = prefill_palette.ink;
            skin.icon = prefill_palette.icon;
            skin.ring = Some((prefill_palette.border_width, prefill_palette.border));
            skin
        })
        .help("Save draft and prefill in browser")
        .on_press(|st: &mut AppState| st.prefill_from_composer())
        .build(k)
        .key("composer-prefill-btn")
        .label("Prefill in browser");

    let footer = row()
        .w_full()
        .px(18.0)
        .py(11.0)
        .gap(10.0)
        .center_y()
        .child(style_toggle)
        .child(spacer())
        .child(prefill_btn);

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

    let show_examples = comp.include_style_examples && !eligible_examples.is_empty();
    let dialog_h = if show_examples { 640.0 } else { 500.0 };
    Dialog::new("composer", "Propose")
        .open(true)
        .width(740.0)
        .height(dialog_h)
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

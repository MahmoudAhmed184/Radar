use crate::ui::settings::{group_card, section_header, setting_row};
use crate::ui::state::AppState;
use crate::ui::theme::{pill_kit, status_dot, success_color, warning_color};
use radar_core::{BridgeTarget, DEFAULT_GEMINI_MODEL_ID, ExecutionMode, ThinkingLevel};
use rune::{El, Tx, col, row, spacer};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Callout, Checkbox, ControlSize, Dialog, Field,
    IconButton, IconButtonVariant, Kit, SegmentedControl, Select, SelectAppearance, SelectOption,
    Switch, TextArea, TextInput,
};
use rune_theme_opencode::icons as ic;

const QUICK_PLACEHOLDERS: [&str; 10] = [
    "title",
    "description",
    "budget",
    "platform",
    "offers_count",
    "tags",
    "category",
    "publish_date",
    "project_id",
    "url",
];

/// Settings -> Drafting pane (`#12`, `#14`, `#21`) matching the exact grouped-row layout
/// of every other Settings tab by reusing `settings::{group_card, setting_row, section_header}`.
pub fn pane(s: &AppState, k: &Kit, layer: &mut Vec<El>) -> El {
    let pill_k = pill_kit(k, 26.0, 12.0);

    let privacy_notice = Callout::info()
        .title("Gemini Free Tier privacy notice")
        .description("Google's Free Tier terms permit prompts and responses to be used to improve Google products. Keep client NDAs and credentials out of prompts.")
        .build(k)
        .key("settings-gemini-privacy-notice");

    // --- Drafting defaults ---
    let mode_options = [
        SelectOption::new("web_bridge", "Browser bridge"),
        SelectOption::new("direct_api", "Gemini API"),
    ];
    let current_mode = match s.ai_settings.default_execution_mode {
        ExecutionMode::DirectApi => "direct_api",
        ExecutionMode::WebBridge | ExecutionMode::QuickApply => "web_bridge",
    };
    let default_mode_select = Select::options("settings-default-mode-select", mode_options)
        .label("Default drafting mode")
        .appearance(SelectAppearance::Field)
        .control_size(ControlSize::Regular)
        .width(168.0)
        .current(Some(current_mode))
        .open_state(&s.settings_default_mode_select, |st: &mut AppState| {
            &mut st.settings_default_mode_select
        })
        .on_choose(|st: &mut AppState, id, _: &mut Tx| {
            st.ai_settings.default_execution_mode = if id == "direct_api" {
                ExecutionMode::DirectApi
            } else {
                ExecutionMode::WebBridge
            };
            st.save_ai_settings_inputs();
        })
        .build(k, layer);

    let defaults_card = group_card(
        k,
        vec![setting_row(
            "Default drafting mode",
            Some("Pre-selected whenever you open the composer for a new draft"),
            default_mode_select,
            k,
        )],
    );

    // --- Gemini API ---
    let mut key_controls = row().gap(6.0).center_y();
    key_controls = key_controls
        .child(
            TextInput::new(&s.gemini_key_input)
                .label("Gemini API key")
                .placeholder(if s.gemini_key_configured {
                    "Enter new key to replace"
                } else {
                    "Paste Gemini API key"
                })
                .width(Some(210.0))
                .on_edit(|st: &mut AppState| &mut st.gemini_key_input)
                .build(k)
                .key("gemini-key-input"),
        )
        .child(
            Button::new(if s.gemini_key_configured {
                "Replace"
            } else {
                "Save"
            })
            .variant(ButtonVariant::Contrast)
            .control_size(ControlSize::Regular)
            .on_press(|st: &mut AppState| st.request_save_gemini_api_key())
            .build(k)
            .key("gemini-key-save-btn"),
        );
    if s.gemini_key_configured {
        key_controls = key_controls.child(
            Button::new("Delete")
                .variant(ButtonVariant::Danger)
                .control_size(ControlSize::Regular)
                .on_press(|st: &mut AppState| st.delete_gemini_api_key())
                .build(k)
                .key("gemini-key-delete-btn"),
        );
    }

    let thinking_options = ThinkingLevel::ALL
        .into_iter()
        .map(|lvl| SelectOption::new(lvl.as_str(), lvl.display_name()));
    let thinking_select = Select::options("gemini-thinking-select", thinking_options)
        .label("Thinking level")
        .appearance(SelectAppearance::Field)
        .control_size(ControlSize::Regular)
        .width(136.0)
        .current(Some(s.ai_settings.gemini_thinking_level.as_str()))
        .open_state(&s.settings_thinking_select, |st: &mut AppState| {
            &mut st.settings_thinking_select
        })
        .on_choose(|st: &mut AppState, id, _: &mut Tx| {
            if let Ok(lvl) = id.parse::<ThinkingLevel>() {
                st.ai_settings.gemini_thinking_level = lvl;
                st.save_ai_settings_inputs();
            }
        })
        .build(k, layer);

    let test_status = s
        .gemini_test_status
        .as_deref()
        .unwrap_or("Sends a minimal generateContent ping (HTTP 200 = verified)");

    let gemini_card = group_card(
        k,
        vec![
            setting_row(
                "Gemini API key",
                Some(if s.gemini_key_configured {
                    "Stored in KWallet (slot gemini-helium)"
                } else {
                    "Not configured. Stored only in KWallet"
                }),
                key_controls,
                k,
            ),
            setting_row(
                "Model & output limit",
                Some("Default gemini-helium and 8192 maxOutputTokens (blank omits field)"),
                row()
                    .gap(6.0)
                    .center_y()
                    .child(
                        TextInput::new(&s.gemini_model_input)
                            .label("Gemini model ID")
                            .placeholder(DEFAULT_GEMINI_MODEL_ID)
                            .width(Some(168.0))
                            .on_edit(|st: &mut AppState| &mut st.gemini_model_input)
                            .build(k)
                            .key("gemini-model-input"),
                    )
                    .child(
                        TextInput::new(&s.gemini_max_tokens_input)
                            .label("Max output tokens")
                            .placeholder("8192")
                            .width(Some(72.0))
                            .on_edit(|st: &mut AppState| &mut st.gemini_max_tokens_input)
                            .build(k)
                            .key("gemini-max-tokens-input"),
                    )
                    .child(
                        Button::new("Save")
                            .variant(ButtonVariant::Neutral)
                            .control_size(ControlSize::Regular)
                            .on_press(|st: &mut AppState| st.save_ai_settings_inputs())
                            .build(k)
                            .key("ai-settings-save-btn"),
                    ),
                k,
            ),
            setting_row(
                "Thinking level",
                Some("Sent via generationConfig.thinkingConfig.thinkingLevel"),
                thinking_select,
                k,
            ),
            setting_row(
                "Custom temperature",
                Some("Omitted by default. Enable only when you need explicit control"),
                row()
                    .gap(8.0)
                    .center_y()
                    .child(
                        Checkbox::new(s.gemini_temperature_enabled)
                            .label("Enable temperature")
                            .on_toggle(|st: &mut AppState| {
                                st.gemini_temperature_enabled = !st.gemini_temperature_enabled;
                                if st.gemini_temperature_enabled
                                    && st.gemini_temp_input.text.trim().is_empty()
                                {
                                    st.gemini_temp_input = rune::TextEdit::new("0.4");
                                }
                                st.save_ai_settings_inputs();
                            })
                            .build(k)
                            .key("gemini-temp-enable"),
                    )
                    .child(
                        TextInput::new(&s.gemini_temp_input)
                            .label("Temperature")
                            .placeholder("0.4")
                            .width(Some(62.0))
                            .disabled(!s.gemini_temperature_enabled)
                            .on_edit(|st: &mut AppState| &mut st.gemini_temp_input)
                            .build(k)
                            .key("gemini-temp-input"),
                    ),
                k,
            ),
            setting_row(
                "Test connection",
                Some(test_status),
                Button::new(if s.gemini_testing {
                    "Testing..."
                } else {
                    "Test Connection"
                })
                .variant(ButtonVariant::Neutral)
                .disabled(s.gemini_testing)
                .on_press(|st: &mut AppState| st.test_gemini_connection_now())
                .build(k)
                .key("gemini-test-btn"),
                k,
            ),
        ],
    );

    // --- Browser bridge (#14) ---
    let target_idx = match s.ai_settings.default_bridge_target {
        BridgeTarget::Claude => 0,
        BridgeTarget::Chatgpt => 1,
        BridgeTarget::Gemini => 2,
    };
    let target_seg = SegmentedControl::new(&["Claude", "ChatGPT", "Gemini"], Some(target_idx))
        .key("bridge-target-seg")
        .label("Default chat provider")
        .segment_key(0, "bridge-target-claude")
        .segment_key(1, "bridge-target-chatgpt")
        .segment_key(2, "bridge-target-gemini")
        .fit()
        .on_pick(|st: &mut AppState, i: usize, _: &mut Tx| {
            st.ai_settings.default_bridge_target = BridgeTarget::ALL[i.min(2)];
            st.save_ai_settings_inputs();
        })
        .build(&pill_k);

    let bridge_connected = s.bridge_status.connected;
    let bridge_desc = match (bridge_connected, &s.bridge_status.pinned_origin) {
        (true, Some(orig)) => format!("Connected · paired with {orig}"),
        (false, Some(orig)) => format!("Disconnected · paired with {orig}"),
        _ => "Disconnected · waiting for extension pairing".to_string(),
    };

    let bridge_card = group_card(
        k,
        vec![
            setting_row(
                "Loopback WebSocket bridge",
                Some(&bridge_desc),
                row()
                    .gap(8.0)
                    .center_y()
                    .child(status_dot(
                        if bridge_connected {
                            success_color(k)
                        } else {
                            warning_color(k)
                        },
                        7.0,
                    ))
                    .child(
                        Switch::new(s.ai_settings.bridge_enabled)
                            .key("bridge-enabled-toggle")
                            .label("Enable loopback bridge")
                            .hide_label()
                            .on_toggle(|st: &mut AppState| {
                                st.ai_settings.bridge_enabled = !st.ai_settings.bridge_enabled;
                                st.save_ai_settings_inputs();
                            })
                            .build(k),
                    ),
                k,
            ),
            setting_row(
                "Bridge port (127.0.0.1)",
                Some("Canonical port 8788 (8787 reserved for radar-server)"),
                row()
                    .gap(6.0)
                    .center_y()
                    .child(
                        TextInput::new(&s.bridge_port_input)
                            .label("Bridge port")
                            .width(Some(72.0))
                            .on_edit(|st: &mut AppState| &mut st.bridge_port_input)
                            .build(k)
                            .key("bridge-port-input"),
                    )
                    .child(
                        Button::new("Save")
                            .variant(ButtonVariant::Neutral)
                            .control_size(ControlSize::Regular)
                            .on_press(|st: &mut AppState| st.save_ai_settings_inputs())
                            .build(k)
                            .key("bridge-port-save-btn"),
                    ),
                k,
            ),
            setting_row("Default chat provider", None, target_seg, k),
            setting_row(
                "Auto-click Generate",
                Some("Click Send automatically after inserting the prompt in the chat tab"),
                Switch::new(s.ai_settings.auto_click_generate)
                    .key("bridge-autoclick-toggle")
                    .label("Auto-click Generate")
                    .hide_label()
                    .on_toggle(|st: &mut AppState| {
                        st.ai_settings.auto_click_generate = !st.ai_settings.auto_click_generate;
                        st.save_ai_settings_inputs();
                    })
                    .build(k),
                k,
            ),
            setting_row(
                "Pairing controls",
                Some("Token stored in KWallet (slot radar-bridge-token)"),
                row()
                    .gap(6.0)
                    .center_y()
                    .child(
                        Button::new("Copy token")
                            .variant(ButtonVariant::Neutral)
                            .control_size(ControlSize::Small)
                            .on_press(|st: &mut AppState| st.copy_bridge_token())
                            .build(k)
                            .key("bridge-copy-token-btn"),
                    )
                    .child(
                        Button::new("Rotate token")
                            .variant(ButtonVariant::Neutral)
                            .control_size(ControlSize::Small)
                            .on_press(|st: &mut AppState| st.rotate_bridge_token())
                            .build(k)
                            .key("bridge-rotate-token-btn"),
                    )
                    .child(
                        Button::new("Reset origin")
                            .variant(ButtonVariant::Ghost)
                            .control_size(ControlSize::Small)
                            .on_press(|st: &mut AppState| st.reset_bridge_origin())
                            .build(k)
                            .key("bridge-reset-origin-btn"),
                    ),
                k,
            ),
        ],
    );

    // --- System prompts ---
    let sp_rows: Vec<El> = if s.system_prompts.is_empty() {
        vec![setting_row(
            "No system prompts yet",
            Some("Create one to guide tone and safety instructions."),
            Button::new("New prompt")
                .icon(&ic::PLUS)
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Small)
                .on_press(|st: &mut AppState| st.open_new_system_prompt_editor())
                .build(k)
                .key("sp-empty-new-btn"),
            k,
        )]
    } else {
        s.system_prompts
            .iter()
            .map(|sp| {
                let sid = sp.id;
                let preview = sp.prompt_text.lines().next().unwrap_or("").trim();
                let mut trailing = row().gap(6.0).center_y();
                if sp.is_default {
                    trailing = trailing.child(
                        Badge::new("Default")
                            .variant(BadgeVariant::Success)
                            .build(k),
                    );
                } else {
                    trailing = trailing.child(
                        Button::new("Set default")
                            .variant(ButtonVariant::Ghost)
                            .control_size(ControlSize::Small)
                            .on_press(move |st: &mut AppState| st.set_default_system_prompt(sid))
                            .build(k)
                            .key(format!("sp-default-{sid}")),
                    );
                }
                trailing = trailing
                    .child(
                        Button::new("Edit")
                            .variant(ButtonVariant::Neutral)
                            .control_size(ControlSize::Small)
                            .on_press(move |st: &mut AppState| {
                                st.open_edit_system_prompt_editor(sid)
                            })
                            .build(k)
                            .key(format!("sp-edit-{sid}")),
                    )
                    .child(
                        IconButton::new(&ic::TRASH)
                            .variant(IconButtonVariant::GhostDanger)
                            .control_size(ControlSize::Small)
                            .label("Delete system prompt")
                            .on_press(move |st: &mut AppState| st.delete_system_prompt(sid))
                            .build(k)
                            .key(format!("sp-delete-{sid}")),
                    );
                setting_row(sp.name.clone(), Some(preview), trailing, k)
            })
            .collect()
    };

    // --- Prompt templates ---
    let tpl_rows: Vec<El> = if s.prompt_templates.is_empty() {
        vec![setting_row(
            "No prompt templates yet",
            Some("Create a template or restore the starter templates."),
            Button::new("Restore defaults")
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Small)
                .on_press(|st: &mut AppState| st.restore_default_prompts_now())
                .build(k)
                .key("tpl-empty-restore-btn"),
            k,
        )]
    } else {
        s.prompt_templates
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
                    trailing =
                        trailing.child(Badge::new(cat).variant(BadgeVariant::Subtle).build(k));
                }
                trailing = trailing
                    .child(
                        Button::new("Edit")
                            .variant(ButtonVariant::Neutral)
                            .control_size(ControlSize::Small)
                            .on_press(move |st: &mut AppState| st.open_edit_template_editor(tid))
                            .build(k)
                            .key(format!("tpl-edit-{tid}")),
                    )
                    .child(
                        IconButton::new(&ic::TRASH)
                            .variant(IconButtonVariant::GhostDanger)
                            .control_size(ControlSize::Small)
                            .label("Delete prompt template")
                            .on_press(move |st: &mut AppState| st.delete_prompt_template(tid))
                            .build(k)
                            .key(format!("tpl-delete-{tid}")),
                    );
                setting_row(tpl.name.clone(), Some(preview), trailing, k)
            })
            .collect()
    };

    col()
        .w_full()
        .gap(18.0)
        .child(privacy_notice)
        .child(
            col()
                .w_full()
                .gap(8.0)
                .child(section_header("Defaults", None, k))
                .child(defaults_card),
        )
        .child(
            col()
                .w_full()
                .gap(8.0)
                .child(section_header("Gemini API", None, k))
                .child(gemini_card),
        )
        .child(
            col()
                .w_full()
                .gap(8.0)
                .child(section_header("Browser bridge", None, k))
                .child(bridge_card),
        )
        .child(
            col()
                .w_full()
                .gap(8.0)
                .child(section_header(
                    "System prompts",
                    Some(
                        Button::new("New prompt")
                            .icon(&ic::PLUS)
                            .variant(ButtonVariant::Neutral)
                            .control_size(ControlSize::Small)
                            .on_press(|st: &mut AppState| st.open_new_system_prompt_editor())
                            .build(k)
                            .key("new-sp-open-btn"),
                    ),
                    k,
                ))
                .child(group_card(k, sp_rows)),
        )
        .child(
            col()
                .w_full()
                .gap(8.0)
                .child(section_header(
                    "Prompt templates",
                    Some(
                        row()
                            .gap(6.0)
                            .center_y()
                            .child(
                                Button::new("Restore defaults")
                                    .variant(ButtonVariant::Ghost)
                                    .control_size(ControlSize::Small)
                                    .on_press(|st: &mut AppState| st.restore_default_prompts_now())
                                    .build(k)
                                    .key("restore-default-prompts-btn"),
                            )
                            .child(
                                Button::new("New template")
                                    .icon(&ic::PLUS)
                                    .variant(ButtonVariant::Neutral)
                                    .control_size(ControlSize::Small)
                                    .on_press(|st: &mut AppState| st.open_new_template_editor())
                                    .build(k)
                                    .key("new-tpl-open-btn"),
                            ),
                    ),
                    k,
                ))
                .child(group_card(k, tpl_rows)),
        )
}

/// Focused modal dialog for creating or editing a `SystemPrompt`.
pub fn build_system_prompt_editor(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    let Some(ref ed) = s.sys_prompt_editor else {
        return;
    };
    let title = if ed.id.is_some() {
        "Edit System Prompt"
    } else {
        "New System Prompt"
    };

    let mut body = col()
        .w_full()
        .gap(12.0)
        .child(
            Field::new()
                .label("Name")
                .control(
                    TextInput::new(&ed.name)
                        .label("System prompt name")
                        .placeholder("e.g. Arabic Proposal Writer")
                        .width(None)
                        .on_edit(|st: &mut AppState| {
                            &mut st
                                .sys_prompt_editor
                                .as_mut()
                                .expect("system prompt editor open")
                                .name
                        })
                        .build(k)
                        .key("sp-editor-name"),
                )
                .build(k),
        )
        .child(
            Field::new()
                .label("Instructions")
                .control(
                    TextArea::new(&ed.body)
                        .label("System prompt instructions")
                        .placeholder("Tone, constraints, language matching, safety instructions...")
                        .width(None)
                        .rows(8)
                        .max_height(260.0)
                        .on_edit(|st: &mut AppState| {
                            &mut st
                                .sys_prompt_editor
                                .as_mut()
                                .expect("system prompt editor open")
                                .body
                        })
                        .build(k)
                        .key("sp-editor-body"),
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
                        .key("sp-editor-default")
                        .label("Set as default system prompt")
                        .hide_label()
                        .on_toggle(|st: &mut AppState| {
                            if let Some(e) = st.sys_prompt_editor.as_mut() {
                                e.is_default = !e.is_default;
                            }
                        })
                        .build(k),
                )
                .child(
                    rune::text("Set as default system prompt")
                        .font(k.ty.small)
                        .color(k.c.text_muted),
                ),
        );

    if let Some(ref err) = ed.error {
        body = body.child(
            Callout::danger()
                .role("alert")
                .title(err.clone())
                .build(k)
                .key("sp-editor-error"),
        );
    }

    let footer = row()
        .w_full()
        .gap(8.0)
        .child(spacer())
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Neutral)
                .on_press(|st: &mut AppState| st.request_close_system_prompt_editor())
                .build(k)
                .key("sp-editor-cancel"),
        )
        .child(
            Button::new("Save prompt")
                .variant(ButtonVariant::Contrast)
                .on_press(|st: &mut AppState| st.save_system_prompt_editor())
                .build(k)
                .key("sp-editor-save"),
        );

    Dialog::new("system-prompt-editor", title)
        .open(true)
        .width(620.0)
        .fit()
        .body_padded(true)
        .on_close(|st: &mut AppState| st.request_close_system_prompt_editor())
        .child(body)
        .footer(footer)
        .build(k, layer);
}

/// Focused modal dialog for creating or editing a `PromptTemplate` with clickable placeholders.
pub fn build_template_editor(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    let Some(ref ed) = s.tpl_editor else {
        return;
    };
    let title = if ed.id.is_some() {
        "Edit Prompt Template"
    } else {
        "New Prompt Template"
    };

    let mut chips = row().w_full().gap(4.0).flex_wrap();
    for ph in QUICK_PLACEHOLDERS {
        chips = chips.child(
            Button::new(format!("{{{ph}}}"))
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(move |st: &mut AppState| st.insert_template_placeholder(ph))
                .build(k)
                .key(format!("tpl-chip-{ph}")),
        );
    }

    let mut body = col()
        .w_full()
        .gap(12.0)
        .child(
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
                                    .placeholder("e.g. Technical Architecture Bid")
                                    .width(None)
                                    .on_edit(|st: &mut AppState| {
                                        &mut st
                                            .tpl_editor
                                            .as_mut()
                                            .expect("template editor open")
                                            .name
                                    })
                                    .build(k)
                                    .key("tpl-editor-name"),
                            )
                            .build(k),
                    ),
                )
                .child(
                    col().w(180.0).child(
                        Field::new()
                            .label("Category (optional)")
                            .control(
                                TextInput::new(&ed.category)
                                    .label("Template category")
                                    .placeholder("e.g. Development")
                                    .width(None)
                                    .on_edit(|st: &mut AppState| {
                                        &mut st
                                            .tpl_editor
                                            .as_mut()
                                            .expect("template editor open")
                                            .category
                                    })
                                    .build(k)
                                    .key("tpl-editor-category"),
                            )
                            .build(k),
                    ),
                ),
        )
        .child(
            Field::new()
                .label("Insert placeholder")
                .control(chips)
                .build(k),
        )
        .child(
            Field::new()
                .label("Template body")
                .control(
                    TextArea::new(&ed.body)
                        .label("Prompt template body")
                        .placeholder("Write your prompt using {title}, {description}, {budget}...")
                        .width(None)
                        .rows(9)
                        .max_height(280.0)
                        .on_edit(|st: &mut AppState| {
                            &mut st.tpl_editor.as_mut().expect("template editor open").body
                        })
                        .build(k)
                        .key("tpl-editor-body"),
                )
                .build(k),
        );

    if let Some(ref err) = ed.error {
        body = body.child(
            Callout::danger()
                .role("alert")
                .title(err.clone())
                .build(k)
                .key("tpl-editor-error"),
        );
    }

    let footer = row()
        .w_full()
        .gap(8.0)
        .child(spacer())
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Neutral)
                .on_press(|st: &mut AppState| st.request_close_template_editor())
                .build(k)
                .key("tpl-editor-cancel"),
        )
        .child(
            Button::new("Save template")
                .variant(ButtonVariant::Contrast)
                .on_press(|st: &mut AppState| st.save_template_editor())
                .build(k)
                .key("tpl-editor-save"),
        );

    Dialog::new("template-editor", title)
        .open(true)
        .width(680.0)
        .fit()
        .body_padded(true)
        .on_close(|st: &mut AppState| st.request_close_template_editor())
        .child(body)
        .footer(footer)
        .build(k, layer);
}

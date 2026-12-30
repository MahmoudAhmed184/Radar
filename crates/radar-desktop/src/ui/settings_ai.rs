use crate::ui::settings::{group_card, section_header, setting_row, stacked_setting_row};
use crate::ui::state::{ActivityLogTab, AppState, SettingsTab};
use crate::ui::theme::{
    ConfirmDeleteSpec, confirm_delete_dialog, danger_color, empty_state_card, pill_kit, status_dot,
    success_color, warning_color,
};
use radar_core::{
    ACTIVE_PROMPT_PLACEHOLDERS, BridgeTarget, DEFAULT_GEMINI_BASE_URL,
    DEFAULT_GEMINI_DECISION_MODEL_ID, DEFAULT_GEMINI_MODEL_ID, DETAIL_PROMPT_PLACEHOLDERS,
    EstimateExecutionMode, ExecutionMode, Platform, ThinkingLevel,
};
use rune::{Direction, El, Tx, col, row, spacer, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Dialog, Field, IconButton,
    IconButtonVariant, Kit, SegmentedControl, Select, SelectAppearance, SelectOption, Switch,
    TextArea, TextInput,
};
use rune_theme_opencode::icons as ic;

/// Offline sideload fallback for Radar Companion MV3 archives on GitHub Releases.
pub const EXTENSION_RELEASES_URL: &str = "https://github.com/MahmoudAhmed184/Radar/releases/latest";

/// Direct Chrome Web Store listing URL (set via `RADAR_CHROME_WEB_STORE_URL` at build time
/// or populated here once the Chrome Web Store listing is approved).
pub const CHROME_WEB_STORE_URL: Option<&str> = option_env!("RADAR_CHROME_WEB_STORE_URL");

/// Direct Firefox Add-ons (AMO) listing URL (can be overridden at build time via
/// `RADAR_FIREFOX_ADDONS_URL`).
pub const FIREFOX_ADDONS_URL: Option<&str> = match option_env!("RADAR_FIREFOX_ADDONS_URL") {
    Some(url) => Some(url),
    None => Some("https://addons.mozilla.org/firefox/addon/radar-companion/"),
};

/// Settings -> Providers: shared Gemini API key (system keyring), custom base URL,
/// privacy confirmation, and Test Connection.
pub fn providers_pane(s: &AppState, k: &Kit) -> El {
    let mut key_controls = row().gap(6.0).center_y().flex_wrap();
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

    let test_model = s.ai_settings.drafting.effective_model_id();
    let default_test_status = format!(
        "Sends a minimal generateContent ping using Drafting model {test_model} (HTTP 200 = verified)"
    );
    let test_status = s
        .gemini_test_status
        .as_deref()
        .unwrap_or(&default_test_status);

    let privacy_confirmed = s.ai_settings.gemini_privacy_confirmed;
    let privacy_controls = row()
        .gap(8.0)
        .center_y()
        .child(
            Badge::new(if privacy_confirmed {
                "Confirmed"
            } else {
                "Pending"
            })
            .variant(if privacy_confirmed {
                BadgeVariant::Success
            } else {
                BadgeVariant::Warning
            })
            .build(k)
            .key("providers-privacy-status"),
        )
        .child(
            Button::new(if privacy_confirmed {
                "Review notice"
            } else {
                "Review and confirm"
            })
            .variant(ButtonVariant::Neutral)
            .control_size(ControlSize::Small)
            .on_press(|st: &mut AppState| st.open_gemini_privacy_dialog())
            .build(k)
            .key("providers-privacy-btn"),
        );

    let gemini_card =
        group_card(
            k,
            vec![
                stacked_setting_row(
                    "API key",
                    Some(if s.gemini_key_configured {
                        "Stored in your OS password storage"
                    } else {
                        "Not set yet. Stored only in your OS password storage"
                    }),
                    key_controls,
                    k,
                ),
                stacked_setting_row(
                    "Custom base URL",
                    Some(s.gemini_base_url_error.as_deref().unwrap_or(
                        "Optional HTTPS endpoint (blank uses the default Gemini endpoint)",
                    )),
                    row()
                        .w_full()
                        .min_w(0.0)
                        .gap(6.0)
                        .center_y()
                        .child(
                            TextInput::new(&s.gemini_base_url_input)
                                .label("Custom Gemini base URL")
                                .placeholder(DEFAULT_GEMINI_BASE_URL)
                                .width(None)
                                .on_edit(|st: &mut AppState| &mut st.gemini_base_url_input)
                                .build(k)
                                .grow(1.0)
                                .min_w(0.0)
                                .key("gemini-base-url-input"),
                        )
                        .child(
                            Button::new("Save")
                                .variant(ButtonVariant::Neutral)
                                .control_size(ControlSize::Regular)
                                .on_press(|st: &mut AppState| st.save_providers_settings())
                                .build(k)
                                .key("gemini-base-url-save-btn"),
                        ),
                    k,
                ),
                setting_row(
                    "Data notice",
                    Some("Ask once before sending job text to Gemini"),
                    privacy_controls,
                    k,
                ),
                setting_row(
                    "Connection check",
                    Some(test_status),
                    Button::new(if s.gemini_testing {
                        "Testing…"
                    } else {
                        "Test"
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

    col()
        .w_full()
        .min_w(0.0)
        .gap(12.0)
        .child(section_header("Gemini API", None, k))
        .child(gemini_card)
        .child(crate::ui::settings_advanced::providers_advanced_section(
            s, k,
        ))
}

/// Settings -> Bridge: shared loopback browser bridge, port, pairing, extension links,
/// auto-click Generate, and cold-launched tab closing.
pub fn bridge_pane(s: &AppState, k: &Kit) -> El {
    let bridge_connected = s.bridge_status.connected;
    let (bridge_dot_color, bridge_desc) = if !s.ai_settings.bridge_enabled {
        (k.c.text_faint, "Disabled".to_string())
    } else if let Some(err) = s.bridge_status.last_error.as_deref() {
        (danger_color(k), format!("Error · {err}"))
    } else if bridge_connected {
        let desc = match &s.bridge_status.pinned_origin {
            Some(orig) => format!("Connected · paired with {orig}"),
            None => "Connected".to_string(),
        };
        (success_color(k), desc)
    } else {
        let desc = match &s.bridge_status.pinned_origin {
            Some(orig) => format!("Disconnected · paired with {orig}"),
            None => "Disconnected · waiting for extension pairing".to_string(),
        };
        (warning_color(k), desc)
    };

    let bridge_card = group_card(
        k,
        vec![
            setting_row(
                "Browser extension bridge",
                Some(&bridge_desc),
                row()
                    .gap(8.0)
                    .center_y()
                    .child(status_dot(bridge_dot_color, 7.0))
                    .child(
                        Switch::new(s.ai_settings.bridge_enabled)
                            .key("bridge-enabled-toggle")
                            .label("Browser extension bridge")
                            .hide_label()
                            .on_toggle(|st: &mut AppState| st.toggle_bridge_enabled())
                            .build(k),
                    ),
                k,
            ),
            setting_row(
                "Bridge port",
                Some(s.bridge_port_error.as_deref().unwrap_or(
                    "Local port number used by the bridge (8787 is reserved for the server)",
                )),
                row()
                    .gap(6.0)
                    .center_y()
                    .child(
                        TextInput::new(&s.bridge_port_input)
                            .label("Bridge port")
                            .width(Some(72.0))
                            .invalid(s.bridge_port_error.is_some())
                            .on_edit(|st: &mut AppState| &mut st.bridge_port_input)
                            .on_change(|st: &mut AppState, _| st.bridge_port_error = None)
                            .on_submit(|st: &mut AppState, _| st.save_bridge_settings())
                            .build(k)
                            .key("bridge-port-input"),
                    )
                    .child(
                        Button::new("Save")
                            .variant(ButtonVariant::Neutral)
                            .control_size(ControlSize::Regular)
                            .on_press(|st: &mut AppState| st.save_bridge_settings())
                            .build(k)
                            .key("bridge-port-save-btn"),
                    ),
                k,
            ),
            setting_row(
                "Send prompt automatically",
                Some("Click Send for you after pasting the prompt into the chat tab"),
                Switch::new(s.ai_settings.auto_click_generate)
                    .key("bridge-autoclick-toggle")
                    .label("Send prompt automatically")
                    .hide_label()
                    .on_toggle(|st: &mut AppState| st.toggle_bridge_auto_click_generate())
                    .build(k),
                k,
            ),
            setting_row(
                "Close temporary tab when done",
                Some("Close tabs Radar opened after drafting or proposal sync finishes"),
                Switch::new(s.ai_settings.close_cold_launched_tab)
                    .key("bridge-close-launched-tab-toggle")
                    .label("Close temporary tab when done")
                    .hide_label()
                    .on_toggle(|st: &mut AppState| st.toggle_close_cold_launched_tab())
                    .build(k),
                k,
            ),
        ],
    );

    let pairing_card = group_card(
        k,
        vec![
            setting_row(
                "Copy pairing token",
                Some("Copy the token saved in your OS password storage"),
                Button::new("Copy")
                    .variant(ButtonVariant::Neutral)
                    .control_size(ControlSize::Small)
                    .on_press(|st: &mut AppState| st.copy_bridge_token())
                    .build(k)
                    .key("bridge-copy-token-btn"),
                k,
            ),
            setting_row(
                "Rotate pairing token",
                Some("Make a new token and disconnect old browser tabs"),
                Button::new("Rotate")
                    .variant(ButtonVariant::Neutral)
                    .control_size(ControlSize::Small)
                    .on_press(|st: &mut AppState| st.rotate_bridge_token())
                    .build(k)
                    .key("bridge-rotate-token-btn"),
                k,
            ),
            setting_row(
                "Reset paired browser",
                Some("Allow a different browser extension origin to pair"),
                Button::new("Reset")
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .on_press(|st: &mut AppState| st.reset_bridge_origin())
                    .build(k)
                    .key("bridge-reset-origin-btn"),
                k,
            ),
        ],
    );

    let extension_card = group_card(
        k,
        vec![
            setting_row(
                "Chrome Web Store",
                Some(if CHROME_WEB_STORE_URL.is_some() {
                    "Install the signed extension for Chrome"
                } else {
                    "Listing pending approval"
                }),
                Button::new("Open")
                    .variant(ButtonVariant::Neutral)
                    .control_size(ControlSize::Small)
                    .disabled(CHROME_WEB_STORE_URL.is_none())
                    .on_press(|st: &mut AppState| {
                        if let Some(url) = CHROME_WEB_STORE_URL {
                            st.open_url_with_toast(url);
                        }
                    })
                    .build(k)
                    .key("bridge-install-chrome-btn"),
                k,
            ),
            setting_row(
                "Firefox Add-ons",
                Some("Install the signed extension from Mozilla"),
                Button::new("Open")
                    .variant(ButtonVariant::Neutral)
                    .control_size(ControlSize::Small)
                    .disabled(FIREFOX_ADDONS_URL.is_none())
                    .on_press(|st: &mut AppState| {
                        if let Some(url) = FIREFOX_ADDONS_URL {
                            st.open_url_with_toast(url);
                        }
                    })
                    .build(k)
                    .key("bridge-install-firefox-btn"),
                k,
            ),
            setting_row(
                "Release ZIP downloads",
                Some("Download builds directly from GitHub Releases"),
                Button::new("Open")
                    .variant(ButtonVariant::Neutral)
                    .control_size(ControlSize::Small)
                    .on_press(|st: &mut AppState| st.open_url_with_toast(EXTENSION_RELEASES_URL))
                    .build(k)
                    .key("bridge-install-releases-btn"),
                k,
            ),
        ],
    );

    col()
        .w_full()
        .min_w(0.0)
        .gap(18.0)
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .child(section_header("Browser bridge", None, k))
                .child(bridge_card),
        )
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .child(section_header("Pairing", None, k))
                .child(pairing_card),
        )
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .child(section_header("Companion extension", None, k))
                .child(extension_card),
        )
        .child(crate::ui::settings_advanced::bridge_advanced_section(s, k))
}

/// Settings -> Drafting: independent per-feature mode + model configuration, style example
/// defaults, prompt templates, system prompts, and writing personas.
pub fn drafting_pane(s: &AppState, k: &Kit, layer: &mut Vec<El>) -> El {
    let pill_k = pill_kit(k, 26.0, 12.0);
    let mode_options = [
        SelectOption::new("web_bridge", "Browser bridge"),
        SelectOption::new("direct_api", "Gemini API"),
    ];
    let current_mode = match s.ai_settings.drafting.normalized_mode() {
        ExecutionMode::DirectApi => "direct_api",
        ExecutionMode::WebBridge | ExecutionMode::Prefill => "web_bridge",
    };
    let mode_select = Select::options("drafting-mode-select", mode_options)
        .label("Drafting mode")
        .appearance(SelectAppearance::Field)
        .control_size(ControlSize::Regular)
        .width(168.0)
        .current(Some(current_mode))
        .open_state(&s.drafting_mode_select, |st: &mut AppState| {
            &mut st.drafting_mode_select
        })
        .on_choose(|st: &mut AppState, id, _: &mut Tx| {
            st.ai_settings.drafting.mode = if id == "direct_api" {
                ExecutionMode::DirectApi
            } else {
                ExecutionMode::WebBridge
            };
            st.save_drafting_model_settings();
        })
        .build(k, layer);

    let mut model_rows = vec![setting_row(
        "Runner",
        Some("Used when writing proposals in Composer or Propose with AI"),
        mode_select,
        k,
    )];

    if s.ai_settings.drafting.normalized_mode() == ExecutionMode::WebBridge {
        let target_idx = match s.ai_settings.drafting.bridge_target {
            BridgeTarget::Claude => 0,
            BridgeTarget::Chatgpt => 1,
            BridgeTarget::Gemini => 2,
        };
        let target_seg = SegmentedControl::new(&["Claude", "ChatGPT", "Gemini"], Some(target_idx))
            .key("drafting-bridge-target-seg")
            .label("Drafting chat site")
            .segment_key(0, "drafting-bridge-claude")
            .segment_key(1, "drafting-bridge-chatgpt")
            .segment_key(2, "drafting-bridge-gemini")
            .fit()
            .on_pick(|st: &mut AppState, i: usize, _: &mut Tx| {
                st.ai_settings.drafting.bridge_target = BridgeTarget::ALL[i.min(2)];
                st.save_drafting_model_settings();
            })
            .build(pill_k);
        model_rows.push(setting_row(
            "Chat site",
            Some("Browser tab used for writing proposals"),
            target_seg,
            k,
        ));
    } else {
        model_rows.push(setting_row(
            "Model ID",
            Some("Default gemini-helium (separate from Estimates)"),
            row()
                .gap(6.0)
                .center_y()
                .child(
                    TextInput::new(&s.drafting_model_input)
                        .label("Drafting Gemini model ID")
                        .placeholder(DEFAULT_GEMINI_MODEL_ID)
                        .width(Some(180.0))
                        .on_edit(|st: &mut AppState| &mut st.drafting_model_input)
                        .on_submit(|st: &mut AppState, _| st.save_drafting_model_settings())
                        .build(k)
                        .key("drafting-model-input"),
                )
                .child(
                    Button::new("Save")
                        .variant(ButtonVariant::Neutral)
                        .control_size(ControlSize::Regular)
                        .on_press(|st: &mut AppState| st.save_drafting_model_settings())
                        .build(k)
                        .key("drafting-settings-save-btn"),
                ),
            k,
        ));
    }

    let mut model_section = col()
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .child(section_header("Model", None, k))
        .child(group_card(k, model_rows));

    if s.ai_settings.drafting.normalized_mode() == ExecutionMode::DirectApi {
        let thinking_options = ThinkingLevel::ALL
            .into_iter()
            .map(|lvl| SelectOption::new(lvl.as_str(), lvl.display_name()));
        let thinking_select = Select::options("drafting-thinking-select", thinking_options)
            .label("Drafting thinking level")
            .appearance(SelectAppearance::Field)
            .control_size(ControlSize::Regular)
            .width(136.0)
            .current(Some(s.ai_settings.drafting.thinking_level.as_str()))
            .open_state(&s.drafting_thinking_select, |st: &mut AppState| {
                &mut st.drafting_thinking_select
            })
            .on_choose(|st: &mut AppState, id, _: &mut Tx| {
                if let Ok(lvl) = id.parse::<ThinkingLevel>() {
                    st.ai_settings.drafting.thinking_level = lvl;
                    st.save_drafting_model_settings();
                }
            })
            .build(k, layer);

        let mut param_rows = vec![
            setting_row(
                "Thinking level",
                Some("Controls how much reasoning time the model spends"),
                thinking_select,
                k,
            ),
            setting_row(
                "Use custom temperature",
                Some("Off by default. Turn on only if you want to pick a value"),
                Switch::new(s.drafting_temp_enabled)
                    .key("drafting-temp-enable")
                    .label("Use custom temperature")
                    .hide_label()
                    .on_toggle(|st: &mut AppState| {
                        st.drafting_temp_enabled = !st.drafting_temp_enabled;
                        if st.drafting_temp_enabled && st.drafting_temp_input.text.trim().is_empty()
                        {
                            st.drafting_temp_input = rune::TextEdit::new("0.4");
                        }
                        st.save_drafting_model_settings();
                    })
                    .build(k),
                k,
            ),
        ];
        if s.drafting_temp_enabled {
            param_rows.push(setting_row(
                "Temperature",
                Some("Lower values stay more predictable (default 0.4)"),
                row()
                    .gap(6.0)
                    .center_y()
                    .child(
                        TextInput::new(&s.drafting_temp_input)
                            .label("Drafting temperature")
                            .placeholder("0.4")
                            .width(Some(68.0))
                            .on_edit(|st: &mut AppState| &mut st.drafting_temp_input)
                            .on_submit(|st: &mut AppState, _| st.save_drafting_model_settings())
                            .build(k)
                            .key("drafting-temp-input"),
                    )
                    .child(
                        Button::new("Save")
                            .variant(ButtonVariant::Neutral)
                            .control_size(ControlSize::Regular)
                            .on_press(|st: &mut AppState| st.save_drafting_model_settings())
                            .build(k)
                            .key("drafting-temp-save-btn"),
                    ),
                k,
            ));
        }
        param_rows.push(setting_row(
            "Max output tokens",
            Some("Maximum reply length (default 8192; blank uses model default)"),
            row()
                .gap(6.0)
                .center_y()
                .child(
                    TextInput::new(&s.drafting_max_tokens_input)
                        .label("Drafting max output tokens")
                        .placeholder("8192")
                        .width(Some(88.0))
                        .on_edit(|st: &mut AppState| &mut st.drafting_max_tokens_input)
                        .on_submit(|st: &mut AppState, _| st.save_drafting_model_settings())
                        .build(k)
                        .key("drafting-max-tokens-input"),
                )
                .child(
                    Button::new("Save")
                        .variant(ButtonVariant::Neutral)
                        .control_size(ControlSize::Regular)
                        .on_press(|st: &mut AppState| st.save_drafting_model_settings())
                        .build(k)
                        .key("drafting-max-tokens-save-btn"),
                ),
            k,
        ));
        let params_card = group_card(k, param_rows);
        model_section = model_section.child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .pt(4.0)
                .child(section_header("Generation parameters", None, k))
                .child(params_card)
                .key("drafting-gemini-params-card"),
        );
    }

    // --- Drafting system prompt + style examples ---
    let mut sp_select_opts = vec![SelectOption::new("default", "Active default prompt")];
    for sp in &s.system_prompts {
        sp_select_opts.push(SelectOption::new(sp.id.to_string(), sp.name.clone()));
    }
    let cur_sp_val = s
        .pol_system_prompt_id
        .map(|id| id.to_string())
        .unwrap_or_else(|| "default".to_string());
    let policy_sys_select = Select::options("scoring-sys-prompt-select", sp_select_opts)
        .label("Drafting system prompt")
        .appearance(SelectAppearance::Field)
        .control_size(ControlSize::Regular)
        .width(220.0)
        .current(Some(cur_sp_val.as_str()))
        .open_state(&s.pol_system_prompt_select, |st: &mut AppState| {
            &mut st.pol_system_prompt_select
        })
        .on_choose(|st: &mut AppState, id, _: &mut Tx| {
            st.pol_system_prompt_id = if id == "default" {
                None
            } else {
                id.parse::<i64>().ok()
            };
            st.save_scoring_policy_instant(true);
        })
        .build(k, layer);

    let unit_text = |label: &'static str| {
        text(label)
            .font(k.ty.small)
            .color(k.c.text_faint)
            .w(56.0)
            .single_line()
    };
    let num_row = |input: El, unit: &'static str| {
        row()
            .gap(8.0)
            .center_y()
            .child(input)
            .child(unit_text(unit))
    };

    let composer_defaults_card = group_card(
        k,
        vec![
            setting_row(
                "Include past proposals",
                Some("Turn on style examples from your sent proposals"),
                Switch::new(s.ai_settings.default_include_style_examples)
                    .key("prompts-default-include-examples-toggle")
                    .label("Include past proposals")
                    .hide_label()
                    .on_toggle(|st: &mut AppState| st.toggle_default_include_style_examples())
                    .build(k),
                k,
            ),
            setting_row(
                "Default system prompt",
                Some("Used unless a template or rule picks another"),
                policy_sys_select,
                k,
            ),
            setting_row(
                "Past proposals to include",
                Some("Number of sent proposals copied as examples (1 to 10)"),
                num_row(
                    TextInput::new(&s.pol_style_limit_input)
                        .label("Past proposals to include")
                        .placeholder("3")
                        .width(Some(88.0))
                        .on_edit(|st: &mut AppState| &mut st.pol_style_limit_input)
                        .on_change(|st: &mut AppState, _| st.save_scoring_policy_instant(false))
                        .on_submit(|st: &mut AppState, _| st.save_scoring_policy_instant(true))
                        .build(k)
                        .key("pol-style-limit-input"),
                    "examples",
                ),
                k,
            ),
            setting_row(
                "Example text limit",
                Some("Max characters copied from past proposals (500 to 20,000)"),
                num_row(
                    TextInput::new(&s.pol_max_example_chars_input)
                        .label("Example text limit")
                        .placeholder("6000")
                        .width(Some(88.0))
                        .on_edit(|st: &mut AppState| &mut st.pol_max_example_chars_input)
                        .on_change(|st: &mut AppState, _| st.save_scoring_policy_instant(false))
                        .on_submit(|st: &mut AppState, _| st.save_scoring_policy_instant(true))
                        .build(k)
                        .key("pol-max-example-chars-input"),
                    "chars",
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
                let is_def = sp.is_default;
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
                            .help(if is_def {
                                "Mark another system prompt as default before deleting"
                            } else {
                                "Delete system prompt"
                            })
                            .disabled(is_def)
                            .on_press(move |st: &mut AppState| st.request_delete_system_prompt(sid))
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
                            .on_press(move |st: &mut AppState| {
                                st.request_delete_prompt_template(tid)
                            })
                            .build(k)
                            .key(format!("tpl-delete-{tid}")),
                    );
                setting_row(tpl.name.clone(), Some(preview), trailing, k)
            })
            .collect()
    };

    col()
        .w_full()
        .min_w(0.0)
        .gap(18.0)
        .child(model_section)
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .child(section_header("Composer defaults", None, k))
                .child(composer_defaults_card),
        )
        .child(
            col()
                .w_full()
                .min_w(0.0)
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
        .child(
            col()
                .w_full()
                .min_w(0.0)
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
        .child(crate::ui::settings_templates::personas_section(s, k))
        .child(crate::ui::settings_advanced::drafting_advanced_section(
            s, k,
        ))
}

/// Settings -> Estimates: independent runner and model configuration plus bid defaults.
pub fn estimates_pane(s: &AppState, k: &Kit, layer: &mut Vec<El>) -> El {
    let pill_k = pill_kit(k, 26.0, 12.0);
    let est_mode = s.ai_settings.estimates.mode;
    let estimate_mode_options = EstimateExecutionMode::ALL
        .into_iter()
        .map(|m| SelectOption::new(m.as_str(), m.display_name()));
    let mode_select = Select::options("estimate-mode-select", estimate_mode_options)
        .label("Runner")
        .appearance(SelectAppearance::Field)
        .control_size(ControlSize::Regular)
        .width(196.0)
        .current(Some(est_mode.as_str()))
        .open_state(&s.estimate_mode_select, |st: &mut AppState| {
            &mut st.estimate_mode_select
        })
        .on_choose(|st: &mut AppState, id, _: &mut Tx| {
            if let Ok(mode) = id.parse::<EstimateExecutionMode>() {
                st.ai_settings.estimates.mode = mode;
                st.save_estimate_model_settings();
            }
        })
        .build(k, layer);

    let mut model_rows = vec![setting_row(
        "Runner",
        Some("Estimates missing budget and delivery days"),
        mode_select,
        k,
    )];

    match est_mode {
        EstimateExecutionMode::WebBridge => {
            let target_idx = match s.ai_settings.estimates.bridge_target {
                BridgeTarget::Claude => 0,
                BridgeTarget::Chatgpt => 1,
                BridgeTarget::Gemini => 2,
            };
            let target_seg =
                SegmentedControl::new(&["Claude", "ChatGPT", "Gemini"], Some(target_idx))
                    .key("estimate-bridge-target-seg")
                    .label("Estimate chat site")
                    .segment_key(0, "estimate-bridge-claude")
                    .segment_key(1, "estimate-bridge-chatgpt")
                    .segment_key(2, "estimate-bridge-gemini")
                    .fit()
                    .on_pick(|st: &mut AppState, i: usize, _: &mut Tx| {
                        st.ai_settings.estimates.bridge_target = BridgeTarget::ALL[i.min(2)];
                        st.save_estimate_model_settings();
                    })
                    .build(pill_k);
            model_rows.push(setting_row(
                "Chat site",
                Some("Browser tab used for offer estimates"),
                target_seg,
                k,
            ));
        }
        EstimateExecutionMode::GeminiDecisions => {
            model_rows.push(setting_row(
                "Primary model",
                Some("Main model used for estimates (default gemini-decision-2)"),
                row()
                    .gap(6.0)
                    .center_y()
                    .child(
                        TextInput::new(&s.estimate_decisions_model_input)
                            .label("Estimates primary model ID")
                            .placeholder(DEFAULT_GEMINI_DECISION_MODEL_ID)
                            .width(Some(180.0))
                            .on_edit(|st: &mut AppState| &mut st.estimate_decisions_model_input)
                            .on_submit(|st: &mut AppState, _| st.save_estimate_model_settings())
                            .build(k)
                            .key("estimate-decisions-model-input"),
                    )
                    .child(
                        Button::new("Save")
                            .variant(ButtonVariant::Neutral)
                            .control_size(ControlSize::Regular)
                            .on_press(|st: &mut AppState| st.save_estimate_model_settings())
                            .build(k)
                            .key("estimate-settings-save-btn"),
                    ),
                k,
            ));
            model_rows.push(setting_row(
                "Fallback model",
                Some("Backup model used if the primary is busy or unavailable"),
                row()
                    .gap(6.0)
                    .center_y()
                    .child(
                        TextInput::new(&s.estimate_model_input)
                            .label("Estimates fallback model ID")
                            .placeholder(DEFAULT_GEMINI_MODEL_ID)
                            .width(Some(180.0))
                            .on_edit(|st: &mut AppState| &mut st.estimate_model_input)
                            .on_submit(|st: &mut AppState, _| st.save_estimate_model_settings())
                            .build(k)
                            .key("estimate-model-input"),
                    )
                    .child(
                        Button::new("Save")
                            .variant(ButtonVariant::Neutral)
                            .control_size(ControlSize::Regular)
                            .on_press(|st: &mut AppState| st.save_estimate_model_settings())
                            .build(k)
                            .key("estimate-fallback-save-btn"),
                    ),
                k,
            ));
        }
        EstimateExecutionMode::DirectApi => {
            model_rows.push(setting_row(
                "Model ID",
                Some("Default gemini-helium (separate from Drafting)"),
                row()
                    .gap(6.0)
                    .center_y()
                    .child(
                        TextInput::new(&s.estimate_model_input)
                            .label("Estimates model ID")
                            .placeholder(DEFAULT_GEMINI_MODEL_ID)
                            .width(Some(180.0))
                            .on_edit(|st: &mut AppState| &mut st.estimate_model_input)
                            .on_submit(|st: &mut AppState, _| st.save_estimate_model_settings())
                            .build(k)
                            .key("estimate-model-input"),
                    )
                    .child(
                        Button::new("Save")
                            .variant(ButtonVariant::Neutral)
                            .control_size(ControlSize::Regular)
                            .on_press(|st: &mut AppState| st.save_estimate_model_settings())
                            .build(k)
                            .key("estimate-settings-save-btn"),
                    ),
                k,
            ));
        }
    }

    let mut model_section = col()
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .child(section_header("Model", None, k))
        .child(group_card(k, model_rows));

    if est_mode.uses_gemini_api() {
        let thinking_options = ThinkingLevel::ALL
            .into_iter()
            .map(|lvl| SelectOption::new(lvl.as_str(), lvl.display_name()));
        let thinking_select = Select::options("estimate-thinking-select", thinking_options)
            .label("Estimates thinking level")
            .appearance(SelectAppearance::Field)
            .control_size(ControlSize::Regular)
            .width(136.0)
            .current(Some(s.ai_settings.estimates.thinking_level.as_str()))
            .open_state(&s.estimate_thinking_select, |st: &mut AppState| {
                &mut st.estimate_thinking_select
            })
            .on_choose(|st: &mut AppState, id, _: &mut Tx| {
                if let Ok(lvl) = id.parse::<ThinkingLevel>() {
                    st.ai_settings.estimates.thinking_level = lvl;
                    st.save_estimate_model_settings();
                }
            })
            .build(k, layer);

        let params_title = if est_mode == EstimateExecutionMode::GeminiDecisions {
            "Fallback generation options"
        } else {
            "Generation options"
        };
        let mut param_rows = vec![
            setting_row(
                "Thinking level",
                Some("Controls how much reasoning time the model uses"),
                thinking_select,
                k,
            ),
            setting_row(
                "Use custom temperature",
                Some("Off by default. Turn on only if you want to set a value manually"),
                Switch::new(s.estimate_temp_enabled)
                    .key("estimate-temp-enable")
                    .label("Use custom temperature")
                    .hide_label()
                    .on_toggle(|st: &mut AppState| {
                        st.estimate_temp_enabled = !st.estimate_temp_enabled;
                        if st.estimate_temp_enabled && st.estimate_temp_input.text.trim().is_empty()
                        {
                            st.estimate_temp_input = rune::TextEdit::new("0.4");
                        }
                        st.save_estimate_model_settings();
                    })
                    .build(k),
                k,
            ),
        ];
        if s.estimate_temp_enabled {
            param_rows.push(setting_row(
                "Temperature",
                Some("Lower values keep estimates more steady (default 0.4)"),
                row()
                    .gap(6.0)
                    .center_y()
                    .child(
                        TextInput::new(&s.estimate_temp_input)
                            .label("Estimates temperature")
                            .placeholder("0.4")
                            .width(Some(72.0))
                            .on_edit(|st: &mut AppState| &mut st.estimate_temp_input)
                            .on_submit(|st: &mut AppState, _| st.save_estimate_model_settings())
                            .build(k)
                            .key("estimate-temp-input"),
                    )
                    .child(
                        Button::new("Save")
                            .variant(ButtonVariant::Neutral)
                            .control_size(ControlSize::Regular)
                            .on_press(|st: &mut AppState| st.save_estimate_model_settings())
                            .build(k)
                            .key("estimate-temp-save-btn"),
                    ),
                k,
            ));
        }
        param_rows.push(setting_row(
            "Max output tokens",
            Some("Default 8192 tokens (leave blank to use the model default)"),
            row()
                .gap(6.0)
                .center_y()
                .child(
                    TextInput::new(&s.estimate_max_tokens_input)
                        .label("Estimates max output tokens")
                        .placeholder("8192")
                        .width(Some(88.0))
                        .on_edit(|st: &mut AppState| &mut st.estimate_max_tokens_input)
                        .on_submit(|st: &mut AppState, _| st.save_estimate_model_settings())
                        .build(k)
                        .key("estimate-max-tokens-input"),
                )
                .child(
                    Button::new("Save")
                        .variant(ButtonVariant::Neutral)
                        .control_size(ControlSize::Regular)
                        .on_press(|st: &mut AppState| st.save_estimate_model_settings())
                        .build(k)
                        .key("estimate-max-tokens-save-btn"),
                ),
            k,
        ));
        let params_card = group_card(k, param_rows);
        model_section = model_section.child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .pt(4.0)
                .child(section_header(params_title, None, k))
                .child(params_card)
                .key("estimate-gemini-params-card"),
        );
    }

    col()
        .w_full()
        .min_w(0.0)
        .gap(18.0)
        .child(model_section)
        .child(crate::ui::settings_templates::bid_defaults_section(s, k))
}

/// Settings -> Applications: proposal sync toggle, interval, wait after prefill,
/// and link to per-site page limits inside Platforms.
pub fn applications_pane(s: &AppState, k: &Kit) -> El {
    let auto_sync_desc = if !s.ai_settings.bridge_enabled {
        "Paused while the browser bridge is turned off"
    } else {
        "Check submitted bids and bid counts in the background"
    };
    let auto_sync_invalid = s.proposal_auto_sync_error.is_some();
    let auto_sync_card = group_card(
        k,
        vec![
            setting_row(
                "Auto-sync proposals",
                Some(auto_sync_desc),
                Switch::new(s.ai_settings.proposal_auto_sync_enabled)
                    .key("proposal-auto-sync-toggle")
                    .label("Auto-sync proposals")
                    .hide_label()
                    .on_toggle(|st: &mut AppState| st.toggle_proposal_auto_sync())
                    .build(k),
                k,
            ),
            setting_row(
                "Check interval",
                Some(
                    s.proposal_auto_sync_error
                        .as_deref()
                        .unwrap_or("Minutes between checks (5 to 120)"),
                ),
                row()
                    .gap(6.0)
                    .center_y()
                    .child(
                        TextInput::new(&s.proposal_auto_sync_interval_input)
                            .label("Check interval in minutes")
                            .placeholder("15")
                            .width(Some(64.0))
                            .invalid(auto_sync_invalid)
                            .on_edit(|st: &mut AppState| &mut st.proposal_auto_sync_interval_input)
                            .on_change(|st: &mut AppState, _| st.proposal_auto_sync_error = None)
                            .on_submit(|st: &mut AppState, _| st.save_application_sync_settings())
                            .build(k)
                            .key("proposal-auto-sync-interval-input"),
                    )
                    .child(text("min").font(k.ty.small).color(k.c.text_faint))
                    .child(
                        Button::new("Save")
                            .variant(ButtonVariant::Neutral)
                            .control_size(ControlSize::Regular)
                            .on_press(|st: &mut AppState| st.save_application_sync_settings())
                            .build(k)
                            .key("proposal-auto-sync-interval-save-btn"),
                    ),
                k,
            ),
            setting_row(
                "Wait after prefill",
                Some("Seconds to wait after prefilling before checking bids (15 to 600)"),
                row()
                    .gap(6.0)
                    .center_y()
                    .child(
                        TextInput::new(&s.proposal_post_prefill_delay_input)
                            .label("Wait after prefill in seconds")
                            .placeholder("90")
                            .width(Some(64.0))
                            .invalid(auto_sync_invalid)
                            .on_edit(|st: &mut AppState| &mut st.proposal_post_prefill_delay_input)
                            .on_change(|st: &mut AppState, _| st.proposal_auto_sync_error = None)
                            .on_submit(|st: &mut AppState, _| st.save_application_sync_settings())
                            .build(k)
                            .key("proposal-post-prefill-delay-input"),
                    )
                    .child(text("sec").font(k.ty.small).color(k.c.text_faint))
                    .child(
                        Button::new("Save")
                            .variant(ButtonVariant::Neutral)
                            .control_size(ControlSize::Regular)
                            .on_press(|st: &mut AppState| st.save_application_sync_settings())
                            .build(k)
                            .key("proposal-post-prefill-delay-save-btn"),
                    ),
                k,
            ),
            setting_row(
                "Per-site page limits",
                Some("Edited inside each site under Platforms, Advanced"),
                Button::new("Open Platforms")
                    .variant(ButtonVariant::Neutral)
                    .control_size(ControlSize::Small)
                    .on_press(|st: &mut AppState| st.open_platform_settings(None))
                    .build(k)
                    .key("apps-open-platforms-btn"),
                k,
            ),
        ],
    );

    col()
        .w_full()
        .min_w(0.0)
        .gap(12.0)
        .child(section_header("Proposal sync", None, k))
        .child(auto_sync_card)
}

fn unit_num_row(input: El, unit: &'static str, k: &Kit) -> El {
    row().gap(8.0).center_y().child(input).child(
        text(unit)
            .font(k.ty.small)
            .color(k.c.text_faint)
            .w(56.0)
            .single_line(),
    )
}

/// Settings -> Score check: optional extra model check moved out of Scoring.
pub fn score_check_pane(s: &AppState, k: &Kit, layer: &mut Vec<El>) -> El {
    let pill_k = pill_kit(k, 26.0, 12.0);
    let enabled = s.ai_settings.scoring.enabled;
    let mode = s.ai_settings.scoring.mode;
    let privacy_confirmed = s.ai_settings.gemini_privacy_confirmed;

    let mut rows = vec![setting_row(
        "Use a model to check scores",
        Some(
            "Off by default. When off, Radar scores jobs using rules only. Falls back to rules if the call fails.",
        ),
        Switch::new(enabled)
            .key("scoring-model-enabled-toggle")
            .label("Use a model to check scores")
            .hide_label()
            .on_toggle(|st: &mut AppState| st.toggle_scoring_model_enabled())
            .build(k),
        k,
    )];

    if enabled {
        let mode_options = EstimateExecutionMode::ALL
            .into_iter()
            .map(|m| SelectOption::new(m.as_str(), m.display_name()));
        let mode_select = Select::options("scoring-model-mode-select", mode_options)
            .label("Score check runner")
            .appearance(SelectAppearance::Field)
            .control_size(ControlSize::Regular)
            .width(196.0)
            .current(Some(mode.as_str()))
            .open_state(&s.scoring_mode_select, |st: &mut AppState| {
                &mut st.scoring_mode_select
            })
            .on_choose(|st: &mut AppState, id, _: &mut Tx| {
                if let Ok(next_mode) = id.parse::<EstimateExecutionMode>() {
                    st.ai_settings.scoring.mode = next_mode;
                    st.save_scoring_model_settings();
                }
            })
            .build(k, layer);
        rows.push(setting_row(
            "Runner",
            Some("Provider used to check scores (Gemini Decisions, Gemini API, or Browser bridge)"),
            mode_select,
            k,
        ));

        match mode {
            EstimateExecutionMode::WebBridge => {
                let target_idx = match s.ai_settings.scoring.bridge_target {
                    BridgeTarget::Claude => 0,
                    BridgeTarget::Chatgpt => 1,
                    BridgeTarget::Gemini => 2,
                };
                let target_seg =
                    SegmentedControl::new(&["Claude", "ChatGPT", "Gemini"], Some(target_idx))
                        .key("scoring-bridge-target-seg")
                        .label("Score check chat site")
                        .segment_key(0, "scoring-bridge-claude")
                        .segment_key(1, "scoring-bridge-chatgpt")
                        .segment_key(2, "scoring-bridge-gemini")
                        .fit()
                        .on_pick(|st: &mut AppState, i: usize, _: &mut Tx| {
                            st.ai_settings.scoring.bridge_target = BridgeTarget::ALL[i.min(2)];
                            st.save_scoring_model_settings();
                        })
                        .build(pill_k);
                rows.push(setting_row(
                    "Chat site",
                    Some("Browser tab used for score checks"),
                    target_seg,
                    k,
                ));
            }
            EstimateExecutionMode::GeminiDecisions => {
                rows.push(setting_row(
                    "Primary model",
                    Some("Main model used for score checks (default gemini-decision-2)"),
                    row()
                        .gap(6.0)
                        .center_y()
                        .child(
                            TextInput::new(&s.scoring_decisions_model_input)
                                .label("Score check primary model ID")
                                .placeholder(DEFAULT_GEMINI_DECISION_MODEL_ID)
                                .width(Some(180.0))
                                .on_edit(|st: &mut AppState| &mut st.scoring_decisions_model_input)
                                .on_submit(|st: &mut AppState, _| st.save_scoring_model_settings())
                                .build(k)
                                .key("scoring-model-decisions-input"),
                        )
                        .child(
                            Button::new("Save")
                                .variant(ButtonVariant::Neutral)
                                .control_size(ControlSize::Regular)
                                .on_press(|st: &mut AppState| st.save_scoring_model_settings())
                                .build(k)
                                .key("scoring-decisions-save-btn"),
                        ),
                    k,
                ));
                rows.push(setting_row(
                    "Fallback model",
                    Some("Backup model used if the primary is busy or unavailable"),
                    row()
                        .gap(6.0)
                        .center_y()
                        .child(
                            TextInput::new(&s.scoring_model_input)
                                .label("Score check fallback model ID")
                                .placeholder(DEFAULT_GEMINI_MODEL_ID)
                                .width(Some(180.0))
                                .on_edit(|st: &mut AppState| &mut st.scoring_model_input)
                                .on_submit(|st: &mut AppState, _| st.save_scoring_model_settings())
                                .build(k)
                                .key("scoring-model-gemini-input"),
                        )
                        .child(
                            Button::new("Save")
                                .variant(ButtonVariant::Neutral)
                                .control_size(ControlSize::Regular)
                                .on_press(|st: &mut AppState| st.save_scoring_model_settings())
                                .build(k)
                                .key("scoring-gemini-save-btn"),
                        ),
                    k,
                ));
            }
            EstimateExecutionMode::DirectApi => {
                rows.push(setting_row(
                    "Model ID",
                    Some("Default gemini-helium (separate from Drafting and Estimates)"),
                    row()
                        .gap(6.0)
                        .center_y()
                        .child(
                            TextInput::new(&s.scoring_model_input)
                                .label("Score check model ID")
                                .placeholder(DEFAULT_GEMINI_MODEL_ID)
                                .width(Some(180.0))
                                .on_edit(|st: &mut AppState| &mut st.scoring_model_input)
                                .on_submit(|st: &mut AppState, _| st.save_scoring_model_settings())
                                .build(k)
                                .key("scoring-model-gemini-input"),
                        )
                        .child(
                            Button::new("Save")
                                .variant(ButtonVariant::Neutral)
                                .control_size(ControlSize::Regular)
                                .on_press(|st: &mut AppState| st.save_scoring_model_settings())
                                .build(k)
                                .key("scoring-gemini-save-btn"),
                        ),
                    k,
                ));
            }
        }
    }

    let privacy_trailing = if privacy_confirmed {
        Badge::new("Confirmed")
            .variant(BadgeVariant::Success)
            .build(k)
            .key("scoring-privacy-status-badge")
    } else {
        row()
            .gap(8.0)
            .center_y()
            .child(
                Badge::new("Pending")
                    .variant(BadgeVariant::Warning)
                    .build(k)
                    .key("scoring-privacy-status-badge"),
            )
            .child(
                Button::new("Review notice")
                    .variant(ButtonVariant::Neutral)
                    .control_size(ControlSize::Small)
                    .on_press(|st: &mut AppState| st.open_gemini_privacy_dialog())
                    .build(k)
                    .key("scoring-privacy-review-btn"),
            )
    };
    rows.push(
        setting_row(
            "Data notice",
            Some("Shared Gemini confirmation status"),
            privacy_trailing,
            k,
        )
        .key("scoring-privacy-row"),
    );

    let mut stack = col()
        .key("settings-scoring-model-section")
        .w_full()
        .min_w(0.0)
        .gap(18.0)
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .child(section_header(
                    "Extra score check",
                    Some(
                        Badge::new(if enabled { "Active" } else { "Off" })
                            .variant(if enabled {
                                BadgeVariant::Success
                            } else {
                                BadgeVariant::Subtle
                            })
                            .build(k)
                            .key("scoring-model-status-badge"),
                    ),
                    k,
                ))
                .child(group_card(k, rows)),
        );

    if enabled && mode.uses_gemini_api() {
        let thinking_options = ThinkingLevel::ALL
            .into_iter()
            .map(|lvl| SelectOption::new(lvl.as_str(), lvl.display_name()));
        let thinking_select = Select::options("scoring-model-thinking-select", thinking_options)
            .label("Score check thinking level")
            .appearance(SelectAppearance::Field)
            .control_size(ControlSize::Regular)
            .width(136.0)
            .current(Some(s.ai_settings.scoring.thinking_level.as_str()))
            .open_state(&s.scoring_thinking_select, |st: &mut AppState| {
                &mut st.scoring_thinking_select
            })
            .on_choose(|st: &mut AppState, id, _: &mut Tx| {
                if let Ok(lvl) = id.parse::<ThinkingLevel>() {
                    st.ai_settings.scoring.thinking_level = lvl;
                    st.save_scoring_model_settings();
                }
            })
            .build(k, layer);
        let params_title = if mode == EstimateExecutionMode::GeminiDecisions {
            "Fallback generation options"
        } else {
            "Generation options"
        };
        let mut param_rows = vec![
            setting_row(
                "Thinking level",
                Some("Controls how much reasoning time the model uses"),
                thinking_select,
                k,
            ),
            setting_row(
                "Use custom temperature",
                Some("Off by default. Turn on only if you want to set a value manually"),
                Switch::new(s.scoring_temp_enabled)
                    .key("scoring-temp-enable")
                    .label("Use custom temperature")
                    .hide_label()
                    .on_toggle(|st: &mut AppState| {
                        st.scoring_temp_enabled = !st.scoring_temp_enabled;
                        if st.scoring_temp_enabled && st.scoring_temp_input.text.trim().is_empty() {
                            st.scoring_temp_input = rune::TextEdit::new("0.4");
                        }
                        st.save_scoring_model_settings();
                    })
                    .build(k),
                k,
            ),
        ];
        if s.scoring_temp_enabled {
            param_rows.push(setting_row(
                "Temperature",
                Some("Lower values keep scores more steady (default 0.4)"),
                row()
                    .gap(6.0)
                    .center_y()
                    .child(
                        TextInput::new(&s.scoring_temp_input)
                            .label("Score check temperature")
                            .placeholder("0.4")
                            .width(Some(72.0))
                            .on_edit(|st: &mut AppState| &mut st.scoring_temp_input)
                            .on_submit(|st: &mut AppState, _| st.save_scoring_model_settings())
                            .build(k)
                            .key("scoring-model-temp-input"),
                    )
                    .child(
                        Button::new("Save")
                            .variant(ButtonVariant::Neutral)
                            .control_size(ControlSize::Regular)
                            .on_press(|st: &mut AppState| st.save_scoring_model_settings())
                            .build(k)
                            .key("scoring-temp-save-btn"),
                    ),
                k,
            ));
        }
        param_rows.push(setting_row(
            "Max output tokens",
            Some("Default 8192 tokens (leave blank to use the model default)"),
            row()
                .gap(6.0)
                .center_y()
                .child(
                    TextInput::new(&s.scoring_max_tokens_input)
                        .label("Score check max output tokens")
                        .placeholder("8192")
                        .width(Some(88.0))
                        .on_edit(|st: &mut AppState| &mut st.scoring_max_tokens_input)
                        .on_submit(|st: &mut AppState, _| st.save_scoring_model_settings())
                        .build(k)
                        .key("scoring-model-max-tokens-input"),
                )
                .child(
                    Button::new("Save")
                        .variant(ButtonVariant::Neutral)
                        .control_size(ControlSize::Regular)
                        .on_press(|st: &mut AppState| st.save_scoring_model_settings())
                        .build(k)
                        .key("scoring-max-tokens-save-btn"),
                ),
            k,
        ));
        stack = stack.child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .child(section_header(params_title, None, k))
                .child(group_card(k, param_rows))
                .key("scoring-gemini-params-card"),
        );
    }

    stack
}

/// Settings -> Profile: global job preferences moved out of Scoring, with link to Khamsat allowlist.
pub fn profile_pane(s: &AppState, k: &Kit) -> El {
    let profile_card = group_card(
        k,
        vec![
            setting_row(
                "Available for work",
                Some("Turn off to skip all jobs during screening"),
                Switch::new(s.fp_available)
                    .key("fp-available-toggle")
                    .label("Available for work")
                    .hide_label()
                    .on_toggle(|st: &mut AppState| {
                        st.fp_available = !st.fp_available;
                        st.save_scoring_policy_instant(true);
                    })
                    .build(k),
                k,
            ),
            setting_row(
                "Minimum budget",
                Some("Lowest job budget you accept in USD ($25 Mostaql floor)"),
                unit_num_row(
                    TextInput::new(&s.fp_min_budget_input)
                        .label("Minimum budget USD")
                        .placeholder("25")
                        .width(Some(88.0))
                        .on_edit(|st: &mut AppState| &mut st.fp_min_budget_input)
                        .on_change(|st: &mut AppState, _| st.save_scoring_policy_instant(false))
                        .on_submit(|st: &mut AppState, _| st.save_scoring_policy_instant(true))
                        .build(k)
                        .key("fp-min-budget-input"),
                    "USD",
                    k,
                ),
                k,
            ),
            setting_row(
                "Maximum budget",
                Some("Highest job budget in USD (blank means no cap)"),
                unit_num_row(
                    TextInput::new(&s.fp_max_budget_input)
                        .label("Maximum budget USD")
                        .placeholder("Any")
                        .width(Some(88.0))
                        .on_edit(|st: &mut AppState| &mut st.fp_max_budget_input)
                        .on_change(|st: &mut AppState, _| st.save_scoring_policy_instant(false))
                        .on_submit(|st: &mut AppState, _| st.save_scoring_policy_instant(true))
                        .build(k)
                        .key("fp-max-budget-input"),
                    "USD",
                    k,
                ),
                k,
            ),
            setting_row(
                "Shortest delivery",
                Some("Minimum delivery timeline you accept in days"),
                unit_num_row(
                    TextInput::new(&s.fp_min_days_input)
                        .label("Shortest delivery days")
                        .placeholder("1")
                        .width(Some(88.0))
                        .on_edit(|st: &mut AppState| &mut st.fp_min_days_input)
                        .on_change(|st: &mut AppState, _| st.save_scoring_policy_instant(false))
                        .on_submit(|st: &mut AppState, _| st.save_scoring_policy_instant(true))
                        .build(k)
                        .key("fp-min-days-input"),
                    "days",
                    k,
                ),
                k,
            ),
            setting_row(
                "Longest delivery",
                Some("Maximum delivery timeline you accept in days"),
                unit_num_row(
                    TextInput::new(&s.fp_max_days_input)
                        .label("Longest delivery days")
                        .placeholder("90")
                        .width(Some(88.0))
                        .on_edit(|st: &mut AppState| &mut st.fp_max_days_input)
                        .on_change(|st: &mut AppState, _| st.save_scoring_policy_instant(false))
                        .on_submit(|st: &mut AppState, _| st.save_scoring_policy_instant(true))
                        .build(k)
                        .key("fp-max-days-input"),
                    "days",
                    k,
                ),
                k,
            ),
            setting_row(
                "Target skills",
                Some("Comma-separated skills used for fit scoring"),
                TextInput::new(&s.fp_target_skills_input)
                    .label("Target skills")
                    .placeholder("Rust, TypeScript, SQLite")
                    .width(Some(240.0))
                    .on_edit(|st: &mut AppState| &mut st.fp_target_skills_input)
                    .on_change(|st: &mut AppState, _| st.save_scoring_policy_instant(false))
                    .on_submit(|st: &mut AppState, _| st.save_scoring_policy_instant(true))
                    .build(k)
                    .key("fp-target-skills-input"),
                k,
            ),
            setting_row(
                "Preferred languages",
                Some("Comma-separated language codes you work in"),
                TextInput::new(&s.fp_preferred_langs_input)
                    .label("Preferred languages")
                    .placeholder("ar, en")
                    .width(Some(160.0))
                    .on_edit(|st: &mut AppState| &mut st.fp_preferred_langs_input)
                    .on_change(|st: &mut AppState, _| st.save_scoring_policy_instant(false))
                    .on_submit(|st: &mut AppState, _| st.save_scoring_policy_instant(true))
                    .build(k)
                    .key("fp-preferred-langs-input"),
                k,
            ),
            setting_row(
                "Excluded keywords",
                Some("Skip jobs matching any word here right away"),
                TextInput::new(&s.fp_hard_exclusions_input)
                    .label("Excluded keywords")
                    .placeholder("wordpress, wix")
                    .width(Some(240.0))
                    .on_edit(|st: &mut AppState| &mut st.fp_hard_exclusions_input)
                    .on_change(|st: &mut AppState, _| st.save_scoring_policy_instant(false))
                    .on_submit(|st: &mut AppState, _| st.save_scoring_policy_instant(true))
                    .build(k)
                    .key("fp-hard-exclusions-input"),
                k,
            ),
        ],
    );

    let site_allowlist_card = group_card(
        k,
        vec![setting_row(
            "Khamsat categories",
            Some("Edited inside Platforms, then Khamsat"),
            Button::new("Open Khamsat")
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Small)
                .on_press(|st: &mut AppState| st.open_platform_settings(Some(Platform::Khamsat)))
                .build(k)
                .key("profile-open-khamsat-btn"),
            k,
        )],
    );

    col()
        .key("settings-freelancer-profile-section")
        .w_full()
        .min_w(0.0)
        .gap(18.0)
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .child(section_header(
                    "Job preferences",
                    Some(crate::ui::profile_detect::detect_button(
                        s,
                        "detect-profile-scoring-btn",
                        k,
                    )),
                    k,
                ))
                .child(profile_card),
        )
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .child(section_header("Site-specific allowlist", None, k))
                .child(site_allowlist_card),
        )
}

/// Settings -> Scoring: pure scoring rules, thresholds, bands, weights, client screening,
/// and workload limits. Pause controls live solely in Guardrails.
pub fn scoring_pane(s: &AppState, k: &Kit) -> El {
    let scoring_paused = s.apply_policy.pause_job_scoring;
    let status_row = row()
        .key("scoring-status-row")
        .w_full()
        .min_w(0.0)
        .px(16.0)
        .py(14.0)
        .gap(16.0)
        .center_y()
        .child(
            col()
                .gap(2.0)
                .grow(1.0)
                .min_w(0.0)
                .child(
                    row()
                        .gap(8.0)
                        .center_y()
                        .child(
                            text("Scoring status")
                                .font(k.ty.ui_medium)
                                .color(k.c.text_base),
                        )
                        .child(
                            Badge::new(if scoring_paused { "Paused" } else { "Active" })
                                .variant(if scoring_paused {
                                    BadgeVariant::Warning
                                } else {
                                    BadgeVariant::Success
                                })
                                .build(k)
                                .key("scoring-status-badge"),
                        ),
                )
                .child(
                    text("Managed under Guardrails with the other pause switches")
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .wrap(),
                ),
        )
        .child(
            Button::new("Guardrails")
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Small)
                .on_press(|st: &mut AppState| {
                    st.request_switch_settings_tab(SettingsTab::Guardrails)
                })
                .build(k)
                .key("scoring-open-guardrails-btn"),
        );

    let cutoffs_card = group_card(
        k,
        vec![
            status_row,
            setting_row(
                "Apply minimum",
                Some("Jobs at or above this score are marked Apply (default 80)"),
                unit_num_row(
                    TextInput::new(&s.pol_min_score_input)
                        .label("Apply minimum")
                        .placeholder("80")
                        .width(Some(88.0))
                        .on_edit(|st: &mut AppState| &mut st.pol_min_score_input)
                        .on_change(|st: &mut AppState, _| st.save_scoring_policy_instant(false))
                        .on_submit(|st: &mut AppState, _| st.save_scoring_policy_instant(true))
                        .build(k)
                        .key("pol-min-score-input"),
                    "/ 100",
                    k,
                ),
                k,
            ),
            setting_row(
                "Draft minimum",
                Some(
                    "Jobs between this and Apply are marked Review and get a draft; lower scores are skipped (default 65)",
                ),
                unit_num_row(
                    TextInput::new(&s.pol_draft_threshold_input)
                        .label("Draft minimum")
                        .placeholder("65")
                        .width(Some(88.0))
                        .on_edit(|st: &mut AppState| &mut st.pol_draft_threshold_input)
                        .on_change(|st: &mut AppState, _| st.save_scoring_policy_instant(false))
                        .on_submit(|st: &mut AppState, _| st.save_scoring_policy_instant(true))
                        .build(k)
                        .key("pol-draft-threshold-input"),
                    "/ 100",
                    k,
                ),
                k,
            ),
        ],
    );

    let (high_band, mid_band) = s.apply_policy.normalized_band_thresholds();
    let low_max = s.apply_policy.low_score_max();
    let band_preview = if mid_band == 0 {
        format!(
            "High: {high_band}–100 · Mid: 0–{} · Low: none",
            high_band.saturating_sub(1)
        )
    } else if mid_band == high_band {
        format!("High: {high_band}–100 · Mid: none · Low: 0–{low_max}")
    } else {
        format!(
            "High: {high_band}–100 · Mid: {mid_band}–{} · Low: 0–{low_max}",
            high_band.saturating_sub(1)
        )
    };
    let bands_card = group_card(
        k,
        vec![
            setting_row(
                "High score minimum",
                Some("Minimum score shown as High (default 80)"),
                unit_num_row(
                    TextInput::new(&s.pol_high_threshold_input)
                        .label("High score minimum")
                        .placeholder("80")
                        .width(Some(88.0))
                        .on_edit(|st: &mut AppState| &mut st.pol_high_threshold_input)
                        .on_change(|st: &mut AppState, _| st.save_scoring_policy_instant(false))
                        .on_submit(|st: &mut AppState, _| st.save_scoring_policy_instant(true))
                        .build(k)
                        .key("pol-high-threshold-input"),
                    "/ 100",
                    k,
                ),
                k,
            ),
            setting_row(
                "Mid score minimum",
                Some("Minimum score shown as Mid; Low ends one below (default 65)"),
                unit_num_row(
                    TextInput::new(&s.pol_mid_threshold_input)
                        .label("Mid score minimum")
                        .placeholder("65")
                        .width(Some(88.0))
                        .on_edit(|st: &mut AppState| &mut st.pol_mid_threshold_input)
                        .on_change(|st: &mut AppState, _| st.save_scoring_policy_instant(false))
                        .on_submit(|st: &mut AppState, _| st.save_scoring_policy_instant(true))
                        .build(k)
                        .key("pol-mid-threshold-input"),
                    "/ 100",
                    k,
                ),
                k,
            ),
            setting_row(
                "Band ranges",
                Some(&band_preview),
                rune::el().size(0.0, 0.0),
                k,
            )
            .key("pol-band-preview"),
        ],
    );

    let (wt_pct, wf_pct, wb_pct) = s.apply_policy.score_weights().normalized_percentages();
    let weights_preview =
        format!("Effective weights: Client {wt_pct}% · Fit {wf_pct}% · Budget {wb_pct}%");
    let weights_card = group_card(
        k,
        vec![
            setting_row(
                "Client trust weight",
                Some("Relative share for client history (scales to 100%)"),
                unit_num_row(
                    TextInput::new(&s.pol_weight_client_trust_input)
                        .label("Client trust weight")
                        .placeholder("35")
                        .width(Some(88.0))
                        .on_edit(|st: &mut AppState| &mut st.pol_weight_client_trust_input)
                        .on_change(|st: &mut AppState, _| st.save_scoring_policy_instant(false))
                        .on_submit(|st: &mut AppState, _| st.save_scoring_policy_instant(true))
                        .build(k)
                        .key("pol-weight-client-trust-input"),
                    "weight",
                    k,
                ),
                k,
            ),
            setting_row(
                "Fit weight",
                Some("Relative share for skill match (scales to 100%)"),
                unit_num_row(
                    TextInput::new(&s.pol_weight_fit_input)
                        .label("Fit weight")
                        .placeholder("40")
                        .width(Some(88.0))
                        .on_edit(|st: &mut AppState| &mut st.pol_weight_fit_input)
                        .on_change(|st: &mut AppState, _| st.save_scoring_policy_instant(false))
                        .on_submit(|st: &mut AppState, _| st.save_scoring_policy_instant(true))
                        .build(k)
                        .key("pol-weight-fit-input"),
                    "weight",
                    k,
                ),
                k,
            ),
            setting_row(
                "Budget weight",
                Some("Relative share for job budget (scales to 100%)"),
                unit_num_row(
                    TextInput::new(&s.pol_weight_budget_input)
                        .label("Budget weight")
                        .placeholder("25")
                        .width(Some(88.0))
                        .on_edit(|st: &mut AppState| &mut st.pol_weight_budget_input)
                        .on_change(|st: &mut AppState, _| st.save_scoring_policy_instant(false))
                        .on_submit(|st: &mut AppState, _| st.save_scoring_policy_instant(true))
                        .build(k)
                        .key("pol-weight-budget-input"),
                    "weight",
                    k,
                ),
                k,
            ),
            setting_row(
                "Weight summary",
                Some(&weights_preview),
                rune::el().size(0.0, 0.0),
                k,
            )
            .key("pol-weights-preview"),
        ],
    );

    let screening_card = group_card(
        k,
        vec![
            setting_row(
                "Minimum hiring rate",
                Some("Skip clients who hire less often than this"),
                unit_num_row(
                    TextInput::new(&s.pol_min_hiring_rate_input)
                        .label("Minimum hiring rate")
                        .placeholder("40")
                        .width(Some(88.0))
                        .on_edit(|st: &mut AppState| &mut st.pol_min_hiring_rate_input)
                        .on_change(|st: &mut AppState, _| st.save_scoring_policy_instant(false))
                        .on_submit(|st: &mut AppState, _| st.save_scoring_policy_instant(true))
                        .build(k)
                        .key("pol-min-hiring-rate-input"),
                    "%",
                    k,
                ),
                k,
            ),
            setting_row(
                "Minimum account age",
                Some("Skip client accounts newer than this many days"),
                unit_num_row(
                    TextInput::new(&s.pol_min_age_days_input)
                        .label("Minimum account age")
                        .placeholder("30")
                        .width(Some(88.0))
                        .on_edit(|st: &mut AppState| &mut st.pol_min_age_days_input)
                        .on_change(|st: &mut AppState, _| st.save_scoring_policy_instant(false))
                        .on_submit(|st: &mut AppState, _| st.save_scoring_policy_instant(true))
                        .build(k)
                        .key("pol-min-age-days-input"),
                    "days",
                    k,
                ),
                k,
            ),
            setting_row(
                "Allow new clients",
                Some("Keep jobs posted by brand-new client accounts"),
                Switch::new(s.pol_allow_new_client)
                    .key("pol-allow-new-client-toggle")
                    .label("Allow new clients")
                    .hide_label()
                    .on_toggle(|st: &mut AppState| {
                        st.pol_allow_new_client = !st.pol_allow_new_client;
                        st.save_scoring_policy_instant(true);
                    })
                    .build(k),
                k,
            ),
            setting_row(
                "Allow missing stats",
                Some("Keep jobs when the site omits client stats"),
                Switch::new(s.pol_allow_missing_client)
                    .key("pol-allow-missing-client-toggle")
                    .label("Allow missing stats")
                    .hide_label()
                    .on_toggle(|st: &mut AppState| {
                        st.pol_allow_missing_client = !st.pol_allow_missing_client;
                        st.save_scoring_policy_instant(true);
                    })
                    .build(k),
                k,
            ),
            setting_row(
                "Allow missing budget",
                Some("Keep jobs that do not list a budget"),
                Switch::new(s.pol_allow_missing_budget)
                    .key("pol-allow-missing-budget-toggle")
                    .label("Allow missing budget")
                    .hide_label()
                    .on_toggle(|st: &mut AppState| {
                        st.pol_allow_missing_budget = !st.pol_allow_missing_budget;
                        st.save_scoring_policy_instant(true);
                    })
                    .build(k),
                k,
            ),
        ],
    );

    let workload_card = group_card(
        k,
        vec![
            setting_row(
                "Max open projects",
                Some("Open projects on the client account (blank means no limit)"),
                unit_num_row(
                    TextInput::new(&s.pol_max_open_input)
                        .label("Max open projects")
                        .placeholder("Any")
                        .width(Some(88.0))
                        .on_edit(|st: &mut AppState| &mut st.pol_max_open_input)
                        .on_change(|st: &mut AppState, _| st.save_scoring_policy_instant(false))
                        .on_submit(|st: &mut AppState, _| st.save_scoring_policy_instant(true))
                        .build(k)
                        .key("pol-max-open-input"),
                    "projects",
                    k,
                ),
                k,
            ),
            setting_row(
                "Max in-progress projects",
                Some("Active projects underway for the client (blank means no limit)"),
                unit_num_row(
                    TextInput::new(&s.pol_max_in_progress_input)
                        .label("Max in-progress projects")
                        .placeholder("Any")
                        .width(Some(88.0))
                        .on_edit(|st: &mut AppState| &mut st.pol_max_in_progress_input)
                        .on_change(|st: &mut AppState, _| st.save_scoring_policy_instant(false))
                        .on_submit(|st: &mut AppState, _| st.save_scoring_policy_instant(true))
                        .build(k)
                        .key("pol-max-in-progress-input"),
                    "projects",
                    k,
                ),
                k,
            ),
            setting_row(
                "Max ongoing chats",
                Some("Open conversations the client has right now (blank means no limit)"),
                unit_num_row(
                    TextInput::new(&s.pol_max_comms_input)
                        .label("Max ongoing chats")
                        .placeholder("Any")
                        .width(Some(88.0))
                        .on_edit(|st: &mut AppState| &mut st.pol_max_comms_input)
                        .on_change(|st: &mut AppState, _| st.save_scoring_policy_instant(false))
                        .on_submit(|st: &mut AppState, _| st.save_scoring_policy_instant(true))
                        .build(k)
                        .key("pol-max-comms-input"),
                    "chats",
                    k,
                ),
                k,
            ),
            setting_row(
                "Max existing offers",
                Some("Offers already sent on the job (blank means no limit)"),
                unit_num_row(
                    TextInput::new(&s.pol_max_offers_input)
                        .label("Max existing offers")
                        .placeholder("Any")
                        .width(Some(88.0))
                        .on_edit(|st: &mut AppState| &mut st.pol_max_offers_input)
                        .on_change(|st: &mut AppState, _| st.save_scoring_policy_instant(false))
                        .on_submit(|st: &mut AppState, _| st.save_scoring_policy_instant(true))
                        .build(k)
                        .key("pol-max-offers-input"),
                    "offers",
                    k,
                ),
                k,
            ),
        ],
    );

    col()
        .w_full()
        .min_w(0.0)
        .gap(18.0)
        .child(
            col()
                .key("settings-scoring-policy-section")
                .w_full()
                .gap(8.0)
                .child(section_header("Decision cutoffs", None, k))
                .child(cutoffs_card),
        )
        .child(
            col()
                .key("settings-score-bands-section")
                .w_full()
                .gap(8.0)
                .child(section_header("Score bands", None, k))
                .child(bands_card),
        )
        .child(
            col()
                .key("settings-score-weights-section")
                .w_full()
                .gap(8.0)
                .child(section_header("Score weights", None, k))
                .child(weights_card),
        )
        .child(
            col()
                .key("settings-client-screening-section")
                .w_full()
                .gap(8.0)
                .child(section_header("Client screening", None, k))
                .child(screening_card),
        )
        .child(
            col()
                .key("settings-client-workload-section")
                .w_full()
                .gap(8.0)
                .child(section_header("Client workload limits", None, k))
                .child(workload_card),
        )
}

/// Settings -> Guardrails: single home for all 4 independent pause switches,
/// account limits, pacing, and bid count freshness limit.
pub fn guardrails_pane(s: &AppState, k: &Kit) -> El {
    let pause_card = group_card(
        k,
        vec![
            setting_row(
                "Pause job scoring",
                Some("Stops scoring new jobs until you turn this off"),
                Switch::new(s.apply_policy.pause_job_scoring)
                    .key("guardrails-pause-job-scoring-toggle")
                    .label("Pause job scoring")
                    .hide_label()
                    .on_toggle(|st: &mut AppState| st.toggle_pause_job_scoring())
                    .build(k),
                k,
            ),
            setting_row(
                "Pause draft regeneration",
                Some("Stops automatic proposal rewrites until you turn this off"),
                Switch::new(s.apply_policy.pause_draft_regeneration)
                    .key("guardrails-pause-draft-regen-toggle")
                    .label("Pause draft regeneration")
                    .hide_label()
                    .on_toggle(|st: &mut AppState| st.toggle_pause_draft_regeneration())
                    .build(k),
                k,
            ),
            setting_row(
                "Pause prefill handoff",
                Some("Stops sending proposals into browser tabs automatically"),
                Switch::new(s.apply_policy.pause_prefill_handoff)
                    .key("guardrails-pause-prefill-handoff-toggle")
                    .label("Pause prefill handoff")
                    .hide_label()
                    .on_toggle(|st: &mut AppState| st.toggle_pause_prefill_handoff())
                    .build(k),
                k,
            ),
            setting_row(
                "Pause auto-apply on arrival",
                Some("Stops automatic runs on new jobs without changing your rules"),
                Switch::new(s.apply_policy.pause_auto_apply_on_arrival)
                    .key("guardrails-pause-auto-apply-toggle")
                    .label("Pause auto-apply on arrival")
                    .hide_label()
                    .on_toggle(|st: &mut AppState| st.toggle_pause_auto_apply_on_arrival())
                    .build(k),
                k,
            ),
        ],
    );

    let account_limits_card = group_card(
        k,
        vec![
            setting_row(
                "Enforce account guardrails",
                Some("Stop before running low on bids or taking too many active jobs"),
                Switch::new(s.pol_enforce_account_guardrails)
                    .key("pol-enforce-account-guardrails-toggle")
                    .label("Enforce account guardrails")
                    .hide_label()
                    .on_toggle(|st: &mut AppState| {
                        st.pol_enforce_account_guardrails = !st.pol_enforce_account_guardrails;
                        st.save_scoring_policy_instant(true);
                    })
                    .build(k),
                k,
            ),
            setting_row(
                "Minimum bids to keep",
                Some("Reserve kept on Mostaql and Kafiil"),
                unit_num_row(
                    TextInput::new(&s.pol_credit_floor_input)
                        .label("Minimum bids to keep")
                        .placeholder("5")
                        .width(Some(88.0))
                        .on_edit(|st: &mut AppState| &mut st.pol_credit_floor_input)
                        .on_change(|st: &mut AppState, _| st.save_scoring_policy_instant(false))
                        .on_submit(|st: &mut AppState, _| st.save_scoring_policy_instant(true))
                        .build(k)
                        .key("pol-credit-floor-input"),
                    "bids",
                    k,
                ),
                k,
            ),
            setting_row(
                "Max active projects",
                Some("Maximum concurrent projects allowed"),
                unit_num_row(
                    TextInput::new(&s.pol_active_limit_input)
                        .label("Max active projects")
                        .placeholder("3")
                        .width(Some(88.0))
                        .on_edit(|st: &mut AppState| &mut st.pol_active_limit_input)
                        .on_change(|st: &mut AppState, _| st.save_scoring_policy_instant(false))
                        .on_submit(|st: &mut AppState, _| st.save_scoring_policy_instant(true))
                        .build(k)
                        .key("pol-active-limit-input"),
                    "active",
                    k,
                ),
                k,
            ),
        ],
    );

    let pacing_card = group_card(
        k,
        vec![
            setting_row(
                "Daily action limit",
                Some("Maximum actions per site per Cairo day (0 means no limit)"),
                unit_num_row(
                    TextInput::new(&s.pol_daily_cap_input)
                        .label("Daily action limit")
                        .placeholder("3")
                        .width(Some(88.0))
                        .on_edit(|st: &mut AppState| &mut st.pol_daily_cap_input)
                        .on_change(|st: &mut AppState, _| st.save_scoring_policy_instant(false))
                        .on_submit(|st: &mut AppState, _| st.save_scoring_policy_instant(true))
                        .build(k)
                        .key("pol-daily-cap-input"),
                    "per day",
                    k,
                ),
                k,
            ),
            setting_row(
                "Cooldown between actions",
                Some("Wait time in seconds between runs (0 means no wait)"),
                unit_num_row(
                    TextInput::new(&s.pol_cooldown_secs_input)
                        .label("Cooldown between actions")
                        .placeholder("180")
                        .width(Some(88.0))
                        .on_edit(|st: &mut AppState| &mut st.pol_cooldown_secs_input)
                        .on_change(|st: &mut AppState, _| st.save_scoring_policy_instant(false))
                        .on_submit(|st: &mut AppState, _| st.save_scoring_policy_instant(true))
                        .build(k)
                        .key("pol-cooldown-secs-input"),
                    "seconds",
                    k,
                ),
                k,
            ),
            setting_row(
                "Mark quota outdated after",
                Some("Hours before synced bid counts count as out of date (0 turns this off)"),
                unit_num_row(
                    TextInput::new(&s.pol_quota_stale_hours_input)
                        .label("Mark quota outdated after")
                        .placeholder("24")
                        .width(Some(88.0))
                        .on_edit(|st: &mut AppState| &mut st.pol_quota_stale_hours_input)
                        .on_change(|st: &mut AppState, _| st.save_scoring_policy_instant(false))
                        .on_submit(|st: &mut AppState, _| st.save_scoring_policy_instant(true))
                        .build(k)
                        .key("pol-quota-stale-hours-input"),
                    "hours",
                    k,
                ),
                k,
            ),
        ],
    );

    col()
        .w_full()
        .min_w(0.0)
        .gap(18.0)
        .child(
            col()
                .key("settings-guardrails-pause-section")
                .w_full()
                .gap(8.0)
                .child(section_header(
                    "Pause switches",
                    Some(
                        text("Turning global pause on enables all four")
                            .font(k.ty.small)
                            .color(k.c.text_faint),
                    ),
                    k,
                ))
                .child(pause_card),
        )
        .child(
            col()
                .key("settings-guardrails-account-section")
                .w_full()
                .gap(8.0)
                .child(section_header("Account limits", None, k))
                .child(account_limits_card),
        )
        .child(
            col()
                .key("settings-guardrails-pacing-section")
                .w_full()
                .gap(8.0)
                .child(section_header("Pacing and bid counts", None, k))
                .child(pacing_card),
        )
}

/// Settings -> Activity: recent scoring decisions and automation activity logs.
fn humanize_snake_case(raw: &str) -> String {
    let spaced = raw.replace('_', " ");
    let mut chars = spaced.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

fn humanize_audit_stage(raw: &str) -> String {
    match raw {
        "fail_fast_pause" => "Safety pause".to_string(),
        "stage1_rejected" => "Screening skipped".to_string(),
        "stage1_static_scored" => "Rules scored".to_string(),
        "stage2a_decisions_fallback" => "Score check fallback".to_string(),
        "stage2a_fallback" => "Score fallback".to_string(),
        "stage2a_refined" => "Score check".to_string(),
        "stage2b_error" => "Draft error".to_string(),
        "stage2b_drafted" => "Draft created".to_string(),
        "prefill_handoff" => "Prefill handoff".to_string(),
        other => humanize_snake_case(other),
    }
}

fn humanize_audit_action(raw: &str) -> String {
    match raw {
        "global_pause" => "Paused".to_string(),
        "skip_stage1" => "Skipped".to_string(),
        "fallback_gemini_api" => "Used Gemini API".to_string(),
        "fallback_static" => "Used rules only".to_string(),
        "auto_draft_skipped" => "Draft skipped".to_string(),
        "draft_saved" => "Draft saved".to_string(),
        "blocked_user_edited" => "Kept your edit".to_string(),
        "submitted" => "Submitted".to_string(),
        "blocked_prefilled" => "Blocked after prefill".to_string(),
        "blocked_aborted" => "Blocked before prefill".to_string(),
        "submit_ambiguous" => "Needs manual check".to_string(),
        "submit_failed" => "Submit failed".to_string(),
        "skipped" => "Skipped".to_string(),
        "prefilled" => "Prefilled".to_string(),
        other => {
            let trimmed = other
                .strip_prefix("static_")
                .or_else(|| other.strip_prefix("decision_"))
                .unwrap_or(other);
            humanize_snake_case(trimmed)
        }
    }
}

pub fn activity_pane(s: &AppState, k: &Kit) -> El {
    let pill_k = pill_kit(k, 26.0, 12.0);
    let active_idx = match s.activity_log_tab {
        ActivityLogTab::ScoringDecisions => 0,
        ActivityLogTab::AutomationLog => 1,
    };
    let switcher =
        SegmentedControl::new(&["Scoring decisions", "Automation log"], Some(active_idx))
            .key("activity-log-switcher")
            .label("Activity log view")
            .segment_key(0, "activity-tab-scoring")
            .segment_key(1, "activity-tab-automation")
            .fit()
            .on_pick(|st: &mut AppState, i: usize, _: &mut Tx| {
                st.activity_log_tab = if i == 1 {
                    ActivityLogTab::AutomationLog
                } else {
                    ActivityLogTab::ScoringDecisions
                };
            })
            .build(pill_k);

    let card = match s.activity_log_tab {
        ActivityLogTab::ScoringDecisions => {
            if s.apply_audit_log.is_empty() {
                group_card(
                    k,
                    vec![empty_state_card(
                        "audit-log-empty-state",
                        &ic::FILE_DOCUMENT,
                        "No decisions yet",
                        "Scored jobs, skipped checks, and prefill handoffs appear here.",
                        k,
                    )],
                )
                .key("scoring-audit-log-empty")
            } else {
                let audit_rows: Vec<El> = s
                    .apply_audit_log
                    .iter()
                    .take(50)
                    .map(|entry| {
                        let title = format!(
                            "{} · {}",
                            entry.job_key,
                            humanize_audit_stage(&entry.stage_reached)
                        );
                        let mut desc_parts = vec![humanize_audit_action(&entry.action_taken)];
                        if let Some(sc) = entry.score {
                            desc_parts.push(format!("score {sc}"));
                        }
                        if let Some(code) = &entry.error_code {
                            desc_parts.push(humanize_snake_case(code));
                        }
                        if !entry.linter_flags.is_empty() {
                            let count = entry.linter_flags.len();
                            let label = if count == 1 {
                                "1 style warning".to_string()
                            } else {
                                format!("{count} style warnings")
                            };
                            desc_parts.push(label);
                        }
                        let desc = desc_parts.join(" · ");
                        let ts_label = entry.occurred_at.format("%m-%d %H:%M").to_string();
                        setting_row(
                            title,
                            Some(&desc),
                            text(ts_label)
                                .font(k.ty.small.mono())
                                .color(k.c.text_faint)
                                .single_line(),
                            k,
                        )
                    })
                    .collect();
                group_card(k, audit_rows).key("scoring-audit-log-list")
            }
        }
        ActivityLogTab::AutomationLog => {
            if s.auto_submit_audit_log.is_empty() {
                group_card(
                    k,
                    vec![empty_state_card(
                        "auto-submit-audit-empty",
                        &ic::FILE_DOCUMENT,
                        "No automation activity yet",
                        "Every arrival decision and Apply-click submit attempt is logged here.",
                        k,
                    )],
                )
                .key("auto-submit-audit-log-empty")
            } else {
                let rows: Vec<El> = s
                    .auto_submit_audit_log
                    .iter()
                    .take(50)
                    .map(|entry| {
                        let is_arrival =
                            entry.stage_reached == radar_core::AUTO_APPLY_ARRIVAL_AUDIT_STAGE;
                        let source_badge =
                            Badge::new(if is_arrival { "On arrival" } else { "Click" })
                                .variant(if is_arrival {
                                    BadgeVariant::Neutral
                                } else {
                                    BadgeVariant::Subtle
                                })
                                .build(k);
                        let title = format!(
                            "{} · {}",
                            entry.job_key,
                            humanize_audit_action(&entry.action_taken)
                        );
                        let mut parts = Vec::new();
                        if let Some(sc) = entry.score {
                            parts.push(format!("score {sc}"));
                        }
                        if let Some(ref code) = entry.error_code {
                            parts.push(humanize_snake_case(code));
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
            }
        }
    };

    col()
        .w_full()
        .min_w(0.0)
        .gap(12.0)
        .child(section_header("Recent logs", Some(switcher), k))
        .child(card)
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

    let body = col()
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

/// Focused modal dialog for creating or editing a `PromptTemplate` with system prompt override
/// and clickable placeholder chips split into Active (10) and Client and detail (10) groups (#21).
pub fn build_template_editor(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    let Some(ref ed) = s.tpl_editor else {
        return;
    };
    let title = if ed.id.is_some() {
        "Edit Prompt Template"
    } else {
        "New Prompt Template"
    };

    let active_default_name = s
        .system_prompts
        .iter()
        .find(|p| p.is_default)
        .map(|p| p.name.as_str())
        .unwrap_or("none");
    let mut sys_opts = vec![SelectOption::new(
        "default",
        format!("Default ({active_default_name})"),
    )];
    for sp in &s.system_prompts {
        sys_opts.push(SelectOption::new(sp.id.to_string(), sp.name.clone()));
    }
    let sys_current = ed
        .system_prompt_id
        .map(|id| id.to_string())
        .unwrap_or_else(|| "default".to_string());
    let sys_select = Select::options("tpl-editor-sys-select", sys_opts)
        .label("System prompt override")
        .appearance(SelectAppearance::Field)
        .control_size(ControlSize::Regular)
        .fill()
        .current(Some(sys_current.as_str()))
        .open_state(&s.tpl_editor_sys_select, |st: &mut AppState| {
            &mut st.tpl_editor_sys_select
        })
        .on_choose(|st: &mut AppState, id, _: &mut Tx| {
            if let Some(e) = st.tpl_editor.as_mut() {
                e.system_prompt_id = if id == "default" {
                    None
                } else {
                    id.parse::<i64>().ok()
                };
            }
        })
        .build(k, layer);

    let mut active_chips = row().w_full().gap(4.0).flex_wrap();
    for ph in ACTIVE_PROMPT_PLACEHOLDERS {
        active_chips = active_chips.child(
            Button::new(format!("{{{ph}}}"))
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Small)
                .on_press(move |st: &mut AppState| st.insert_template_placeholder(ph))
                .build(k)
                .key(format!("tpl-chip-{ph}")),
        );
    }

    let mut detail_chips = row().w_full().gap(4.0).flex_wrap();
    for ph in DETAIL_PROMPT_PLACEHOLDERS {
        detail_chips = detail_chips.child(
            Button::new(format!("{{{ph}}}"))
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .on_press(move |st: &mut AppState| st.insert_template_placeholder(ph))
                .build(k)
                .key(format!("tpl-chip-{ph}")),
        );
    }

    let body = col()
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
                .label("System prompt")
                .control(sys_select)
                .build(k),
        )
        .child(
            col()
                .w_full()
                .gap(6.0)
                .child(
                    text("Active fields (10)")
                        .font(k.ty.small_medium)
                        .color(k.c.text_muted),
                )
                .child(active_chips)
                .child(
                    text("Client and detail fields (10)")
                        .font(k.ty.small_medium)
                        .color(k.c.text_faint)
                        .pt(2.0),
                )
                .child(detail_chips),
        )
        .child(
            Field::new()
                .label("Template body")
                .control(
                    TextArea::new(&ed.body)
                        .label("Prompt template body")
                        .placeholder("Write your prompt using {title}, {description}, {budget}...")
                        .width(None)
                        .rows(8)
                        .max_height(250.0)
                        .on_edit(|st: &mut AppState| {
                            &mut st.tpl_editor.as_mut().expect("template editor open").body
                        })
                        .build(k)
                        .dir(Direction::Auto)
                        .key("tpl-editor-body"),
                )
                .build(k),
        );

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

/// Confirmation alert before deleting a custom (non-default) system prompt (#21).
pub fn build_delete_system_prompt_dialog(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    let Some((_, ref name)) = s.confirm_delete_system_prompt else {
        return;
    };
    let body = text(format!(
        "Delete system prompt \"{name}\"? Any prompt templates linked to it will fall back to your active default system prompt."
    ))
    .font(k.ty.ui)
    .color(k.c.text_muted)
    .w_full()
    .wrap()
    .dir(Direction::Auto);
    confirm_delete_dialog(
        ConfirmDeleteSpec {
            dialog_key: "confirm-delete-system-prompt",
            title: format!("Delete \"{name}\"?"),
            width: 420.0,
            cancel_key: "confirm-delete-sp-cancel",
            cancel_variant: ButtonVariant::Neutral,
            confirm_label: "Delete",
            confirm_key: "confirm-delete-sp-ok",
        },
        body,
        k,
        layer,
        |st: &mut AppState| st.confirm_delete_system_prompt = None,
        |st: &mut AppState| st.confirm_delete_system_prompt_now(),
    );
}

/// Confirmation alert before deleting a prompt template (#21).
pub fn build_delete_prompt_template_dialog(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    let Some((_, ref name)) = s.confirm_delete_prompt_template else {
        return;
    };
    let body = text(format!(
        "Permanently delete prompt template \"{name}\"? Existing drafts remain preserved."
    ))
    .font(k.ty.ui)
    .color(k.c.text_muted)
    .w_full()
    .wrap()
    .dir(Direction::Auto);
    confirm_delete_dialog(
        ConfirmDeleteSpec {
            dialog_key: "confirm-delete-prompt-template",
            title: format!("Delete \"{name}\"?"),
            width: 420.0,
            cancel_key: "confirm-delete-tpl-cancel",
            cancel_variant: ButtonVariant::Neutral,
            confirm_label: "Delete",
            confirm_key: "confirm-delete-tpl-ok",
        },
        body,
        k,
        layer,
        |st: &mut AppState| st.confirm_delete_prompt_template = None,
        |st: &mut AppState| st.confirm_delete_prompt_template_now(),
    );
}

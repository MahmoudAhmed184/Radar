use crate::ui::settings::{group_card, section_header, setting_row, stacked_setting_row};
use crate::ui::state::AppState;
use crate::ui::theme::{
    ConfirmDeleteSpec, confirm_delete_dialog, danger_color, empty_state_card, pill_kit, status_dot,
    success_color, warning_color,
};
use chrono::{DateTime, Utc};
use radar_core::{
    ACTIVE_PROMPT_PLACEHOLDERS, BridgeTarget, DEFAULT_GEMINI_BASE_URL,
    DEFAULT_GEMINI_DECISION_MODEL_ID, DEFAULT_GEMINI_MODEL_ID, DETAIL_PROMPT_PLACEHOLDERS,
    EstimateExecutionMode, ExecutionMode, Platform, ThinkingLevel, rolling_30d_bid_usage,
};
use rune::{Direction, El, Tx, col, row, spacer, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Checkbox, ControlSize, Dialog, Field, IconButton,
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

    let gemini_card = group_card(
        k,
        vec![
            stacked_setting_row(
                "Gemini API key",
                Some(if s.gemini_key_configured {
                    "Stored in system keyring (shared by Drafting, Estimates, and Scoring)"
                } else {
                    "Not configured. Stored only in system keyring"
                }),
                key_controls,
                k,
            ),
            stacked_setting_row(
                "Custom base URL",
                Some(s.gemini_base_url_error.as_deref().unwrap_or(
                    "Optional Gemini-compatible HTTPS endpoint (blank = default Google AI Studio)",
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
                "Privacy confirmation",
                Some(
                    "Required once before sending job descriptions to Gemini API (shared across features)",
                ),
                privacy_controls,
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
                "Loopback WebSocket bridge",
                Some(&bridge_desc),
                row()
                    .gap(8.0)
                    .center_y()
                    .child(status_dot(bridge_dot_color, 7.0))
                    .child(
                        Switch::new(s.ai_settings.bridge_enabled)
                            .key("bridge-enabled-toggle")
                            .label("Enable loopback bridge")
                            .hide_label()
                            .on_toggle(|st: &mut AppState| st.toggle_bridge_enabled())
                            .build(k),
                    ),
                k,
            ),
            setting_row(
                "Bridge port (127.0.0.1)",
                Some(
                    s.bridge_port_error
                        .as_deref()
                        .unwrap_or("Canonical port 8788 (8787 reserved for radar-server)"),
                ),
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
                "Auto-click Generate",
                Some("Click Send automatically after inserting the prompt in the chat tab"),
                Switch::new(s.ai_settings.auto_click_generate)
                    .key("bridge-autoclick-toggle")
                    .label("Auto-click Generate")
                    .hide_label()
                    .on_toggle(|st: &mut AppState| st.toggle_bridge_auto_click_generate())
                    .build(k),
                k,
            ),
            setting_row(
                "Close cold-launched browser tab",
                Some(
                    "Close temporary browser tabs that Radar cold-launched after AI generation completes or proposal sync finishes",
                ),
                Switch::new(s.ai_settings.close_cold_launched_tab)
                    .key("bridge-close-launched-tab-toggle")
                    .label("Close cold-launched browser tab")
                    .hide_label()
                    .on_toggle(|st: &mut AppState| st.toggle_close_cold_launched_tab())
                    .build(k),
                k,
            ),
            setting_row(
                "Pairing controls",
                Some("Token stored in system keyring (slot radar-bridge-token)"),
                row()
                    .gap(6.0)
                    .center_y()
                    .flex_wrap()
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
            setting_row(
                "Companion extension",
                Some(match (CHROME_WEB_STORE_URL, FIREFOX_ADDONS_URL) {
                    (Some(_), Some(_)) => {
                        "Install with automatic updates, or sideload offline from GitHub Releases"
                    }
                    (None, Some(_)) => {
                        "Install on Firefox Add-ons, or use Release ZIPs for Chrome/offline sideloading"
                    }
                    (Some(_), None) => {
                        "Install on Chrome Web Store, or use Release ZIPs for Firefox/offline sideloading"
                    }
                    (None, None) => {
                        "Store listings pending approval · use Release ZIPs for offline sideloading"
                    }
                }),
                row()
                    .gap(6.0)
                    .center_y()
                    .flex_wrap()
                    .child(
                        Button::new("Chrome Web Store")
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
                    )
                    .child(
                        Button::new("Firefox Add-ons")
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
                    )
                    .child(
                        Button::new("Release ZIPs")
                            .variant(ButtonVariant::Ghost)
                            .control_size(ControlSize::Small)
                            .on_press(|st: &mut AppState| {
                                st.open_url_with_toast(EXTENSION_RELEASES_URL)
                            })
                            .build(k)
                            .key("bridge-install-releases-btn"),
                    ),
                k,
            ),
        ],
    );

    col()
        .w_full()
        .min_w(0.0)
        .gap(12.0)
        .child(section_header("Browser bridge", None, k))
        .child(bridge_card)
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
        "Execution mode",
        Some("Independent provider used when opening Composer or auto-drafting proposals"),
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
            .label("Drafting bridge target")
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
            "Bridge target",
            Some("Browser chat provider used for proposal drafting"),
            target_seg,
            k,
        ));
    } else {
        model_rows.push(setting_row(
            "Gemini model ID",
            Some("Default gemini-helium (independent from Estimates)"),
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

        let params_card = group_card(
            k,
            vec![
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
                            Checkbox::new(s.drafting_temp_enabled)
                                .label("Enabled")
                                .on_toggle(|st: &mut AppState| {
                                    st.drafting_temp_enabled = !st.drafting_temp_enabled;
                                    if st.drafting_temp_enabled
                                        && st.drafting_temp_input.text.trim().is_empty()
                                    {
                                        st.drafting_temp_input = rune::TextEdit::new("0.4");
                                    }
                                    st.save_drafting_model_settings();
                                })
                                .build(k)
                                .key("drafting-temp-enable"),
                        )
                        .child(
                            TextInput::new(&s.drafting_temp_input)
                                .label("Drafting temperature")
                                .placeholder("0.4")
                                .width(Some(62.0))
                                .disabled(!s.drafting_temp_enabled)
                                .on_edit(|st: &mut AppState| &mut st.drafting_temp_input)
                                .on_submit(|st: &mut AppState, _| st.save_drafting_model_settings())
                                .build(k)
                                .key("drafting-temp-input"),
                        ),
                    k,
                ),
                setting_row(
                    "Max output tokens",
                    Some("Default 8192 maxOutputTokens (blank omits field)"),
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
                ),
            ],
        );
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
                "Include style examples",
                Some(
                    "Pre-enable past sent proposal style examples whenever you open a brand-new Composer draft",
                ),
                Switch::new(s.ai_settings.default_include_style_examples)
                    .key("prompts-default-include-examples-toggle")
                    .label("Include style examples by default")
                    .hide_label()
                    .on_toggle(|st: &mut AppState| st.toggle_default_include_style_examples())
                    .build(k),
                k,
            ),
            setting_row(
                "Drafting system prompt",
                Some("System prompt used when generating drafts from scored jobs."),
                policy_sys_select,
                k,
            ),
            setting_row(
                "Past proposal examples",
                Some(
                    "Number of past sent proposals used to match your writing style (1–10; falls back to static templates).",
                ),
                num_row(
                    TextInput::new(&s.pol_style_limit_input)
                        .label("Past proposal examples")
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
                "Max style example characters",
                Some(
                    "Total character budget for injected style examples (500–20000; default 6000).",
                ),
                num_row(
                    TextInput::new(&s.pol_max_example_chars_input)
                        .label("Max style example characters")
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

/// Settings -> Estimates: independent per-feature mode + model configuration (separate Decisions
/// model ID vs fallback chat Gemini model ID or bridge target) plus bid defaults.
pub fn estimates_pane(s: &AppState, k: &Kit, layer: &mut Vec<El>) -> El {
    let pill_k = pill_kit(k, 26.0, 12.0);
    let est_mode = s.ai_settings.estimates.mode;
    let estimate_mode_options = EstimateExecutionMode::ALL
        .into_iter()
        .map(|m| SelectOption::new(m.as_str(), m.display_name()));
    let mode_select = Select::options("estimate-mode-select", estimate_mode_options)
        .label("Estimation mode")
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
        "Execution mode",
        Some("Independent provider used when estimating missing budget and delivery days"),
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
                    .label("Estimate bridge target")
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
                "Bridge target",
                Some("Browser chat provider used for offer estimation"),
                target_seg,
                k,
            ));
        }
        EstimateExecutionMode::GeminiDecisions => {
            model_rows.push(setting_row(
                "Decisions model ID",
                Some("Used for POST /v1beta/decisions (default gemini-decision-2)"),
                row()
                    .gap(6.0)
                    .center_y()
                    .child(
                        TextInput::new(&s.estimate_decisions_model_input)
                            .label("Estimates Decisions model ID")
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
                "Fallback Gemini model ID",
                Some("Used if the Decisions API is unavailable or rate-limited"),
                row()
                    .gap(6.0)
                    .center_y()
                    .child(
                        TextInput::new(&s.estimate_model_input)
                            .label("Estimates fallback Gemini model ID")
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
                "Gemini model ID",
                Some("Default gemini-helium (independent from Drafting)"),
                row()
                    .gap(6.0)
                    .center_y()
                    .child(
                        TextInput::new(&s.estimate_model_input)
                            .label("Estimates Gemini model ID")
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
            "Fallback generation parameters"
        } else {
            "Generation parameters"
        };
        let params_card = group_card(
            k,
            vec![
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
                            Checkbox::new(s.estimate_temp_enabled)
                                .label("Enabled")
                                .on_toggle(|st: &mut AppState| {
                                    st.estimate_temp_enabled = !st.estimate_temp_enabled;
                                    if st.estimate_temp_enabled
                                        && st.estimate_temp_input.text.trim().is_empty()
                                    {
                                        st.estimate_temp_input = rune::TextEdit::new("0.4");
                                    }
                                    st.save_estimate_model_settings();
                                })
                                .build(k)
                                .key("estimate-temp-enable"),
                        )
                        .child(
                            TextInput::new(&s.estimate_temp_input)
                                .label("Estimates temperature")
                                .placeholder("0.4")
                                .width(Some(62.0))
                                .disabled(!s.estimate_temp_enabled)
                                .on_edit(|st: &mut AppState| &mut st.estimate_temp_input)
                                .on_submit(|st: &mut AppState, _| st.save_estimate_model_settings())
                                .build(k)
                                .key("estimate-temp-input"),
                        ),
                    k,
                ),
                setting_row(
                    "Max output tokens",
                    Some("Default 8192 maxOutputTokens (blank omits field)"),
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
                ),
            ],
        );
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

/// Settings -> Applications: proposal auto-sync toggle, interval, and post-prefill delay.
pub fn applications_pane(s: &AppState, k: &Kit) -> El {
    let auto_sync_desc = if !s.ai_settings.bridge_enabled {
        "Paused while the browser bridge is disabled"
    } else {
        "Automatically check submitted bids and quotas in the background"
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
                "Auto-sync interval (min)",
                Some(s.proposal_auto_sync_error.as_deref().unwrap_or(
                    "Periodic check interval while bridge is connected (5–120 minutes)",
                )),
                row()
                    .gap(6.0)
                    .center_y()
                    .child(
                        TextInput::new(&s.proposal_auto_sync_interval_input)
                            .label("Auto-sync interval in minutes")
                            .placeholder("15")
                            .width(Some(64.0))
                            .invalid(auto_sync_invalid)
                            .on_edit(|st: &mut AppState| &mut st.proposal_auto_sync_interval_input)
                            .on_change(|st: &mut AppState, _| st.proposal_auto_sync_error = None)
                            .on_submit(|st: &mut AppState, _| st.save_application_sync_settings())
                            .build(k)
                            .key("proposal-auto-sync-interval-input"),
                    )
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
                "Post-prefill sync delay (sec)",
                Some(
                    "Delay after Prefill before checking for a newly submitted bid (15–600 seconds)",
                ),
                row()
                    .gap(6.0)
                    .center_y()
                    .child(
                        TextInput::new(&s.proposal_post_prefill_delay_input)
                            .label("Post-prefill sync delay in seconds")
                            .placeholder("90")
                            .width(Some(64.0))
                            .invalid(auto_sync_invalid)
                            .on_edit(|st: &mut AppState| &mut st.proposal_post_prefill_delay_input)
                            .on_change(|st: &mut AppState, _| st.proposal_auto_sync_error = None)
                            .on_submit(|st: &mut AppState, _| st.save_application_sync_settings())
                            .build(k)
                            .key("proposal-post-prefill-delay-input"),
                    )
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
        ],
    );

    col()
        .w_full()
        .min_w(0.0)
        .gap(12.0)
        .child(section_header("Proposal auto-sync", None, k))
        .child(auto_sync_card)
        .child(crate::ui::settings_advanced::applications_advanced_section(
            s, k,
        ))
}

/// Settings -> Scoring: optional job scoring refinement, deterministic scoring policy,
/// score bands and weights, screening, workload limits, safety limits, job preferences,
/// quotas, and decision history.
pub fn scoring_pane(s: &AppState, k: &Kit, now_ms: i64, layer: &mut Vec<El>) -> El {
    let mut stack = col().w_full().min_w(0.0).gap(18.0);
    for section in scoring_policy_sections(s, k, now_ms, layer) {
        stack = stack.child(section);
    }
    stack
}

fn scoring_policy_sections(s: &AppState, k: &Kit, now_ms: i64, layer: &mut Vec<El>) -> Vec<El> {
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

    // --- Optional job scoring refinement (#145) ---
    let pill_k = pill_kit(k, 26.0, 12.0);
    let scoring_enabled = s.ai_settings.scoring.enabled;
    let scoring_mode = s.ai_settings.scoring.mode;
    let mut scoring_model_rows = vec![setting_row(
        "Enable model refinement",
        Some(if scoring_enabled {
            "Refines deterministic scores using the provider configured below. Falls back cleanly to deterministic scores on errors."
        } else {
            "Off by default. Job scoring stays strictly deterministic with zero model calls."
        }),
        Switch::new(scoring_enabled)
            .key("scoring-model-enabled-toggle")
            .label("Enable job scoring refinement")
            .hide_label()
            .on_toggle(|st: &mut AppState| st.toggle_scoring_model_enabled())
            .build(k),
        k,
    )];

    if scoring_enabled {
        if scoring_mode.uses_gemini_api() && !s.ai_settings.gemini_privacy_confirmed {
            scoring_model_rows.push(
                setting_row(
                    "Privacy notice",
                    Some("Confirm the Gemini API privacy notice before scoring sends job text."),
                    Button::new("Review notice")
                        .variant(ButtonVariant::Neutral)
                        .control_size(ControlSize::Small)
                        .on_press(|st: &mut AppState| st.open_gemini_privacy_dialog())
                        .build(k)
                        .key("scoring-privacy-review-btn"),
                    k,
                )
                .key("scoring-privacy-warning-row"),
            );
        }

        let scoring_mode_options = EstimateExecutionMode::ALL
            .into_iter()
            .map(|m| SelectOption::new(m.as_str(), m.display_name()));
        let scoring_mode_select =
            Select::options("scoring-model-mode-select", scoring_mode_options)
                .label("Scoring refinement mode")
                .appearance(SelectAppearance::Field)
                .control_size(ControlSize::Regular)
                .width(196.0)
                .current(Some(scoring_mode.as_str()))
                .open_state(&s.scoring_mode_select, |st: &mut AppState| {
                    &mut st.scoring_mode_select
                })
                .on_choose(|st: &mut AppState, id, _: &mut Tx| {
                    if let Ok(mode) = id.parse::<EstimateExecutionMode>() {
                        st.ai_settings.scoring.mode = mode;
                        st.save_scoring_model_settings();
                    }
                })
                .build(k, layer);
        scoring_model_rows.push(setting_row(
            "Refinement mode",
            Some("Independent provider used when refining deterministic job scores"),
            scoring_mode_select,
            k,
        ));

        match scoring_mode {
            EstimateExecutionMode::WebBridge => {
                let target_idx = match s.ai_settings.scoring.bridge_target {
                    BridgeTarget::Claude => 0,
                    BridgeTarget::Chatgpt => 1,
                    BridgeTarget::Gemini => 2,
                };
                let target_seg =
                    SegmentedControl::new(&["Claude", "ChatGPT", "Gemini"], Some(target_idx))
                        .key("scoring-bridge-target-seg")
                        .label("Scoring bridge target")
                        .segment_key(0, "scoring-bridge-claude")
                        .segment_key(1, "scoring-bridge-chatgpt")
                        .segment_key(2, "scoring-bridge-gemini")
                        .fit()
                        .on_pick(|st: &mut AppState, i: usize, _: &mut Tx| {
                            st.ai_settings.scoring.bridge_target = BridgeTarget::ALL[i.min(2)];
                            st.save_scoring_model_settings();
                        })
                        .build(pill_k);
                scoring_model_rows.push(setting_row(
                    "Bridge target",
                    Some("Browser chat provider used for job scoring refinement"),
                    target_seg,
                    k,
                ));
            }
            EstimateExecutionMode::GeminiDecisions => {
                scoring_model_rows.push(setting_row(
                    "Decisions model ID",
                    Some("Used for POST /v1beta/decisions (default gemini-decision-2)"),
                    row()
                        .gap(6.0)
                        .center_y()
                        .child(
                            TextInput::new(&s.scoring_decisions_model_input)
                                .label("Scoring Decisions model ID")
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
                scoring_model_rows.push(setting_row(
                    "Fallback Gemini model ID",
                    Some("Used if the Decisions API is unavailable or rate-limited"),
                    row()
                        .gap(6.0)
                        .center_y()
                        .child(
                            TextInput::new(&s.scoring_model_input)
                                .label("Scoring fallback Gemini model ID")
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
                scoring_model_rows.push(setting_row(
                    "Gemini model ID",
                    Some("Default gemini-helium (independent from Drafting and Estimates)"),
                    row()
                        .gap(6.0)
                        .center_y()
                        .child(
                            TextInput::new(&s.scoring_model_input)
                                .label("Scoring Gemini model ID")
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

    let scoring_model_params_section =
        (scoring_enabled && scoring_mode.uses_gemini_api()).then(|| {
            let scoring_thinking_options = ThinkingLevel::ALL
                .into_iter()
                .map(|lvl| SelectOption::new(lvl.as_str(), lvl.display_name()));
            let scoring_thinking_select =
                Select::options("scoring-model-thinking-select", scoring_thinking_options)
                    .label("Scoring refinement thinking level")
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
            let params_title = if scoring_mode == EstimateExecutionMode::GeminiDecisions {
                "Fallback generation parameters"
            } else {
                "Generation parameters"
            };
            let params_card = group_card(
                k,
                vec![
                    setting_row(
                        "Thinking level",
                        Some("Sent via generationConfig.thinkingConfig.thinkingLevel"),
                        scoring_thinking_select,
                        k,
                    ),
                    setting_row(
                        "Custom temperature",
                        Some("Omitted by default. Enable only when you need explicit control"),
                        row()
                            .gap(8.0)
                            .center_y()
                            .child(
                                Checkbox::new(s.scoring_temp_enabled)
                                    .label("Enabled")
                                    .on_toggle(|st: &mut AppState| {
                                        st.scoring_temp_enabled = !st.scoring_temp_enabled;
                                        if st.scoring_temp_enabled
                                            && st.scoring_temp_input.text.trim().is_empty()
                                        {
                                            st.scoring_temp_input = rune::TextEdit::new("0.4");
                                        }
                                        st.save_scoring_model_settings();
                                    })
                                    .build(k)
                                    .key("scoring-temp-enable"),
                            )
                            .child(
                                TextInput::new(&s.scoring_temp_input)
                                    .label("Scoring temperature")
                                    .placeholder("0.4")
                                    .width(Some(62.0))
                                    .disabled(!s.scoring_temp_enabled)
                                    .on_edit(|st: &mut AppState| &mut st.scoring_temp_input)
                                    .on_submit(|st: &mut AppState, _| {
                                        st.save_scoring_model_settings()
                                    })
                                    .build(k)
                                    .key("scoring-model-temp-input"),
                            ),
                        k,
                    ),
                    setting_row(
                        "Max output tokens",
                        Some("Default 8192 maxOutputTokens (blank omits field)"),
                        row()
                            .gap(6.0)
                            .center_y()
                            .child(
                                TextInput::new(&s.scoring_max_tokens_input)
                                    .label("Scoring max output tokens")
                                    .placeholder("8192")
                                    .width(Some(88.0))
                                    .on_edit(|st: &mut AppState| &mut st.scoring_max_tokens_input)
                                    .on_submit(|st: &mut AppState, _| {
                                        st.save_scoring_model_settings()
                                    })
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
                    ),
                ],
            );
            col()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .pt(4.0)
                .child(section_header(params_title, None, k))
                .child(params_card)
                .key("scoring-gemini-params-card")
        });
    let scoring_model_card = group_card(k, scoring_model_rows);

    // --- Scoring policy ---
    let pause_desc = if s.apply_policy.global_paused {
        s.apply_policy
            .pause_reason
            .as_deref()
            .unwrap_or("Paused — scoring, draft regeneration, and prefill handoff are stopped.")
    } else {
        "Stops job scoring, draft regeneration, and automatic prefill handoff. Manual form submission is always required."
    };

    let policy_card = group_card(
        k,
        vec![
            setting_row(
                "Pause automatic scoring",
                Some(pause_desc),
                Switch::new(s.apply_policy.global_paused)
                    .key("scoring-global-pause-toggle")
                    .label("Pause automatic scoring")
                    .hide_label()
                    .on_toggle(|st: &mut AppState| st.toggle_scoring_global_pause())
                    .build(k),
                k,
            ),
            setting_row(
                "Minimum score to apply",
                Some("Jobs scoring at or above this (default 80) are recommended as Apply."),
                num_row(
                    TextInput::new(&s.pol_min_score_input)
                        .label("Minimum score to apply")
                        .placeholder("80")
                        .width(Some(88.0))
                        .on_edit(|st: &mut AppState| &mut st.pol_min_score_input)
                        .on_change(|st: &mut AppState, _| st.save_scoring_policy_instant(false))
                        .on_submit(|st: &mut AppState, _| st.save_scoring_policy_instant(true))
                        .build(k)
                        .key("pol-min-score-input"),
                    "/ 100",
                ),
                k,
            ),
            setting_row(
                "Minimum score to draft",
                Some(
                    "Jobs between this (default 65) and the apply score are marked Review and get a draft. Lower scores are skipped.",
                ),
                num_row(
                    TextInput::new(&s.pol_draft_threshold_input)
                        .label("Minimum score to draft")
                        .placeholder("65")
                        .width(Some(88.0))
                        .on_edit(|st: &mut AppState| &mut st.pol_draft_threshold_input)
                        .on_change(|st: &mut AppState, _| st.save_scoring_policy_instant(false))
                        .on_submit(|st: &mut AppState, _| st.save_scoring_policy_instant(true))
                        .build(k)
                        .key("pol-draft-threshold-input"),
                    "/ 100",
                ),
                k,
            ),
            setting_row(
                "Quota staleness threshold",
                Some(
                    "Hours before synced bid quotas count as out of date (0 disables staleness checks; default 24).",
                ),
                num_row(
                    TextInput::new(&s.pol_quota_stale_hours_input)
                        .label("Quota staleness threshold")
                        .placeholder("24")
                        .width(Some(88.0))
                        .on_edit(|st: &mut AppState| &mut st.pol_quota_stale_hours_input)
                        .on_change(|st: &mut AppState, _| st.save_scoring_policy_instant(false))
                        .on_submit(|st: &mut AppState, _| st.save_scoring_policy_instant(true))
                        .build(k)
                        .key("pol-quota-stale-hours-input"),
                    "hours",
                ),
                k,
            ),
        ],
    );

    // --- Score bands (High / Mid / Low) & sub-score weights (#92) ---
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
    let (wt_pct, wf_pct, wb_pct) = s.apply_policy.score_weights().normalized_percentages();
    let weights_preview = format!(
        "Effective normalized weights: Client {wt_pct}% · Fit {wf_pct}% · Budget {wb_pct}%"
    );

    let bands_and_weights_card = group_card(
        k,
        vec![
            setting_row(
                "High band minimum",
                Some(
                    "Offline and refined scores at or above this value are classified High (default 80).",
                ),
                num_row(
                    TextInput::new(&s.pol_high_threshold_input)
                        .label("High band minimum")
                        .placeholder("80")
                        .width(Some(88.0))
                        .on_edit(|st: &mut AppState| &mut st.pol_high_threshold_input)
                        .on_change(|st: &mut AppState, _| st.save_scoring_policy_instant(false))
                        .on_submit(|st: &mut AppState, _| st.save_scoring_policy_instant(true))
                        .build(k)
                        .key("pol-high-threshold-input"),
                    "/ 100",
                ),
                k,
            ),
            setting_row(
                "Mid band minimum",
                Some("Scores from this up to High are classified Mid (default 65)."),
                num_row(
                    TextInput::new(&s.pol_mid_threshold_input)
                        .label("Mid band minimum")
                        .placeholder("65")
                        .width(Some(88.0))
                        .on_edit(|st: &mut AppState| &mut st.pol_mid_threshold_input)
                        .on_change(|st: &mut AppState, _| st.on_mid_threshold_input_changed(false))
                        .on_submit(|st: &mut AppState, _| st.on_mid_threshold_input_changed(true))
                        .build(k)
                        .key("pol-mid-threshold-input"),
                    "/ 100",
                ),
                k,
            ),
            setting_row(
                "Low band maximum",
                Some("Scores at or below this value are classified Low (stays synced to Mid − 1)."),
                num_row(
                    TextInput::new(&s.pol_low_threshold_input)
                        .label("Low band maximum")
                        .placeholder("64")
                        .width(Some(88.0))
                        .on_edit(|st: &mut AppState| &mut st.pol_low_threshold_input)
                        .on_change(|st: &mut AppState, _| st.on_low_threshold_input_changed(false))
                        .on_submit(|st: &mut AppState, _| st.on_low_threshold_input_changed(true))
                        .build(k)
                        .key("pol-low-threshold-input"),
                    "/ 100",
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
            setting_row(
                "Client trust weight",
                Some(
                    "Relative weight for client hiring rate, age, activity, and rating (default 35).",
                ),
                num_row(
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
                ),
                k,
            ),
            setting_row(
                "Fit weight",
                Some(
                    "Relative weight for skill overlap, language, timeline, and scope fit (default 40).",
                ),
                num_row(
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
                ),
                k,
            ),
            setting_row(
                "Budget weight",
                Some(
                    "Relative weight for budget range fit, daily rate, and average offer alignment (default 25).",
                ),
                num_row(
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
                ),
                k,
            ),
            setting_row(
                "Weight normalization",
                Some(&weights_preview),
                rune::el().size(0.0, 0.0),
                k,
            )
            .key("pol-weights-preview"),
        ],
    );

    // --- Client screening ---
    let screening_card = group_card(
        k,
        vec![
            setting_row(
                "Minimum hiring rate",
                Some(
                    "Skip clients who hire fewer than this percentage of their posted projects (default 40%).",
                ),
                num_row(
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
                ),
                k,
            ),
            setting_row(
                "Minimum account age",
                Some("Skip clients whose account is newer than this many days (default 30)."),
                num_row(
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
                ),
                k,
            ),
            setting_row(
                "Allow new clients",
                Some("Include brand-new clients whose hiring rate is not calculated yet."),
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
                "Allow missing client stats",
                Some("Include jobs on platforms that do not show client hiring history."),
                Switch::new(s.pol_allow_missing_client)
                    .key("pol-allow-missing-client-toggle")
                    .label("Allow missing client stats")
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
                Some("Include jobs that do not list a USD budget range."),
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

    // --- Client workload limits ---
    let workload_card = group_card(
        k,
        vec![
            setting_row(
                "Max open projects",
                Some(
                    "Skip clients who already have more than this many open projects. Leave blank for no limit.",
                ),
                num_row(
                    TextInput::new(&s.pol_max_open_input)
                        .label("Max open projects")
                        .placeholder("No limit")
                        .width(Some(88.0))
                        .on_edit(|st: &mut AppState| &mut st.pol_max_open_input)
                        .on_change(|st: &mut AppState, _| st.save_scoring_policy_instant(false))
                        .on_submit(|st: &mut AppState, _| st.save_scoring_policy_instant(true))
                        .build(k)
                        .key("pol-max-open-input"),
                    "projects",
                ),
                k,
            ),
            setting_row(
                "Max in-progress projects",
                Some(
                    "Skip clients with more than this many projects underway. Leave blank for no limit.",
                ),
                num_row(
                    TextInput::new(&s.pol_max_in_progress_input)
                        .label("Max in-progress projects")
                        .placeholder("No limit")
                        .width(Some(88.0))
                        .on_edit(|st: &mut AppState| &mut st.pol_max_in_progress_input)
                        .on_change(|st: &mut AppState, _| st.save_scoring_policy_instant(false))
                        .on_submit(|st: &mut AppState, _| st.save_scoring_policy_instant(true))
                        .build(k)
                        .key("pol-max-in-progress-input"),
                    "projects",
                ),
                k,
            ),
            setting_row(
                "Max ongoing conversations",
                Some(
                    "Skip clients talking to more than this many freelancers right now. Leave blank for no limit.",
                ),
                num_row(
                    TextInput::new(&s.pol_max_comms_input)
                        .label("Max ongoing conversations")
                        .placeholder("No limit")
                        .width(Some(88.0))
                        .on_edit(|st: &mut AppState| &mut st.pol_max_comms_input)
                        .on_change(|st: &mut AppState, _| st.save_scoring_policy_instant(false))
                        .on_submit(|st: &mut AppState, _| st.save_scoring_policy_instant(true))
                        .build(k)
                        .key("pol-max-comms-input"),
                    "chats",
                ),
                k,
            ),
            setting_row(
                "Max existing offers",
                Some(
                    "Skip jobs that already have more than this many bids. Leave blank for no limit.",
                ),
                num_row(
                    TextInput::new(&s.pol_max_offers_input)
                        .label("Max existing offers")
                        .placeholder("No limit")
                        .width(Some(88.0))
                        .on_edit(|st: &mut AppState| &mut st.pol_max_offers_input)
                        .on_change(|st: &mut AppState, _| st.save_scoring_policy_instant(false))
                        .on_submit(|st: &mut AppState, _| st.save_scoring_policy_instant(true))
                        .build(k)
                        .key("pol-max-offers-input"),
                    "offers",
                ),
                k,
            ),
        ],
    );

    // --- Safety limits ---
    let safety_card = group_card(
        k,
        vec![
            setting_row(
                "Enforce account guardrails",
                Some(
                    "Block scoring when bid balance hits your floor (Mostaql & Kafiil) or active projects hit your cap.",
                ),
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
                "Daily action limit",
                Some(
                    "Maximum automated scoring or prefill actions per platform each day. Resets at midnight Cairo time (0 = no limit).",
                ),
                num_row(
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
                ),
                k,
            ),
            setting_row(
                "Cooldown between actions",
                Some(
                    "Minimum wait between actions on the same platform (default 180 seconds; 0 = no wait).",
                ),
                num_row(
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
                ),
                k,
            ),
            setting_row(
                "Minimum bids remaining",
                Some(
                    "Stops actions when your available Mostaql bids drop to or below this reserve (default 5).",
                ),
                num_row(
                    TextInput::new(&s.pol_credit_floor_input)
                        .label("Minimum bids remaining")
                        .placeholder("5")
                        .width(Some(88.0))
                        .on_edit(|st: &mut AppState| &mut st.pol_credit_floor_input)
                        .on_change(|st: &mut AppState, _| st.save_scoring_policy_instant(false))
                        .on_submit(|st: &mut AppState, _| st.save_scoring_policy_instant(true))
                        .build(k)
                        .key("pol-credit-floor-input"),
                    "bids",
                ),
                k,
            ),
            setting_row(
                "Maximum active projects",
                Some("Stops actions when you already have this many active projects (default 3)."),
                num_row(
                    TextInput::new(&s.pol_active_limit_input)
                        .label("Maximum active projects")
                        .placeholder("3")
                        .width(Some(88.0))
                        .on_edit(|st: &mut AppState| &mut st.pol_active_limit_input)
                        .on_change(|st: &mut AppState, _| st.save_scoring_policy_instant(false))
                        .on_submit(|st: &mut AppState, _| st.save_scoring_policy_instant(true))
                        .build(k)
                        .key("pol-active-limit-input"),
                    "active",
                ),
                k,
            ),
        ],
    );

    // --- Job preferences (`freelancer_profile` — global screening fields only, zero bio) ---
    let profile_card = group_card(
        k,
        vec![
            setting_row(
                "Available for new projects",
                Some(
                    "Turn off to skip all jobs during screening. Writing personas stay in Settings → Drafting.",
                ),
                Switch::new(s.fp_available)
                    .key("fp-available-toggle")
                    .label("Available for new projects")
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
                Some("Lowest USD project budget to consider (Mostaql enforces a $25 floor)."),
                num_row(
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
                ),
                k,
            ),
            setting_row(
                "Maximum budget",
                Some("Highest USD project budget to consider. Leave blank for no limit."),
                num_row(
                    TextInput::new(&s.fp_max_budget_input)
                        .label("Maximum budget USD")
                        .placeholder("No limit")
                        .width(Some(88.0))
                        .on_edit(|st: &mut AppState| &mut st.fp_max_budget_input)
                        .on_change(|st: &mut AppState, _| st.save_scoring_policy_instant(false))
                        .on_submit(|st: &mut AppState, _| st.save_scoring_policy_instant(true))
                        .build(k)
                        .key("fp-max-budget-input"),
                    "USD",
                ),
                k,
            ),
            setting_row(
                "Minimum delivery days",
                Some("Shortest project duration to consider. Leave blank for no limit."),
                num_row(
                    TextInput::new(&s.fp_min_days_input)
                        .label("Minimum delivery days")
                        .placeholder("1")
                        .width(Some(88.0))
                        .on_edit(|st: &mut AppState| &mut st.fp_min_days_input)
                        .on_change(|st: &mut AppState, _| st.save_scoring_policy_instant(false))
                        .on_submit(|st: &mut AppState, _| st.save_scoring_policy_instant(true))
                        .build(k)
                        .key("fp-min-days-input"),
                    "days",
                ),
                k,
            ),
            setting_row(
                "Maximum delivery days",
                Some("Longest project duration to consider. Leave blank for no limit."),
                num_row(
                    TextInput::new(&s.fp_max_days_input)
                        .label("Maximum delivery days")
                        .placeholder("90")
                        .width(Some(88.0))
                        .on_edit(|st: &mut AppState| &mut st.fp_max_days_input)
                        .on_change(|st: &mut AppState, _| st.save_scoring_policy_instant(false))
                        .on_submit(|st: &mut AppState, _| st.save_scoring_policy_instant(true))
                        .build(k)
                        .key("fp-max-days-input"),
                    "days",
                ),
                k,
            ),
            setting_row(
                "Target skills",
                Some("Comma-separated skills used when scoring job fit."),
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
                Some("Comma-separated language codes, such as ar, en."),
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
                Some("Comma-separated words; matching jobs are skipped right away."),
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
            setting_row(
                "Khamsat categories",
                Some("Optional allowlist for Khamsat requests. Leave blank to allow all."),
                TextInput::new(&s.fp_khamsat_cats_input)
                    .label("Khamsat categories")
                    .placeholder("برمجة وتطوير")
                    .width(Some(240.0))
                    .on_edit(|st: &mut AppState| &mut st.fp_khamsat_cats_input)
                    .on_change(|st: &mut AppState, _| st.save_scoring_policy_instant(false))
                    .on_submit(|st: &mut AppState, _| st.save_scoring_policy_instant(true))
                    .build(k)
                    .key("fp-khamsat-cats-input"),
                k,
            ),
        ],
    );

    // --- Platform bid quotas & active project readouts (reusing #13 `proposal_sync_state` + `proposals`) ---
    let now_utc = DateTime::from_timestamp_millis(now_ms).unwrap_or_else(Utc::now);
    let (used_30d, _) = rolling_30d_bid_usage(&s.sent_applications, Platform::Mostaql, now_utc);
    let is_stale_for = |st: Option<&radar_core::ProposalSyncState>| {
        if s.apply_policy.quota_stale_hours == 0 {
            return false;
        }
        match st.and_then(|st| st.quota_fetched_at.or(st.last_synced_at)) {
            None => true,
            Some(ts) => (now_utc - ts).num_hours() > i64::from(s.apply_policy.quota_stale_hours),
        }
    };
    let mostaql_sync = s.proposal_sync_states.get(&Platform::Mostaql);
    let quota_is_stale = is_stale_for(mostaql_sync);
    let quota_readout = match (
        mostaql_sync.and_then(|st| st.available_bids),
        mostaql_sync.and_then(|st| st.active_projects_count),
    ) {
        (Some(avail), Some(active)) => {
            format!(
                "Available bids: {avail} · Active projects: {active} · Used in last 30 days: {used_30d}"
            )
        }
        (Some(avail), None) => {
            format!(
                "Available bids: {avail} · Active projects: not set · Used in last 30 days: {used_30d}"
            )
        }
        _ => format!(
            "Quota not synced yet (actions paused until known) · Used in last 30 days: {used_30d}"
        ),
    };

    let kafiil_sync = s.proposal_sync_states.get(&Platform::Kafiil);
    let kafiil_has_quota = kafiil_sync.is_some_and(|st| {
        st.available_bids.is_some()
            || st.max_bids_limit.is_some()
            || st.total_bids_count.is_some()
            || st.waiting_bids_count.is_some()
            || st.active_projects_count.is_some()
    });
    let kafiil_is_stale =
        s.apply_policy.quota_stale_hours > 0 && (!kafiil_has_quota || is_stale_for(kafiil_sync));
    let kafiil_readout = if let Some(st) = kafiil_sync.filter(|_| kafiil_has_quota) {
        let mut parts = Vec::new();
        match (st.available_bids, st.max_bids_limit) {
            (Some(avail), Some(cap)) => parts.push(format!("Remaining: {avail} / {cap}")),
            (Some(avail), None) => parts.push(format!("Remaining: {avail}")),
            (None, Some(cap)) => parts.push(format!("Max cap: {cap}")),
            (None, None) => {}
        }
        if let Some(total) = st.total_bids_count {
            parts.push(format!("Total: {total}"));
        }
        if let Some(waiting) = st.waiting_bids_count {
            parts.push(format!("Waiting: {waiting}"));
        }
        if let Some(accepted) = st.active_projects_count {
            parts.push(format!("Accepted: {accepted}"));
        }
        parts.join(" · ")
    } else {
        "Not synced yet".to_string()
    };

    let nafezly_sync = s.proposal_sync_states.get(&Platform::Nafezly);
    let nafezly_underway = nafezly_sync.and_then(|st| st.active_projects_count);
    let nafezly_is_stale = s.apply_policy.quota_stale_hours > 0
        && (nafezly_underway.is_none() || is_stale_for(nafezly_sync));
    let nafezly_readout = match nafezly_underway {
        Some(n) => format!("Active underway: {n}"),
        None => "Not synced yet".to_string(),
    };

    let quota_card = group_card(
        k,
        vec![
            setting_row(
                "Mostaql quota",
                Some(&quota_readout),
                Badge::new(if quota_is_stale {
                    "Out of date"
                } else {
                    "Up to date"
                })
                .variant(if quota_is_stale {
                    BadgeVariant::Warning
                } else {
                    BadgeVariant::Success
                })
                .build(k)
                .key("quota-staleness-badge"),
                k,
            ),
            setting_row(
                "Available bids",
                Some("Manually override your saved Mostaql available bid count."),
                num_row(
                    TextInput::new(&s.quota_available_bids_input)
                        .label("Available bids")
                        .placeholder("Not set")
                        .width(Some(88.0))
                        .on_edit(|st: &mut AppState| &mut st.quota_available_bids_input)
                        .build(k)
                        .key("quota-available-bids-input"),
                    "bids",
                ),
                k,
            ),
            setting_row(
                "Active projects",
                Some("Manually override your saved Mostaql active project count."),
                num_row(
                    TextInput::new(&s.quota_active_projects_input)
                        .label("Active projects")
                        .placeholder("Not set")
                        .width(Some(88.0))
                        .on_edit(|st: &mut AppState| &mut st.quota_active_projects_input)
                        .build(k)
                        .key("quota-active-projects-input"),
                    "active",
                ),
                k,
            ),
            setting_row(
                "Kafiil quota",
                Some(&kafiil_readout),
                Badge::new(if kafiil_is_stale {
                    "Out of date"
                } else {
                    "Up to date"
                })
                .variant(if kafiil_is_stale {
                    BadgeVariant::Warning
                } else {
                    BadgeVariant::Success
                })
                .build(k)
                .key("kafiil-quota-badge"),
                k,
            )
            .key("settings-kafiil-quota-row"),
            setting_row(
                "Nafezly activity",
                Some(&nafezly_readout),
                Badge::new(if nafezly_is_stale {
                    "Out of date"
                } else {
                    "Up to date"
                })
                .variant(if nafezly_is_stale {
                    BadgeVariant::Warning
                } else {
                    BadgeVariant::Success
                })
                .build(k)
                .key("nafezly-quota-badge"),
                k,
            )
            .key("settings-nafezly-quota-row"),
        ],
    );

    // --- Recent decision history ---
    let audit_section = if s.apply_audit_log.is_empty() {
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
            .take(15)
            .map(|entry| {
                let title = format!("{} · {}", entry.job_key, entry.stage_reached);
                let mut desc_parts = vec![entry.action_taken.clone()];
                if let Some(sc) = entry.score {
                    desc_parts.push(format!("score {sc}"));
                }
                if let Some(code) = &entry.error_code {
                    desc_parts.push(format!("error: {code}"));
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
    };

    let mut scoring_model_section = col()
        .key("settings-scoring-model-section")
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .child(section_header(
            "Job scoring refinement",
            Some(
                Badge::new(if scoring_enabled {
                    "Active"
                } else {
                    "Deterministic only"
                })
                .variant(if scoring_enabled {
                    BadgeVariant::Success
                } else {
                    BadgeVariant::Subtle
                })
                .build(k)
                .key("scoring-model-status-badge"),
            ),
            k,
        ))
        .child(scoring_model_card);
    if let Some(params_sec) = scoring_model_params_section {
        scoring_model_section = scoring_model_section.child(params_sec);
    }

    vec![
        scoring_model_section,
        col()
            .key("settings-scoring-policy-section")
            .w_full()
            .gap(8.0)
            .child(section_header(
                "Scoring policy",
                Some(
                    text("Saves automatically")
                        .font(k.ty.small)
                        .color(k.c.text_faint),
                ),
                k,
            ))
            .child(policy_card),
        col()
            .key("settings-score-bands-section")
            .w_full()
            .gap(8.0)
            .child(section_header("Score bands and weights", None, k))
            .child(bands_and_weights_card),
        col()
            .key("settings-client-screening-section")
            .w_full()
            .gap(8.0)
            .child(section_header("Client screening", None, k))
            .child(screening_card),
        col()
            .key("settings-client-workload-section")
            .w_full()
            .gap(8.0)
            .child(section_header("Client workload limits", None, k))
            .child(workload_card),
        col()
            .key("settings-safety-limits-section")
            .w_full()
            .gap(8.0)
            .child(section_header("Safety limits", None, k))
            .child(safety_card),
        col()
            .key("settings-freelancer-profile-section")
            .w_full()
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
        col()
            .key("settings-quota-readout-section")
            .w_full()
            .gap(8.0)
            .child(section_header(
                "Platform quotas and activity",
                Some(
                    Button::new("Update")
                        .variant(ButtonVariant::Neutral)
                        .control_size(ControlSize::Small)
                        .on_press(|st: &mut AppState| st.save_manual_quota_override())
                        .build(k)
                        .key("quota-manual-save-btn"),
                ),
                k,
            ))
            .child(quota_card),
        col()
            .w_full()
            .gap(8.0)
            .child(section_header("Decision history", None, k))
            .child(audit_section),
    ]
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
/// and clickable placeholder chips split into Active (10) and Client & detail (10) groups (#21).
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
                    text("Client & detail fields (10)")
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

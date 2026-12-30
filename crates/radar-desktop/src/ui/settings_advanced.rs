use crate::ui::settings::{group_card, section_header, setting_row};
use crate::ui::state::{AppState, StorageAsyncEvent};
use radar_core::{
    MAX_BRIDGE_PROMPT_MAX_CHARS, MAX_COVERAGE_GAP_MIN_LISTINGS, MAX_COVERAGE_GAP_OUTAGE_MINS,
    MAX_DISCOVERY_POLL_MAX_SECS, MAX_DISCOVERY_POLL_MIN_SECS, MAX_GEMINI_HTTP_TIMEOUT_SECS,
    MAX_NOTE_AUTOSAVE_DEBOUNCE_MS, MAX_PROPOSAL_LINTER_MIN_CHARS, MAX_PROPOSAL_SYNC_CAP,
    MAX_SEARCH_RESULT_LIMIT, MAX_TOAST_DURATION_SECS, MAX_TRACKED_ACTIVE_POLL_MAX_MINS,
    MAX_TRACKED_ACTIVE_POLL_MIN_MINS, MAX_TRACKED_CAP, MAX_TRACKED_INACTIVITY_DAYS,
    MAX_TRACKED_MANUAL_CHECK_COOLDOWN_SECS, MAX_TRACKED_MAX_AGE_DAYS,
    MAX_TRACKED_SLOW_POLL_MAX_MINS, MAX_TRACKED_SLOW_POLL_MIN_MINS, MIN_BRIDGE_PROMPT_MAX_CHARS,
    MIN_COVERAGE_GAP_MIN_LISTINGS, MIN_COVERAGE_GAP_OUTAGE_MINS, MIN_DISCOVERY_POLL_SECS,
    MIN_GEMINI_HTTP_TIMEOUT_SECS, MIN_NOTE_AUTOSAVE_DEBOUNCE_MS, MIN_PROPOSAL_LINTER_MIN_CHARS,
    MIN_PROPOSAL_SYNC_CAP, MIN_SEARCH_RESULT_LIMIT, MIN_TOAST_DURATION_SECS,
    MIN_TRACKED_ACTIVE_POLL_MINS, MIN_TRACKED_CAP, MIN_TRACKED_INACTIVITY_DAYS,
    MIN_TRACKED_MANUAL_CHECK_COOLDOWN_SECS, MIN_TRACKED_MAX_AGE_DAYS, MIN_TRACKED_SLOW_POLL_MINS,
    MonitoringMode, Platform, ServerTuning, TuningSettings,
};
use rune::{Cursor, El, TextEdit, col, icon, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, TextInput};
use rune_theme_opencode::icons as ic;
use std::sync::Arc;

/// Editable draft inputs and per-group error banners for Settings tuning sections (#96).
pub struct TuningInputs {
    // Server
    pub discovery_poll_min_secs: TextEdit,
    pub discovery_poll_max_secs: TextEdit,
    pub coverage_gap_outage_mins: TextEdit,
    pub coverage_gap_min_listings: TextEdit,
    pub server_error: Option<String>,
    // Tracked (moved from Sources -> Advanced)
    pub tracked_warning_cap: TextEdit,
    pub tracked_active_cap: TextEdit,
    pub tracked_active_poll_min_mins: TextEdit,
    pub tracked_active_poll_max_mins: TextEdit,
    pub tracked_slow_poll_min_mins: TextEdit,
    pub tracked_slow_poll_max_mins: TextEdit,
    pub tracked_inactivity_days: TextEdit,
    pub tracked_max_age_days: TextEdit,
    pub tracked_manual_check_cooldown_secs: TextEdit,
    pub tracked_error: Option<String>,
    // Providers
    pub gemini_http_timeout_secs: TextEdit,
    pub providers_error: Option<String>,
    // Bridge
    pub bridge_prompt_max_chars: TextEdit,
    pub bridge_error: Option<String>,
    // Platforms (moved from Applications -> Advanced)
    pub mostaql_bids_max_pages: TextEdit,
    pub nafezly_offers_max_pages: TextEdit,
    pub kafiil_bids_max_pages: TextEdit,
    pub khamsat_max_candidate_requests: TextEdit,
    pub platform_sync_error: Option<String>,
    // Drafting
    pub proposal_linter_min_chars: TextEdit,
    pub drafting_error: Option<String>,
    // General (moved from Appearance -> Advanced)
    pub note_autosave_debounce_ms: TextEdit,
    pub general_error: Option<String>,
    // Appearance
    pub toast_duration_secs: TextEdit,
    pub appearance_error: Option<String>,
    // Inbox (moved from Appearance -> Advanced)
    pub search_result_limit: TextEdit,
    pub inbox_error: Option<String>,
}

impl Default for TuningInputs {
    fn default() -> Self {
        Self::from_tuning(&TuningSettings::default())
    }
}

fn fmt_toast(secs: f64) -> String {
    if (secs - secs.round()).abs() < 0.001 {
        format!("{secs:.1}")
    } else {
        format!("{secs:.2}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string()
    }
}

impl TuningInputs {
    pub fn from_tuning(t: &TuningSettings) -> Self {
        let c = t.clamped();
        Self {
            discovery_poll_min_secs: TextEdit::new(c.server.discovery_poll_min_secs.to_string()),
            discovery_poll_max_secs: TextEdit::new(c.server.discovery_poll_max_secs.to_string()),
            coverage_gap_outage_mins: TextEdit::new(c.server.coverage_gap_outage_mins.to_string()),
            coverage_gap_min_listings: TextEdit::new(
                c.server.coverage_gap_min_listings.to_string(),
            ),
            server_error: None,
            tracked_warning_cap: TextEdit::new(c.server.tracked_warning_cap.to_string()),
            tracked_active_cap: TextEdit::new(c.server.tracked_active_cap.to_string()),
            tracked_active_poll_min_mins: TextEdit::new(
                c.server.tracked_active_poll_min_mins.to_string(),
            ),
            tracked_active_poll_max_mins: TextEdit::new(
                c.server.tracked_active_poll_max_mins.to_string(),
            ),
            tracked_slow_poll_min_mins: TextEdit::new(
                c.server.tracked_slow_poll_min_mins.to_string(),
            ),
            tracked_slow_poll_max_mins: TextEdit::new(
                c.server.tracked_slow_poll_max_mins.to_string(),
            ),
            tracked_inactivity_days: TextEdit::new(c.server.tracked_inactivity_days.to_string()),
            tracked_max_age_days: TextEdit::new(c.server.tracked_max_age_days.to_string()),
            tracked_manual_check_cooldown_secs: TextEdit::new(
                c.server.tracked_manual_check_cooldown_secs.to_string(),
            ),
            tracked_error: None,
            gemini_http_timeout_secs: TextEdit::new(c.gemini_http_timeout_secs.to_string()),
            providers_error: None,
            bridge_prompt_max_chars: TextEdit::new(c.bridge_prompt_max_chars.to_string()),
            bridge_error: None,
            mostaql_bids_max_pages: TextEdit::new(c.mostaql_bids_max_pages.to_string()),
            nafezly_offers_max_pages: TextEdit::new(c.nafezly_offers_max_pages.to_string()),
            kafiil_bids_max_pages: TextEdit::new(c.kafiil_bids_max_pages.to_string()),
            khamsat_max_candidate_requests: TextEdit::new(
                c.khamsat_max_candidate_requests.to_string(),
            ),
            platform_sync_error: None,
            proposal_linter_min_chars: TextEdit::new(c.proposal_linter_min_chars.to_string()),
            drafting_error: None,
            note_autosave_debounce_ms: TextEdit::new(c.note_autosave_debounce_ms.to_string()),
            general_error: None,
            toast_duration_secs: TextEdit::new(fmt_toast(c.toast_duration_secs)),
            appearance_error: None,
            search_result_limit: TextEdit::new(c.search_result_limit.to_string()),
            inbox_error: None,
        }
    }

    pub fn sync_server_discovery(&mut self, s: &ServerTuning) {
        let c = s.clamped();
        self.discovery_poll_min_secs = TextEdit::new(c.discovery_poll_min_secs.to_string());
        self.discovery_poll_max_secs = TextEdit::new(c.discovery_poll_max_secs.to_string());
        self.coverage_gap_outage_mins = TextEdit::new(c.coverage_gap_outage_mins.to_string());
        self.coverage_gap_min_listings = TextEdit::new(c.coverage_gap_min_listings.to_string());
        self.server_error = None;
    }

    pub fn sync_server_tracking(&mut self, s: &ServerTuning) {
        let c = s.clamped();
        self.tracked_warning_cap = TextEdit::new(c.tracked_warning_cap.to_string());
        self.tracked_active_cap = TextEdit::new(c.tracked_active_cap.to_string());
        self.tracked_active_poll_min_mins =
            TextEdit::new(c.tracked_active_poll_min_mins.to_string());
        self.tracked_active_poll_max_mins =
            TextEdit::new(c.tracked_active_poll_max_mins.to_string());
        self.tracked_slow_poll_min_mins = TextEdit::new(c.tracked_slow_poll_min_mins.to_string());
        self.tracked_slow_poll_max_mins = TextEdit::new(c.tracked_slow_poll_max_mins.to_string());
        self.tracked_inactivity_days = TextEdit::new(c.tracked_inactivity_days.to_string());
        self.tracked_max_age_days = TextEdit::new(c.tracked_max_age_days.to_string());
        self.tracked_manual_check_cooldown_secs =
            TextEdit::new(c.tracked_manual_check_cooldown_secs.to_string());
        self.tracked_error = None;
    }

    pub fn sync_providers(&mut self, t: &TuningSettings) {
        self.gemini_http_timeout_secs =
            TextEdit::new(t.clamped().gemini_http_timeout_secs.to_string());
        self.providers_error = None;
    }

    pub fn sync_bridge(&mut self, t: &TuningSettings) {
        self.bridge_prompt_max_chars =
            TextEdit::new(t.clamped().bridge_prompt_max_chars.to_string());
        self.bridge_error = None;
    }

    pub fn sync_platform_sync(&mut self, t: &TuningSettings) {
        let c = t.clamped();
        self.mostaql_bids_max_pages = TextEdit::new(c.mostaql_bids_max_pages.to_string());
        self.nafezly_offers_max_pages = TextEdit::new(c.nafezly_offers_max_pages.to_string());
        self.kafiil_bids_max_pages = TextEdit::new(c.kafiil_bids_max_pages.to_string());
        self.khamsat_max_candidate_requests =
            TextEdit::new(c.khamsat_max_candidate_requests.to_string());
        self.platform_sync_error = None;
    }

    pub fn sync_drafting(&mut self, t: &TuningSettings) {
        self.proposal_linter_min_chars =
            TextEdit::new(t.clamped().proposal_linter_min_chars.to_string());
        self.drafting_error = None;
    }

    pub fn sync_general(&mut self, t: &TuningSettings) {
        self.note_autosave_debounce_ms =
            TextEdit::new(t.clamped().note_autosave_debounce_ms.to_string());
        self.general_error = None;
    }

    pub fn sync_appearance(&mut self, t: &TuningSettings) {
        self.toast_duration_secs = TextEdit::new(fmt_toast(t.clamped().toast_duration_secs));
        self.appearance_error = None;
    }

    pub fn sync_inbox(&mut self, t: &TuningSettings) {
        self.search_result_limit = TextEdit::new(t.clamped().search_result_limit.to_string());
        self.inbox_error = None;
    }

    pub fn any_server_input_focused(&self) -> bool {
        self.discovery_poll_min_secs.focused
            || self.discovery_poll_max_secs.focused
            || self.coverage_gap_outage_mins.focused
            || self.coverage_gap_min_listings.focused
            || self.tracked_warning_cap.focused
            || self.tracked_active_cap.focused
            || self.tracked_active_poll_min_mins.focused
            || self.tracked_active_poll_max_mins.focused
            || self.tracked_slow_poll_min_mins.focused
            || self.tracked_slow_poll_max_mins.focused
            || self.tracked_inactivity_days.focused
            || self.tracked_max_age_days.focused
            || self.tracked_manual_check_cooldown_secs.focused
    }
}

fn parse_u64(edit: &TextEdit, label: &str) -> Result<u64, String> {
    edit.text
        .trim()
        .parse::<u64>()
        .map_err(|_| format!("{label} must be a whole number."))
}

fn parse_u32(edit: &TextEdit, label: &str) -> Result<u32, String> {
    edit.text
        .trim()
        .parse::<u32>()
        .map_err(|_| format!("{label} must be a whole number."))
}

fn parse_f64(edit: &TextEdit, label: &str) -> Result<f64, String> {
    let val = edit
        .text
        .trim()
        .parse::<f64>()
        .map_err(|_| format!("{label} must be a valid number."))?;
    if !val.is_finite() {
        return Err(format!("{label} must be a finite number."));
    }
    Ok(val)
}

fn persist_and_maybe_sync_server(
    app: &mut AppState,
    label: &'static str,
    clamped_msg: bool,
    notify: bool,
) {
    let clamped = app.tuning.clamped();
    app.tuning = clamped;
    if let Some(eng) = &app.engine {
        if let Err(err) = eng.store.set_tuning(&clamped) {
            if notify {
                app.push_toast(format!("Failed to save {label}: {err}"), None);
            }
            return;
        }
        if app.monitoring_mode == MonitoringMode::Radar
            && let Some(rt) = &app.tokio_handle
        {
            let eng_c = eng.clone();
            let server_tuning = clamped.server;
            let slot = Arc::clone(&app.storage_async_results);
            rt.spawn(async move {
                let server_result = eng_c
                    .update_server_tuning(&server_tuning)
                    .await
                    .map(|cfg| cfg.tuning)
                    .map_err(|e| e.to_string());
                if notify || server_result.is_err() {
                    slot.lock().expect("storage async mutex").push(
                        StorageAsyncEvent::TuningUpdated {
                            label,
                            clamped: clamped_msg,
                            server_result,
                        },
                    );
                    eng_c.notify_ui_domains(crate::engine::UiDirty::HEALTH);
                }
            });
            return;
        }
    }
    if notify {
        if clamped_msg {
            app.push_toast(format!("{label} saved (clamped to safe bounds)"), None);
        } else {
            app.push_toast(format!("{label} saved"), None);
        }
    }
}

fn persist_local_tuning(app: &mut AppState, label: &'static str, clamped_msg: bool, notify: bool) {
    let clamped = app.tuning.clamped();
    app.tuning = clamped;
    if let Some(eng) = &app.engine
        && let Err(err) = eng.store.set_tuning(&clamped)
    {
        if notify {
            app.push_toast(format!("Failed to save {label}: {err}"), None);
        }
        return;
    }
    if notify {
        if clamped_msg {
            app.push_toast(format!("{label} saved (clamped to safe bounds)"), None);
        } else {
            app.push_toast(format!("{label} saved"), None);
        }
    }
}

impl AppState {
    pub fn save_server_advanced_tuning(&mut self, explicit: bool) {
        let min_s = match parse_u64(
            &self.tuning_inputs.discovery_poll_min_secs,
            "Check interval minimum",
        ) {
            Ok(v) => v,
            Err(e) => {
                if explicit {
                    self.tuning_inputs.server_error = Some(e.clone());
                    self.push_toast(e, None);
                }
                return;
            }
        };
        let max_s = match parse_u64(
            &self.tuning_inputs.discovery_poll_max_secs,
            "Check interval maximum",
        ) {
            Ok(v) => v,
            Err(e) => {
                if explicit {
                    self.tuning_inputs.server_error = Some(e.clone());
                    self.push_toast(e, None);
                }
                return;
            }
        };
        let outage_m = match parse_u64(
            &self.tuning_inputs.coverage_gap_outage_mins,
            "Silent poll warning limit",
        ) {
            Ok(v) => v,
            Err(e) => {
                if explicit {
                    self.tuning_inputs.server_error = Some(e.clone());
                    self.push_toast(e, None);
                }
                return;
            }
        };
        let min_listings = match parse_u32(
            &self.tuning_inputs.coverage_gap_min_listings,
            "Minimum jobs for missed check",
        ) {
            Ok(v) => v,
            Err(e) => {
                if explicit {
                    self.tuning_inputs.server_error = Some(e.clone());
                    self.push_toast(e, None);
                }
                return;
            }
        };

        let mut next = self.tuning.server;
        next.discovery_poll_min_secs = min_s;
        next.discovery_poll_max_secs = max_s;
        next.coverage_gap_outage_mins = outage_m;
        next.coverage_gap_min_listings = min_listings;
        let clamped = next.clamped();
        let was_clamped = clamped != next;
        if !explicit {
            if was_clamped || clamped == self.tuning.server {
                return;
            }
            self.tuning.server = clamped;
            self.tuning_inputs.server_error = None;
            persist_and_maybe_sync_server(self, "Server settings", false, false);
            return;
        }
        self.tuning.server = clamped;
        self.tuning_inputs.sync_server_discovery(&clamped);
        persist_and_maybe_sync_server(self, "Server settings", was_clamped, true);
    }

    pub fn save_tracked_tuning(&mut self, explicit: bool) {
        let warning_cap =
            match parse_u32(&self.tuning_inputs.tracked_warning_cap, "Warning threshold") {
                Ok(v) => v,
                Err(e) => {
                    if explicit {
                        self.tuning_inputs.tracked_error = Some(e.clone());
                        self.push_toast(e, None);
                    }
                    return;
                }
            };
        let active_cap = match parse_u32(&self.tuning_inputs.tracked_active_cap, "Hard cap") {
            Ok(v) => v,
            Err(e) => {
                if explicit {
                    self.tuning_inputs.tracked_error = Some(e.clone());
                    self.push_toast(e, None);
                }
                return;
            }
        };
        let active_min = match parse_u32(
            &self.tuning_inputs.tracked_active_poll_min_mins,
            "Open job minimum",
        ) {
            Ok(v) => v,
            Err(e) => {
                if explicit {
                    self.tuning_inputs.tracked_error = Some(e.clone());
                    self.push_toast(e, None);
                }
                return;
            }
        };
        let active_max = match parse_u32(
            &self.tuning_inputs.tracked_active_poll_max_mins,
            "Open job maximum",
        ) {
            Ok(v) => v,
            Err(e) => {
                if explicit {
                    self.tuning_inputs.tracked_error = Some(e.clone());
                    self.push_toast(e, None);
                }
                return;
            }
        };
        let slow_min = match parse_u32(
            &self.tuning_inputs.tracked_slow_poll_min_mins,
            "Closed job minimum",
        ) {
            Ok(v) => v,
            Err(e) => {
                if explicit {
                    self.tuning_inputs.tracked_error = Some(e.clone());
                    self.push_toast(e, None);
                }
                return;
            }
        };
        let slow_max = match parse_u32(
            &self.tuning_inputs.tracked_slow_poll_max_mins,
            "Closed job maximum",
        ) {
            Ok(v) => v,
            Err(e) => {
                if explicit {
                    self.tuning_inputs.tracked_error = Some(e.clone());
                    self.push_toast(e, None);
                }
                return;
            }
        };
        let inactivity_days = match parse_u32(
            &self.tuning_inputs.tracked_inactivity_days,
            "Stop idle jobs after",
        ) {
            Ok(v) => v,
            Err(e) => {
                if explicit {
                    self.tuning_inputs.tracked_error = Some(e.clone());
                    self.push_toast(e, None);
                }
                return;
            }
        };
        let max_age_days = match parse_u32(
            &self.tuning_inputs.tracked_max_age_days,
            "Stop any job after",
        ) {
            Ok(v) => v,
            Err(e) => {
                if explicit {
                    self.tuning_inputs.tracked_error = Some(e.clone());
                    self.push_toast(e, None);
                }
                return;
            }
        };
        let cooldown_secs = match parse_u64(
            &self.tuning_inputs.tracked_manual_check_cooldown_secs,
            "Manual check cooldown",
        ) {
            Ok(v) => v,
            Err(e) => {
                if explicit {
                    self.tuning_inputs.tracked_error = Some(e.clone());
                    self.push_toast(e, None);
                }
                return;
            }
        };

        let mut next = self.tuning.server;
        next.tracked_warning_cap = warning_cap;
        next.tracked_active_cap = active_cap;
        next.tracked_active_poll_min_mins = active_min;
        next.tracked_active_poll_max_mins = active_max;
        next.tracked_slow_poll_min_mins = slow_min;
        next.tracked_slow_poll_max_mins = slow_max;
        next.tracked_inactivity_days = inactivity_days;
        next.tracked_max_age_days = max_age_days;
        next.tracked_manual_check_cooldown_secs = cooldown_secs;
        let clamped = next.clamped();
        let was_clamped = clamped != next;
        if !explicit {
            if was_clamped || clamped == self.tuning.server {
                return;
            }
            self.tuning.server = clamped;
            self.tuning_inputs.tracked_error = None;
            persist_and_maybe_sync_server(self, "Tracked job settings", false, false);
            return;
        }
        self.tuning.server = clamped;
        self.tuning_inputs.sync_server_tracking(&clamped);
        persist_and_maybe_sync_server(self, "Tracked job settings", was_clamped, true);
    }

    pub fn save_providers_advanced_tuning(&mut self, explicit: bool) {
        let timeout = match parse_u64(
            &self.tuning_inputs.gemini_http_timeout_secs,
            "Request timeout",
        ) {
            Ok(v) => v,
            Err(e) => {
                if explicit {
                    self.tuning_inputs.providers_error = Some(e.clone());
                    self.push_toast(e, None);
                }
                return;
            }
        };
        let mut next = self.tuning;
        next.gemini_http_timeout_secs = timeout;
        let clamped = next.clamped();
        let was_clamped = clamped.gemini_http_timeout_secs != timeout;
        if !explicit {
            if was_clamped
                || clamped.gemini_http_timeout_secs == self.tuning.gemini_http_timeout_secs
            {
                return;
            }
            self.tuning = clamped;
            self.tuning_inputs.providers_error = None;
            persist_local_tuning(self, "Provider settings", false, false);
            return;
        }
        self.tuning = clamped;
        self.tuning_inputs.sync_providers(&clamped);
        persist_local_tuning(self, "Provider settings", was_clamped, true);
    }

    pub fn reset_gemini_privacy_confirmation(&mut self) {
        self.ai_settings.gemini_privacy_confirmed = false;
        if let Some(eng) = &self.engine
            && let Err(err) = eng.store.update_ai_settings(&self.ai_settings)
        {
            self.push_toast(format!("Failed to reset data notice: {err}"), None);
            return;
        }
        self.push_toast("Data notice reset", None);
    }

    pub fn save_bridge_advanced_tuning(&mut self, explicit: bool) {
        let max_chars = match parse_u32(
            &self.tuning_inputs.bridge_prompt_max_chars,
            "Prompt length limit",
        ) {
            Ok(v) => v,
            Err(e) => {
                if explicit {
                    self.tuning_inputs.bridge_error = Some(e.clone());
                    self.push_toast(e, None);
                }
                return;
            }
        };
        let mut next = self.tuning;
        next.bridge_prompt_max_chars = max_chars;
        let clamped = next.clamped();
        let was_clamped = clamped.bridge_prompt_max_chars != max_chars;
        if !explicit {
            if was_clamped || clamped.bridge_prompt_max_chars == self.tuning.bridge_prompt_max_chars
            {
                return;
            }
            self.tuning = clamped;
            self.tuning_inputs.bridge_error = None;
            persist_local_tuning(self, "Bridge settings", false, false);
            return;
        }
        self.tuning = clamped;
        self.tuning_inputs.sync_bridge(&clamped);
        persist_local_tuning(self, "Bridge settings", was_clamped, true);
    }

    pub fn save_platform_sync_cap(&mut self, plat: Platform, explicit: bool) {
        let mut next = self.tuning;
        let (was_clamped, changed) = match plat {
            Platform::Mostaql => {
                let val = match parse_u32(
                    &self.tuning_inputs.mostaql_bids_max_pages,
                    "Proposal sync page limit",
                ) {
                    Ok(v) => v,
                    Err(e) => {
                        if explicit {
                            self.tuning_inputs.platform_sync_error = Some(e.clone());
                            self.push_toast(e, None);
                        }
                        return;
                    }
                };
                next.mostaql_bids_max_pages = val;
                let clamped = next.clamped();
                (
                    clamped.mostaql_bids_max_pages != val,
                    clamped.mostaql_bids_max_pages != self.tuning.mostaql_bids_max_pages,
                )
            }
            Platform::Nafezly => {
                let val = match parse_u32(
                    &self.tuning_inputs.nafezly_offers_max_pages,
                    "Proposal sync page limit",
                ) {
                    Ok(v) => v,
                    Err(e) => {
                        if explicit {
                            self.tuning_inputs.platform_sync_error = Some(e.clone());
                            self.push_toast(e, None);
                        }
                        return;
                    }
                };
                next.nafezly_offers_max_pages = val;
                let clamped = next.clamped();
                (
                    clamped.nafezly_offers_max_pages != val,
                    clamped.nafezly_offers_max_pages != self.tuning.nafezly_offers_max_pages,
                )
            }
            Platform::Kafiil => {
                let val = match parse_u32(
                    &self.tuning_inputs.kafiil_bids_max_pages,
                    "Proposal sync page limit",
                ) {
                    Ok(v) => v,
                    Err(e) => {
                        if explicit {
                            self.tuning_inputs.platform_sync_error = Some(e.clone());
                            self.push_toast(e, None);
                        }
                        return;
                    }
                };
                next.kafiil_bids_max_pages = val;
                let clamped = next.clamped();
                (
                    clamped.kafiil_bids_max_pages != val,
                    clamped.kafiil_bids_max_pages != self.tuning.kafiil_bids_max_pages,
                )
            }
            Platform::Khamsat => {
                let val = match parse_u32(
                    &self.tuning_inputs.khamsat_max_candidate_requests,
                    "Request page limit",
                ) {
                    Ok(v) => v,
                    Err(e) => {
                        if explicit {
                            self.tuning_inputs.platform_sync_error = Some(e.clone());
                            self.push_toast(e, None);
                        }
                        return;
                    }
                };
                next.khamsat_max_candidate_requests = val;
                let clamped = next.clamped();
                (
                    clamped.khamsat_max_candidate_requests != val,
                    clamped.khamsat_max_candidate_requests
                        != self.tuning.khamsat_max_candidate_requests,
                )
            }
        };
        let clamped = next.clamped();
        if !explicit {
            if was_clamped || !changed {
                return;
            }
            self.tuning = clamped;
            self.tuning_inputs.platform_sync_error = None;
            persist_local_tuning(self, "Proposal sync page limit", false, false);
            return;
        }
        self.tuning = clamped;
        self.tuning_inputs.sync_platform_sync(&clamped);
        persist_local_tuning(self, "Proposal sync page limit", was_clamped, true);
    }

    pub fn save_drafting_advanced_tuning(&mut self, explicit: bool) {
        let min_chars = match parse_u32(
            &self.tuning_inputs.proposal_linter_min_chars,
            "Short draft warning",
        ) {
            Ok(v) => v,
            Err(e) => {
                if explicit {
                    self.tuning_inputs.drafting_error = Some(e.clone());
                    self.push_toast(e, None);
                }
                return;
            }
        };
        let mut next = self.tuning;
        next.proposal_linter_min_chars = min_chars;
        let clamped = next.clamped();
        let was_clamped = clamped.proposal_linter_min_chars != min_chars;
        if !explicit {
            if was_clamped
                || clamped.proposal_linter_min_chars == self.tuning.proposal_linter_min_chars
            {
                return;
            }
            self.tuning = clamped;
            self.tuning_inputs.drafting_error = None;
            persist_local_tuning(self, "Drafting settings", false, false);
            return;
        }
        self.tuning = clamped;
        self.tuning_inputs.sync_drafting(&clamped);
        persist_local_tuning(self, "Drafting settings", was_clamped, true);
    }

    pub fn save_general_advanced_tuning(&mut self, explicit: bool) {
        let debounce_ms = match parse_u64(
            &self.tuning_inputs.note_autosave_debounce_ms,
            "Note auto-save delay",
        ) {
            Ok(v) => v,
            Err(e) => {
                if explicit {
                    self.tuning_inputs.general_error = Some(e.clone());
                    self.push_toast(e, None);
                }
                return;
            }
        };
        let mut next = self.tuning;
        next.note_autosave_debounce_ms = debounce_ms;
        let clamped = next.clamped();
        let was_clamped = clamped.note_autosave_debounce_ms != debounce_ms;
        if !explicit {
            if was_clamped
                || clamped.note_autosave_debounce_ms == self.tuning.note_autosave_debounce_ms
            {
                return;
            }
            self.tuning = clamped;
            self.tuning_inputs.general_error = None;
            persist_local_tuning(self, "Note auto-save delay", false, false);
            return;
        }
        self.tuning = clamped;
        self.tuning_inputs.sync_general(&clamped);
        persist_local_tuning(self, "Note auto-save delay", was_clamped, true);
    }

    pub fn save_appearance_advanced_tuning(&mut self, explicit: bool) {
        let toast_secs = match parse_f64(&self.tuning_inputs.toast_duration_secs, "Toast duration")
        {
            Ok(v) => v,
            Err(e) => {
                if explicit {
                    self.tuning_inputs.appearance_error = Some(e.clone());
                    self.push_toast(e, None);
                }
                return;
            }
        };
        let mut next = self.tuning;
        next.toast_duration_secs = toast_secs;
        let clamped = next.clamped();
        let was_clamped = (clamped.toast_duration_secs - toast_secs).abs() > 1e-9;
        if !explicit {
            if was_clamped
                || (clamped.toast_duration_secs - self.tuning.toast_duration_secs).abs() <= 1e-9
            {
                return;
            }
            self.tuning = clamped;
            self.tuning_inputs.appearance_error = None;
            persist_local_tuning(self, "Toast duration", false, false);
            return;
        }
        self.tuning = clamped;
        self.tuning_inputs.sync_appearance(&clamped);
        persist_local_tuning(self, "Toast duration", was_clamped, true);
    }

    pub fn save_inbox_advanced_tuning(&mut self, explicit: bool) {
        let search_limit = match parse_u32(
            &self.tuning_inputs.search_result_limit,
            "Search result limit",
        ) {
            Ok(v) => v,
            Err(e) => {
                if explicit {
                    self.tuning_inputs.inbox_error = Some(e.clone());
                    self.push_toast(e, None);
                }
                return;
            }
        };
        let mut next = self.tuning;
        next.search_result_limit = search_limit;
        let clamped = next.clamped();
        let was_clamped = clamped.search_result_limit != search_limit;
        if !explicit {
            if was_clamped || clamped.search_result_limit == self.tuning.search_result_limit {
                return;
            }
            self.tuning = clamped;
            self.tuning_inputs.inbox_error = None;
            persist_local_tuning(self, "Search result limit", false, false);
            return;
        }
        self.tuning = clamped;
        self.tuning_inputs.sync_inbox(&clamped);
        persist_local_tuning(self, "Search result limit", was_clamped, true);
    }
}

/// Appends an inline `> Advanced` / `v Advanced` disclosure directly into the parent `group_card`,
/// separated only by the card's hairline dividers and auto-saving all fields.
pub(crate) fn append_advanced_rows(
    rows: &mut Vec<El>,
    toggle_key: &'static str,
    expanded: bool,
    error: Option<&str>,
    k: &Kit,
    on_toggle: impl Fn(&mut AppState) + 'static,
    adv_rows: Vec<El>,
) {
    let toggle_row = row()
        .key(toggle_key)
        .role("button")
        .label("Advanced")
        .w_full()
        .min_w(0.0)
        .px(16.0)
        .py(12.0)
        .gap(8.0)
        .center_y()
        .focusable(true)
        .cursor(Cursor::Pointer)
        .on_press(on_toggle)
        .child(
            icon(
                if expanded {
                    &ic::CHEVRON_DOWN
                } else {
                    &ic::CHEVRON_RIGHT
                },
                13.0,
            )
            .color(k.c.text_muted),
        )
        .child(
            text("Advanced")
                .font(k.ty.small_medium)
                .color(k.c.text_muted)
                .single_line(),
        );
    rows.push(k.hover_surface(toggle_row, rune::Color::TRANSPARENT, k.c.hover, false, true));
    if expanded {
        if let Some(err) = error {
            rows.push(
                row().w_full().min_w(0.0).px(16.0).py(8.0).child(
                    text(err.to_string())
                        .font(k.ty.small)
                        .color(crate::ui::theme::danger_color(k))
                        .wrap(),
                ),
            );
        }
        rows.extend(adv_rows);
    }
}

#[allow(clippy::too_many_arguments)]
fn num_input(
    key: &'static str,
    label: &'static str,
    edit: &TextEdit,
    placeholder: String,
    width: f32,
    k: &Kit,
    accessor: impl for<'a> Fn(&'a mut AppState) -> &'a mut TextEdit + 'static,
    on_save: impl Fn(&mut AppState, bool) + 'static,
) -> El {
    let on_save = Arc::new(on_save);
    let on_change_save = Arc::clone(&on_save);
    TextInput::new(edit)
        .label(label)
        .placeholder(placeholder)
        .width(Some(width))
        .on_edit(accessor)
        .on_change(move |st: &mut AppState, _| on_change_save(st, false))
        .on_submit(move |st: &mut AppState, _| on_save(st, true))
        .build(k)
        .key(key)
}

pub fn append_server_advanced_rows(rows: &mut Vec<El>, s: &AppState, k: &Kit) {
    let adv_rows = if s.advanced_server_expanded {
        vec![
            setting_row(
                "Check interval minimum",
                Some("Shortest wait in seconds between site checks (20 to 300 s)"),
                num_input(
                    "adv-server-poll-min",
                    "Check interval minimum seconds",
                    &s.tuning_inputs.discovery_poll_min_secs,
                    format!("{MIN_DISCOVERY_POLL_SECS}..{MAX_DISCOVERY_POLL_MIN_SECS}"),
                    76.0,
                    k,
                    |st| &mut st.tuning_inputs.discovery_poll_min_secs,
                    |st, explicit| st.save_server_advanced_tuning(explicit),
                ),
                k,
            ),
            setting_row(
                "Check interval maximum",
                Some("Longest wait in seconds between site checks (20 to 600 s)"),
                num_input(
                    "adv-server-poll-max",
                    "Check interval maximum seconds",
                    &s.tuning_inputs.discovery_poll_max_secs,
                    format!("{MIN_DISCOVERY_POLL_SECS}..{MAX_DISCOVERY_POLL_MAX_SECS}"),
                    76.0,
                    k,
                    |st| &mut st.tuning_inputs.discovery_poll_max_secs,
                    |st, explicit| st.save_server_advanced_tuning(explicit),
                ),
                k,
            ),
            setting_row(
                "Silent poll warning limit",
                Some(
                    "Minutes without a successful check before warning of missing listings (1 to 120 m)",
                ),
                num_input(
                    "adv-server-gap-mins",
                    "Silent poll warning limit minutes",
                    &s.tuning_inputs.coverage_gap_outage_mins,
                    format!("{MIN_COVERAGE_GAP_OUTAGE_MINS}..{MAX_COVERAGE_GAP_OUTAGE_MINS}"),
                    76.0,
                    k,
                    |st| &mut st.tuning_inputs.coverage_gap_outage_mins,
                    |st, explicit| st.save_server_advanced_tuning(explicit),
                ),
                k,
            ),
            setting_row(
                "Minimum jobs for missed check",
                Some("Minimum listings needed before flagging a missed check (3 to 100)"),
                num_input(
                    "adv-server-gap-listings",
                    "Minimum jobs for missed check",
                    &s.tuning_inputs.coverage_gap_min_listings,
                    format!("{MIN_COVERAGE_GAP_MIN_LISTINGS}..{MAX_COVERAGE_GAP_MIN_LISTINGS}"),
                    76.0,
                    k,
                    |st| &mut st.tuning_inputs.coverage_gap_min_listings,
                    |st, explicit| st.save_server_advanced_tuning(explicit),
                ),
                k,
            ),
        ]
    } else {
        Vec::new()
    };

    append_advanced_rows(
        rows,
        "adv-server-toggle",
        s.advanced_server_expanded,
        s.tuning_inputs.server_error.as_deref(),
        k,
        |st| st.advanced_server_expanded = !st.advanced_server_expanded,
        adv_rows,
    );
}

/// All 9 tracked-job settings moved from Sources into Settings -> Tracked (1 per row, auto-saved).
pub fn tracked_tuning_pane(s: &AppState, k: &Kit) -> El {
    let mut stack = col().w_full().min_w(0.0).gap(18.0);
    if let Some(err) = s.tuning_inputs.tracked_error.as_deref() {
        stack = stack.child(
            text(err.to_string())
                .font(k.ty.small)
                .color(crate::ui::theme::danger_color(k))
                .wrap()
                .key("tracked-tuning-error"),
        );
    }

    stack
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .child(section_header("Tracked job limits", None, k))
                .child(group_card(
                    k,
                    vec![
                        setting_row(
                            "Warning threshold",
                            Some("Warn when tracked jobs reach this count"),
                            num_input(
                                "tracked-warn-cap",
                                "Warning threshold",
                                &s.tuning_inputs.tracked_warning_cap,
                                format!("{MIN_TRACKED_CAP}..{MAX_TRACKED_CAP}"),
                                76.0,
                                k,
                                |st| &mut st.tuning_inputs.tracked_warning_cap,
                                |st, explicit| st.save_tracked_tuning(explicit),
                            ),
                            k,
                        ),
                        setting_row(
                            "Hard cap",
                            Some("Stop adding tracked jobs past this limit (1 to 100)"),
                            num_input(
                                "tracked-active-cap",
                                "Hard cap",
                                &s.tuning_inputs.tracked_active_cap,
                                format!("{MIN_TRACKED_CAP}..{MAX_TRACKED_CAP}"),
                                76.0,
                                k,
                                |st| &mut st.tuning_inputs.tracked_active_cap,
                                |st, explicit| st.save_tracked_tuning(explicit),
                            ),
                            k,
                        ),
                    ],
                )),
        )
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .child(section_header("Check schedule", None, k))
                .child(group_card(
                    k,
                    vec![
                        setting_row(
                            "Open job minimum",
                            Some("Shortest wait between checks for open jobs (min)"),
                            num_input(
                                "tracked-active-poll-min",
                                "Open job minimum minutes",
                                &s.tuning_inputs.tracked_active_poll_min_mins,
                                format!(
                                    "{MIN_TRACKED_ACTIVE_POLL_MINS}..{MAX_TRACKED_ACTIVE_POLL_MIN_MINS}"
                                ),
                                76.0,
                                k,
                                |st| &mut st.tuning_inputs.tracked_active_poll_min_mins,
                                |st, explicit| st.save_tracked_tuning(explicit),
                            ),
                            k,
                        ),
                        setting_row(
                            "Open job maximum",
                            Some("Longest wait between checks for open jobs (min)"),
                            num_input(
                                "tracked-active-poll-max",
                                "Open job maximum minutes",
                                &s.tuning_inputs.tracked_active_poll_max_mins,
                                format!(
                                    "{MIN_TRACKED_ACTIVE_POLL_MINS}..{MAX_TRACKED_ACTIVE_POLL_MAX_MINS}"
                                ),
                                76.0,
                                k,
                                |st| &mut st.tuning_inputs.tracked_active_poll_max_mins,
                                |st, explicit| st.save_tracked_tuning(explicit),
                            ),
                            k,
                        ),
                        setting_row(
                            "Closed job minimum",
                            Some("Shortest wait for closed jobs you applied to (min)"),
                            num_input(
                                "tracked-slow-poll-min",
                                "Closed job minimum minutes",
                                &s.tuning_inputs.tracked_slow_poll_min_mins,
                                format!(
                                    "{MIN_TRACKED_SLOW_POLL_MINS}..{MAX_TRACKED_SLOW_POLL_MIN_MINS}"
                                ),
                                76.0,
                                k,
                                |st| &mut st.tuning_inputs.tracked_slow_poll_min_mins,
                                |st, explicit| st.save_tracked_tuning(explicit),
                            ),
                            k,
                        ),
                        setting_row(
                            "Closed job maximum",
                            Some("Longest wait for closed jobs you applied to (min)"),
                            num_input(
                                "tracked-slow-poll-max",
                                "Closed job maximum minutes",
                                &s.tuning_inputs.tracked_slow_poll_max_mins,
                                format!(
                                    "{MIN_TRACKED_SLOW_POLL_MINS}..{MAX_TRACKED_SLOW_POLL_MAX_MINS}"
                                ),
                                76.0,
                                k,
                                |st| &mut st.tuning_inputs.tracked_slow_poll_max_mins,
                                |st, explicit| st.save_tracked_tuning(explicit),
                            ),
                            k,
                        ),
                        setting_row(
                            "Manual check cooldown",
                            Some("Wait before checking the same job again (sec)"),
                            num_input(
                                "tracked-cooldown-secs",
                                "Manual check cooldown seconds",
                                &s.tuning_inputs.tracked_manual_check_cooldown_secs,
                                format!(
                                    "{MIN_TRACKED_MANUAL_CHECK_COOLDOWN_SECS}..{MAX_TRACKED_MANUAL_CHECK_COOLDOWN_SECS}"
                                ),
                                76.0,
                                k,
                                |st| &mut st.tuning_inputs.tracked_manual_check_cooldown_secs,
                                |st, explicit| st.save_tracked_tuning(explicit),
                            ),
                            k,
                        ),
                    ],
                )),
        )
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .child(section_header("Auto-stop", None, k))
                .child(group_card(
                    k,
                    vec![
                        setting_row(
                            "Stop idle jobs after",
                            Some("Stop tracking jobs with no updates after this many days"),
                            num_input(
                                "tracked-inactivity-days",
                                "Stop idle jobs after days",
                                &s.tuning_inputs.tracked_inactivity_days,
                                format!(
                                    "{MIN_TRACKED_INACTIVITY_DAYS}..{MAX_TRACKED_INACTIVITY_DAYS}"
                                ),
                                76.0,
                                k,
                                |st| &mut st.tuning_inputs.tracked_inactivity_days,
                                |st, explicit| st.save_tracked_tuning(explicit),
                            ),
                            k,
                        ),
                        setting_row(
                            "Stop any job after",
                            Some("Maximum days to keep tracking any job"),
                            num_input(
                                "tracked-max-age-days",
                                "Stop any job after days",
                                &s.tuning_inputs.tracked_max_age_days,
                                format!("{MIN_TRACKED_MAX_AGE_DAYS}..{MAX_TRACKED_MAX_AGE_DAYS}"),
                                76.0,
                                k,
                                |st| &mut st.tuning_inputs.tracked_max_age_days,
                                |st, explicit| st.save_tracked_tuning(explicit),
                            ),
                            k,
                        ),
                    ],
                )),
        )
}

pub fn append_providers_advanced_rows(rows: &mut Vec<El>, s: &AppState, k: &Kit) {
    let adv_rows = if s.advanced_providers_expanded {
        vec![
            setting_row(
                "Request timeout",
                Some("Seconds to wait for Gemini requests before giving up (5 to 300 s)"),
                num_input(
                    "adv-providers-gemini-timeout",
                    "Gemini request timeout seconds",
                    &s.tuning_inputs.gemini_http_timeout_secs,
                    format!("{MIN_GEMINI_HTTP_TIMEOUT_SECS}..{MAX_GEMINI_HTTP_TIMEOUT_SECS}"),
                    76.0,
                    k,
                    |st| &mut st.tuning_inputs.gemini_http_timeout_secs,
                    |st, explicit| st.save_providers_advanced_tuning(explicit),
                ),
                k,
            ),
            setting_row(
                "Reset data notice",
                Some("Ask again before sending job text to Gemini"),
                Button::new("Reset")
                    .variant(ButtonVariant::Danger)
                    .control_size(ControlSize::Small)
                    .disabled(!s.ai_settings.gemini_privacy_confirmed)
                    .on_press(|st: &mut AppState| st.reset_gemini_privacy_confirmation())
                    .build(k)
                    .key("adv-providers-reset-privacy"),
                k,
            ),
        ]
    } else {
        Vec::new()
    };

    append_advanced_rows(
        rows,
        "adv-providers-toggle",
        s.advanced_providers_expanded,
        s.tuning_inputs.providers_error.as_deref(),
        k,
        |st| st.advanced_providers_expanded = !st.advanced_providers_expanded,
        adv_rows,
    );
}

pub fn append_bridge_advanced_rows(rows: &mut Vec<El>, s: &AppState, k: &Kit) {
    let adv_rows = if s.advanced_bridge_expanded {
        vec![setting_row(
            "Prompt length limit",
            Some("Maximum characters sent through the browser bridge (2,000 to 100,000)"),
            num_input(
                "adv-bridge-prompt-cap",
                "Prompt length limit",
                &s.tuning_inputs.bridge_prompt_max_chars,
                format!("{MIN_BRIDGE_PROMPT_MAX_CHARS}..{MAX_BRIDGE_PROMPT_MAX_CHARS}"),
                92.0,
                k,
                |st| &mut st.tuning_inputs.bridge_prompt_max_chars,
                |st, explicit| st.save_bridge_advanced_tuning(explicit),
            ),
            k,
        )]
    } else {
        Vec::new()
    };

    append_advanced_rows(
        rows,
        "adv-bridge-toggle",
        s.advanced_bridge_expanded,
        s.tuning_inputs.bridge_error.as_deref(),
        k,
        |st| st.advanced_bridge_expanded = !st.advanced_bridge_expanded,
        adv_rows,
    );
}

pub fn append_platform_advanced_rows(rows: &mut Vec<El>, s: &AppState, plat: Platform, k: &Kit) {
    let (label, desc, input_key, edit) = match plat {
        Platform::Mostaql => (
            "Proposal sync page limit",
            "Maximum Mostaql bid pages checked per sync (1 to 50)",
            "adv-plat-mostaql-pages",
            &s.tuning_inputs.mostaql_bids_max_pages,
        ),
        Platform::Nafezly => (
            "Proposal sync page limit",
            "Maximum Nafezly offer pages checked per sync (1 to 50)",
            "adv-plat-nafezly-pages",
            &s.tuning_inputs.nafezly_offers_max_pages,
        ),
        Platform::Kafiil => (
            "Proposal sync page limit",
            "Maximum Kafiil bid pages checked per sync (1 to 50)",
            "adv-plat-kafiil-pages",
            &s.tuning_inputs.kafiil_bids_max_pages,
        ),
        Platform::Khamsat => (
            "Request page limit",
            "Maximum Khamsat request pages inspected per sync (1 to 50)",
            "adv-plat-khamsat-pages",
            &s.tuning_inputs.khamsat_max_candidate_requests,
        ),
    };

    let adv_rows = if s.advanced_platform_expanded {
        let input = match plat {
            Platform::Mostaql => num_input(
                input_key,
                label,
                edit,
                format!("{MIN_PROPOSAL_SYNC_CAP}..{MAX_PROPOSAL_SYNC_CAP}"),
                76.0,
                k,
                |st| &mut st.tuning_inputs.mostaql_bids_max_pages,
                move |st, explicit| st.save_platform_sync_cap(plat, explicit),
            ),
            Platform::Nafezly => num_input(
                input_key,
                label,
                edit,
                format!("{MIN_PROPOSAL_SYNC_CAP}..{MAX_PROPOSAL_SYNC_CAP}"),
                76.0,
                k,
                |st| &mut st.tuning_inputs.nafezly_offers_max_pages,
                move |st, explicit| st.save_platform_sync_cap(plat, explicit),
            ),
            Platform::Kafiil => num_input(
                input_key,
                label,
                edit,
                format!("{MIN_PROPOSAL_SYNC_CAP}..{MAX_PROPOSAL_SYNC_CAP}"),
                76.0,
                k,
                |st| &mut st.tuning_inputs.kafiil_bids_max_pages,
                move |st, explicit| st.save_platform_sync_cap(plat, explicit),
            ),
            Platform::Khamsat => num_input(
                input_key,
                label,
                edit,
                format!("{MIN_PROPOSAL_SYNC_CAP}..{MAX_PROPOSAL_SYNC_CAP}"),
                76.0,
                k,
                |st| &mut st.tuning_inputs.khamsat_max_candidate_requests,
                move |st, explicit| st.save_platform_sync_cap(plat, explicit),
            ),
        };
        vec![setting_row(label, Some(desc), input, k)]
    } else {
        Vec::new()
    };

    append_advanced_rows(
        rows,
        "adv-platform-toggle",
        s.advanced_platform_expanded,
        s.tuning_inputs.platform_sync_error.as_deref(),
        k,
        |st| st.advanced_platform_expanded = !st.advanced_platform_expanded,
        adv_rows,
    );
}

pub fn append_drafting_advanced_rows(rows: &mut Vec<El>, s: &AppState, k: &Kit) {
    let adv_rows = if s.advanced_drafting_expanded {
        vec![setting_row(
            "Short draft warning",
            Some("Minimum characters before warning a draft is too short (10 to 500)"),
            num_input(
                "adv-drafting-linter-min",
                "Short draft warning characters",
                &s.tuning_inputs.proposal_linter_min_chars,
                format!("{MIN_PROPOSAL_LINTER_MIN_CHARS}..{MAX_PROPOSAL_LINTER_MIN_CHARS}"),
                76.0,
                k,
                |st| &mut st.tuning_inputs.proposal_linter_min_chars,
                |st, explicit| st.save_drafting_advanced_tuning(explicit),
            ),
            k,
        )]
    } else {
        Vec::new()
    };

    append_advanced_rows(
        rows,
        "adv-drafting-toggle",
        s.advanced_drafting_expanded,
        s.tuning_inputs.drafting_error.as_deref(),
        k,
        |st| st.advanced_drafting_expanded = !st.advanced_drafting_expanded,
        adv_rows,
    );
}

pub fn append_general_advanced_rows(rows: &mut Vec<El>, s: &AppState, k: &Kit) {
    let adv_rows = if s.advanced_general_expanded {
        vec![setting_row(
            "Note auto-save delay",
            Some("Wait in milliseconds before saving private notes (100 to 5,000 ms)"),
            num_input(
                "adv-general-note-debounce",
                "Note auto-save delay milliseconds",
                &s.tuning_inputs.note_autosave_debounce_ms,
                format!("{MIN_NOTE_AUTOSAVE_DEBOUNCE_MS}..{MAX_NOTE_AUTOSAVE_DEBOUNCE_MS}"),
                84.0,
                k,
                |st| &mut st.tuning_inputs.note_autosave_debounce_ms,
                |st, explicit| st.save_general_advanced_tuning(explicit),
            ),
            k,
        )]
    } else {
        Vec::new()
    };

    append_advanced_rows(
        rows,
        "adv-general-toggle",
        s.advanced_general_expanded,
        s.tuning_inputs.general_error.as_deref(),
        k,
        |st| st.advanced_general_expanded = !st.advanced_general_expanded,
        adv_rows,
    );
}

pub fn append_appearance_advanced_rows(rows: &mut Vec<El>, s: &AppState, k: &Kit) {
    let adv_rows = if s.advanced_appearance_expanded {
        vec![setting_row(
            "Toast duration",
            Some("Seconds before temporary messages fade out (1.0 to 30.0 s)"),
            num_input(
                "adv-appearance-toast-secs",
                "Toast duration seconds",
                &s.tuning_inputs.toast_duration_secs,
                format!("{MIN_TOAST_DURATION_SECS:.1}..{MAX_TOAST_DURATION_SECS:.1}"),
                76.0,
                k,
                |st| &mut st.tuning_inputs.toast_duration_secs,
                |st, explicit| st.save_appearance_advanced_tuning(explicit),
            ),
            k,
        )]
    } else {
        Vec::new()
    };

    append_advanced_rows(
        rows,
        "adv-appearance-toggle",
        s.advanced_appearance_expanded,
        s.tuning_inputs.appearance_error.as_deref(),
        k,
        |st| st.advanced_appearance_expanded = !st.advanced_appearance_expanded,
        adv_rows,
    );
}

pub fn append_inbox_advanced_rows(rows: &mut Vec<El>, s: &AppState, k: &Kit) {
    let adv_rows = if s.advanced_inbox_expanded {
        vec![setting_row(
            "Search result limit",
            Some("Maximum jobs returned by a search (50 to 2,000)"),
            num_input(
                "adv-inbox-search-limit",
                "Search result limit",
                &s.tuning_inputs.search_result_limit,
                format!("{MIN_SEARCH_RESULT_LIMIT}..{MAX_SEARCH_RESULT_LIMIT}"),
                84.0,
                k,
                |st| &mut st.tuning_inputs.search_result_limit,
                |st, explicit| st.save_inbox_advanced_tuning(explicit),
            ),
            k,
        )]
    } else {
        Vec::new()
    };

    append_advanced_rows(
        rows,
        "adv-inbox-toggle",
        s.advanced_inbox_expanded,
        s.tuning_inputs.inbox_error.as_deref(),
        k,
        |st| st.advanced_inbox_expanded = !st.advanced_inbox_expanded,
        adv_rows,
    );
}

use crate::ui::settings::{group_card, setting_row};
use crate::ui::state::{AppState, StorageAsyncEvent};
use radar_core::{
    DEFAULT_BRIDGE_PROMPT_MAX_CHARS, DEFAULT_COVERAGE_GAP_MIN_LISTINGS,
    DEFAULT_COVERAGE_GAP_OUTAGE_MINS, DEFAULT_DISCOVERY_POLL_MAX_SECS,
    DEFAULT_DISCOVERY_POLL_MIN_SECS, DEFAULT_GEMINI_HTTP_TIMEOUT_SECS,
    DEFAULT_KAFIIL_BIDS_MAX_PAGES, DEFAULT_KHAMSAT_MAX_CANDIDATE_REQUESTS,
    DEFAULT_MOSTAQL_BIDS_MAX_PAGES, DEFAULT_NAFEZLY_OFFERS_MAX_PAGES,
    DEFAULT_NOTE_AUTOSAVE_DEBOUNCE_MS, DEFAULT_PROPOSAL_LINTER_MIN_CHARS,
    DEFAULT_SEARCH_RESULT_LIMIT, DEFAULT_TOAST_DURATION_SECS, DEFAULT_TRACKED_ACTIVE_CAP,
    DEFAULT_TRACKED_ACTIVE_POLL_MAX_MINS, DEFAULT_TRACKED_ACTIVE_POLL_MIN_MINS,
    DEFAULT_TRACKED_INACTIVITY_DAYS, DEFAULT_TRACKED_MANUAL_CHECK_COOLDOWN_SECS,
    DEFAULT_TRACKED_MAX_AGE_DAYS, DEFAULT_TRACKED_SLOW_POLL_MAX_MINS,
    DEFAULT_TRACKED_SLOW_POLL_MIN_MINS, DEFAULT_TRACKED_WARNING_CAP, MAX_BRIDGE_PROMPT_MAX_CHARS,
    MAX_COVERAGE_GAP_MIN_LISTINGS, MAX_COVERAGE_GAP_OUTAGE_MINS, MAX_DISCOVERY_POLL_MAX_SECS,
    MAX_DISCOVERY_POLL_MIN_SECS, MAX_GEMINI_HTTP_TIMEOUT_SECS, MAX_NOTE_AUTOSAVE_DEBOUNCE_MS,
    MAX_PROPOSAL_LINTER_MIN_CHARS, MAX_PROPOSAL_SYNC_CAP, MAX_SEARCH_RESULT_LIMIT,
    MAX_TOAST_DURATION_SECS, MAX_TRACKED_ACTIVE_POLL_MAX_MINS, MAX_TRACKED_ACTIVE_POLL_MIN_MINS,
    MAX_TRACKED_CAP, MAX_TRACKED_INACTIVITY_DAYS, MAX_TRACKED_MANUAL_CHECK_COOLDOWN_SECS,
    MAX_TRACKED_MAX_AGE_DAYS, MAX_TRACKED_SLOW_POLL_MAX_MINS, MAX_TRACKED_SLOW_POLL_MIN_MINS,
    MIN_BRIDGE_PROMPT_MAX_CHARS, MIN_COVERAGE_GAP_MIN_LISTINGS, MIN_COVERAGE_GAP_OUTAGE_MINS,
    MIN_DISCOVERY_POLL_SECS, MIN_GEMINI_HTTP_TIMEOUT_SECS, MIN_NOTE_AUTOSAVE_DEBOUNCE_MS,
    MIN_PROPOSAL_LINTER_MIN_CHARS, MIN_PROPOSAL_SYNC_CAP, MIN_SEARCH_RESULT_LIMIT,
    MIN_TOAST_DURATION_SECS, MIN_TRACKED_ACTIVE_POLL_MINS, MIN_TRACKED_CAP,
    MIN_TRACKED_INACTIVITY_DAYS, MIN_TRACKED_MANUAL_CHECK_COOLDOWN_SECS, MIN_TRACKED_MAX_AGE_DAYS,
    MIN_TRACKED_SLOW_POLL_MINS, MonitoringMode, ServerTuning, TuningSettings,
};
use rune::{El, TextEdit, col, row, spacer, text};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Kit, TextInput};
use rune_theme_opencode::icons as ic;
use std::sync::Arc;

/// Editable draft inputs and per-group error banners for collapsible Settings -> Advanced sections (#96).
pub struct TuningInputs {
    // Server
    pub discovery_poll_min_secs: TextEdit,
    pub discovery_poll_max_secs: TextEdit,
    pub coverage_gap_outage_mins: TextEdit,
    pub coverage_gap_min_listings: TextEdit,
    pub server_error: Option<String>,
    // Sources
    pub tracked_warning_cap: TextEdit,
    pub tracked_active_cap: TextEdit,
    pub tracked_active_poll_min_mins: TextEdit,
    pub tracked_active_poll_max_mins: TextEdit,
    pub tracked_slow_poll_min_mins: TextEdit,
    pub tracked_slow_poll_max_mins: TextEdit,
    pub tracked_inactivity_days: TextEdit,
    pub tracked_max_age_days: TextEdit,
    pub tracked_manual_check_cooldown_secs: TextEdit,
    pub sources_error: Option<String>,
    // Providers
    pub gemini_http_timeout_secs: TextEdit,
    pub providers_error: Option<String>,
    // Bridge
    pub bridge_prompt_max_chars: TextEdit,
    pub bridge_error: Option<String>,
    // Applications
    pub mostaql_bids_max_pages: TextEdit,
    pub nafezly_offers_max_pages: TextEdit,
    pub kafiil_bids_max_pages: TextEdit,
    pub khamsat_max_candidate_requests: TextEdit,
    pub applications_error: Option<String>,
    // Drafting
    pub proposal_linter_min_chars: TextEdit,
    pub drafting_error: Option<String>,
    // Appearance
    pub note_autosave_debounce_ms: TextEdit,
    pub toast_duration_secs: TextEdit,
    pub search_result_limit: TextEdit,
    pub appearance_error: Option<String>,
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
            sources_error: None,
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
            applications_error: None,
            proposal_linter_min_chars: TextEdit::new(c.proposal_linter_min_chars.to_string()),
            drafting_error: None,
            note_autosave_debounce_ms: TextEdit::new(c.note_autosave_debounce_ms.to_string()),
            toast_duration_secs: TextEdit::new(fmt_toast(c.toast_duration_secs)),
            search_result_limit: TextEdit::new(c.search_result_limit.to_string()),
            appearance_error: None,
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
        self.sources_error = None;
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

    pub fn sync_applications(&mut self, t: &TuningSettings) {
        let c = t.clamped();
        self.mostaql_bids_max_pages = TextEdit::new(c.mostaql_bids_max_pages.to_string());
        self.nafezly_offers_max_pages = TextEdit::new(c.nafezly_offers_max_pages.to_string());
        self.kafiil_bids_max_pages = TextEdit::new(c.kafiil_bids_max_pages.to_string());
        self.khamsat_max_candidate_requests =
            TextEdit::new(c.khamsat_max_candidate_requests.to_string());
        self.applications_error = None;
    }

    pub fn sync_drafting(&mut self, t: &TuningSettings) {
        self.proposal_linter_min_chars =
            TextEdit::new(t.clamped().proposal_linter_min_chars.to_string());
        self.drafting_error = None;
    }

    pub fn sync_appearance(&mut self, t: &TuningSettings) {
        let c = t.clamped();
        self.note_autosave_debounce_ms = TextEdit::new(c.note_autosave_debounce_ms.to_string());
        self.toast_duration_secs = TextEdit::new(fmt_toast(c.toast_duration_secs));
        self.search_result_limit = TextEdit::new(c.search_result_limit.to_string());
        self.appearance_error = None;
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

fn persist_and_maybe_sync_server(app: &mut AppState, label: &'static str, clamped_msg: bool) {
    let clamped = app.tuning.clamped();
    app.tuning = clamped;
    if let Some(eng) = &app.engine {
        if let Err(err) = eng.store.set_tuning(&clamped) {
            app.push_toast(format!("Failed to save {label}: {err}"), None);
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
                slot.lock()
                    .expect("storage async mutex")
                    .push(StorageAsyncEvent::TuningUpdated {
                        label,
                        clamped: clamped_msg,
                        server_result,
                    });
                eng_c.notify_ui_domains(crate::engine::UiDirty::HEALTH);
            });
            return;
        }
    }
    if clamped_msg {
        app.push_toast(format!("{label} saved (clamped to safe bounds)"), None);
    } else {
        app.push_toast(format!("{label} saved"), None);
    }
}

fn persist_local_tuning(app: &mut AppState, label: &'static str, clamped_msg: bool) {
    let clamped = app.tuning.clamped();
    app.tuning = clamped;
    if let Some(eng) = &app.engine
        && let Err(err) = eng.store.set_tuning(&clamped)
    {
        app.push_toast(format!("Failed to save {label}: {err}"), None);
        return;
    }
    if clamped_msg {
        app.push_toast(format!("{label} saved (clamped to safe bounds)"), None);
    } else {
        app.push_toast(format!("{label} saved"), None);
    }
}

impl AppState {
    pub fn save_server_advanced_tuning(&mut self) {
        let min_s = match parse_u64(
            &self.tuning_inputs.discovery_poll_min_secs,
            "Discovery poll min",
        ) {
            Ok(v) => v,
            Err(e) => {
                self.tuning_inputs.server_error = Some(e.clone());
                self.push_toast(e, None);
                return;
            }
        };
        let max_s = match parse_u64(
            &self.tuning_inputs.discovery_poll_max_secs,
            "Discovery poll max",
        ) {
            Ok(v) => v,
            Err(e) => {
                self.tuning_inputs.server_error = Some(e.clone());
                self.push_toast(e, None);
                return;
            }
        };
        let outage_m = match parse_u64(
            &self.tuning_inputs.coverage_gap_outage_mins,
            "Coverage-gap threshold",
        ) {
            Ok(v) => v,
            Err(e) => {
                self.tuning_inputs.server_error = Some(e.clone());
                self.push_toast(e, None);
                return;
            }
        };
        let min_listings = match parse_u32(
            &self.tuning_inputs.coverage_gap_min_listings,
            "Coverage-gap min listings",
        ) {
            Ok(v) => v,
            Err(e) => {
                self.tuning_inputs.server_error = Some(e.clone());
                self.push_toast(e, None);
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
        self.tuning.server = clamped;
        self.tuning_inputs.sync_server_discovery(&clamped);
        persist_and_maybe_sync_server(self, "Server tuning", was_clamped);
    }

    pub fn reset_server_advanced_tuning(&mut self) {
        self.tuning.server.reset_discovery();
        let s = self.tuning.server;
        self.tuning_inputs.sync_server_discovery(&s);
        persist_and_maybe_sync_server(self, "Server tuning reset to defaults", false);
    }

    pub fn save_sources_advanced_tuning(&mut self) {
        let warning_cap = match parse_u32(
            &self.tuning_inputs.tracked_warning_cap,
            "Tracked warning cap",
        ) {
            Ok(v) => v,
            Err(e) => {
                self.tuning_inputs.sources_error = Some(e.clone());
                self.push_toast(e, None);
                return;
            }
        };
        let active_cap =
            match parse_u32(&self.tuning_inputs.tracked_active_cap, "Active tracked cap") {
                Ok(v) => v,
                Err(e) => {
                    self.tuning_inputs.sources_error = Some(e.clone());
                    self.push_toast(e, None);
                    return;
                }
            };
        let active_min = match parse_u32(
            &self.tuning_inputs.tracked_active_poll_min_mins,
            "Active poll min",
        ) {
            Ok(v) => v,
            Err(e) => {
                self.tuning_inputs.sources_error = Some(e.clone());
                self.push_toast(e, None);
                return;
            }
        };
        let active_max = match parse_u32(
            &self.tuning_inputs.tracked_active_poll_max_mins,
            "Active poll max",
        ) {
            Ok(v) => v,
            Err(e) => {
                self.tuning_inputs.sources_error = Some(e.clone());
                self.push_toast(e, None);
                return;
            }
        };
        let slow_min = match parse_u32(
            &self.tuning_inputs.tracked_slow_poll_min_mins,
            "Slow poll min",
        ) {
            Ok(v) => v,
            Err(e) => {
                self.tuning_inputs.sources_error = Some(e.clone());
                self.push_toast(e, None);
                return;
            }
        };
        let slow_max = match parse_u32(
            &self.tuning_inputs.tracked_slow_poll_max_mins,
            "Slow poll max",
        ) {
            Ok(v) => v,
            Err(e) => {
                self.tuning_inputs.sources_error = Some(e.clone());
                self.push_toast(e, None);
                return;
            }
        };
        let inactivity_days = match parse_u32(
            &self.tuning_inputs.tracked_inactivity_days,
            "Inactivity cap",
        ) {
            Ok(v) => v,
            Err(e) => {
                self.tuning_inputs.sources_error = Some(e.clone());
                self.push_toast(e, None);
                return;
            }
        };
        let max_age_days = match parse_u32(&self.tuning_inputs.tracked_max_age_days, "Max age cap")
        {
            Ok(v) => v,
            Err(e) => {
                self.tuning_inputs.sources_error = Some(e.clone());
                self.push_toast(e, None);
                return;
            }
        };
        let cooldown_secs = match parse_u64(
            &self.tuning_inputs.tracked_manual_check_cooldown_secs,
            "Manual check cooldown",
        ) {
            Ok(v) => v,
            Err(e) => {
                self.tuning_inputs.sources_error = Some(e.clone());
                self.push_toast(e, None);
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
        self.tuning.server = clamped;
        self.tuning_inputs.sync_server_tracking(&clamped);
        persist_and_maybe_sync_server(self, "Tracking tuning", was_clamped);
    }

    pub fn reset_sources_advanced_tuning(&mut self) {
        self.tuning.server.reset_tracking();
        let s = self.tuning.server;
        self.tuning_inputs.sync_server_tracking(&s);
        persist_and_maybe_sync_server(self, "Tracking tuning reset to defaults", false);
    }

    pub fn save_providers_advanced_tuning(&mut self) {
        let timeout = match parse_u64(
            &self.tuning_inputs.gemini_http_timeout_secs,
            "Gemini HTTP timeout",
        ) {
            Ok(v) => v,
            Err(e) => {
                self.tuning_inputs.providers_error = Some(e.clone());
                self.push_toast(e, None);
                return;
            }
        };
        let mut next = self.tuning;
        next.gemini_http_timeout_secs = timeout;
        let clamped = next.clamped();
        let was_clamped = clamped.gemini_http_timeout_secs != timeout;
        self.tuning = clamped;
        self.tuning_inputs.sync_providers(&clamped);
        persist_local_tuning(self, "Provider tuning", was_clamped);
    }

    pub fn reset_providers_advanced_tuning(&mut self) {
        self.tuning.reset_providers();
        let t = self.tuning;
        self.tuning_inputs.sync_providers(&t);
        persist_local_tuning(self, "Provider tuning reset to defaults", false);
    }

    pub fn reset_gemini_privacy_confirmation(&mut self) {
        self.ai_settings.gemini_privacy_confirmed = false;
        if let Some(eng) = &self.engine
            && let Err(err) = eng.store.update_ai_settings(&self.ai_settings)
        {
            self.push_toast(
                format!("Failed to reset Gemini privacy confirmation: {err}"),
                None,
            );
            return;
        }
        self.push_toast("Gemini privacy confirmation reset", None);
    }

    pub fn save_bridge_advanced_tuning(&mut self) {
        let max_chars = match parse_u32(
            &self.tuning_inputs.bridge_prompt_max_chars,
            "Bridge prompt character cap",
        ) {
            Ok(v) => v,
            Err(e) => {
                self.tuning_inputs.bridge_error = Some(e.clone());
                self.push_toast(e, None);
                return;
            }
        };
        let mut next = self.tuning;
        next.bridge_prompt_max_chars = max_chars;
        let clamped = next.clamped();
        let was_clamped = clamped.bridge_prompt_max_chars != max_chars;
        self.tuning = clamped;
        self.tuning_inputs.sync_bridge(&clamped);
        persist_local_tuning(self, "Bridge tuning", was_clamped);
    }

    pub fn reset_bridge_advanced_tuning(&mut self) {
        self.tuning.reset_bridge();
        let t = self.tuning;
        self.tuning_inputs.sync_bridge(&t);
        persist_local_tuning(self, "Bridge tuning reset to defaults", false);
    }

    pub fn save_applications_advanced_tuning(&mut self) {
        let mostaql = match parse_u32(
            &self.tuning_inputs.mostaql_bids_max_pages,
            "Mostaql bids max pages",
        ) {
            Ok(v) => v,
            Err(e) => {
                self.tuning_inputs.applications_error = Some(e.clone());
                self.push_toast(e, None);
                return;
            }
        };
        let nafezly = match parse_u32(
            &self.tuning_inputs.nafezly_offers_max_pages,
            "Nafezly offers max pages",
        ) {
            Ok(v) => v,
            Err(e) => {
                self.tuning_inputs.applications_error = Some(e.clone());
                self.push_toast(e, None);
                return;
            }
        };
        let kafiil = match parse_u32(
            &self.tuning_inputs.kafiil_bids_max_pages,
            "Kafiil bids max pages",
        ) {
            Ok(v) => v,
            Err(e) => {
                self.tuning_inputs.applications_error = Some(e.clone());
                self.push_toast(e, None);
                return;
            }
        };
        let khamsat = match parse_u32(
            &self.tuning_inputs.khamsat_max_candidate_requests,
            "Khamsat candidate request cap",
        ) {
            Ok(v) => v,
            Err(e) => {
                self.tuning_inputs.applications_error = Some(e.clone());
                self.push_toast(e, None);
                return;
            }
        };

        let mut next = self.tuning;
        next.mostaql_bids_max_pages = mostaql;
        next.nafezly_offers_max_pages = nafezly;
        next.kafiil_bids_max_pages = kafiil;
        next.khamsat_max_candidate_requests = khamsat;
        let clamped = next.clamped();
        let was_clamped = clamped != next;
        self.tuning = clamped;
        self.tuning_inputs.sync_applications(&clamped);
        persist_local_tuning(self, "Proposal sync caps", was_clamped);
    }

    pub fn reset_applications_advanced_tuning(&mut self) {
        self.tuning.reset_proposal_sync();
        let t = self.tuning;
        self.tuning_inputs.sync_applications(&t);
        persist_local_tuning(self, "Proposal sync caps reset to defaults", false);
    }

    pub fn save_drafting_advanced_tuning(&mut self) {
        let min_chars = match parse_u32(
            &self.tuning_inputs.proposal_linter_min_chars,
            "Proposal linter min length",
        ) {
            Ok(v) => v,
            Err(e) => {
                self.tuning_inputs.drafting_error = Some(e.clone());
                self.push_toast(e, None);
                return;
            }
        };
        let mut next = self.tuning;
        next.proposal_linter_min_chars = min_chars;
        let clamped = next.clamped();
        let was_clamped = clamped.proposal_linter_min_chars != min_chars;
        self.tuning = clamped;
        self.tuning_inputs.sync_drafting(&clamped);
        persist_local_tuning(self, "Drafting tuning", was_clamped);
    }

    pub fn reset_drafting_advanced_tuning(&mut self) {
        self.tuning.reset_drafting();
        let t = self.tuning;
        self.tuning_inputs.sync_drafting(&t);
        persist_local_tuning(self, "Drafting tuning reset to defaults", false);
    }

    pub fn save_appearance_advanced_tuning(&mut self) {
        let debounce_ms = match parse_u64(
            &self.tuning_inputs.note_autosave_debounce_ms,
            "Note auto-save debounce",
        ) {
            Ok(v) => v,
            Err(e) => {
                self.tuning_inputs.appearance_error = Some(e.clone());
                self.push_toast(e, None);
                return;
            }
        };
        let toast_secs = match parse_f64(&self.tuning_inputs.toast_duration_secs, "Toast duration")
        {
            Ok(v) => v,
            Err(e) => {
                self.tuning_inputs.appearance_error = Some(e.clone());
                self.push_toast(e, None);
                return;
            }
        };
        let search_limit = match parse_u32(
            &self.tuning_inputs.search_result_limit,
            "Search result limit",
        ) {
            Ok(v) => v,
            Err(e) => {
                self.tuning_inputs.appearance_error = Some(e.clone());
                self.push_toast(e, None);
                return;
            }
        };

        let mut next = self.tuning;
        next.note_autosave_debounce_ms = debounce_ms;
        next.toast_duration_secs = toast_secs;
        next.search_result_limit = search_limit;
        let clamped = next.clamped();
        let was_clamped = clamped.note_autosave_debounce_ms != debounce_ms
            || (clamped.toast_duration_secs - toast_secs).abs() > 1e-9
            || clamped.search_result_limit != search_limit;
        self.tuning = clamped;
        self.tuning_inputs.sync_appearance(&clamped);
        persist_local_tuning(self, "Appearance tuning", was_clamped);
    }

    pub fn reset_appearance_advanced_tuning(&mut self) {
        self.tuning.reset_appearance();
        let t = self.tuning;
        self.tuning_inputs.sync_appearance(&t);
        persist_local_tuning(self, "Appearance tuning reset to defaults", false);
    }
}

#[allow(clippy::too_many_arguments)]
fn collapsible_advanced_section(
    toggle_key: &'static str,
    body_key: &'static str,
    reset_key: &'static str,
    save_key: &'static str,
    expanded: bool,
    customized: bool,
    error: Option<&str>,
    k: &Kit,
    on_toggle: impl Fn(&mut AppState) + 'static,
    on_reset: impl Fn(&mut AppState) + 'static,
    on_save: impl Fn(&mut AppState) + 'static,
    rows: Vec<El>,
) -> El {
    let toggle_btn = Button::new("Advanced")
        .icon(if expanded {
            &ic::CHEVRON_DOWN
        } else {
            &ic::CHEVRON_RIGHT
        })
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .on_press(on_toggle)
        .build(k)
        .key(toggle_key);

    let mut header_row = row()
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .center_y()
        .child(toggle_btn);
    if customized {
        header_row = header_row.child(
            Badge::new("Customized")
                .variant(BadgeVariant::Subtle)
                .build(k),
        );
    }
    if expanded {
        header_row = header_row
            .child(spacer())
            .child(
                Button::new("Reset to defaults")
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .on_press(on_reset)
                    .build(k)
                    .key(reset_key),
            )
            .child(
                Button::new("Save")
                    .variant(ButtonVariant::Neutral)
                    .control_size(ControlSize::Small)
                    .on_press(on_save)
                    .build(k)
                    .key(save_key),
            );
    }

    let mut section = col().w_full().min_w(0.0).gap(8.0).pt(4.0).child(header_row);
    if expanded {
        if let Some(err) = error {
            section = section.child(
                text(err.to_string())
                    .font(k.ty.small)
                    .color(crate::ui::theme::danger_color(k))
                    .wrap(),
            );
        }
        section = section.child(group_card(k, rows).key(body_key));
    }
    section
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
    on_submit: impl Fn(&mut AppState) + 'static,
) -> El {
    TextInput::new(edit)
        .label(label)
        .placeholder(placeholder)
        .width(Some(width))
        .on_edit(accessor)
        .on_submit(move |st: &mut AppState, _| on_submit(st))
        .build(k)
        .key(key)
}

pub fn server_advanced_section(s: &AppState, k: &Kit) -> El {
    let t = &s.tuning.server;
    let customized = t.discovery_poll_min_secs != DEFAULT_DISCOVERY_POLL_MIN_SECS
        || t.discovery_poll_max_secs != DEFAULT_DISCOVERY_POLL_MAX_SECS
        || t.coverage_gap_outage_mins != DEFAULT_COVERAGE_GAP_OUTAGE_MINS
        || t.coverage_gap_min_listings != DEFAULT_COVERAGE_GAP_MIN_LISTINGS;

    let rows = if s.advanced_server_expanded {
        vec![
            setting_row(
                "Discovery poll interval (sec)",
                Some("Jittered polling bounds per platform (min floor 20s, max 300/600s)"),
                row()
                    .gap(6.0)
                    .center_y()
                    .child(num_input(
                        "adv-server-poll-min",
                        "Discovery poll min seconds",
                        &s.tuning_inputs.discovery_poll_min_secs,
                        format!("{MIN_DISCOVERY_POLL_SECS}..{MAX_DISCOVERY_POLL_MIN_SECS}"),
                        68.0,
                        k,
                        |st| &mut st.tuning_inputs.discovery_poll_min_secs,
                        |st| st.save_server_advanced_tuning(),
                    ))
                    .child(text("–").font(k.ty.ui).color(k.c.text_faint))
                    .child(num_input(
                        "adv-server-poll-max",
                        "Discovery poll max seconds",
                        &s.tuning_inputs.discovery_poll_max_secs,
                        format!("{MIN_DISCOVERY_POLL_SECS}..{MAX_DISCOVERY_POLL_MAX_SECS}"),
                        68.0,
                        k,
                        |st| &mut st.tuning_inputs.discovery_poll_max_secs,
                        |st| st.save_server_advanced_tuning(),
                    )),
                k,
            ),
            setting_row(
                "Coverage-gap outage threshold (min)",
                Some("Minimum silent interval before warning of a poll outage (1–120 min)"),
                num_input(
                    "adv-server-gap-mins",
                    "Coverage-gap outage threshold minutes",
                    &s.tuning_inputs.coverage_gap_outage_mins,
                    format!("{MIN_COVERAGE_GAP_OUTAGE_MINS}..{MAX_COVERAGE_GAP_OUTAGE_MINS}"),
                    76.0,
                    k,
                    |st| &mut st.tuning_inputs.coverage_gap_outage_mins,
                    |st| st.save_server_advanced_tuning(),
                ),
                k,
            ),
            setting_row(
                "Coverage-gap min listings",
                Some("Minimum non-pinned listings required for zero-overlap alerts (3–100)"),
                num_input(
                    "adv-server-gap-listings",
                    "Coverage-gap minimum listings",
                    &s.tuning_inputs.coverage_gap_min_listings,
                    format!("{MIN_COVERAGE_GAP_MIN_LISTINGS}..{MAX_COVERAGE_GAP_MIN_LISTINGS}"),
                    76.0,
                    k,
                    |st| &mut st.tuning_inputs.coverage_gap_min_listings,
                    |st| st.save_server_advanced_tuning(),
                ),
                k,
            ),
        ]
    } else {
        Vec::new()
    };

    collapsible_advanced_section(
        "adv-server-toggle",
        "adv-server-body",
        "adv-server-reset",
        "adv-server-save",
        s.advanced_server_expanded,
        customized,
        s.tuning_inputs.server_error.as_deref(),
        k,
        |st| st.advanced_server_expanded = !st.advanced_server_expanded,
        |st| st.reset_server_advanced_tuning(),
        |st| st.save_server_advanced_tuning(),
        rows,
    )
}

pub fn sources_advanced_section(s: &AppState, k: &Kit) -> El {
    let t = &s.tuning.server;
    let customized = t.tracked_warning_cap != DEFAULT_TRACKED_WARNING_CAP
        || t.tracked_active_cap != DEFAULT_TRACKED_ACTIVE_CAP
        || t.tracked_active_poll_min_mins != DEFAULT_TRACKED_ACTIVE_POLL_MIN_MINS
        || t.tracked_active_poll_max_mins != DEFAULT_TRACKED_ACTIVE_POLL_MAX_MINS
        || t.tracked_slow_poll_min_mins != DEFAULT_TRACKED_SLOW_POLL_MIN_MINS
        || t.tracked_slow_poll_max_mins != DEFAULT_TRACKED_SLOW_POLL_MAX_MINS
        || t.tracked_inactivity_days != DEFAULT_TRACKED_INACTIVITY_DAYS
        || t.tracked_max_age_days != DEFAULT_TRACKED_MAX_AGE_DAYS
        || t.tracked_manual_check_cooldown_secs != DEFAULT_TRACKED_MANUAL_CHECK_COOLDOWN_SECS;

    let rows = if s.advanced_sources_expanded {
        vec![
            setting_row(
                "Tracked caps (warning / active)",
                Some("Warn at soft cap, reject new watches at hard cap (1–100)"),
                row()
                    .gap(6.0)
                    .center_y()
                    .child(num_input(
                        "adv-sources-warn-cap",
                        "Tracked warning cap",
                        &s.tuning_inputs.tracked_warning_cap,
                        format!("{MIN_TRACKED_CAP}..{MAX_TRACKED_CAP}"),
                        68.0,
                        k,
                        |st| &mut st.tuning_inputs.tracked_warning_cap,
                        |st| st.save_sources_advanced_tuning(),
                    ))
                    .child(text("/").font(k.ty.ui).color(k.c.text_faint))
                    .child(num_input(
                        "adv-sources-active-cap",
                        "Active tracked cap",
                        &s.tuning_inputs.tracked_active_cap,
                        format!("{MIN_TRACKED_CAP}..{MAX_TRACKED_CAP}"),
                        68.0,
                        k,
                        |st| &mut st.tuning_inputs.tracked_active_cap,
                        |st| st.save_sources_advanced_tuning(),
                    )),
                k,
            ),
            setting_row(
                "Active poll interval (min)",
                Some("Jittered polling bounds for active watches (1–120 / 240 min)"),
                row()
                    .gap(6.0)
                    .center_y()
                    .child(num_input(
                        "adv-sources-active-poll-min",
                        "Active poll min minutes",
                        &s.tuning_inputs.tracked_active_poll_min_mins,
                        format!(
                            "{MIN_TRACKED_ACTIVE_POLL_MINS}..{MAX_TRACKED_ACTIVE_POLL_MIN_MINS}"
                        ),
                        68.0,
                        k,
                        |st| &mut st.tuning_inputs.tracked_active_poll_min_mins,
                        |st| st.save_sources_advanced_tuning(),
                    ))
                    .child(text("–").font(k.ty.ui).color(k.c.text_faint))
                    .child(num_input(
                        "adv-sources-active-poll-max",
                        "Active poll max minutes",
                        &s.tuning_inputs.tracked_active_poll_max_mins,
                        format!(
                            "{MIN_TRACKED_ACTIVE_POLL_MINS}..{MAX_TRACKED_ACTIVE_POLL_MAX_MINS}"
                        ),
                        68.0,
                        k,
                        |st| &mut st.tuning_inputs.tracked_active_poll_max_mins,
                        |st| st.save_sources_advanced_tuning(),
                    )),
                k,
            ),
            setting_row(
                "Slow poll interval (min)",
                Some("Jittered polling bounds for closed-applied watches (5–360 / 720 min)"),
                row()
                    .gap(6.0)
                    .center_y()
                    .child(num_input(
                        "adv-sources-slow-poll-min",
                        "Slow poll min minutes",
                        &s.tuning_inputs.tracked_slow_poll_min_mins,
                        format!("{MIN_TRACKED_SLOW_POLL_MINS}..{MAX_TRACKED_SLOW_POLL_MIN_MINS}"),
                        68.0,
                        k,
                        |st| &mut st.tuning_inputs.tracked_slow_poll_min_mins,
                        |st| st.save_sources_advanced_tuning(),
                    ))
                    .child(text("–").font(k.ty.ui).color(k.c.text_faint))
                    .child(num_input(
                        "adv-sources-slow-poll-max",
                        "Slow poll max minutes",
                        &s.tuning_inputs.tracked_slow_poll_max_mins,
                        format!("{MIN_TRACKED_SLOW_POLL_MINS}..{MAX_TRACKED_SLOW_POLL_MAX_MINS}"),
                        68.0,
                        k,
                        |st| &mut st.tuning_inputs.tracked_slow_poll_max_mins,
                        |st| st.save_sources_advanced_tuning(),
                    )),
                k,
            ),
            setting_row(
                "Tracked age limits (idle / max days)",
                Some("Auto-stop inactive active watches or old watches (1–180 / 365 days)"),
                row()
                    .gap(6.0)
                    .center_y()
                    .child(num_input(
                        "adv-sources-inactivity-days",
                        "Tracked inactivity days",
                        &s.tuning_inputs.tracked_inactivity_days,
                        format!("{MIN_TRACKED_INACTIVITY_DAYS}..{MAX_TRACKED_INACTIVITY_DAYS}"),
                        68.0,
                        k,
                        |st| &mut st.tuning_inputs.tracked_inactivity_days,
                        |st| st.save_sources_advanced_tuning(),
                    ))
                    .child(text("/").font(k.ty.ui).color(k.c.text_faint))
                    .child(num_input(
                        "adv-sources-max-age-days",
                        "Tracked max age days",
                        &s.tuning_inputs.tracked_max_age_days,
                        format!("{MIN_TRACKED_MAX_AGE_DAYS}..{MAX_TRACKED_MAX_AGE_DAYS}"),
                        68.0,
                        k,
                        |st| &mut st.tuning_inputs.tracked_max_age_days,
                        |st| st.save_sources_advanced_tuning(),
                    )),
                k,
            ),
            setting_row(
                "Manual check cooldown (sec)",
                Some("Minimum wait between manual Check now actions (10–600 sec)"),
                num_input(
                    "adv-sources-cooldown-secs",
                    "Tracked manual check cooldown seconds",
                    &s.tuning_inputs.tracked_manual_check_cooldown_secs,
                    format!(
                        "{MIN_TRACKED_MANUAL_CHECK_COOLDOWN_SECS}..{MAX_TRACKED_MANUAL_CHECK_COOLDOWN_SECS}"
                    ),
                    76.0,
                    k,
                    |st| &mut st.tuning_inputs.tracked_manual_check_cooldown_secs,
                    |st| st.save_sources_advanced_tuning(),
                ),
                k,
            ),
        ]
    } else {
        Vec::new()
    };

    collapsible_advanced_section(
        "adv-sources-toggle",
        "adv-sources-body",
        "adv-sources-reset",
        "adv-sources-save",
        s.advanced_sources_expanded,
        customized,
        s.tuning_inputs.sources_error.as_deref(),
        k,
        |st| st.advanced_sources_expanded = !st.advanced_sources_expanded,
        |st| st.reset_sources_advanced_tuning(),
        |st| st.save_sources_advanced_tuning(),
        rows,
    )
}

pub fn providers_advanced_section(s: &AppState, k: &Kit) -> El {
    let customized = s.tuning.gemini_http_timeout_secs != DEFAULT_GEMINI_HTTP_TIMEOUT_SECS;
    let rows = if s.advanced_providers_expanded {
        vec![
            setting_row(
                "Gemini HTTP timeout (sec)",
                Some("Request timeout for drafting, estimation, and connection tests (5–300 sec)"),
                num_input(
                    "adv-providers-gemini-timeout",
                    "Gemini HTTP timeout seconds",
                    &s.tuning_inputs.gemini_http_timeout_secs,
                    format!("{MIN_GEMINI_HTTP_TIMEOUT_SECS}..{MAX_GEMINI_HTTP_TIMEOUT_SECS}"),
                    76.0,
                    k,
                    |st| &mut st.tuning_inputs.gemini_http_timeout_secs,
                    |st| st.save_providers_advanced_tuning(),
                ),
                k,
            ),
            setting_row(
                "Reset Gemini privacy confirmation",
                Some("Clears consent so Radar asks again before sending job text to Gemini"),
                Button::new("Reset confirmation")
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

    collapsible_advanced_section(
        "adv-providers-toggle",
        "adv-providers-body",
        "adv-providers-reset",
        "adv-providers-save",
        s.advanced_providers_expanded,
        customized,
        s.tuning_inputs.providers_error.as_deref(),
        k,
        |st| st.advanced_providers_expanded = !st.advanced_providers_expanded,
        |st| st.reset_providers_advanced_tuning(),
        |st| st.save_providers_advanced_tuning(),
        rows,
    )
}

pub fn bridge_advanced_section(s: &AppState, k: &Kit) -> El {
    let customized = s.tuning.bridge_prompt_max_chars != DEFAULT_BRIDGE_PROMPT_MAX_CHARS;
    let rows = if s.advanced_bridge_expanded {
        vec![setting_row(
            "Bridge prompt character cap",
            Some("Maximum characters sent over the loopback browser bridge (2,000–100,000)"),
            num_input(
                "adv-bridge-prompt-cap",
                "Bridge prompt character cap",
                &s.tuning_inputs.bridge_prompt_max_chars,
                format!("{MIN_BRIDGE_PROMPT_MAX_CHARS}..{MAX_BRIDGE_PROMPT_MAX_CHARS}"),
                92.0,
                k,
                |st| &mut st.tuning_inputs.bridge_prompt_max_chars,
                |st| st.save_bridge_advanced_tuning(),
            ),
            k,
        )]
    } else {
        Vec::new()
    };

    collapsible_advanced_section(
        "adv-bridge-toggle",
        "adv-bridge-body",
        "adv-bridge-reset",
        "adv-bridge-save",
        s.advanced_bridge_expanded,
        customized,
        s.tuning_inputs.bridge_error.as_deref(),
        k,
        |st| st.advanced_bridge_expanded = !st.advanced_bridge_expanded,
        |st| st.reset_bridge_advanced_tuning(),
        |st| st.save_bridge_advanced_tuning(),
        rows,
    )
}

pub fn applications_advanced_section(s: &AppState, k: &Kit) -> El {
    let t = &s.tuning;
    let customized = t.mostaql_bids_max_pages != DEFAULT_MOSTAQL_BIDS_MAX_PAGES
        || t.nafezly_offers_max_pages != DEFAULT_NAFEZLY_OFFERS_MAX_PAGES
        || t.kafiil_bids_max_pages != DEFAULT_KAFIIL_BIDS_MAX_PAGES
        || t.khamsat_max_candidate_requests != DEFAULT_KHAMSAT_MAX_CANDIDATE_REQUESTS;

    let rows = if s.advanced_applications_expanded {
        vec![
            setting_row(
                "Mostaql bids max pages",
                Some("Pagination cap per Mostaql proposal sync (1–50)"),
                num_input(
                    "adv-apps-mostaql-pages",
                    "Mostaql bids max pages",
                    &s.tuning_inputs.mostaql_bids_max_pages,
                    format!("{MIN_PROPOSAL_SYNC_CAP}..{MAX_PROPOSAL_SYNC_CAP}"),
                    68.0,
                    k,
                    |st| &mut st.tuning_inputs.mostaql_bids_max_pages,
                    |st| st.save_applications_advanced_tuning(),
                ),
                k,
            ),
            setting_row(
                "Nafezly offers max pages",
                Some("Pagination cap per Nafezly offer bucket (1–50)"),
                num_input(
                    "adv-apps-nafezly-pages",
                    "Nafezly offers max pages",
                    &s.tuning_inputs.nafezly_offers_max_pages,
                    format!("{MIN_PROPOSAL_SYNC_CAP}..{MAX_PROPOSAL_SYNC_CAP}"),
                    68.0,
                    k,
                    |st| &mut st.tuning_inputs.nafezly_offers_max_pages,
                    |st| st.save_applications_advanced_tuning(),
                ),
                k,
            ),
            setting_row(
                "Kafiil bids max pages",
                Some("Pagination cap per Kafiil proposal sync (1–50)"),
                num_input(
                    "adv-apps-kafiil-pages",
                    "Kafiil bids max pages",
                    &s.tuning_inputs.kafiil_bids_max_pages,
                    format!("{MIN_PROPOSAL_SYNC_CAP}..{MAX_PROPOSAL_SYNC_CAP}"),
                    68.0,
                    k,
                    |st| &mut st.tuning_inputs.kafiil_bids_max_pages,
                    |st| st.save_applications_advanced_tuning(),
                ),
                k,
            ),
            setting_row(
                "Khamsat max candidate requests",
                Some("Max Khamsat request pages inspected per sync (1–50)"),
                num_input(
                    "adv-apps-khamsat-candidates",
                    "Khamsat max candidate requests",
                    &s.tuning_inputs.khamsat_max_candidate_requests,
                    format!("{MIN_PROPOSAL_SYNC_CAP}..{MAX_PROPOSAL_SYNC_CAP}"),
                    68.0,
                    k,
                    |st| &mut st.tuning_inputs.khamsat_max_candidate_requests,
                    |st| st.save_applications_advanced_tuning(),
                ),
                k,
            ),
        ]
    } else {
        Vec::new()
    };

    collapsible_advanced_section(
        "adv-apps-toggle",
        "adv-apps-body",
        "adv-apps-reset",
        "adv-apps-save",
        s.advanced_applications_expanded,
        customized,
        s.tuning_inputs.applications_error.as_deref(),
        k,
        |st| st.advanced_applications_expanded = !st.advanced_applications_expanded,
        |st| st.reset_applications_advanced_tuning(),
        |st| st.save_applications_advanced_tuning(),
        rows,
    )
}

pub fn drafting_advanced_section(s: &AppState, k: &Kit) -> El {
    let customized = s.tuning.proposal_linter_min_chars != DEFAULT_PROPOSAL_LINTER_MIN_CHARS;
    let rows = if s.advanced_drafting_expanded {
        vec![setting_row(
            "Proposal linter min length (chars)",
            Some("Minimum trimmed character count before flagging TooShort (10–500)"),
            num_input(
                "adv-drafting-linter-min",
                "Proposal linter minimum characters",
                &s.tuning_inputs.proposal_linter_min_chars,
                format!("{MIN_PROPOSAL_LINTER_MIN_CHARS}..{MAX_PROPOSAL_LINTER_MIN_CHARS}"),
                76.0,
                k,
                |st| &mut st.tuning_inputs.proposal_linter_min_chars,
                |st| st.save_drafting_advanced_tuning(),
            ),
            k,
        )]
    } else {
        Vec::new()
    };

    collapsible_advanced_section(
        "adv-drafting-toggle",
        "adv-drafting-body",
        "adv-drafting-reset",
        "adv-drafting-save",
        s.advanced_drafting_expanded,
        customized,
        s.tuning_inputs.drafting_error.as_deref(),
        k,
        |st| st.advanced_drafting_expanded = !st.advanced_drafting_expanded,
        |st| st.reset_drafting_advanced_tuning(),
        |st| st.save_drafting_advanced_tuning(),
        rows,
    )
}

pub fn appearance_advanced_section(s: &AppState, k: &Kit) -> El {
    let t = &s.tuning;
    let customized = t.note_autosave_debounce_ms != DEFAULT_NOTE_AUTOSAVE_DEBOUNCE_MS
        || (t.toast_duration_secs - DEFAULT_TOAST_DURATION_SECS).abs() > 0.001
        || t.search_result_limit != DEFAULT_SEARCH_RESULT_LIMIT;

    let rows = if s.advanced_appearance_expanded {
        vec![
            setting_row(
                "Note auto-save debounce (ms)",
                Some("Idle delay before persisting private job/proposal notes (100–5,000 ms)"),
                num_input(
                    "adv-appearance-note-debounce",
                    "Note auto-save debounce milliseconds",
                    &s.tuning_inputs.note_autosave_debounce_ms,
                    format!("{MIN_NOTE_AUTOSAVE_DEBOUNCE_MS}..{MAX_NOTE_AUTOSAVE_DEBOUNCE_MS}"),
                    84.0,
                    k,
                    |st| &mut st.tuning_inputs.note_autosave_debounce_ms,
                    |st| st.save_appearance_advanced_tuning(),
                ),
                k,
            ),
            setting_row(
                "Toast duration (sec)",
                Some("Auto-dismiss time for transient notifications (1.0–30.0 sec)"),
                num_input(
                    "adv-appearance-toast-secs",
                    "Toast duration seconds",
                    &s.tuning_inputs.toast_duration_secs,
                    format!("{MIN_TOAST_DURATION_SECS:.1}..{MAX_TOAST_DURATION_SECS:.1}"),
                    76.0,
                    k,
                    |st| &mut st.tuning_inputs.toast_duration_secs,
                    |st| st.save_appearance_advanced_tuning(),
                ),
                k,
            ),
            setting_row(
                "Inbox search result limit",
                Some("Maximum rows loaded per full-archive FTS5 search (50–2,000)"),
                num_input(
                    "adv-appearance-search-limit",
                    "Inbox search result limit",
                    &s.tuning_inputs.search_result_limit,
                    format!("{MIN_SEARCH_RESULT_LIMIT}..{MAX_SEARCH_RESULT_LIMIT}"),
                    84.0,
                    k,
                    |st| &mut st.tuning_inputs.search_result_limit,
                    |st| st.save_appearance_advanced_tuning(),
                ),
                k,
            ),
        ]
    } else {
        Vec::new()
    };

    collapsible_advanced_section(
        "adv-appearance-toggle",
        "adv-appearance-body",
        "adv-appearance-reset",
        "adv-appearance-save",
        s.advanced_appearance_expanded,
        customized,
        s.tuning_inputs.appearance_error.as_deref(),
        k,
        |st| st.advanced_appearance_expanded = !st.advanced_appearance_expanded,
        |st| st.reset_appearance_advanced_tuning(),
        |st| st.save_appearance_advanced_tuning(),
        rows,
    )
}

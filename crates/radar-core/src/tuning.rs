use crate::proposal::{BRIDGE_PROMPT_MAX_CHARS, GEMINI_TIMEOUT_SECS};
use crate::scoring::MIN_PROPOSAL_BODY_CHARS;
use crate::scraper_engine::{DEFAULT_COVERAGE_GAP_MIN_SECS, MIN_ZERO_OVERLAP_LISTINGS};
use crate::tracking::{
    TRACKED_ACTIVE_HARD_CAP, TRACKED_ACTIVE_POLL_MAX_SECS, TRACKED_ACTIVE_POLL_MIN_SECS,
    TRACKED_ACTIVE_WARNING_THRESHOLD, TRACKED_INACTIVITY_CAP_DAYS,
    TRACKED_MANUAL_CHECK_COOLDOWN_SECS, TRACKED_MAX_AGE_CAP_DAYS, TRACKED_SLOW_POLL_MAX_SECS,
    TRACKED_SLOW_POLL_MIN_SECS,
};
use serde::{Deserialize, Serialize};

// --- Server / Discovery bounds (hard floor 20s prevents aggressive scraping) ---
pub const DEFAULT_DISCOVERY_POLL_MIN_SECS: u64 = 30;
pub const DEFAULT_DISCOVERY_POLL_MAX_SECS: u64 = 45;
pub const MIN_DISCOVERY_POLL_SECS: u64 = 20;
pub const MAX_DISCOVERY_POLL_MIN_SECS: u64 = 300;
pub const MAX_DISCOVERY_POLL_MAX_SECS: u64 = 600;

pub const DEFAULT_COVERAGE_GAP_OUTAGE_MINS: u64 = DEFAULT_COVERAGE_GAP_MIN_SECS / 60;
pub const MIN_COVERAGE_GAP_OUTAGE_MINS: u64 = 1;
pub const MAX_COVERAGE_GAP_OUTAGE_MINS: u64 = 120;

pub const DEFAULT_COVERAGE_GAP_MIN_LISTINGS: u32 = MIN_ZERO_OVERLAP_LISTINGS as u32;
pub const MIN_COVERAGE_GAP_MIN_LISTINGS: u32 = 3;
pub const MAX_COVERAGE_GAP_MIN_LISTINGS: u32 = 100;

// --- Sources / Tracked-project bounds ---
pub const DEFAULT_TRACKED_WARNING_CAP: u32 = TRACKED_ACTIVE_WARNING_THRESHOLD as u32;
pub const DEFAULT_TRACKED_ACTIVE_CAP: u32 = TRACKED_ACTIVE_HARD_CAP as u32;
pub const MIN_TRACKED_CAP: u32 = 1;
pub const MAX_TRACKED_CAP: u32 = 100;

pub const DEFAULT_TRACKED_ACTIVE_POLL_MIN_MINS: u32 = (TRACKED_ACTIVE_POLL_MIN_SECS / 60) as u32;
pub const DEFAULT_TRACKED_ACTIVE_POLL_MAX_MINS: u32 = (TRACKED_ACTIVE_POLL_MAX_SECS / 60) as u32;
pub const MIN_TRACKED_ACTIVE_POLL_MINS: u32 = 1;
pub const MAX_TRACKED_ACTIVE_POLL_MIN_MINS: u32 = 120;
pub const MAX_TRACKED_ACTIVE_POLL_MAX_MINS: u32 = 240;

pub const DEFAULT_TRACKED_SLOW_POLL_MIN_MINS: u32 = (TRACKED_SLOW_POLL_MIN_SECS / 60) as u32;
pub const DEFAULT_TRACKED_SLOW_POLL_MAX_MINS: u32 = (TRACKED_SLOW_POLL_MAX_SECS / 60) as u32;
pub const MIN_TRACKED_SLOW_POLL_MINS: u32 = 5;
pub const MAX_TRACKED_SLOW_POLL_MIN_MINS: u32 = 360;
pub const MAX_TRACKED_SLOW_POLL_MAX_MINS: u32 = 720;

pub const DEFAULT_TRACKED_INACTIVITY_DAYS: u32 = TRACKED_INACTIVITY_CAP_DAYS as u32;
pub const MIN_TRACKED_INACTIVITY_DAYS: u32 = 1;
pub const MAX_TRACKED_INACTIVITY_DAYS: u32 = 180;

pub const DEFAULT_TRACKED_MAX_AGE_DAYS: u32 = TRACKED_MAX_AGE_CAP_DAYS as u32;
pub const MIN_TRACKED_MAX_AGE_DAYS: u32 = 1;
pub const MAX_TRACKED_MAX_AGE_DAYS: u32 = 365;

pub const DEFAULT_TRACKED_MANUAL_CHECK_COOLDOWN_SECS: u64 = TRACKED_MANUAL_CHECK_COOLDOWN_SECS;
pub const MIN_TRACKED_MANUAL_CHECK_COOLDOWN_SECS: u64 = 10;
pub const MAX_TRACKED_MANUAL_CHECK_COOLDOWN_SECS: u64 = 600;

// --- Desktop-only tuning bounds ---
pub const DEFAULT_GEMINI_HTTP_TIMEOUT_SECS: u64 = GEMINI_TIMEOUT_SECS;
pub const MIN_GEMINI_HTTP_TIMEOUT_SECS: u64 = 5;
pub const MAX_GEMINI_HTTP_TIMEOUT_SECS: u64 = 300;

pub const DEFAULT_BRIDGE_PROMPT_MAX_CHARS: u32 = BRIDGE_PROMPT_MAX_CHARS as u32;
pub const MIN_BRIDGE_PROMPT_MAX_CHARS: u32 = 2_000;
pub const MAX_BRIDGE_PROMPT_MAX_CHARS: u32 = 100_000;

pub const DEFAULT_MOSTAQL_BIDS_MAX_PAGES: u32 = 20;
pub const DEFAULT_NAFEZLY_OFFERS_MAX_PAGES: u32 = 10;
pub const DEFAULT_KAFIIL_BIDS_MAX_PAGES: u32 = 10;
pub const DEFAULT_KHAMSAT_MAX_CANDIDATE_REQUESTS: u32 = 10;
pub const MIN_PROPOSAL_SYNC_CAP: u32 = 1;
pub const MAX_PROPOSAL_SYNC_CAP: u32 = 50;

pub const DEFAULT_PROPOSAL_LINTER_MIN_CHARS: u32 = MIN_PROPOSAL_BODY_CHARS as u32;
pub const MIN_PROPOSAL_LINTER_MIN_CHARS: u32 = 10;
pub const MAX_PROPOSAL_LINTER_MIN_CHARS: u32 = 500;

pub const DEFAULT_NOTE_AUTOSAVE_DEBOUNCE_MS: u64 = 600;
pub const MIN_NOTE_AUTOSAVE_DEBOUNCE_MS: u64 = 100;
pub const MAX_NOTE_AUTOSAVE_DEBOUNCE_MS: u64 = 5_000;

pub const DEFAULT_TOAST_DURATION_SECS: f64 = 3.2;
pub const MIN_TOAST_DURATION_SECS: f64 = 1.0;
pub const MAX_TOAST_DURATION_SECS: f64 = 30.0;

pub const DEFAULT_SEARCH_RESULT_LIMIT: u32 = 500;
pub const MIN_SEARCH_RESULT_LIMIT: u32 = 50;
pub const MAX_SEARCH_RESULT_LIMIT: u32 = 2_000;

fn default_discovery_poll_min_secs() -> u64 {
    DEFAULT_DISCOVERY_POLL_MIN_SECS
}
fn default_discovery_poll_max_secs() -> u64 {
    DEFAULT_DISCOVERY_POLL_MAX_SECS
}
fn default_coverage_gap_outage_mins() -> u64 {
    DEFAULT_COVERAGE_GAP_OUTAGE_MINS
}
fn default_coverage_gap_min_listings() -> u32 {
    DEFAULT_COVERAGE_GAP_MIN_LISTINGS
}
fn default_tracked_warning_cap() -> u32 {
    DEFAULT_TRACKED_WARNING_CAP
}
fn default_tracked_active_cap() -> u32 {
    DEFAULT_TRACKED_ACTIVE_CAP
}
fn default_tracked_active_poll_min_mins() -> u32 {
    DEFAULT_TRACKED_ACTIVE_POLL_MIN_MINS
}
fn default_tracked_active_poll_max_mins() -> u32 {
    DEFAULT_TRACKED_ACTIVE_POLL_MAX_MINS
}
fn default_tracked_slow_poll_min_mins() -> u32 {
    DEFAULT_TRACKED_SLOW_POLL_MIN_MINS
}
fn default_tracked_slow_poll_max_mins() -> u32 {
    DEFAULT_TRACKED_SLOW_POLL_MAX_MINS
}
fn default_tracked_inactivity_days() -> u32 {
    DEFAULT_TRACKED_INACTIVITY_DAYS
}
fn default_tracked_max_age_days() -> u32 {
    DEFAULT_TRACKED_MAX_AGE_DAYS
}
fn default_tracked_manual_check_cooldown_secs() -> u64 {
    DEFAULT_TRACKED_MANUAL_CHECK_COOLDOWN_SECS
}
fn default_gemini_http_timeout_secs() -> u64 {
    DEFAULT_GEMINI_HTTP_TIMEOUT_SECS
}
fn default_bridge_prompt_max_chars() -> u32 {
    DEFAULT_BRIDGE_PROMPT_MAX_CHARS
}
fn default_mostaql_bids_max_pages() -> u32 {
    DEFAULT_MOSTAQL_BIDS_MAX_PAGES
}
fn default_nafezly_offers_max_pages() -> u32 {
    DEFAULT_NAFEZLY_OFFERS_MAX_PAGES
}
fn default_kafiil_bids_max_pages() -> u32 {
    DEFAULT_KAFIIL_BIDS_MAX_PAGES
}
fn default_khamsat_max_candidate_requests() -> u32 {
    DEFAULT_KHAMSAT_MAX_CANDIDATE_REQUESTS
}
fn default_proposal_linter_min_chars() -> u32 {
    DEFAULT_PROPOSAL_LINTER_MIN_CHARS
}
fn default_note_autosave_debounce_ms() -> u64 {
    DEFAULT_NOTE_AUTOSAVE_DEBOUNCE_MS
}
fn default_toast_duration_secs() -> f64 {
    DEFAULT_TOAST_DURATION_SECS
}
fn default_search_result_limit() -> u32 {
    DEFAULT_SEARCH_RESULT_LIMIT
}

/// Safe operational tuning shared by `radar-server` and local desktop scraping/tracking (#96).
///
/// Anti-bot backoff schedules, 3-strike thresholds, detail refresh cooldowns, TLS/header
/// fingerprints, wire protocol versions, bind restrictions, and SQLite PRAGMAs are intentionally
/// excluded and remain hardcoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerTuning {
    #[serde(default = "default_discovery_poll_min_secs")]
    pub discovery_poll_min_secs: u64,
    #[serde(default = "default_discovery_poll_max_secs")]
    pub discovery_poll_max_secs: u64,
    #[serde(default = "default_coverage_gap_outage_mins")]
    pub coverage_gap_outage_mins: u64,
    #[serde(default = "default_coverage_gap_min_listings")]
    pub coverage_gap_min_listings: u32,
    #[serde(default = "default_tracked_warning_cap")]
    pub tracked_warning_cap: u32,
    #[serde(default = "default_tracked_active_cap")]
    pub tracked_active_cap: u32,
    #[serde(default = "default_tracked_active_poll_min_mins")]
    pub tracked_active_poll_min_mins: u32,
    #[serde(default = "default_tracked_active_poll_max_mins")]
    pub tracked_active_poll_max_mins: u32,
    #[serde(default = "default_tracked_slow_poll_min_mins")]
    pub tracked_slow_poll_min_mins: u32,
    #[serde(default = "default_tracked_slow_poll_max_mins")]
    pub tracked_slow_poll_max_mins: u32,
    #[serde(default = "default_tracked_inactivity_days")]
    pub tracked_inactivity_days: u32,
    #[serde(default = "default_tracked_max_age_days")]
    pub tracked_max_age_days: u32,
    #[serde(default = "default_tracked_manual_check_cooldown_secs")]
    pub tracked_manual_check_cooldown_secs: u64,
}

impl Default for ServerTuning {
    fn default() -> Self {
        Self {
            discovery_poll_min_secs: DEFAULT_DISCOVERY_POLL_MIN_SECS,
            discovery_poll_max_secs: DEFAULT_DISCOVERY_POLL_MAX_SECS,
            coverage_gap_outage_mins: DEFAULT_COVERAGE_GAP_OUTAGE_MINS,
            coverage_gap_min_listings: DEFAULT_COVERAGE_GAP_MIN_LISTINGS,
            tracked_warning_cap: DEFAULT_TRACKED_WARNING_CAP,
            tracked_active_cap: DEFAULT_TRACKED_ACTIVE_CAP,
            tracked_active_poll_min_mins: DEFAULT_TRACKED_ACTIVE_POLL_MIN_MINS,
            tracked_active_poll_max_mins: DEFAULT_TRACKED_ACTIVE_POLL_MAX_MINS,
            tracked_slow_poll_min_mins: DEFAULT_TRACKED_SLOW_POLL_MIN_MINS,
            tracked_slow_poll_max_mins: DEFAULT_TRACKED_SLOW_POLL_MAX_MINS,
            tracked_inactivity_days: DEFAULT_TRACKED_INACTIVITY_DAYS,
            tracked_max_age_days: DEFAULT_TRACKED_MAX_AGE_DAYS,
            tracked_manual_check_cooldown_secs: DEFAULT_TRACKED_MANUAL_CHECK_COOLDOWN_SECS,
        }
    }
}

impl ServerTuning {
    /// Clamps every field into its safe range and enforces cross-field ordering invariants.
    pub fn clamped(self) -> Self {
        let discovery_poll_min_secs = self
            .discovery_poll_min_secs
            .clamp(MIN_DISCOVERY_POLL_SECS, MAX_DISCOVERY_POLL_MIN_SECS);
        let discovery_poll_max_secs = self
            .discovery_poll_max_secs
            .clamp(discovery_poll_min_secs, MAX_DISCOVERY_POLL_MAX_SECS);
        let coverage_gap_outage_mins = self
            .coverage_gap_outage_mins
            .clamp(MIN_COVERAGE_GAP_OUTAGE_MINS, MAX_COVERAGE_GAP_OUTAGE_MINS);
        let coverage_gap_min_listings = self
            .coverage_gap_min_listings
            .clamp(MIN_COVERAGE_GAP_MIN_LISTINGS, MAX_COVERAGE_GAP_MIN_LISTINGS);

        let tracked_active_cap = self
            .tracked_active_cap
            .clamp(MIN_TRACKED_CAP, MAX_TRACKED_CAP);
        let tracked_warning_cap = self
            .tracked_warning_cap
            .clamp(MIN_TRACKED_CAP, tracked_active_cap);

        let tracked_active_poll_min_mins = self.tracked_active_poll_min_mins.clamp(
            MIN_TRACKED_ACTIVE_POLL_MINS,
            MAX_TRACKED_ACTIVE_POLL_MIN_MINS,
        );
        let tracked_active_poll_max_mins = self.tracked_active_poll_max_mins.clamp(
            tracked_active_poll_min_mins,
            MAX_TRACKED_ACTIVE_POLL_MAX_MINS,
        );

        let tracked_slow_poll_min_mins = self
            .tracked_slow_poll_min_mins
            .clamp(MIN_TRACKED_SLOW_POLL_MINS, MAX_TRACKED_SLOW_POLL_MIN_MINS);
        let tracked_slow_poll_max_mins = self
            .tracked_slow_poll_max_mins
            .clamp(tracked_slow_poll_min_mins, MAX_TRACKED_SLOW_POLL_MAX_MINS);

        let tracked_max_age_days = self
            .tracked_max_age_days
            .clamp(MIN_TRACKED_MAX_AGE_DAYS, MAX_TRACKED_MAX_AGE_DAYS);
        let tracked_inactivity_days = self.tracked_inactivity_days.clamp(
            MIN_TRACKED_INACTIVITY_DAYS,
            tracked_max_age_days.min(MAX_TRACKED_INACTIVITY_DAYS),
        );

        let tracked_manual_check_cooldown_secs = self.tracked_manual_check_cooldown_secs.clamp(
            MIN_TRACKED_MANUAL_CHECK_COOLDOWN_SECS,
            MAX_TRACKED_MANUAL_CHECK_COOLDOWN_SECS,
        );

        Self {
            discovery_poll_min_secs,
            discovery_poll_max_secs,
            coverage_gap_outage_mins,
            coverage_gap_min_listings,
            tracked_warning_cap,
            tracked_active_cap,
            tracked_active_poll_min_mins,
            tracked_active_poll_max_mins,
            tracked_slow_poll_min_mins,
            tracked_slow_poll_max_mins,
            tracked_inactivity_days,
            tracked_max_age_days,
            tracked_manual_check_cooldown_secs,
        }
    }

    pub fn coverage_gap_outage_min_secs(&self) -> u64 {
        let c = self.clamped();
        c.coverage_gap_outage_mins.saturating_mul(60)
    }

    pub fn tracked_active_poll_min_secs(&self) -> u64 {
        u64::from(self.clamped().tracked_active_poll_min_mins).saturating_mul(60)
    }

    pub fn tracked_active_poll_max_secs(&self) -> u64 {
        u64::from(self.clamped().tracked_active_poll_max_mins).saturating_mul(60)
    }

    pub fn tracked_slow_poll_min_secs(&self) -> u64 {
        u64::from(self.clamped().tracked_slow_poll_min_mins).saturating_mul(60)
    }

    pub fn tracked_slow_poll_max_secs(&self) -> u64 {
        u64::from(self.clamped().tracked_slow_poll_max_mins).saturating_mul(60)
    }

    /// Resets discovery polling and coverage-gap settings to defaults.
    pub fn reset_discovery(&mut self) {
        self.discovery_poll_min_secs = DEFAULT_DISCOVERY_POLL_MIN_SECS;
        self.discovery_poll_max_secs = DEFAULT_DISCOVERY_POLL_MAX_SECS;
        self.coverage_gap_outage_mins = DEFAULT_COVERAGE_GAP_OUTAGE_MINS;
        self.coverage_gap_min_listings = DEFAULT_COVERAGE_GAP_MIN_LISTINGS;
    }

    /// Resets tracked-project caps, intervals, age limits, and manual check cooldown to defaults.
    pub fn reset_tracking(&mut self) {
        self.tracked_warning_cap = DEFAULT_TRACKED_WARNING_CAP;
        self.tracked_active_cap = DEFAULT_TRACKED_ACTIVE_CAP;
        self.tracked_active_poll_min_mins = DEFAULT_TRACKED_ACTIVE_POLL_MIN_MINS;
        self.tracked_active_poll_max_mins = DEFAULT_TRACKED_ACTIVE_POLL_MAX_MINS;
        self.tracked_slow_poll_min_mins = DEFAULT_TRACKED_SLOW_POLL_MIN_MINS;
        self.tracked_slow_poll_max_mins = DEFAULT_TRACKED_SLOW_POLL_MAX_MINS;
        self.tracked_inactivity_days = DEFAULT_TRACKED_INACTIVITY_DAYS;
        self.tracked_max_age_days = DEFAULT_TRACKED_MAX_AGE_DAYS;
        self.tracked_manual_check_cooldown_secs = DEFAULT_TRACKED_MANUAL_CHECK_COOLDOWN_SECS;
    }

    /// Parses JSON into a clamped `ServerTuning`, falling back to defaults if invalid.
    pub fn from_json_clamped(raw: &str) -> Self {
        serde_json::from_str::<Self>(raw)
            .unwrap_or_default()
            .clamped()
    }
}

/// Complete desktop Advanced tuning configuration persisted in SQLite and exported in
/// `SettingsExport` (#96).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TuningSettings {
    #[serde(default)]
    pub server: ServerTuning,
    #[serde(default = "default_gemini_http_timeout_secs")]
    pub gemini_http_timeout_secs: u64,
    #[serde(default = "default_bridge_prompt_max_chars")]
    pub bridge_prompt_max_chars: u32,
    #[serde(default = "default_mostaql_bids_max_pages")]
    pub mostaql_bids_max_pages: u32,
    #[serde(default = "default_nafezly_offers_max_pages")]
    pub nafezly_offers_max_pages: u32,
    #[serde(default = "default_kafiil_bids_max_pages")]
    pub kafiil_bids_max_pages: u32,
    #[serde(default = "default_khamsat_max_candidate_requests")]
    pub khamsat_max_candidate_requests: u32,
    #[serde(default = "default_proposal_linter_min_chars")]
    pub proposal_linter_min_chars: u32,
    #[serde(default = "default_note_autosave_debounce_ms")]
    pub note_autosave_debounce_ms: u64,
    #[serde(default = "default_toast_duration_secs")]
    pub toast_duration_secs: f64,
    #[serde(default = "default_search_result_limit")]
    pub search_result_limit: u32,
}

impl Default for TuningSettings {
    fn default() -> Self {
        Self {
            server: ServerTuning::default(),
            gemini_http_timeout_secs: DEFAULT_GEMINI_HTTP_TIMEOUT_SECS,
            bridge_prompt_max_chars: DEFAULT_BRIDGE_PROMPT_MAX_CHARS,
            mostaql_bids_max_pages: DEFAULT_MOSTAQL_BIDS_MAX_PAGES,
            nafezly_offers_max_pages: DEFAULT_NAFEZLY_OFFERS_MAX_PAGES,
            kafiil_bids_max_pages: DEFAULT_KAFIIL_BIDS_MAX_PAGES,
            khamsat_max_candidate_requests: DEFAULT_KHAMSAT_MAX_CANDIDATE_REQUESTS,
            proposal_linter_min_chars: DEFAULT_PROPOSAL_LINTER_MIN_CHARS,
            note_autosave_debounce_ms: DEFAULT_NOTE_AUTOSAVE_DEBOUNCE_MS,
            toast_duration_secs: DEFAULT_TOAST_DURATION_SECS,
            search_result_limit: DEFAULT_SEARCH_RESULT_LIMIT,
        }
    }
}

impl TuningSettings {
    /// Clamps every server and desktop tuning field into its safe range.
    pub fn clamped(self) -> Self {
        let toast_duration_secs = if self.toast_duration_secs.is_finite() {
            self.toast_duration_secs
                .clamp(MIN_TOAST_DURATION_SECS, MAX_TOAST_DURATION_SECS)
        } else {
            DEFAULT_TOAST_DURATION_SECS
        };

        Self {
            server: self.server.clamped(),
            gemini_http_timeout_secs: self
                .gemini_http_timeout_secs
                .clamp(MIN_GEMINI_HTTP_TIMEOUT_SECS, MAX_GEMINI_HTTP_TIMEOUT_SECS),
            bridge_prompt_max_chars: self
                .bridge_prompt_max_chars
                .clamp(MIN_BRIDGE_PROMPT_MAX_CHARS, MAX_BRIDGE_PROMPT_MAX_CHARS),
            mostaql_bids_max_pages: self
                .mostaql_bids_max_pages
                .clamp(MIN_PROPOSAL_SYNC_CAP, MAX_PROPOSAL_SYNC_CAP),
            nafezly_offers_max_pages: self
                .nafezly_offers_max_pages
                .clamp(MIN_PROPOSAL_SYNC_CAP, MAX_PROPOSAL_SYNC_CAP),
            kafiil_bids_max_pages: self
                .kafiil_bids_max_pages
                .clamp(MIN_PROPOSAL_SYNC_CAP, MAX_PROPOSAL_SYNC_CAP),
            khamsat_max_candidate_requests: self
                .khamsat_max_candidate_requests
                .clamp(MIN_PROPOSAL_SYNC_CAP, MAX_PROPOSAL_SYNC_CAP),
            proposal_linter_min_chars: self
                .proposal_linter_min_chars
                .clamp(MIN_PROPOSAL_LINTER_MIN_CHARS, MAX_PROPOSAL_LINTER_MIN_CHARS),
            note_autosave_debounce_ms: self
                .note_autosave_debounce_ms
                .clamp(MIN_NOTE_AUTOSAVE_DEBOUNCE_MS, MAX_NOTE_AUTOSAVE_DEBOUNCE_MS),
            toast_duration_secs,
            search_result_limit: self
                .search_result_limit
                .clamp(MIN_SEARCH_RESULT_LIMIT, MAX_SEARCH_RESULT_LIMIT),
        }
    }

    pub fn note_autosave_debounce_secs(&self) -> f64 {
        self.clamped().note_autosave_debounce_ms as f64 / 1000.0
    }

    pub fn reset_providers(&mut self) {
        self.gemini_http_timeout_secs = DEFAULT_GEMINI_HTTP_TIMEOUT_SECS;
    }

    pub fn reset_bridge(&mut self) {
        self.bridge_prompt_max_chars = DEFAULT_BRIDGE_PROMPT_MAX_CHARS;
    }

    pub fn reset_proposal_sync(&mut self) {
        self.mostaql_bids_max_pages = DEFAULT_MOSTAQL_BIDS_MAX_PAGES;
        self.nafezly_offers_max_pages = DEFAULT_NAFEZLY_OFFERS_MAX_PAGES;
        self.kafiil_bids_max_pages = DEFAULT_KAFIIL_BIDS_MAX_PAGES;
        self.khamsat_max_candidate_requests = DEFAULT_KHAMSAT_MAX_CANDIDATE_REQUESTS;
    }

    pub fn reset_drafting(&mut self) {
        self.proposal_linter_min_chars = DEFAULT_PROPOSAL_LINTER_MIN_CHARS;
    }

    pub fn reset_appearance(&mut self) {
        self.note_autosave_debounce_ms = DEFAULT_NOTE_AUTOSAVE_DEBOUNCE_MS;
        self.toast_duration_secs = DEFAULT_TOAST_DURATION_SECS;
        self.search_result_limit = DEFAULT_SEARCH_RESULT_LIMIT;
    }

    /// Parses JSON into a clamped `TuningSettings`, falling back to defaults if invalid.
    pub fn from_json_clamped(raw: &str) -> Self {
        serde_json::from_str::<Self>(raw)
            .unwrap_or_default()
            .clamped()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gemini::test_gemini_connection_with_base_and_timeout;
    use crate::model::{Platform, ServerConfig};
    use crate::proposal::{RenderedPrompt, build_bridge_prompt_with_limit};
    use crate::schedule::next_jittered_poll_interval_with_bounds;
    use crate::scoring::{LinterFlag, lint_proposal_draft_with_min_chars};
    use crate::scraper_engine::coverage_gap_threshold_secs_with_min;
    use crate::seams::{BoxFuture, HttpRequest, HttpResponse, HttpTransport, TransportError};
    use crate::tracking::{
        TrackedJob, TrackingFetchOutcome, TrackingState, check_track_cap_with_limits,
        check_tracking_manual_cooldown_with_secs, evaluate_tracking_age_caps_with_days,
        evaluate_tracking_poll_outcome_with_tuning, next_tracked_poll_interval_with_tuning,
    };
    use chrono::{Duration as ChronoDuration, TimeZone, Utc};
    use std::collections::BTreeMap;
    use std::sync::Mutex;
    use std::time::Duration;

    #[test]
    fn defaults_match_issue_96_baseline() {
        let t = TuningSettings::default();
        assert_eq!(t.server.discovery_poll_min_secs, 30);
        assert_eq!(t.server.discovery_poll_max_secs, 45);
        assert_eq!(t.server.coverage_gap_outage_mins, 5);
        assert_eq!(t.server.coverage_gap_min_listings, 10);
        assert_eq!(t.server.tracked_warning_cap, 20);
        assert_eq!(t.server.tracked_active_cap, 25);
        assert_eq!(t.server.tracked_active_poll_min_mins, 5);
        assert_eq!(t.server.tracked_active_poll_max_mins, 10);
        assert_eq!(t.server.tracked_slow_poll_min_mins, 30);
        assert_eq!(t.server.tracked_slow_poll_max_mins, 60);
        assert_eq!(t.server.tracked_inactivity_days, 14);
        assert_eq!(t.server.tracked_max_age_days, 45);
        assert_eq!(t.server.tracked_manual_check_cooldown_secs, 60);
        assert_eq!(t.gemini_http_timeout_secs, 45);
        assert_eq!(t.bridge_prompt_max_chars, 20_000);
        assert_eq!(t.mostaql_bids_max_pages, 20);
        assert_eq!(t.nafezly_offers_max_pages, 10);
        assert_eq!(t.kafiil_bids_max_pages, 10);
        assert_eq!(t.khamsat_max_candidate_requests, 10);
        assert_eq!(t.proposal_linter_min_chars, 40);
        assert_eq!(t.note_autosave_debounce_ms, 600);
        assert!((t.toast_duration_secs - 3.2).abs() < 1e-9);
        assert_eq!(t.search_result_limit, 500);
    }

    #[test]
    fn clamping_enforces_safe_bounds_and_cross_field_invariants() {
        let low = TuningSettings {
            server: ServerTuning {
                discovery_poll_min_secs: 1,
                discovery_poll_max_secs: 5,
                coverage_gap_outage_mins: 0,
                coverage_gap_min_listings: 0,
                tracked_warning_cap: 0,
                tracked_active_cap: 0,
                tracked_active_poll_min_mins: 0,
                tracked_active_poll_max_mins: 0,
                tracked_slow_poll_min_mins: 0,
                tracked_slow_poll_max_mins: 0,
                tracked_inactivity_days: 0,
                tracked_max_age_days: 0,
                tracked_manual_check_cooldown_secs: 0,
            },
            gemini_http_timeout_secs: 0,
            bridge_prompt_max_chars: 10,
            mostaql_bids_max_pages: 0,
            nafezly_offers_max_pages: 0,
            kafiil_bids_max_pages: 0,
            khamsat_max_candidate_requests: 0,
            proposal_linter_min_chars: 1,
            note_autosave_debounce_ms: 1,
            toast_duration_secs: f64::NAN,
            search_result_limit: 1,
        }
        .clamped();

        assert_eq!(low.server.discovery_poll_min_secs, 20);
        assert_eq!(low.server.discovery_poll_max_secs, 20);
        assert_eq!(low.server.coverage_gap_outage_mins, 1);
        assert_eq!(low.server.coverage_gap_min_listings, 3);
        assert_eq!(low.server.tracked_warning_cap, 1);
        assert_eq!(low.server.tracked_active_cap, 1);
        assert_eq!(low.server.tracked_active_poll_min_mins, 1);
        assert_eq!(low.server.tracked_active_poll_max_mins, 1);
        assert_eq!(low.server.tracked_slow_poll_min_mins, 5);
        assert_eq!(low.server.tracked_slow_poll_max_mins, 5);
        assert_eq!(low.server.tracked_inactivity_days, 1);
        assert_eq!(low.server.tracked_max_age_days, 1);
        assert_eq!(low.server.tracked_manual_check_cooldown_secs, 10);
        assert_eq!(low.gemini_http_timeout_secs, 5);
        assert_eq!(low.bridge_prompt_max_chars, 2_000);
        assert_eq!(low.mostaql_bids_max_pages, 1);
        assert_eq!(low.nafezly_offers_max_pages, 1);
        assert_eq!(low.kafiil_bids_max_pages, 1);
        assert_eq!(low.khamsat_max_candidate_requests, 1);
        assert_eq!(low.proposal_linter_min_chars, 10);
        assert_eq!(low.note_autosave_debounce_ms, 100);
        assert!((low.toast_duration_secs - 3.2).abs() < 1e-9);
        assert_eq!(low.search_result_limit, 50);

        let inverted = TuningSettings {
            server: ServerTuning {
                discovery_poll_min_secs: 90,
                discovery_poll_max_secs: 30,
                tracked_warning_cap: 40,
                tracked_active_cap: 15,
                tracked_active_poll_min_mins: 25,
                tracked_active_poll_max_mins: 10,
                tracked_slow_poll_min_mins: 120,
                tracked_slow_poll_max_mins: 60,
                tracked_inactivity_days: 90,
                tracked_max_age_days: 30,
                ..ServerTuning::default()
            },
            toast_duration_secs: 999.0,
            bridge_prompt_max_chars: 999_999,
            search_result_limit: 99_999,
            ..TuningSettings::default()
        }
        .clamped();

        assert_eq!(inverted.server.discovery_poll_min_secs, 90);
        assert_eq!(inverted.server.discovery_poll_max_secs, 90);
        assert_eq!(inverted.server.tracked_warning_cap, 15);
        assert_eq!(inverted.server.tracked_active_cap, 15);
        assert_eq!(inverted.server.tracked_active_poll_min_mins, 25);
        assert_eq!(inverted.server.tracked_active_poll_max_mins, 25);
        assert_eq!(inverted.server.tracked_slow_poll_min_mins, 120);
        assert_eq!(inverted.server.tracked_slow_poll_max_mins, 120);
        assert_eq!(inverted.server.tracked_inactivity_days, 30);
        assert_eq!(inverted.server.tracked_max_age_days, 30);
        assert!((inverted.toast_duration_secs - 30.0).abs() < 1e-9);
        assert_eq!(inverted.bridge_prompt_max_chars, 100_000);
        assert_eq!(inverted.search_result_limit, 2_000);
    }

    #[test]
    fn partial_and_legacy_json_defaults_and_resets_are_scoped() {
        let legacy_cfg: ServerConfig = serde_json::from_str(
            r#"{"window_start_eet":"09:00","window_end_eet":"21:00","global_paused":false,"enabled_platforms":["mostaql"]}"#,
        )
        .unwrap();
        assert_eq!(legacy_cfg.tuning, ServerTuning::default());

        let partial = TuningSettings::from_json_clamped(
            r#"{"server":{"discovery_poll_min_secs":5},"toast_duration_secs":0.2}"#,
        );
        assert_eq!(partial.server.discovery_poll_min_secs, 20);
        assert_eq!(partial.server.discovery_poll_max_secs, 45);
        assert!((partial.toast_duration_secs - 1.0).abs() < 1e-9);
        assert_eq!(partial.search_result_limit, 500);

        let mut custom = TuningSettings {
            server: ServerTuning {
                discovery_poll_min_secs: 50,
                tracked_active_cap: 12,
                ..ServerTuning::default()
            },
            gemini_http_timeout_secs: 90,
            bridge_prompt_max_chars: 12_000,
            mostaql_bids_max_pages: 5,
            proposal_linter_min_chars: 100,
            search_result_limit: 200,
            ..TuningSettings::default()
        };
        custom.server.reset_discovery();
        assert_eq!(custom.server.discovery_poll_min_secs, 30);
        assert_eq!(custom.server.tracked_active_cap, 12);
        custom.server.reset_tracking();
        assert_eq!(custom.server.tracked_active_cap, 25);
        custom.reset_providers();
        assert_eq!(custom.gemini_http_timeout_secs, 45);
        assert_eq!(custom.bridge_prompt_max_chars, 12_000);
        custom.reset_bridge();
        assert_eq!(custom.bridge_prompt_max_chars, 20_000);
        assert_eq!(custom.mostaql_bids_max_pages, 5);
        custom.reset_proposal_sync();
        assert_eq!(custom.mostaql_bids_max_pages, 20);
        custom.reset_drafting();
        assert_eq!(custom.proposal_linter_min_chars, 40);
        assert_eq!(custom.search_result_limit, 200);
        custom.reset_appearance();
        assert_eq!(custom.search_result_limit, 500);
    }

    #[tokio::test]
    async fn runtime_helpers_honor_tuning_and_enforce_floors() {
        let mut rng = rand::rng();
        for _ in 0..50 {
            let d = next_jittered_poll_interval_with_bounds(&mut rng, 1, 5);
            assert_eq!(d, Duration::from_secs(20));
            let d2 = next_jittered_poll_interval_with_bounds(&mut rng, 60, 75);
            assert!((60.0..=75.0).contains(&d2.as_secs_f64()));
        }

        assert_eq!(
            coverage_gap_threshold_secs_with_min(Duration::from_secs(30), 120),
            120
        );
        assert_eq!(
            coverage_gap_threshold_secs_with_min(Duration::from_secs(90), 120),
            270
        );

        assert!(
            check_track_cap_with_limits(3, false, 4, 5)
                .unwrap()
                .warn_threshold_reached
        );
        assert!(check_track_cap_with_limits(5, false, 4, 5).is_err());

        let custom_server = ServerTuning {
            tracked_active_poll_min_mins: 2,
            tracked_active_poll_max_mins: 3,
            tracked_slow_poll_min_mins: 15,
            tracked_slow_poll_max_mins: 20,
            tracked_inactivity_days: 3,
            tracked_max_age_days: 10,
            ..ServerTuning::default()
        };
        let active_iv =
            next_tracked_poll_interval_with_tuning(TrackingState::Active, &custom_server, &mut rng);
        assert!((120..=180).contains(&active_iv.as_secs()));
        let slow_iv = next_tracked_poll_interval_with_tuning(
            TrackingState::SlowPoll,
            &custom_server,
            &mut rng,
        );
        assert!((900..=1200).contains(&slow_iv.as_secs()));

        let now = Utc.with_ymd_and_hms(2026, 12, 29, 12, 0, 0).unwrap();
        assert!(
            check_tracking_manual_cooldown_with_secs(
                Some(now - ChronoDuration::seconds(5)),
                None,
                now,
                1
            )
            .is_err(),
            "cooldown floor of 10s must hold"
        );
        assert!(
            check_tracking_manual_cooldown_with_secs(
                Some(now - ChronoDuration::seconds(11)),
                None,
                now,
                10
            )
            .is_ok()
        );

        let tracked = TrackedJob {
            platform: Platform::Mostaql,
            external_id: "t-1".into(),
            is_tracked: true,
            tracking_state: TrackingState::Active,
            stop_reason: None,
            is_applied: false,
            manual_retrack_on_closed: false,
            next_poll_at: None,
            last_poll_at: None,
            last_change_at: Some(now - ChronoDuration::days(4)),
            last_manual_check_at: None,
            consecutive_not_found: 0,
            consecutive_poll_failures: 0,
            ownership_epoch: 1,
            client_updated_at: now,
            first_seen_at: now - ChronoDuration::days(5),
            latest_snapshot: None,
            sync_pending: false,
            has_unread_high_signal: false,
        };
        assert_eq!(
            evaluate_tracking_age_caps_with_days(&tracked, None, now, 3, 10),
            Some(crate::tracking::TrackStopReason::InactivityCap)
        );
        let tr = evaluate_tracking_poll_outcome_with_tuning(
            &tracked,
            None,
            Some("Test"),
            TrackingFetchOutcome::Detail(Box::default()),
            now,
            Duration::from_secs(120),
            &custom_server,
        );
        assert_eq!(tr.updated.tracking_state, TrackingState::Stopped);
        assert_eq!(
            tr.updated.stop_reason,
            Some(crate::tracking::TrackStopReason::InactivityCap)
        );

        let rendered = RenderedPrompt {
            system: String::new(),
            user: "أ".repeat(5_000),
            variables: BTreeMap::new(),
        };
        let payload = build_bridge_prompt_with_limit(&rendered, 2_500);
        assert!(payload.was_truncated);
        assert!(payload.text.chars().count() <= 2_500);

        let body = "x".repeat(30);
        assert!(lint_proposal_draft_with_min_chars(&body, 40).contains(&LinterFlag::TooShort));
        assert!(!lint_proposal_draft_with_min_chars(&body, 20).contains(&LinterFlag::TooShort));

        struct RecordingTimeout(Mutex<Option<Duration>>);
        impl HttpTransport for RecordingTimeout {
            fn get(&self, _: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
                unreachable!()
            }
            fn post(
                &self,
                req: HttpRequest,
            ) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
                *self.0.lock().unwrap() = Some(req.timeout);
                Box::pin(async move {
                    Ok(HttpResponse {
                        status: 200,
                        url: req.url,
                        headers: BTreeMap::new(),
                        body: r#"{"candidates":[]}"#.into(),
                    })
                })
            }
        }
        let rec = RecordingTimeout(Mutex::new(None));
        test_gemini_connection_with_base_and_timeout(
            &rec,
            "test-key",
            "gemini-helium",
            None,
            Duration::from_secs(77),
        )
        .await
        .unwrap();
        assert_eq!(*rec.0.lock().unwrap(), Some(Duration::from_secs(77)));
    }
}

pub mod apply_rules;
pub mod auto_submit;
pub mod bridge_protocol;
pub mod browser_fallback;
pub mod data_transfer;
pub mod filter;
pub mod gemini;
pub mod health_report;
pub mod model;
pub mod persona;
pub mod platforms;
pub mod prefill;
pub mod proposal;
pub mod proposal_sync;
pub mod proxy;
pub mod schedule;
pub mod scoring;
pub mod scraper_engine;
pub mod seams;
pub mod sse;
pub mod text;
pub mod tracking;
pub mod transport;
pub mod tuning;

pub(crate) const MAX_BODY_BYTES: usize = 2 * 1024 * 1024;

pub use apply_rules::*;
pub use auto_submit::*;
pub use bridge_protocol::*;
pub use browser_fallback::{
    BrowserFallback, BrowserFallbackConfig, BrowserFallbackEnvOverrides, BrowserFallbackError,
    BrowserFallbackStatus, BrowserPage, DEFAULT_MOLI_PATH, DEFAULT_MOLI_PROCESS_TIMEOUT_SECS,
    DEFAULT_MOLI_READINESS_TIMEOUT_SECS, MAX_MOLI_TIMEOUT_SECS, MIN_MOLI_TIMEOUT_SECS,
    MOLI_INSTALL_CMD_UNIX, MOLI_INSTALL_CMD_WINDOWS, MoliPriority, PriorityGate, PriorityPermit,
    check_detail_refresh_deferral, clamp_moli_timeouts, normalize_moli_path,
    validate_moli_timeouts, wait_script_for_url,
};
pub use data_transfer::*;
pub use filter::{
    CompiledProfile, dry_run_profile, evaluate_compiled_profiles, evaluate_profile,
    evaluate_profiles, map_job_categories, normalize_category,
};
pub use gemini::{
    DEFAULT_GEMINI_BASE_URL, GeminiDecisionAnswer, GeminiDecisionChoice, GeminiDecisionRequest,
    GeminiDecisionResponse, GeminiError, GeminiErrorCategory, GeminiRequest, GeminiResponse,
    build_gemini_body, build_gemini_decision_body, create_gemini_decision,
    gemini_decisions_endpoint_url_with_base, gemini_endpoint_url_with_base, generate_with_gemini,
    normalize_custom_base_url, parse_gemini_decision_response, parse_gemini_response,
    test_gemini_connection_with_base, test_gemini_connection_with_base_and_timeout,
    validate_custom_base_url,
};
pub use health_report::{
    ErrorCategory, SanitizedCoverageWarning, SanitizedHealthReport, SanitizedPlatformHealth,
    build_sanitized_health_report, classify_error_category, render_sanitized_health_report_json,
    sanitize_error_summary,
};
pub use model::*;
pub use persona::*;
pub use platforms::{
    PlatformParser, client_profile_parser_for, is_anti_bot_block, is_private_or_removed_403,
    parser_for,
};
pub use prefill::*;
pub use proposal::*;
pub use proposal_sync::*;
pub use proxy::{
    MANDATORY_NO_PROXY, MANDATORY_NO_PROXY_ENTRIES, PROXY_ENV_VAR_NAMES, ProxyConfig,
    ProxyCredentials, ProxyMode, ProxyResolutionSource, ResolvedProxy, StaticPacResult,
    SystemProxySnapshot, inject_proxy_credentials, is_mandatory_bypass_ip, merge_no_proxy,
    parse_kde_kioslaverc, parse_macos_scutil_proxy, parse_static_pac_rule,
    parse_windows_internet_settings, redact_proxy_url_credentials, should_bypass_proxy,
    strip_proxy_credentials, validate_proxy_url,
};
pub use schedule::{
    cairo_calendar_day, cairo_day_bounds_utc, cairo_local_components, compute_backoff,
    is_within_cairo_window, next_cairo_window_start_utc, next_jittered_poll_interval,
    next_jittered_poll_interval_with_bounds, parse_hhmm_minutes, resolve_cairo_local_datetime,
    validate_hhmm_pair,
};
pub use scoring::*;
pub use scraper_engine::{
    CoverageCheckConfig, DEFAULT_CATCHUP_INTER_PAGE_DELAY, DEFAULT_CATCHUP_MAX_DETAIL_FETCHES,
    DEFAULT_CATCHUP_MAX_PAGES, DEFAULT_COVERAGE_GAP_MIN_SECS, DetailRefreshOutcome,
    MIN_ZERO_OVERLAP_LISTINGS, PaginatedCatchUpConfig, PollCycleResult,
    RSS_FALLBACK_BLOCK_THRESHOLD, ScraperEngine, ScraperStore, apply_detail_block_to_health,
    coverage_gap_threshold_secs, coverage_gap_threshold_secs_with_min,
};
pub use seams::*;
pub use sse::{DEFAULT_MAX_SSE_EVENT_BYTES, IntoSseStream, SseError, SseEvent, SseStream};
pub use text::{
    ParsedBudget, clean_display_text, fold_digits, normalize_text, parse_budget,
    parse_budget_details, parse_client_joined_date, parse_duration_days, parse_metric_percent,
    parse_metric_u32, parse_offers_count, parse_project_status, parse_project_type_label,
    parse_relative_datetime, parse_renewal_period,
};
pub use tracking::*;
pub use transport::WreqTransport;
pub use tuning::*;

pub mod bridge_protocol;
pub mod browser_fallback;
pub mod filter;
pub mod gemini;
pub mod model;
pub mod platforms;
pub mod proposal;
pub mod schedule;
pub mod scraper_engine;
pub mod seams;
pub mod text;
pub mod transport;

pub(crate) const MAX_BODY_BYTES: usize = 2 * 1024 * 1024;

pub use bridge_protocol::*;
pub use browser_fallback::{
    BrowserFallback, BrowserFallbackError, BrowserFallbackStatus, BrowserPage,
};
pub use filter::{
    CompiledProfile, dry_run_profile, evaluate_compiled_profiles, evaluate_profile,
    evaluate_profiles, map_job_categories,
};
pub use gemini::{
    GeminiError, GeminiErrorCategory, GeminiRequest, GeminiResponse, build_gemini_body,
    gemini_endpoint_url, generate_with_gemini, parse_gemini_response, test_gemini_connection,
};
pub use model::*;
pub use platforms::{PlatformParser, is_anti_bot_block, parser_for};
pub use proposal::*;
pub use schedule::{
    compute_backoff, eet_offset, is_within_cairo_window, is_within_eet_window,
    next_jittered_poll_interval, parse_hhmm_minutes, validate_hhmm_pair,
};
pub use scraper_engine::{PollCycleResult, ScraperEngine, ScraperStore};
pub use seams::*;
pub use text::{
    clean_display_text, fold_digits, normalize_text, parse_budget, parse_offers_count,
    parse_relative_datetime,
};
pub use transport::WreqTransport;

pub mod filter;
pub mod model;
pub mod platforms;
pub mod schedule;
pub mod scraper_engine;
pub mod seams;
pub mod text;
pub mod transport;

pub use filter::{dry_run_profile, evaluate_profile, evaluate_profiles};
pub use model::*;
pub use platforms::{PlatformParser, is_anti_bot_block, parser_for};
pub use schedule::{
    compute_backoff, eet_offset, is_within_eet_window, next_jittered_poll_interval,
    parse_hhmm_minutes, validate_hhmm_pair,
};
pub use scraper_engine::{PollCycleResult, ScraperEngine, ScraperStore};
pub use seams::*;
pub use text::{clean_display_text, fold_digits, normalize_text, parse_budget, parse_offers_count};
pub use transport::WreqTransport;

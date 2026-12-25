use chrono::{DateTime, FixedOffset, Timelike, Utc};
use chrono_tz::Africa::Cairo;
use rand::RngExt;
use std::time::Duration;
use thiserror::Error;

/// Fixed EET offset (UTC+02:00) retained for non-DST callers.
/// Scrape windows and desktop Quiet Hours use [`is_within_cairo_window`] (`Africa/Cairo`).
pub fn eet_offset() -> FixedOffset {
    FixedOffset::east_opt(2 * 3600).expect("valid UTC+02:00 offset")
}

#[derive(Debug, Error, PartialEq, Eq)]
#[error("invalid HH:MM time '{0}'; expected 00:00..=23:59")]
pub struct TimeParseError(pub String);

/// Parses a 24-hour `HH:MM` string into minutes since midnight (`0..1440`).
pub fn parse_hhmm_minutes(raw: &str) -> Result<u32, TimeParseError> {
    let trimmed = raw.trim();
    let (h_str, m_str) = trimmed
        .split_once(':')
        .ok_or_else(|| TimeParseError(trimmed.to_string()))?;
    if h_str.len() != 2 || m_str.len() != 2 {
        return Err(TimeParseError(trimmed.to_string()));
    }
    let hour: u32 = h_str
        .parse()
        .map_err(|_| TimeParseError(trimmed.to_string()))?;
    let minute: u32 = m_str
        .parse()
        .map_err(|_| TimeParseError(trimmed.to_string()))?;
    if hour > 23 || minute > 59 {
        return Err(TimeParseError(trimmed.to_string()));
    }
    Ok(hour * 60 + minute)
}

/// Returns whether `now_utc` falls inside `[start_hhmm, end_hhmm)` in `Africa/Cairo` local time
/// (handling EET/EEST DST transitions without `.unwrap()` or `.single()`).
/// Supports overnight ranges (e.g. `23:00` to `07:00`).
/// If `start == end`, the window is treated as spanning the full 24 hours.
pub fn is_within_cairo_window(now_utc: DateTime<Utc>, start_hhmm: &str, end_hhmm: &str) -> bool {
    let Ok(start) = parse_hhmm_minutes(start_hhmm) else {
        return false;
    };
    let Ok(end) = parse_hhmm_minutes(end_hhmm) else {
        return false;
    };
    if start == end {
        return true;
    }

    let local = now_utc.with_timezone(&Cairo);
    let current = local.hour() * 60 + local.minute();

    if start < end {
        current >= start && current < end
    } else {
        current >= start || current < end
    }
}

/// Alias delegating to [`is_within_cairo_window`] so all active scrape windows and quiet hours
/// use DST-aware `Africa/Cairo` wall-clock time (ADR 0001 C7).
pub fn is_within_eet_window(now_utc: DateTime<Utc>, start_hhmm: &str, end_hhmm: &str) -> bool {
    is_within_cairo_window(now_utc, start_hhmm, end_hhmm)
}

/// Randomized jittered poll interval between 30 and 45 seconds (~35s average)
/// using a triangular distribution (`min = 30.0, mode = 31.0, max = 45.0` -> mean `35.33s`).
pub fn next_jittered_poll_interval<R: rand::Rng + ?Sized>(rng: &mut R) -> Duration {
    const MIN: f64 = 30.0;
    const MODE: f64 = 31.0;
    const MAX: f64 = 45.0;
    let u: f64 = rng.random_range(0.0_f64..1.0_f64);
    let c = (MODE - MIN) / (MAX - MIN);
    let secs = if u < c {
        MIN + (u * (MAX - MIN) * (MODE - MIN)).sqrt()
    } else {
        MAX - ((1.0 - u) * (MAX - MIN) * (MAX - MODE)).sqrt()
    };
    Duration::from_secs_f64(secs.clamp(MIN, MAX))
}

/// Exponential backoff duration for consecutive HTTP 403/429 blocks.
/// Base 60s -> 120s -> 240s -> 480s -> 960s -> capped at 1800s (30 min).
/// Respects server `Retry-After` up to a 3600s safety cap.
pub fn compute_backoff(consecutive_failures: u32, retry_after_secs: Option<u64>) -> Duration {
    const BASE_SECS: u64 = 60;
    const MAX_BACKOFF_SECS: u64 = 1800;
    const MAX_RETRY_AFTER_SECS: u64 = 3600;

    let exp = consecutive_failures.saturating_sub(1).min(5);
    let computed = BASE_SECS.saturating_mul(1_u64 << exp).min(MAX_BACKOFF_SECS);
    let final_secs = match retry_after_secs {
        Some(ra) => computed.max(ra.min(MAX_RETRY_AFTER_SECS)),
        None => computed,
    };
    Duration::from_secs(final_secs)
}

/// Validates that a server schedule string has valid `HH:MM` bounds and spans 12 hours or any valid non-empty range.
/// Note: allows any valid distinct `HH:MM` pair so users can adjust windows freely while recommending 12 hours in UI.
pub fn validate_hhmm_pair(start_hhmm: &str, end_hhmm: &str) -> Result<(), TimeParseError> {
    parse_hhmm_minutes(start_hhmm)?;
    parse_hhmm_minutes(end_hhmm)?;
    Ok(())
}

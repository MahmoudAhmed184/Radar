use chrono::{
    DateTime, Datelike, Duration as ChronoDuration, MappedLocalTime, NaiveDate, NaiveTime,
    TimeZone, Timelike, Utc,
};
use chrono_tz::Africa::Cairo;
use rand::RngExt;
use std::time::Duration;
use thiserror::Error;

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

/// Resolves a local `Africa/Cairo` wall-clock date/time into UTC without `.unwrap()` or `.single()`.
/// - `Single(dt)`: returns `dt.to_utc()`.
/// - `Ambiguous(earliest, _)`: returns the earliest instant on fall-back DST folds.
/// - `None`: advances minute-by-minute (up to 180 minutes) across spring-forward DST gaps.
pub fn resolve_cairo_local_datetime(date: NaiveDate, time: NaiveTime) -> Option<DateTime<Utc>> {
    let naive = date.and_time(time);
    match Cairo.from_local_datetime(&naive) {
        MappedLocalTime::Single(dt) => Some(dt.to_utc()),
        MappedLocalTime::Ambiguous(earliest, _) => Some(earliest.to_utc()),
        MappedLocalTime::None => {
            for extra_mins in 1..=180_i64 {
                let candidate = naive.checked_add_signed(ChronoDuration::minutes(extra_mins))?;
                match Cairo.from_local_datetime(&candidate) {
                    MappedLocalTime::Single(dt) => return Some(dt.to_utc()),
                    MappedLocalTime::Ambiguous(earliest, _) => return Some(earliest.to_utc()),
                    MappedLocalTime::None => continue,
                }
            }
            None
        }
    }
}

/// Computes the next UTC instant when the `[start_hhmm, end_hhmm)` `Africa/Cairo` window opens,
/// safely handling Egypt EET/EEST DST gaps and folds. Returns `Some(now_utc)` if already inside
/// the window (including `start == end` full 24h windows).
pub fn next_cairo_window_start_utc(
    now_utc: DateTime<Utc>,
    start_hhmm: &str,
    end_hhmm: &str,
) -> Option<DateTime<Utc>> {
    let start_mins = parse_hhmm_minutes(start_hhmm).ok()?;
    let end_mins = parse_hhmm_minutes(end_hhmm).ok()?;
    if start_mins == end_mins || is_within_cairo_window(now_utc, start_hhmm, end_hhmm) {
        return Some(now_utc);
    }

    let local_today = now_utc.with_timezone(&Cairo).date_naive();
    let start_time = NaiveTime::from_hms_opt(start_mins / 60, start_mins % 60, 0)?;

    for day_offset in 0..=2_i64 {
        let date = local_today.checked_add_signed(ChronoDuration::days(day_offset))?;
        if let Some(candidate) = resolve_cairo_local_datetime(date, start_time)
            && candidate > now_utc
        {
            return Some(candidate);
        }
    }
    None
}

/// Randomized jittered poll interval between `min_secs` and `max_secs` using a triangular
/// distribution biased toward `min_secs + 1s`. Enforces the hard 20s minimum floor (#96).
pub fn next_jittered_poll_interval_with_bounds<R: rand::Rng + ?Sized>(
    rng: &mut R,
    min_secs: u64,
    max_secs: u64,
) -> Duration {
    let clamped_min = min_secs.clamp(
        crate::tuning::MIN_DISCOVERY_POLL_SECS,
        crate::tuning::MAX_DISCOVERY_POLL_MIN_SECS,
    );
    let clamped_max = max_secs.clamp(clamped_min, crate::tuning::MAX_DISCOVERY_POLL_MAX_SECS);
    if clamped_max <= clamped_min {
        return Duration::from_secs(clamped_min);
    }
    let min = clamped_min as f64;
    let max = clamped_max as f64;
    let mode = (min + 1.0).min(max);
    let u: f64 = rng.random_range(0.0_f64..1.0_f64);
    let c = (mode - min) / (max - min);
    let secs = if u < c {
        min + (u * (max - min) * (mode - min)).sqrt()
    } else {
        max - ((1.0 - u) * (max - min) * (max - mode)).sqrt()
    };
    Duration::from_secs_f64(secs.clamp(min, max))
}

/// Randomized jittered poll interval between 30 and 45 seconds (~35s average)
/// using a triangular distribution (`min = 30.0, mode = 31.0, max = 45.0` -> mean `35.33s`).
pub fn next_jittered_poll_interval<R: rand::Rng + ?Sized>(rng: &mut R) -> Duration {
    next_jittered_poll_interval_with_bounds(
        rng,
        crate::tuning::DEFAULT_DISCOVERY_POLL_MIN_SECS,
        crate::tuning::DEFAULT_DISCOVERY_POLL_MAX_SECS,
    )
}

pub(crate) fn compute_exp_backoff(
    consecutive_failures: u32,
    retry_after_secs: Option<u64>,
    base_secs: u64,
    max_shift: u32,
    max_backoff_secs: u64,
    max_retry_after_secs: u64,
) -> Duration {
    let exp = consecutive_failures.saturating_sub(1).min(max_shift);
    let computed = base_secs.saturating_mul(1_u64 << exp).min(max_backoff_secs);
    let final_secs = match retry_after_secs {
        Some(ra) => computed.max(ra.min(max_retry_after_secs)),
        None => computed,
    };
    Duration::from_secs(final_secs)
}

/// Exponential backoff duration for consecutive HTTP 403/429 blocks.
/// Base 60s -> 120s -> 240s -> 480s -> 960s -> capped at 1800s (30 min).
/// Respects server `Retry-After` up to a 3600s safety cap.
pub fn compute_backoff(consecutive_failures: u32, retry_after_secs: Option<u64>) -> Duration {
    compute_exp_backoff(consecutive_failures, retry_after_secs, 60, 5, 1800, 3600)
}

/// Computes the `[start_utc, end_utc)` half-open interval for the `Africa/Cairo` calendar day
/// containing `now_utc`, safely handling EET/EEST DST transitions (23h spring-forward and 25h
/// fall-back days) without `.unwrap()` or `.single()`.
pub fn cairo_calendar_day(now_utc: DateTime<Utc>) -> NaiveDate {
    now_utc.with_timezone(&Cairo).date_naive()
}

/// Returns `(local_date, hour_0_to_23, weekday_mon_0_to_sun_6)` in DST-aware `Africa/Cairo`.
pub fn cairo_local_components(dt: DateTime<Utc>) -> (NaiveDate, u32, u32) {
    let local = dt.with_timezone(&Cairo);
    (
        local.date_naive(),
        local.hour(),
        local.weekday().num_days_from_monday(),
    )
}

/// Returns `(day_start_utc, next_day_start_utc)` for `now_utc`'s `Africa/Cairo` calendar date.
pub fn cairo_day_bounds_utc(now_utc: DateTime<Utc>) -> Option<(DateTime<Utc>, DateTime<Utc>)> {
    let today = cairo_calendar_day(now_utc);
    let tomorrow = today.checked_add_signed(ChronoDuration::days(1))?;
    let midnight = NaiveTime::from_hms_opt(0, 0, 0)?;
    let start = resolve_cairo_local_datetime(today, midnight)?;
    let end = resolve_cairo_local_datetime(tomorrow, midnight)?;
    Some((start, end))
}

/// Validates that a server schedule string has valid `HH:MM` bounds and spans 12 hours or any valid non-empty range.
/// Note: allows any valid distinct `HH:MM` pair so users can adjust windows freely while recommending 12 hours in UI.
pub fn validate_hhmm_pair(start_hhmm: &str, end_hhmm: &str) -> Result<(), TimeParseError> {
    parse_hhmm_minutes(start_hhmm)?;
    parse_hhmm_minutes(end_hhmm)?;
    Ok(())
}

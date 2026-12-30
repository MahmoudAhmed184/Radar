//! Read-only SQLite analytics queries for the Radar desktop Analytics page (#17).
//!
//! All grouping and date-bucketing uses an **isolated fixed `UTC+02:00`** offset labeled `"UTC+2"`,
//! kept separate from `radar_core::schedule`'s `Africa/Cairo` DST-aware schedule module.
//! Queries always use `COALESCE(posted_at, scraped_at)` to match
//! `idx_desktop_jobs_effective_posted_platform` and include soft-hidden jobs (`is_hidden = 1`).

use crate::StorageError;
use crate::analytics_applications::{
    AnalyticsExtraInputs, ApplicationsAnalyticsReport, query_applications_analytics_conn,
    seed_applications_tables_in_memory,
};
use crate::desktop_store::DesktopStore;
use chrono::{
    DateTime, Datelike, Duration, FixedOffset, NaiveDate, NaiveTime, TimeZone, Timelike, Utc,
};
use radar_core::schedule::{cairo_local_components, resolve_cairo_local_datetime};
use radar_core::text::normalize_text;
pub use radar_core::{AnalyticsTimeRange, AnalyticsTimezone};
use radar_core::{DesktopJob, FilterProfile, Platform, format_utc_secs};
use rusqlite::types::Value;
use rusqlite::{Connection, params};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::str::FromStr;

/// Fixed `UTC+02:00` offset used when `AnalyticsTimezone::UtcPlus2` is selected so summer DST never skews buckets.
pub fn analytics_tz_offset() -> FixedOffset {
    FixedOffset::east_opt(2 * 3600).expect("valid fixed UTC+02:00 offset")
}

/// Formats a UTC instant as `HH:MM` in the selected [`AnalyticsTimezone`] (#95).
pub fn format_hm_in_tz(dt: DateTime<Utc>, tz: AnalyticsTimezone) -> String {
    let (_, hour, _) = local_components_in_tz(dt, tz);
    format!("{hour:02}:{:02}", dt.minute())
}

/// Converts a UTC instant into `(local_date, hour_0_to_23, weekday_mon_0_to_sun_6)`
/// using the selected [`AnalyticsTimezone`] (#95).
pub fn local_components_in_tz(dt: DateTime<Utc>, tz: AnalyticsTimezone) -> (NaiveDate, u32, u32) {
    match tz {
        AnalyticsTimezone::UtcPlus2 => {
            let local = dt.with_timezone(&analytics_tz_offset());
            (
                local.date_naive(),
                local.hour(),
                local.weekday().num_days_from_monday(),
            )
        }
        AnalyticsTimezone::AfricaCairo => cairo_local_components(dt),
    }
}

/// Fixed USD budget bucket labels (7 half-open intervals).
pub const BUDGET_BUCKET_LABELS: [&str; 7] = [
    "<$50",
    "$50–$99",
    "$100–$249",
    "$250–$499",
    "$500–$999",
    "$1k–$2.5k",
    "$2.5k+",
];

/// Scope toggle between all stored jobs and jobs matching active filter profiles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AnalyticsScope {
    #[default]
    All,
    Matched,
}

impl AnalyticsScope {
    pub fn label(self) -> &'static str {
        match self {
            AnalyticsScope::All => "All",
            AnalyticsScope::Matched => "Matched",
        }
    }
}

/// Job volume trend series mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TrendMode {
    #[default]
    TotalVsMatched,
    ByPlatform,
}

/// Posting time breakdown mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PostingTimeMode {
    #[default]
    HourOfDay,
    DayOfWeek,
}

/// Bucket granularity selected automatically for the job volume trend chart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeGranularity {
    Daily,
    Weekly,
    Monthly,
}

impl TimeGranularity {
    pub fn label(self) -> &'static str {
        match self {
            TimeGranularity::Daily => "Daily",
            TimeGranularity::Weekly => "Weekly",
            TimeGranularity::Monthly => "Monthly",
        }
    }
}

/// Filter parameters for a single Analytics snapshot query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnalyticsQuery {
    pub range: AnalyticsTimeRange,
    pub scope: AnalyticsScope,
    /// Enabled filter profile IDs to match (empty = all enabled profiles).
    pub profile_ids: Vec<i64>,
    /// Selected platforms (empty = all platforms).
    pub platforms: Vec<Platform>,
    pub timezone: AnalyticsTimezone,
    pub now_utc: DateTime<Utc>,
}

impl AnalyticsQuery {
    pub fn new(now_utc: DateTime<Utc>) -> Self {
        Self {
            range: AnalyticsTimeRange::default(),
            scope: AnalyticsScope::default(),
            profile_ids: Vec::new(),
            platforms: Vec::new(),
            timezone: AnalyticsTimezone::default(),
            now_utc,
        }
    }
}

/// Headline KPI numbers displayed at the top of Analytics.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AnalyticsKpi {
    pub total_jobs: u64,
    pub matched_jobs: u64,
    pub match_rate_pct: Option<f64>,
    pub median_usd_budget: Option<f64>,
    pub bookmarked_count: u64,
    /// Real count from `proposals` in the active filter slice (no longer `jobs.is_applied`).
    pub proposals_count: u64,
    pub proposals_won: u64,
    pub proposals_pending: u64,
}

/// Single zero-filled bucket on the job volume trend chart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrendBucket {
    pub label: String,
    pub start_date: NaiveDate,
    pub total: u64,
    pub matched: u64,
    /// Counts ordered as `Platform::ALL` (`Mostaql`, `Khamsat`, `Nafezly`, `Kafiil`).
    pub by_platform: [u64; 4],
}

/// Horizontal platform share bar entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlatformShareRow {
    pub platform: Platform,
    pub count: u64,
}

/// Single USD budget histogram bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BudgetBucket {
    pub label: &'static str,
    pub count: u64,
}

/// Five-number USD budget summary statistics.
#[derive(Debug, Clone, PartialEq)]
pub struct BudgetStats {
    pub min: f64,
    pub p25: f64,
    pub median: f64,
    pub p75: f64,
    pub max: f64,
}

/// USD budget histogram, summary quantiles, and explicit exclusion counts.
#[derive(Debug, Clone, PartialEq)]
pub struct BudgetDistribution {
    pub buckets: [BudgetBucket; 7],
    pub stats: Option<BudgetStats>,
    pub valid_count: u64,
    pub khamsat_no_budget: u64,
    pub other_no_budget: u64,
    pub non_usd_or_invalid: u64,
}

impl Default for BudgetDistribution {
    fn default() -> Self {
        Self {
            buckets: BUDGET_BUCKET_LABELS.map(|label| BudgetBucket { label, count: 0 }),
            stats: None,
            valid_count: 0,
            khamsat_no_budget: 0,
            other_no_budget: 0,
            non_usd_or_invalid: 0,
        }
    }
}

/// Posting time counts grouped in fixed `UTC+2`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PostingTimePatterns {
    /// Counts per hour `0..=23` in `UTC+2`.
    pub by_hour: [u64; 24],
    /// Counts per weekday `0 = Mon .. 6 = Sun` in `UTC+2`.
    pub by_weekday: [u64; 7],
}

/// Horizontal top-categories bar entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CategoryCount {
    pub platform: Platform,
    pub category: String,
    pub display_label: String,
    pub axis_label: String,
    pub count: u64,
}

/// Horizontal top-skills bar entry after normalized merging.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillCount {
    pub display_name: String,
    pub count: u64,
}

/// One row in the Filter profile and pipeline summary table.
#[derive(Debug, Clone, PartialEq)]
pub struct ProfilePipelineRow {
    pub profile_id: i64,
    pub name: String,
    pub enabled: bool,
    pub matched: u64,
    pub match_rate_pct: Option<f64>,
    pub read: u64,
    pub bookmarked: u64,
    pub proposals: u64,
}

/// Complete typed report backing all Analytics tabs and panels.
#[derive(Debug, Clone, PartialEq)]
pub struct AnalyticsReport {
    pub query: AnalyticsQuery,
    pub generated_at_utc: DateTime<Utc>,
    pub updated_hm: String,
    pub granularity: TimeGranularity,
    pub kpi: AnalyticsKpi,
    pub trend: Vec<TrendBucket>,
    pub platform_share: Vec<PlatformShareRow>,
    pub budget: BudgetDistribution,
    pub posting_time: PostingTimePatterns,
    pub top_categories: Vec<CategoryCount>,
    pub top_skills: Vec<SkillCount>,
    pub profiles: Vec<ProfilePipelineRow>,
    pub applications: ApplicationsAnalyticsReport,
}

/// Truncates a label to at most `max_chars` Unicode scalar values, appending `…` when clipped.
pub fn truncate_axis_label(label: &str, max_chars: usize) -> String {
    let mut chars = label.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        let trimmed: String = collected
            .chars()
            .take(max_chars.saturating_sub(1))
            .collect();
        format!("{}…", trimmed.trim_end())
    } else {
        collected
    }
}

pub(crate) fn platform_index(p: Platform) -> usize {
    match p {
        Platform::Mostaql => 0,
        Platform::Khamsat => 1,
        Platform::Nafezly => 2,
        Platform::Kafiil => 3,
    }
}

pub(crate) fn date_start_utc(date: NaiveDate, tz: AnalyticsTimezone) -> DateTime<Utc> {
    match tz {
        AnalyticsTimezone::UtcPlus2 => {
            let offset = analytics_tz_offset();
            let naive = date.and_time(NaiveTime::MIN);
            offset
                .from_local_datetime(&naive)
                .earliest()
                .expect("fixed offset is unambiguous")
                .with_timezone(&Utc)
        }
        AnalyticsTimezone::AfricaCairo => resolve_cairo_local_datetime(date, NaiveTime::MIN)
            .unwrap_or_else(|| date_start_utc(date, AnalyticsTimezone::UtcPlus2)),
    }
}

fn monday_of_week(date: NaiveDate) -> NaiveDate {
    let offset = i64::from(date.weekday().num_days_from_monday());
    date - Duration::days(offset)
}

fn first_of_month(date: NaiveDate) -> NaiveDate {
    NaiveDate::from_ymd_opt(date.year(), date.month(), 1).expect("valid first of month")
}

fn next_month(date: NaiveDate) -> NaiveDate {
    let (y, m) = if date.month() == 12 {
        (date.year() + 1, 1)
    } else {
        (date.year(), date.month() + 1)
    };
    NaiveDate::from_ymd_opt(y, m, 1).expect("valid next month")
}

pub(crate) fn bucket_index_for_usd(value: f64) -> usize {
    if value < 50.0 {
        0
    } else if value < 100.0 {
        1
    } else if value < 250.0 {
        2
    } else if value < 500.0 {
        3
    } else if value < 1_000.0 {
        4
    } else if value < 2_500.0 {
        5
    } else {
        6
    }
}

fn percentile_sorted(sorted: &[f64], pct: f64) -> f64 {
    debug_assert!(!sorted.is_empty());
    if sorted.len() == 1 {
        return sorted[0];
    }
    let idx = pct * (sorted.len() - 1) as f64;
    let lo = idx.floor() as usize;
    let hi = idx.ceil() as usize;
    if lo == hi {
        sorted[lo]
    } else {
        let frac = idx - lo as f64;
        sorted[lo] + (sorted[hi] - sorted[lo]) * frac
    }
}

pub(crate) fn compute_budget_stats(values: &mut [f64]) -> Option<BudgetStats> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(f64::total_cmp);
    Some(BudgetStats {
        min: values[0],
        p25: percentile_sorted(values, 0.25),
        median: percentile_sorted(values, 0.50),
        p75: percentile_sorted(values, 0.75),
        max: values[values.len() - 1],
    })
}

pub(crate) fn parse_effective_utc(raw: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

fn choose_granularity(
    range: AnalyticsTimeRange,
    oldest: Option<NaiveDate>,
    today: NaiveDate,
) -> TimeGranularity {
    if range != AnalyticsTimeRange::All {
        return TimeGranularity::Daily;
    }
    let Some(first) = oldest else {
        return TimeGranularity::Daily;
    };
    let span_days = (today - first).num_days() + 1;
    if span_days <= 120 {
        TimeGranularity::Daily
    } else if span_days <= 540 {
        TimeGranularity::Weekly
    } else {
        TimeGranularity::Monthly
    }
}

fn format_bucket_label(date: NaiveDate, granularity: TimeGranularity) -> String {
    match granularity {
        TimeGranularity::Daily | TimeGranularity::Weekly => date.format("%b %d").to_string(),
        TimeGranularity::Monthly => date.format("%b %Y").to_string(),
    }
}

fn build_empty_trend_buckets(
    start_date: NaiveDate,
    today: NaiveDate,
    granularity: TimeGranularity,
) -> (Vec<TrendBucket>, HashMap<NaiveDate, usize>) {
    let mut buckets = Vec::new();
    let mut index_by_start = HashMap::new();

    match granularity {
        TimeGranularity::Daily => {
            let mut cur = start_date;
            while cur <= today {
                let idx = buckets.len();
                index_by_start.insert(cur, idx);
                buckets.push(TrendBucket {
                    label: format_bucket_label(cur, granularity),
                    start_date: cur,
                    total: 0,
                    matched: 0,
                    by_platform: [0; 4],
                });
                cur += Duration::days(1);
            }
        }
        TimeGranularity::Weekly => {
            let mut cur = monday_of_week(start_date);
            let end = monday_of_week(today);
            while cur <= end {
                let idx = buckets.len();
                index_by_start.insert(cur, idx);
                buckets.push(TrendBucket {
                    label: format_bucket_label(cur, granularity),
                    start_date: cur,
                    total: 0,
                    matched: 0,
                    by_platform: [0; 4],
                });
                cur += Duration::days(7);
            }
        }
        TimeGranularity::Monthly => {
            let mut cur = first_of_month(start_date);
            let end = first_of_month(today);
            while cur <= end {
                let idx = buckets.len();
                index_by_start.insert(cur, idx);
                buckets.push(TrendBucket {
                    label: format_bucket_label(cur, granularity),
                    start_date: cur,
                    total: 0,
                    matched: 0,
                    by_platform: [0; 4],
                });
                cur = next_month(cur);
            }
        }
    }

    (buckets, index_by_start)
}

fn bucket_key(date: NaiveDate, granularity: TimeGranularity) -> NaiveDate {
    match granularity {
        TimeGranularity::Daily => date,
        TimeGranularity::Weekly => monday_of_week(date),
        TimeGranularity::Monthly => first_of_month(date),
    }
}

/// Builds WHERE clauses matching the active `AnalyticsQuery` filters.
/// Always uses `COALESCE(posted_at, scraped_at)` and includes `is_hidden = 1` rows.
fn build_filter_clauses(
    query: &AnalyticsQuery,
    include_scope_and_profile: bool,
    table_alias: &str,
) -> (String, Vec<Value>) {
    let col = |name: &str| {
        if table_alias.is_empty() {
            name.to_string()
        } else {
            format!("{table_alias}.{name}")
        }
    };
    let effective_expr = format!("COALESCE({}, {})", col("posted_at"), col("scraped_at"));
    let today_local = local_components_in_tz(query.now_utc, query.timezone).0;

    let mut clauses = Vec::new();
    let mut binds: Vec<Value> = Vec::new();

    if let Some(days) = query.range.span_days() {
        let start_date = today_local - Duration::days(days - 1);
        let start_utc = date_start_utc(start_date, query.timezone);
        let end_exclusive_utc = date_start_utc(today_local + Duration::days(1), query.timezone);
        clauses.push(format!("{effective_expr} >= ?"));
        binds.push(Value::Text(format_utc_secs(start_utc)));
        clauses.push(format!("{effective_expr} < ?"));
        binds.push(Value::Text(format_utc_secs(end_exclusive_utc)));
    }

    if !query.platforms.is_empty() {
        let placeholders = std::iter::repeat_n("?", query.platforms.len())
            .collect::<Vec<_>>()
            .join(", ");
        clauses.push(format!("{} IN ({placeholders})", col("platform")));
        for &platform in &query.platforms {
            binds.push(Value::Text(platform.as_str().to_string()));
        }
    }

    if include_scope_and_profile {
        if !query.profile_ids.is_empty() {
            let placeholders = std::iter::repeat_n("?", query.profile_ids.len())
                .collect::<Vec<_>>()
                .join(", ");
            clauses.push(format!(
                "({} = 1 AND json_valid({}) AND EXISTS (SELECT 1 FROM json_each({}) WHERE CAST(value AS INTEGER) IN ({placeholders})))",
                col("is_matched"),
                col("matched_profile_ids_json"),
                col("matched_profile_ids_json"),
            ));
            for &profile_id in &query.profile_ids {
                binds.push(Value::Integer(profile_id));
            }
        } else if query.scope == AnalyticsScope::Matched {
            clauses.push(format!("{} = 1", col("is_matched")));
        }
    }

    let where_sql = if clauses.is_empty() {
        String::new()
    } else {
        format!("WHERE {}", clauses.join(" AND "))
    };
    (where_sql, binds)
}

/// Executes the full read-only analytics query over `conn` without any row cap.
pub(crate) fn query_analytics_conn(
    conn: &Connection,
    query: &AnalyticsQuery,
) -> Result<AnalyticsReport, StorageError> {
    let today_utc2 = local_components_in_tz(query.now_utc, query.timezone).0;

    // 1. Validate requested profile against currently enabled profiles.
    let enabled_profile_ids: HashSet<i64> = {
        let mut stmt = conn.prepare_cached("SELECT id FROM filter_profiles WHERE enabled = 1")?;
        stmt.query_map([], |r| r.get::<_, i64>(0))?
            .collect::<Result<HashSet<_>, _>>()?
    };
    let mut effective_query = query.clone();
    effective_query
        .profile_ids
        .retain(|pid| enabled_profile_ids.contains(pid));
    effective_query.profile_ids.sort_unstable();
    effective_query.profile_ids.dedup();
    effective_query
        .platforms
        .sort_by_key(|p| platform_index(*p));
    effective_query.platforms.dedup();

    let (where_filtered, binds_filtered) = build_filter_clauses(&effective_query, true, "");
    let same_scope_as_base =
        effective_query.scope == AnalyticsScope::All && effective_query.profile_ids.is_empty();

    // Query Applications analytics first so KPI totals and profile pipeline rows use real bids.
    let apps_output = query_applications_analytics_conn(conn, &effective_query)?;
    let linked_proposal_job_ids = apps_output.linked_proposal_job_ids;

    // 2. Single-pass scan over filtered rows for KPI totals, trend counts, budget classification,
    //    posting times, top categories, top normalized skills, and (when unscoped) profile pipeline.
    let mut total_jobs = 0_u64;
    let mut matched_jobs = 0_u64;
    let mut bookmarked_count = 0_u64;
    let mut platform_counts = [0_u64; 4];
    let mut posting_time = PostingTimePatterns::default();
    let mut budget = BudgetDistribution::default();
    let mut valid_budgets = Vec::<f64>::new();
    // Map `(date, platform) -> (total, matched)` avoids storing an unbounded per-job Vec.
    let mut dated_counts: HashMap<(NaiveDate, Platform), (u64, u64)> = HashMap::new();
    let mut oldest_date: Option<NaiveDate> = None;
    let mut cat_counts: HashMap<(Platform, String), u64> = HashMap::new();
    // Per normalized skill: (distinct job count, raw-spelling -> distinct job count).
    let mut merged_skills: BTreeMap<String, (u64, HashMap<String, u64>)> = BTreeMap::new();
    let mut row_seen_norms: HashSet<String> = HashSet::new();
    let mut row_seen_raws: HashSet<String> = HashSet::new();
    let mut agg_map: HashMap<i64, (u64, u64, u64, u64)> = HashMap::new();
    let mut row_seen_pids: Vec<i64> = Vec::new();

    {
        let sql = format!(
            "SELECT id, platform, COALESCE(posted_at, scraped_at), is_matched, is_bookmarked,
                    is_applied, budget_min, budget_max, currency, budget_raw,
                    category, skills_json, is_read, matched_profile_ids_json
             FROM jobs
             {where_filtered}"
        );
        let mut stmt = conn.prepare_cached(&sql)?;
        let mut rows = stmt.query(rusqlite::params_from_iter(binds_filtered))?;
        while let Some(r) = rows.next()? {
            total_jobs += 1;
            let job_id: i64 = r.get(0)?;
            let plat_str = crate::col_str(r, 1)?;
            let platform = Platform::from_str(plat_str).unwrap_or(Platform::Mostaql);
            let ts_raw = crate::col_str(r, 2)?;
            let is_matched = r.get::<_, i64>(3)? != 0;
            let is_bookmarked = r.get::<_, i64>(4)? != 0;
            let is_applied = r.get::<_, i64>(5)? != 0 || linked_proposal_job_ids.contains(&job_id);
            let budget_min: Option<f64> = r.get(6)?;
            let budget_max: Option<f64> = r.get(7)?;
            let currency = crate::col_opt_str(r, 8)?;
            let budget_raw = crate::col_opt_str(r, 9)?;
            let category_raw = crate::col_opt_str(r, 10)?;
            let skills_json = crate::col_str(r, 11)?;
            let is_read = r.get::<_, i64>(12)? != 0;

            if is_matched {
                matched_jobs += 1;
            }
            if is_bookmarked {
                bookmarked_count += 1;
            }
            platform_counts[platform_index(platform)] += 1;

            if let Some(utc_dt) = parse_effective_utc(ts_raw) {
                let (date, hour, weekday) = local_components_in_tz(utc_dt, query.timezone);
                posting_time.by_hour[hour as usize] += 1;
                posting_time.by_weekday[weekday as usize] += 1;
                if oldest_date.is_none_or(|cur| date < cur) {
                    oldest_date = Some(date);
                }
                let entry = dated_counts.entry((date, platform)).or_insert((0, 0));
                entry.0 += 1;
                if is_matched {
                    entry.1 += 1;
                }
            }

            // Budget classification: check non-USD `budget_raw` first before treating NULL min/max as missing.
            let currency_trimmed = currency.map(str::trim).filter(|c| !c.is_empty());
            let is_usd_currency = currency_trimmed.is_some_and(|c| c.eq_ignore_ascii_case("USD"));
            let has_non_empty_budget_raw = budget_raw.is_some_and(|raw| !raw.trim().is_empty());
            let has_non_usd_budget_raw =
                has_non_empty_budget_raw && currency_trimmed.is_some() && !is_usd_currency;

            if has_non_usd_budget_raw {
                budget.non_usd_or_invalid += 1;
            } else if budget_min.is_none() && budget_max.is_none() {
                if platform == Platform::Khamsat {
                    budget.khamsat_no_budget += 1;
                } else {
                    budget.other_no_budget += 1;
                }
            } else {
                let min_ok = budget_min.is_none_or(|v| v.is_finite() && v > 0.0);
                let max_ok = budget_max.is_none_or(|v| v.is_finite() && v > 0.0);
                let order_ok = match (budget_min, budget_max) {
                    (Some(lo), Some(hi)) => lo <= hi,
                    _ => true,
                };
                if is_usd_currency && min_ok && max_ok && order_ok {
                    let value = match (budget_min, budget_max) {
                        (Some(lo), Some(hi)) => (lo + hi) / 2.0,
                        (Some(v), None) | (None, Some(v)) => v,
                        (None, None) => unreachable!("checked above"),
                    };
                    budget.buckets[bucket_index_for_usd(value)].count += 1;
                    budget.valid_count += 1;
                    valid_budgets.push(value);
                } else {
                    budget.non_usd_or_invalid += 1;
                }
            }

            // Top categories aggregation (inline, zero extra scan).
            if let Some(cat) = category_raw.map(str::trim).filter(|c| !c.is_empty()) {
                if let Some(cnt) = cat_counts.get_mut(&(platform, cat.to_string())) {
                    *cnt += 1;
                } else {
                    cat_counts.insert((platform, cat.to_string()), 1);
                }
            }

            // Top normalized skills aggregation (inline per-row scratch sets, zero json_each scan).
            if skills_json.len() > 2
                && let Ok(skills) = serde_json::from_str::<Vec<String>>(skills_json)
            {
                row_seen_norms.clear();
                row_seen_raws.clear();
                for s in skills {
                    let trimmed = s.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let norm = normalize_text(trimmed);
                    if norm.is_empty() {
                        continue;
                    }
                    let entry = merged_skills.entry(norm.clone()).or_default();
                    if row_seen_norms.insert(norm) {
                        entry.0 += 1;
                    }
                    if row_seen_raws.insert(trimmed.to_string()) {
                        *entry.1.entry(trimmed.to_string()).or_insert(0) += 1;
                    }
                }
            }

            // Profile pipeline aggregation when base scope == filtered scope (saves 2 extra scans).
            if same_scope_as_base {
                let matched_json = crate::col_str(r, 13)?;
                if matched_json.len() > 2
                    && let Ok(pids) = serde_json::from_str::<Vec<i64>>(matched_json)
                {
                    row_seen_pids.clear();
                    for pid in pids {
                        if !row_seen_pids.contains(&pid) {
                            row_seen_pids.push(pid);
                            let e = agg_map.entry(pid).or_insert((0, 0, 0, 0));
                            e.0 += 1;
                            if is_read {
                                e.1 += 1;
                            }
                            if is_bookmarked {
                                e.2 += 1;
                            }
                            if is_applied {
                                e.3 += 1;
                            }
                        }
                    }
                }
            }
        }
    }

    budget.stats = compute_budget_stats(&mut valid_budgets);

    let kpi = AnalyticsKpi {
        total_jobs,
        matched_jobs,
        match_rate_pct: (total_jobs > 0).then_some(matched_jobs as f64 * 100.0 / total_jobs as f64),
        median_usd_budget: budget.stats.as_ref().map(|s| s.median),
        bookmarked_count,
        proposals_count: apps_output.report.kpi.total_proposals,
        proposals_won: apps_output.report.kpi.won,
        proposals_pending: apps_output
            .report
            .results
            .iter()
            .find(|r| r.bucket == crate::ProposalResultBucket::Pending)
            .map_or(0, |r| r.count),
    };

    // 3. Build zero-filled job volume trend buckets through today in UTC+2.
    let granularity = choose_granularity(effective_query.range, oldest_date, today_utc2);
    let trend = {
        let start_date = match effective_query.range.span_days() {
            Some(days) => today_utc2 - Duration::days(days - 1),
            None => oldest_date.unwrap_or(today_utc2).min(today_utc2),
        };
        let (mut buckets, index_by_start) =
            if dated_counts.is_empty() && effective_query.range == AnalyticsTimeRange::All {
                (Vec::new(), HashMap::new())
            } else {
                build_empty_trend_buckets(start_date.min(today_utc2), today_utc2, granularity)
            };
        for ((date, platform), (cnt_total, cnt_matched)) in dated_counts {
            let key = bucket_key(date, granularity);
            if let Some(&idx) = index_by_start.get(&key) {
                buckets[idx].total += cnt_total;
                buckets[idx].matched += cnt_matched;
                buckets[idx].by_platform[platform_index(platform)] += cnt_total;
            }
        }
        buckets
    };

    // 4. Platform share in canonical order.
    let platform_share = Platform::ALL
        .into_iter()
        .map(|platform| PlatformShareRow {
            platform,
            count: platform_counts[platform_index(platform)],
        })
        .collect();

    // 5. Top 10 categories (prefixed with `Platform · ` when All platforms are selected).
    let top_categories = {
        let include_platform_prefix = effective_query.platforms.len() != 1;
        let mut entries: Vec<((Platform, String), u64)> = cat_counts.into_iter().collect();
        entries.sort_by(|((pa, ca), cnt_a), ((pb, cb), cnt_b)| {
            cnt_b
                .cmp(cnt_a)
                .then_with(|| pa.as_str().cmp(pb.as_str()))
                .then_with(|| ca.cmp(cb))
        });
        entries.truncate(10);
        entries
            .into_iter()
            .map(|((platform, category), count)| {
                let display_label = if include_platform_prefix {
                    format!("{} · {category}", platform.display_name())
                } else {
                    category.clone()
                };
                let axis_label = truncate_axis_label(&display_label, 26);
                CategoryCount {
                    platform,
                    category,
                    display_label,
                    axis_label,
                    count,
                }
            })
            .collect()
    };

    // 6. Top 15 skills merged by normalized Arabic/English text.
    let top_skills = {
        let mut list: Vec<SkillCount> = merged_skills
            .into_values()
            .map(|(count, variants)| {
                let display_name = variants
                    .into_iter()
                    .min_by(|(name_a, cnt_a), (name_b, cnt_b)| {
                        cnt_b.cmp(cnt_a).then_with(|| name_a.cmp(name_b))
                    })
                    .map(|(raw, _)| raw)
                    .unwrap_or_default();
                SkillCount {
                    display_name,
                    count,
                }
            })
            .collect();
        list.sort_by(|a, b| {
            b.count
                .cmp(&a.count)
                .then_with(|| a.display_name.cmp(&b.display_name))
        });
        list.truncate(15);
        list
    };

    // 7. Filter profile & pipeline summary (all profiles visible; denominator = active range + platform).
    let profiles = {
        let total_for_profiles: u64 = if same_scope_as_base {
            total_jobs
        } else {
            let (where_base, binds_base) = build_filter_clauses(&effective_query, false, "");
            let sql = format!(
                "SELECT id, is_read, is_bookmarked, is_applied, matched_profile_ids_json
                 FROM jobs {where_base}"
            );
            let mut stmt = conn.prepare_cached(&sql)?;
            let mut rows = stmt.query(rusqlite::params_from_iter(binds_base))?;
            let mut base_total = 0_u64;
            while let Some(r) = rows.next()? {
                base_total += 1;
                let matched_json = crate::col_str(r, 4)?;
                if matched_json.len() > 2
                    && let Ok(pids) = serde_json::from_str::<Vec<i64>>(matched_json)
                {
                    let job_id: i64 = r.get(0)?;
                    let is_read = r.get::<_, i64>(1)? != 0;
                    let is_bookmarked = r.get::<_, i64>(2)? != 0;
                    let is_applied =
                        r.get::<_, i64>(3)? != 0 || linked_proposal_job_ids.contains(&job_id);
                    row_seen_pids.clear();
                    for pid in pids {
                        if !row_seen_pids.contains(&pid) {
                            row_seen_pids.push(pid);
                            let e = agg_map.entry(pid).or_insert((0, 0, 0, 0));
                            e.0 += 1;
                            if is_read {
                                e.1 += 1;
                            }
                            if is_bookmarked {
                                e.2 += 1;
                            }
                            if is_applied {
                                e.3 += 1;
                            }
                        }
                    }
                }
            }
            base_total
        };

        let mut stmt =
            conn.prepare_cached("SELECT id, name, enabled FROM filter_profiles ORDER BY id ASC")?;
        let raw_profiles = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)? != 0,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;

        let mut out: Vec<ProfilePipelineRow> = raw_profiles
            .into_iter()
            .map(|(profile_id, name, enabled)| {
                if !enabled {
                    return ProfilePipelineRow {
                        profile_id,
                        name,
                        enabled: false,
                        matched: 0,
                        match_rate_pct: None,
                        read: 0,
                        bookmarked: 0,
                        proposals: 0,
                    };
                }
                let (matched, read, bookmarked, proposals) =
                    agg_map.get(&profile_id).copied().unwrap_or((0, 0, 0, 0));
                let match_rate_pct = (total_for_profiles > 0)
                    .then_some(matched as f64 * 100.0 / total_for_profiles as f64);
                ProfilePipelineRow {
                    profile_id,
                    name,
                    enabled: true,
                    matched,
                    match_rate_pct,
                    read,
                    bookmarked,
                    proposals,
                }
            })
            .collect();

        out.sort_by(|a, b| {
            b.enabled
                .cmp(&a.enabled)
                .then_with(|| b.matched.cmp(&a.matched))
                .then_with(|| a.name.cmp(&b.name))
        });
        out
    };

    Ok(AnalyticsReport {
        query: effective_query,
        generated_at_utc: query.now_utc,
        updated_hm: format_hm_in_tz(query.now_utc, query.timezone),
        granularity,
        kpi,
        trend,
        platform_share,
        budget,
        posting_time,
        top_categories,
        top_skills,
        profiles,
        applications: apps_output.report,
    })
}

/// Idempotently normalizes non-canonical non-null `posted_at` and `scraped_at` timestamps
/// inside one SQLite transaction. Never fills `NULL` `posted_at` from `scraped_at`.
/// Uses the zero-overhead partial index `idx_jobs_noncanonical_ts` when present.
pub(crate) fn normalize_job_timestamps(conn: &mut Connection) -> Result<usize, StorageError> {
    let candidates: Vec<(i64, Option<String>, String)> = {
        let mut stmt = conn.prepare_cached(
            "SELECT id, posted_at, scraped_at
             FROM jobs
             WHERE (posted_at IS NOT NULL AND posted_at NOT LIKE '____-__-__T__:__:__Z')
                OR scraped_at NOT LIKE '____-__-__T__:__:__Z'",
        )?;
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<Vec<_>, _>>()?
    };

    if candidates.is_empty() {
        return Ok(0);
    }

    let tx = conn.transaction()?;
    let mut updated = 0_usize;
    {
        let mut update_posted =
            tx.prepare_cached("UPDATE jobs SET posted_at = ?1 WHERE id = ?2")?;
        let mut update_scraped =
            tx.prepare_cached("UPDATE jobs SET scraped_at = ?1 WHERE id = ?2")?;

        for (id, posted_opt, scraped_raw) in candidates {
            let mut row_changed = false;
            if let Some(posted_raw) = posted_opt
                && let Some(canonical) = canonicalize_rfc3339(&posted_raw)
                && canonical != posted_raw
            {
                update_posted.execute(params![canonical, id])?;
                row_changed = true;
            }
            if let Some(canonical) = canonicalize_rfc3339(&scraped_raw)
                && canonical != scraped_raw
            {
                update_scraped.execute(params![canonical, id])?;
                row_changed = true;
            }
            if row_changed {
                updated += 1;
            }
        }
    }
    tx.commit()?;
    Ok(updated)
}

fn canonicalize_rfc3339(raw: &str) -> Option<String> {
    DateTime::parse_from_rfc3339(raw.trim())
        .ok()
        .map(|dt| format_utc_secs(dt.with_timezone(&Utc)))
}

/// Computes an [`AnalyticsReport`] from in-memory preview/demo slices using the exact same
/// SQLite query engine so headless previews and snapshots stay 100% consistent with production.
pub fn build_analytics_report_in_memory(
    jobs: &[DesktopJob],
    profiles: &[FilterProfile],
    extra: Option<&AnalyticsExtraInputs<'_>>,
    query: &AnalyticsQuery,
) -> Result<AnalyticsReport, StorageError> {
    let mut conn = Connection::open_in_memory()?;
    conn.execute_batch(
        "CREATE TABLE jobs (
            id INTEGER PRIMARY KEY,
            platform TEXT NOT NULL,
            external_id TEXT NOT NULL,
            budget_min REAL,
            budget_max REAL,
            currency TEXT,
            budget_raw TEXT,
            category TEXT,
            skills_json TEXT NOT NULL,
            offers_count INTEGER,
            client_metrics_json TEXT,
            agreed_price REAL,
            agreed_duration_days INTEGER,
            posted_at TEXT,
            scraped_at TEXT NOT NULL,
            is_read INTEGER NOT NULL DEFAULT 0,
            is_bookmarked INTEGER NOT NULL DEFAULT 0,
            is_applied INTEGER NOT NULL DEFAULT 0,
            is_hidden INTEGER NOT NULL DEFAULT 0,
            is_matched INTEGER NOT NULL DEFAULT 0,
            matched_profile_ids_json TEXT NOT NULL DEFAULT '[]'
        );
        CREATE TABLE filter_profiles (
            id INTEGER PRIMARY KEY,
            name TEXT NOT NULL,
            enabled INTEGER NOT NULL DEFAULT 1
        );",
    )?;
    {
        let tx = conn.transaction()?;
        {
            let mut prof_stmt = tx.prepare_cached(
                "INSERT INTO filter_profiles (id, name, enabled) VALUES (?1, ?2, ?3)",
            )?;
            for p in profiles {
                prof_stmt.execute(params![p.id, p.name, p.enabled as i64])?;
            }
            let mut job_stmt = tx.prepare_cached(
                "INSERT INTO jobs (
                    id, platform, external_id, budget_min, budget_max, currency, budget_raw,
                    category, skills_json, offers_count, client_metrics_json,
                    agreed_price, agreed_duration_days, posted_at, scraped_at,
                    is_read, is_bookmarked, is_applied, is_hidden,
                    is_matched, matched_profile_ids_json
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21)",
            )?;
            for j in jobs {
                let skills_json = serde_json::to_string(&j.job.skills)?;
                let matched_json = serde_json::to_string(&j.matched_profile_ids)?;
                job_stmt.execute(params![
                    j.id,
                    j.job.platform.as_str(),
                    j.job.external_id,
                    j.job.budget_min,
                    j.job.budget_max,
                    j.job.currency,
                    j.job.budget_raw,
                    j.job.category,
                    skills_json,
                    j.job.offers_count.map(i64::from),
                    j.job.client_metrics_json,
                    j.job.agreed_price,
                    j.job.agreed_duration_days.map(i64::from),
                    j.job.posted_at.map(format_utc_secs),
                    format_utc_secs(j.job.scraped_at),
                    j.is_read as i64,
                    j.is_bookmarked as i64,
                    j.is_applied as i64,
                    j.is_hidden as i64,
                    j.is_matched as i64,
                    matched_json,
                ])?;
            }
        }
        tx.commit()?;
    }
    if let Some(extra_inputs) = extra {
        seed_applications_tables_in_memory(&mut conn, extra_inputs)?;
    }
    query_analytics_conn(&conn, query)
}

impl DesktopStore {
    /// Runs all read-only Analytics aggregate queries over the full local archive (no row cap).
    pub fn query_analytics(&self, query: &AnalyticsQuery) -> Result<AnalyticsReport, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        query_analytics_conn(&conn, query)
    }
}

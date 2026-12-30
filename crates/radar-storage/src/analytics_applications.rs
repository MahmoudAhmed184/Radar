//! Read-only Applications analytics queries backing the Analytics -> Applications tab (#9).
//!
//! Computes real proposal outcome funnels, multi-dimension breakdowns (including draft-based
//! attribution and score tiers), response speed vs. outcome, quota efficiency, USD bid value
//! totals, and strictly platform-scoped bid comparison charts (`avg_offer_amount` on
//! Mostaql/Kafiil, `agreed_price`/`agreed_duration_days` on Kafiil only, and
//! `ongoing_communications` activity on Mostaql only).

use crate::StorageError;
use crate::analytics::{
    AnalyticsQuery, AnalyticsScope, BUDGET_BUCKET_LABELS, BudgetBucket, BudgetStats,
    bucket_index_for_usd, compute_budget_stats, date_start_utc, local_components_in_tz,
    parse_effective_utc, platform_index, truncate_axis_label,
};
use crate::proposal_store::table_exists;
use chrono::{Duration, NaiveDate};
use radar_core::text::normalize_text;
use radar_core::{
    ApplyPolicy, ClientMetrics, ExecutionMode, MetricValue, Platform, ProposalOutcome,
    ProposalStatus, ScoreTier, TrackedEventKind, TrackedSnapshot, format_utc_secs,
};
use rusqlite::Connection;
use rusqlite::types::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::str::FromStr;

/// Half-open response-speed bucket labels (`submitted_at - posted_at`).
pub const RESPONSE_SPEED_LABELS: [&str; 6] = ["<15m", "15m–1h", "1–6h", "6–24h", "1–3d", "3d+"];

/// Offer-count competition bucket labels.
pub const OFFER_COUNT_LABELS: [&str; 6] = ["0", "1–4", "5–9", "10–19", "20+", "Unknown"];

/// Kafiil agreed-duration bucket labels (days).
pub const DURATION_BUCKET_LABELS: [&str; 5] = ["1–3d", "4–7d", "8–14d", "15–30d", "31d+"];

/// Mostaql `ongoing_communications` bucket labels.
pub const COMMS_BUCKET_LABELS: [&str; 5] = ["0", "1", "2–3", "4–5", "6+"];

/// Dimension selector for the interactive Applications breakdowns panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BreakdownDimension {
    #[default]
    Platform,
    Category,
    Skill,
    Language,
    BudgetBand,
    OfferCount,
    ScoreTier,
    Template,
    Persona,
    SendMethod,
    Rule,
}

impl BreakdownDimension {
    pub const ALL: [BreakdownDimension; 11] = [
        BreakdownDimension::Platform,
        BreakdownDimension::Category,
        BreakdownDimension::Skill,
        BreakdownDimension::Language,
        BreakdownDimension::BudgetBand,
        BreakdownDimension::OfferCount,
        BreakdownDimension::ScoreTier,
        BreakdownDimension::Template,
        BreakdownDimension::Persona,
        BreakdownDimension::SendMethod,
        BreakdownDimension::Rule,
    ];

    pub fn key(self) -> &'static str {
        match self {
            BreakdownDimension::Platform => "platform",
            BreakdownDimension::Category => "category",
            BreakdownDimension::Skill => "skill",
            BreakdownDimension::Language => "language",
            BreakdownDimension::BudgetBand => "budget",
            BreakdownDimension::OfferCount => "offers",
            BreakdownDimension::ScoreTier => "score_tier",
            BreakdownDimension::Template => "template",
            BreakdownDimension::Persona => "persona",
            BreakdownDimension::SendMethod => "send_method",
            BreakdownDimension::Rule => "rule",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            BreakdownDimension::Platform => "Platform",
            BreakdownDimension::Category => "Category",
            BreakdownDimension::Skill => "Skill",
            BreakdownDimension::Language => "Language",
            BreakdownDimension::BudgetBand => "Budget",
            BreakdownDimension::OfferCount => "Offers",
            BreakdownDimension::ScoreTier => "Score tier",
            BreakdownDimension::Template => "Template",
            BreakdownDimension::Persona => "Persona",
            BreakdownDimension::SendMethod => "Send method",
            BreakdownDimension::Rule => "Rule",
        }
    }
}

/// Mutually exclusive result bucket for every proposal row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProposalResultBucket {
    Pending,
    Won,
    Lost,
    ClosedNoHire,
    Withdrawn,
    Cancelled,
    Unknown,
}

impl ProposalResultBucket {
    pub const CORE: [ProposalResultBucket; 6] = [
        ProposalResultBucket::Pending,
        ProposalResultBucket::Won,
        ProposalResultBucket::Lost,
        ProposalResultBucket::ClosedNoHire,
        ProposalResultBucket::Withdrawn,
        ProposalResultBucket::Cancelled,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ProposalResultBucket::Pending => "Pending",
            ProposalResultBucket::Won => "Won",
            ProposalResultBucket::Lost => "Lost",
            ProposalResultBucket::ClosedNoHire => "Closed without hire",
            ProposalResultBucket::Withdrawn => "Withdrawn",
            ProposalResultBucket::Cancelled => "Cancelled",
            ProposalResultBucket::Unknown => "Unknown",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            ProposalResultBucket::Pending => "Pending",
            ProposalResultBucket::Won => "Won",
            ProposalResultBucket::Lost => "Lost",
            ProposalResultBucket::ClosedNoHire => "Closed",
            ProposalResultBucket::Withdrawn => "Withdrawn",
            ProposalResultBucket::Cancelled => "Cancelled",
            ProposalResultBucket::Unknown => "Unknown",
        }
    }
}

/// Classifies a proposal into a single mutually exclusive result bucket.
/// Explicit manual outcomes (`Won`, `Lost`, `Withdrawn`) override derived status labels.
pub fn classify_proposal_result(
    status: ProposalStatus,
    outcome: Option<ProposalOutcome>,
) -> ProposalResultBucket {
    match outcome {
        Some(ProposalOutcome::Won) => ProposalResultBucket::Won,
        Some(ProposalOutcome::Lost) => ProposalResultBucket::Lost,
        Some(ProposalOutcome::Withdrawn) => ProposalResultBucket::Withdrawn,
        None => match status {
            ProposalStatus::Pending => ProposalResultBucket::Pending,
            ProposalStatus::InProgress | ProposalStatus::Completed => ProposalResultBucket::Won,
            ProposalStatus::Excluded => ProposalResultBucket::Lost,
            ProposalStatus::Closed => ProposalResultBucket::ClosedNoHire,
            ProposalStatus::Withdrawn => ProposalResultBucket::Withdrawn,
            ProposalStatus::Cancelled => ProposalResultBucket::Cancelled,
            ProposalStatus::Unknown => ProposalResultBucket::Unknown,
        },
    }
}

/// Raw count, share percentage, and valid USD total for one result bucket.
#[derive(Debug, Clone, PartialEq)]
pub struct ResultCountRow {
    pub bucket: ProposalResultBucket,
    pub count: u64,
    pub share_pct: Option<f64>,
    pub usd_total: f64,
    pub usd_count: u64,
}

/// Pre-bid funnel counts backed by `drafts` plus matching sent `proposals`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DraftFunnelCounts {
    pub total_drafts: u64,
    pub prefilled: u64,
    pub draft_or_final: u64,
    pub failed: u64,
    pub expired: u64,
    pub archived_or_superseded: u64,
    pub sent_proposals: u64,
}

/// Shared outcome breakdown row across all breakdown dimensions and response-speed buckets.
#[derive(Debug, Clone, PartialEq)]
pub struct OutcomeBreakdownRow {
    pub label: String,
    pub platform: Option<Platform>,
    pub total: u64,
    pub pending: u64,
    pub won: u64,
    pub lost: u64,
    pub closed_no_hire: u64,
    pub withdrawn: u64,
    pub cancelled: u64,
    pub unknown: u64,
    pub decided_count: u64,
    pub win_rate_of_all_pct: Option<f64>,
    pub win_rate_of_decided_pct: Option<f64>,
    pub bid_usd_total: f64,
    pub bid_usd_count: u64,
}

impl OutcomeBreakdownRow {
    fn new(label: String, platform: Option<Platform>) -> Self {
        Self {
            label,
            platform,
            total: 0,
            pending: 0,
            won: 0,
            lost: 0,
            closed_no_hire: 0,
            withdrawn: 0,
            cancelled: 0,
            unknown: 0,
            decided_count: 0,
            win_rate_of_all_pct: None,
            win_rate_of_decided_pct: None,
            bid_usd_total: 0.0,
            bid_usd_count: 0,
        }
    }

    fn record(&mut self, bucket: ProposalResultBucket, valid_usd: Option<f64>) {
        self.total += 1;
        match bucket {
            ProposalResultBucket::Pending => self.pending += 1,
            ProposalResultBucket::Won => self.won += 1,
            ProposalResultBucket::Lost => self.lost += 1,
            ProposalResultBucket::ClosedNoHire => self.closed_no_hire += 1,
            ProposalResultBucket::Withdrawn => self.withdrawn += 1,
            ProposalResultBucket::Cancelled => self.cancelled += 1,
            ProposalResultBucket::Unknown => self.unknown += 1,
        }
        if let Some(v) = valid_usd {
            self.bid_usd_total += v;
            self.bid_usd_count += 1;
        }
    }

    fn finalize(&mut self) {
        self.decided_count = self.won + self.lost + self.closed_no_hire;
        self.win_rate_of_all_pct =
            (self.total > 0).then_some(self.won as f64 * 100.0 / self.total as f64);
        self.win_rate_of_decided_pct =
            (self.decided_count > 0).then_some(self.won as f64 * 100.0 / self.decided_count as f64);
    }
}

/// All Applications breakdown tables.
#[derive(Debug, Clone, PartialEq)]
pub struct OutcomeBreakdowns {
    pub by_platform: Vec<OutcomeBreakdownRow>,
    pub by_category: Vec<OutcomeBreakdownRow>,
    pub by_skill: Vec<OutcomeBreakdownRow>,
    pub by_language: Vec<OutcomeBreakdownRow>,
    pub by_budget_band: Vec<OutcomeBreakdownRow>,
    pub by_offer_count: Vec<OutcomeBreakdownRow>,
    pub offers_from_baseline_events: u64,
    pub by_score_tier: Vec<OutcomeBreakdownRow>,
    pub high_score_threshold: u8,
    pub mid_score_threshold: u8,
    pub by_template: Vec<OutcomeBreakdownRow>,
    pub by_persona: Vec<OutcomeBreakdownRow>,
    pub by_send_method: Vec<OutcomeBreakdownRow>,
    pub draft_linked_proposals: u64,
    pub rule_attribution_available: bool,
}

/// Response speed (`submitted_at - posted_at`) vs. outcome summary.
#[derive(Debug, Clone, PartialEq)]
pub struct ResponseSpeedSummary {
    pub buckets: Vec<OutcomeBreakdownRow>,
    pub sample_count: u64,
    pub missing_link_or_posted_at: u64,
    pub negative_delta_skipped: u64,
    pub median_secs: Option<i64>,
    pub won_median_secs: Option<i64>,
    pub non_won_median_secs: Option<i64>,
}

/// Per-platform bid quota efficiency entry.
#[derive(Debug, Clone, PartialEq)]
pub struct QuotaEfficiencyRow {
    pub platform: Platform,
    pub has_bid_quota: bool,
    pub bids_spent: u64,
    pub won: u64,
    pub wins_per_10_bids: Option<f64>,
    pub available_bids: Option<u32>,
    pub max_bids_limit: Option<u32>,
}

/// Valid USD proposal value totals and averages with explicit sample counts.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BidValueTotals {
    pub total_usd: f64,
    pub total_count: u64,
    pub pending_usd: f64,
    pub pending_count: u64,
    pub won_usd: f64,
    pub won_count: u64,
    pub lost_usd: f64,
    pub lost_count: u64,
    pub closed_usd: f64,
    pub closed_count: u64,
    pub withdrawn_or_cancelled_usd: f64,
    pub withdrawn_or_cancelled_count: u64,
    pub non_usd_or_missing_count: u64,
    pub avg_won_bid_usd: Option<f64>,
    pub avg_lost_bid_usd: Option<f64>,
}

/// Market `avg_offer_amount` vs. user's bids for a single supported platform.
#[derive(Debug, Clone, PartialEq)]
pub struct PlatformOfferStats {
    pub platform: Platform,
    pub in_scope: bool,
    pub market_count: u64,
    pub market_stats: Option<BudgetStats>,
    pub market_mean: Option<f64>,
    pub my_bid_count: u64,
    pub my_bid_median: Option<f64>,
    pub my_bid_mean: Option<f64>,
}

/// `avg_offer_amount` comparison scoped strictly to Mostaql and Kafiil.
#[derive(Debug, Clone, PartialEq)]
pub struct AvgOfferComparison {
    pub in_scope: bool,
    pub mostaql: PlatformOfferStats,
    pub kafiil: PlatformOfferStats,
    pub buckets: [BudgetBucket; 7],
    pub total_jobs_with_metric: u64,
    pub non_usd_skipped: u64,
}

/// Simple labeled count bar entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LabeledCount {
    pub label: &'static str,
    pub count: u64,
}

/// Duration summary statistics in days.
#[derive(Debug, Clone, PartialEq)]
pub struct DurationStats {
    pub min: u32,
    pub median: f64,
    pub max: u32,
    pub mean: f64,
}

/// `agreed_price` and `agreed_duration_days` comparison scoped strictly to Kafiil.
#[derive(Debug, Clone, PartialEq)]
pub struct KafiilAgreedMetrics {
    pub in_scope: bool,
    pub price_buckets: [BudgetBucket; 7],
    pub price_stats: Option<BudgetStats>,
    pub price_count: u64,
    pub duration_buckets: [LabeledCount; 5],
    pub duration_stats: Option<DurationStats>,
    pub duration_count: u64,
    pub my_bid_count: u64,
    pub my_bid_median: Option<f64>,
    pub my_duration_count: u64,
    pub my_duration_median: Option<f64>,
    pub non_usd_price_skipped: u64,
}

/// Daily tracked communications activity bar point (Mostaql only).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DailyCommsActivity {
    pub date: NaiveDate,
    pub label: String,
    pub comms_increased: u64,
    pub status_changed: u64,
    pub total_events: u64,
}

/// `ongoing_communications` distribution and tracked activity scoped strictly to Mostaql.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MostaqlCommsActivity {
    pub in_scope: bool,
    pub jobs_with_metric: u64,
    pub jobs_with_active_comms: u64,
    pub buckets: [LabeledCount; 5],
    pub comms_increased_events: u64,
    pub distinct_jobs_with_comms_increase: u64,
    pub status_changed_events: u64,
    pub total_tracked_events: u64,
    pub activity_by_day: Vec<DailyCommsActivity>,
}

/// Headline KPI metrics displayed at the top of the Applications tab.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ApplicationsAnalyticsKpi {
    pub total_proposals: u64,
    pub pending: u64,
    pub won: u64,
    pub lost: u64,
    pub closed_no_hire: u64,
    pub withdrawn: u64,
    pub cancelled: u64,
    pub unknown: u64,
    pub decided_count: u64,
    pub win_rate_of_decided_pct: Option<f64>,
    pub win_rate_of_all_pct: Option<f64>,
    pub wins_per_10_bids: Option<f64>,
    pub median_response_secs: Option<i64>,
    pub excluded_unlinked_for_scope: u64,
    pub time_to_outcome_available: bool,
}

/// Complete typed Applications analytics report attached to [`crate::AnalyticsReport`].
#[derive(Debug, Clone, PartialEq)]
pub struct ApplicationsAnalyticsReport {
    pub kpi: ApplicationsAnalyticsKpi,
    pub results: Vec<ResultCountRow>,
    pub draft_funnel: DraftFunnelCounts,
    pub breakdowns: OutcomeBreakdowns,
    pub response_speed: ResponseSpeedSummary,
    pub quota_efficiency: Vec<QuotaEfficiencyRow>,
    pub values: BidValueTotals,
    pub avg_offer_comparison: AvgOfferComparison,
    pub kafiil_agreed: KafiilAgreedMetrics,
    pub mostaql_comms: MostaqlCommsActivity,
}

/// Internal result bundle returned to `query_analytics_conn`.
pub(crate) struct ApplicationsQueryOutput {
    pub report: ApplicationsAnalyticsReport,
    pub linked_proposal_job_ids: HashSet<i64>,
}

#[derive(Debug, Clone)]
struct DraftAttrib {
    rank: u8,
    updated_at: String,
    id: i64,
    template_label: Option<String>,
    persona_label: Option<String>,
    execution_mode: Option<ExecutionMode>,
}

fn draft_status_rank(status: &str) -> u8 {
    match status {
        "prefilled" => 4,
        "final" => 3,
        "draft" => 2,
        _ => 1,
    }
}

fn should_replace_draft(existing: &DraftAttrib, candidate: &DraftAttrib) -> bool {
    (candidate.rank, candidate.updated_at.as_str(), candidate.id)
        > (existing.rank, existing.updated_at.as_str(), existing.id)
}

fn has_table(conn: &Connection, name: &str) -> Result<bool, StorageError> {
    table_exists(conn, name)
}

fn date_bounds_utc(query: &AnalyticsQuery) -> Option<(String, String)> {
    let days = query.range.span_days()?;
    let today_local = local_components_in_tz(query.now_utc, query.timezone).0;
    let start_date = today_local - Duration::days(days - 1);
    let start_utc = date_start_utc(start_date, query.timezone);
    let end_exclusive_utc = date_start_utc(today_local + Duration::days(1), query.timezone);
    Some((
        format_utc_secs(start_utc),
        format_utc_secs(end_exclusive_utc),
    ))
}

fn platform_in_query(query: &AnalyticsQuery, platform: Platform) -> bool {
    query.platforms.is_empty() || query.platforms.contains(&platform)
}

fn job_matches_scope_and_profiles(
    is_matched: bool,
    matched_json: &str,
    query: &AnalyticsQuery,
) -> bool {
    if !query.profile_ids.is_empty() {
        if !is_matched || matched_json.len() <= 2 {
            return false;
        }
        let Ok(pids) = serde_json::from_str::<Vec<i64>>(matched_json) else {
            return false;
        };
        pids.iter().any(|pid| query.profile_ids.contains(pid))
    } else if query.scope == AnalyticsScope::Matched {
        is_matched
    } else {
        true
    }
}

fn valid_usd_amount(amount: Option<f64>, currency: Option<&str>) -> Option<f64> {
    let val = amount.filter(|v| v.is_finite() && *v > 0.0)?;
    let is_usd = currency
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .is_some_and(|c| c.eq_ignore_ascii_case("USD"));
    is_usd.then_some(val)
}

fn is_non_usd_currency(currency: Option<&str>) -> bool {
    currency
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .is_some_and(|c| !c.eq_ignore_ascii_case("USD"))
}

fn median_i64(values: &mut [i64]) -> Option<i64> {
    if values.is_empty() {
        return None;
    }
    values.sort_unstable();
    let mid = values.len() / 2;
    if values.len() % 2 == 1 {
        Some(values[mid])
    } else {
        Some(((values[mid - 1] as i128 + values[mid] as i128) / 2) as i64)
    }
}

fn median_f64(values: &mut [f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(f64::total_cmp);
    let mid = values.len() / 2;
    if values.len() % 2 == 1 {
        Some(values[mid])
    } else {
        Some((values[mid - 1] + values[mid]) / 2.0)
    }
}

fn mean_f64(values: &[f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    Some(values.iter().sum::<f64>() / values.len() as f64)
}

fn compute_duration_stats(values: &mut [u32]) -> Option<DurationStats> {
    if values.is_empty() {
        return None;
    }
    values.sort_unstable();
    let mid = values.len() / 2;
    let median = if values.len() % 2 == 1 {
        f64::from(values[mid])
    } else {
        (f64::from(values[mid - 1]) + f64::from(values[mid])) / 2.0
    };
    let sum: f64 = values.iter().map(|&d| f64::from(d)).sum();
    Some(DurationStats {
        min: values[0],
        median,
        max: values[values.len() - 1],
        mean: sum / values.len() as f64,
    })
}

fn offer_bucket_index(count: Option<u32>) -> usize {
    match count {
        Some(0) => 0,
        Some(1..=4) => 1,
        Some(5..=9) => 2,
        Some(10..=19) => 3,
        Some(_) => 4,
        None => 5,
    }
}

fn response_speed_bucket_index(delta_secs: i64) -> usize {
    if delta_secs < 900 {
        0 // <15m
    } else if delta_secs < 3_600 {
        1 // 15m–1h
    } else if delta_secs < 21_600 {
        2 // 1–6h
    } else if delta_secs < 86_400 {
        3 // 6–24h
    } else if delta_secs < 259_200 {
        4 // 1–3d
    } else {
        5 // 3d+
    }
}

fn duration_bucket_index(days: u32) -> usize {
    match days {
        0..=3 => 0,
        4..=7 => 1,
        8..=14 => 2,
        15..=30 => 3,
        _ => 4,
    }
}

fn comms_bucket_index(count: u32) -> usize {
    match count {
        0 => 0,
        1 => 1,
        2..=3 => 2,
        4..=5 => 3,
        _ => 4,
    }
}

fn language_label(raw: Option<&str>) -> &'static str {
    match raw.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
        Some("ar") | Some("arabic") => "Arabic",
        Some("en") | Some("english") => "English",
        Some("mixed") => "Mixed",
        _ => "Unknown",
    }
}

fn send_method_label(mode: Option<ExecutionMode>) -> &'static str {
    match mode {
        Some(ExecutionMode::DirectApi) => "Direct Gemini API",
        Some(ExecutionMode::WebBridge) => "Web Bridge",
        Some(ExecutionMode::Prefill) => "Prefill",
        None => "Manual / unlinked",
    }
}

fn record_map_row(
    map: &mut HashMap<String, OutcomeBreakdownRow>,
    key: String,
    bucket: ProposalResultBucket,
    valid_usd: Option<f64>,
) {
    let row = map
        .entry(key.clone())
        .or_insert_with(|| OutcomeBreakdownRow::new(key, None));
    row.record(bucket, valid_usd);
}

fn finalize_sorted_rows(
    map: HashMap<String, OutcomeBreakdownRow>,
    limit: Option<usize>,
) -> Vec<OutcomeBreakdownRow> {
    let mut rows: Vec<OutcomeBreakdownRow> = map
        .into_values()
        .map(|mut row| {
            row.finalize();
            row
        })
        .collect();
    rows.sort_by(|a, b| {
        b.total
            .cmp(&a.total)
            .then_with(|| b.won.cmp(&a.won))
            .then_with(|| a.label.cmp(&b.label))
    });
    if let Some(max_len) = limit {
        rows.truncate(max_len);
    }
    rows
}

fn compute_budget_band_for_job(
    budget_min: Option<f64>,
    budget_max: Option<f64>,
    currency: Option<&str>,
) -> usize {
    let is_usd = currency
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .is_some_and(|c| c.eq_ignore_ascii_case("USD"));
    if !is_usd {
        return 7;
    }
    let min_ok = budget_min.is_none_or(|v| v.is_finite() && v > 0.0);
    let max_ok = budget_max.is_none_or(|v| v.is_finite() && v > 0.0);
    let order_ok = match (budget_min, budget_max) {
        (Some(lo), Some(hi)) => lo <= hi,
        _ => true,
    };
    if !min_ok || !max_ok || !order_ok {
        return 7;
    }
    let value = match (budget_min, budget_max) {
        (Some(lo), Some(hi)) => (lo + hi) / 2.0,
        (Some(v), None) | (None, Some(v)) => v,
        (None, None) => return 7,
    };
    bucket_index_for_usd(value)
}

fn empty_budget_buckets() -> [BudgetBucket; 7] {
    BUDGET_BUCKET_LABELS.map(|label| BudgetBucket { label, count: 0 })
}

fn read_policy_thresholds(conn: &Connection) -> (u8, u8) {
    let defaults = ApplyPolicy::default();
    if !has_table(conn, "apply_policies").unwrap_or(false) {
        return defaults.normalized_band_thresholds();
    }
    conn.query_row(
        "SELECT high_score_threshold, mid_score_threshold FROM apply_policies WHERE id = 1",
        [],
        |r| {
            let high = r.get::<_, i64>(0)?.clamp(0, 100) as u8;
            let mid = r.get::<_, i64>(1)?.clamp(0, i64::from(high)) as u8;
            Ok((high, mid))
        },
    )
    .unwrap_or_else(|_| defaults.normalized_band_thresholds())
}

fn classify_score_tier(score: u8, high: u8, mid: u8) -> ScoreTier {
    if score >= high {
        ScoreTier::High
    } else if score >= mid {
        ScoreTier::Mid
    } else {
        ScoreTier::Low
    }
}

fn load_latest_score_tiers(
    conn: &Connection,
    high: u8,
    mid: u8,
) -> Result<HashMap<i64, ScoreTier>, StorageError> {
    let mut map = HashMap::new();
    if !has_table(conn, "apply_decisions")? {
        return Ok(map);
    }
    let mut stmt = conn.prepare_cached(
        "SELECT job_id, score, score_tier
         FROM (
             SELECT job_id, score, score_tier,
                    ROW_NUMBER() OVER (PARTITION BY job_id ORDER BY evaluated_at DESC, id DESC) AS rn
             FROM apply_decisions
         )
         WHERE rn = 1",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        let job_id: i64 = r.get(0)?;
        let score: Option<i64> = r.get(1)?;
        let tier_raw = crate::col_opt_str(r, 2)?;
        let tier = tier_raw
            .and_then(|s| ScoreTier::from_str(s).ok())
            .or_else(|| score.map(|s| classify_score_tier(s.clamp(0, 100) as u8, high, mid)));
        if let Some(t) = tier {
            map.insert(job_id, t);
        }
    }
    Ok(map)
}

struct SyncQuota {
    available_bids: Option<u32>,
    max_bids_limit: Option<u32>,
}

struct LoadedDrafts {
    by_job_id: HashMap<i64, DraftAttrib>,
    by_ext: HashMap<(Platform, String), DraftAttrib>,
    funnel: DraftFunnelCounts,
}

fn load_sync_quotas(conn: &Connection) -> Result<HashMap<Platform, SyncQuota>, StorageError> {
    let mut map = HashMap::new();
    if !has_table(conn, "proposal_sync_state")? {
        return Ok(map);
    }
    let mut stmt = conn.prepare_cached(
        "SELECT platform, available_bids, max_bids_limit FROM proposal_sync_state",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        let plat_raw = crate::col_str(r, 0)?;
        if let Ok(platform) = Platform::from_str(plat_raw) {
            let avail: Option<i64> = r.get(1)?;
            let max_lim: Option<i64> = r.get(2)?;
            map.insert(
                platform,
                SyncQuota {
                    available_bids: avail.and_then(|v| u32::try_from(v).ok()),
                    max_bids_limit: max_lim.and_then(|v| u32::try_from(v).ok()),
                },
            );
        }
    }
    Ok(map)
}

/// Loads best draft attribution maps (unfiltered by date so drafts started before the window
/// still link to bids sent inside it) and computes date/platform/scope-filtered draft funnel counts.
fn load_drafts_and_funnel(
    conn: &Connection,
    query: &AnalyticsQuery,
    date_bounds: Option<&(String, String)>,
    scope_active: bool,
) -> Result<LoadedDrafts, StorageError> {
    let mut by_job_id: HashMap<i64, DraftAttrib> = HashMap::new();
    let mut by_ext: HashMap<(Platform, String), DraftAttrib> = HashMap::new();
    let mut funnel = DraftFunnelCounts::default();

    if !has_table(conn, "drafts")? {
        return Ok(LoadedDrafts {
            by_job_id,
            by_ext,
            funnel,
        });
    }

    let has_pt = has_table(conn, "prompt_templates")?;
    let has_dt = has_table(conn, "default_templates")?;
    let has_personas = has_table(conn, "freelancer_personas")?;

    let pt_col = if has_pt { "pt.name" } else { "NULL" };
    let dt_col = if has_dt { "dt.name" } else { "NULL" };
    let fp_col = if has_personas { "fp.name" } else { "NULL" };
    let pt_join = if has_pt {
        "LEFT JOIN prompt_templates pt ON pt.id = d.prompt_template_id"
    } else {
        ""
    };
    let dt_join = if has_dt {
        "LEFT JOIN default_templates dt ON dt.id = d.template_id"
    } else {
        ""
    };
    let fp_join = if has_personas {
        "LEFT JOIN freelancer_personas fp ON fp.id = d.persona_id"
    } else {
        ""
    };

    let sql = format!(
        "SELECT d.id, d.job_id, d.platform, d.external_job_id, d.status,
                d.execution_mode, d.persona_name, d.created_at, d.updated_at,
                {pt_col}, {dt_col}, {fp_col},
                COALESCE(j_id.is_matched, j_ext.is_matched),
                COALESCE(j_id.matched_profile_ids_json, j_ext.matched_profile_ids_json)
         FROM drafts d
         {pt_join}
         {dt_join}
         {fp_join}
         LEFT JOIN jobs j_id ON j_id.id = d.job_id
         LEFT JOIN jobs j_ext ON d.job_id IS NULL
                              AND d.external_job_id IS NOT NULL
                              AND j_ext.platform = d.platform
                              AND j_ext.external_id = d.external_job_id"
    );

    let mut stmt = conn.prepare_cached(&sql)?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        let id: i64 = r.get(0)?;
        let job_id: Option<i64> = r.get(1)?;
        let plat_str = crate::col_str(r, 2)?;
        let platform = Platform::from_str(plat_str).unwrap_or(Platform::Mostaql);
        let ext_job_id = crate::col_opt_str(r, 3)?.map(ToOwned::to_owned);
        let status = crate::col_str(r, 4)?;
        let mode_raw = crate::col_opt_str(r, 5)?;
        let persona_name = crate::col_opt_str(r, 6)?;
        let created_at = crate::col_str(r, 7)?;
        let updated_at = crate::col_str(r, 8)?;
        let pt_name = crate::col_opt_str(r, 9)?;
        let dt_name = crate::col_opt_str(r, 10)?;
        let fp_name = crate::col_opt_str(r, 11)?;
        let job_matched: Option<i64> = r.get(12)?;
        let job_matched_json = crate::col_opt_str(r, 13)?;

        // 1. Update draft funnel counts when this draft falls inside the active filter slice.
        let in_date = date_bounds
            .is_none_or(|(start, end)| created_at >= start.as_str() && created_at < end.as_str());
        let in_plat = platform_in_query(query, platform);
        let in_scope = !scope_active
            || job_matched.is_some_and(|m| {
                job_matches_scope_and_profiles(m != 0, job_matched_json.unwrap_or("[]"), query)
            });
        if in_date && in_plat && in_scope {
            funnel.total_drafts += 1;
            match status {
                "prefilled" => funnel.prefilled += 1,
                "draft" | "final" => funnel.draft_or_final += 1,
                "failed" => funnel.failed += 1,
                "expired" => funnel.expired += 1,
                _ => funnel.archived_or_superseded += 1,
            }
        }

        // 2. Store best draft attribution candidate for matching proposals.
        let template_label = pt_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| dt_name.map(str::trim).filter(|s| !s.is_empty()))
            .map(ToOwned::to_owned);
        let persona_label = persona_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| fp_name.map(str::trim).filter(|s| !s.is_empty()))
            .map(ToOwned::to_owned);
        let execution_mode = mode_raw.and_then(|s| ExecutionMode::from_str(s).ok());
        let candidate = DraftAttrib {
            rank: draft_status_rank(status),
            updated_at: updated_at.to_string(),
            id,
            template_label,
            persona_label,
            execution_mode,
        };
        if let Some(jid) = job_id {
            match by_job_id.get(&jid) {
                Some(existing) if !should_replace_draft(existing, &candidate) => {}
                _ => {
                    by_job_id.insert(jid, candidate.clone());
                }
            }
        }
        if let Some(ext) = ext_job_id.filter(|s| !s.trim().is_empty()) {
            let key = (platform, ext);
            match by_ext.get(&key) {
                Some(existing) if !should_replace_draft(existing, &candidate) => {}
                _ => {
                    by_ext.insert(key, candidate);
                }
            }
        }
    }

    Ok(LoadedDrafts {
        by_job_id,
        by_ext,
        funnel,
    })
}

fn load_earliest_tracked_offers(
    conn: &Connection,
) -> Result<HashMap<(Platform, String), u32>, StorageError> {
    let mut map = HashMap::new();
    if !has_table(conn, "tracked_events")? {
        return Ok(map);
    }
    let mut stmt = conn.prepare_cached(
        "SELECT platform, external_id, snapshot_json
         FROM tracked_events
         ORDER BY recorded_at ASC, local_id ASC",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        let plat_raw = crate::col_str(r, 0)?;
        let Ok(platform) = Platform::from_str(plat_raw) else {
            continue;
        };
        let ext_id = crate::col_str(r, 1)?;
        let key = (platform, ext_id.to_string());
        if map.contains_key(&key) {
            continue;
        }
        let snap_raw = crate::col_str(r, 2)?;
        if let Ok(snap) = serde_json::from_str::<TrackedSnapshot>(snap_raw)
            && let Some(offers) = snap.offers_count
        {
            map.insert(key, offers);
        }
    }
    Ok(map)
}

fn query_platform_job_comparisons(
    conn: &Connection,
    query: &AnalyticsQuery,
    date_bounds: Option<&(String, String)>,
    my_bids_by_platform: &[Vec<f64>; 4],
    my_kafiil_durations: &mut [u32],
) -> Result<
    (
        AvgOfferComparison,
        KafiilAgreedMetrics,
        MostaqlCommsActivity,
    ),
    StorageError,
> {
    let mostaql_in_scope = platform_in_query(query, Platform::Mostaql);
    let kafiil_in_scope = platform_in_query(query, Platform::Kafiil);
    let avg_offer_in_scope = mostaql_in_scope || kafiil_in_scope;

    let mut clauses = Vec::new();
    let mut binds: Vec<Value> = Vec::new();
    if let Some((start, end)) = date_bounds {
        clauses.push("COALESCE(posted_at, scraped_at) >= ?".to_string());
        binds.push(Value::Text(start.clone()));
        clauses.push("COALESCE(posted_at, scraped_at) < ?".to_string());
        binds.push(Value::Text(end.clone()));
    }
    let mut scope_plats = Vec::new();
    if mostaql_in_scope {
        scope_plats.push(Platform::Mostaql);
    }
    if kafiil_in_scope {
        scope_plats.push(Platform::Kafiil);
    }

    let mut mostaql_avg_offers = Vec::<f64>::new();
    let mut kafiil_avg_offers = Vec::<f64>::new();
    let mut avg_offer_buckets = empty_budget_buckets();
    let mut avg_offer_non_usd_skipped = 0_u64;

    let mut kafiil_agreed_prices = Vec::<f64>::new();
    let mut kafiil_price_buckets = empty_budget_buckets();
    let mut kafiil_price_non_usd_skipped = 0_u64;
    let mut kafiil_agreed_durations = Vec::<u32>::new();
    let mut kafiil_duration_counts = [0_u64; 5];

    let mut mostaql_comms_counts = [0_u64; 5];
    let mut mostaql_jobs_with_metric = 0_u64;
    let mut mostaql_jobs_with_active = 0_u64;

    if !scope_plats.is_empty() {
        let plat_placeholders = std::iter::repeat_n("?", scope_plats.len())
            .collect::<Vec<_>>()
            .join(", ");
        clauses.push(format!("platform IN ({plat_placeholders})"));
        for p in scope_plats {
            binds.push(Value::Text(p.as_str().to_string()));
        }
        if !query.profile_ids.is_empty() {
            let ph = std::iter::repeat_n("?", query.profile_ids.len())
                .collect::<Vec<_>>()
                .join(", ");
            clauses.push(format!(
                "(is_matched = 1 AND json_valid(matched_profile_ids_json) AND EXISTS (SELECT 1 FROM json_each(matched_profile_ids_json) WHERE CAST(value AS INTEGER) IN ({ph})))"
            ));
            for &pid in &query.profile_ids {
                binds.push(Value::Integer(pid));
            }
        } else if query.scope == AnalyticsScope::Matched {
            clauses.push("is_matched = 1".to_string());
        }

        let where_sql = if clauses.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", clauses.join(" AND "))
        };
        let sql = format!(
            "SELECT platform, currency, client_metrics_json, agreed_price, agreed_duration_days
             FROM jobs {where_sql}"
        );
        let mut stmt = conn.prepare_cached(&sql)?;
        let mut rows = stmt.query(rusqlite::params_from_iter(binds))?;
        while let Some(r) = rows.next()? {
            let plat_str = crate::col_str(r, 0)?;
            let Ok(platform) = Platform::from_str(plat_str) else {
                continue;
            };
            let currency = crate::col_opt_str(r, 1)?;
            let metrics_raw = crate::col_opt_str(r, 2)?;
            let agreed_price: Option<f64> = r.get(3)?;
            let agreed_days: Option<i64> = r.get(4)?;
            let non_usd = is_non_usd_currency(currency);

            if let Some(metrics) = metrics_raw.and_then(ClientMetrics::from_json_str) {
                if let MetricValue::Value(avg) = metrics.avg_offer_amount
                    && avg.is_finite()
                    && avg > 0.0
                {
                    if non_usd {
                        avg_offer_non_usd_skipped += 1;
                    } else {
                        avg_offer_buckets[bucket_index_for_usd(avg)].count += 1;
                        match platform {
                            Platform::Mostaql => mostaql_avg_offers.push(avg),
                            Platform::Kafiil => kafiil_avg_offers.push(avg),
                            _ => {}
                        }
                    }
                }
                if platform == Platform::Mostaql
                    && let MetricValue::Value(comms) = metrics.ongoing_communications
                {
                    mostaql_jobs_with_metric += 1;
                    if comms >= 1 {
                        mostaql_jobs_with_active += 1;
                    }
                    mostaql_comms_counts[comms_bucket_index(comms)] += 1;
                }
            }

            if platform == Platform::Kafiil {
                if let Some(price) = agreed_price
                    && price.is_finite()
                    && price > 0.0
                {
                    if non_usd {
                        kafiil_price_non_usd_skipped += 1;
                    } else {
                        kafiil_agreed_prices.push(price);
                        kafiil_price_buckets[bucket_index_for_usd(price)].count += 1;
                    }
                }
                if let Some(days) = agreed_days.and_then(|d| u32::try_from(d).ok())
                    && days > 0
                {
                    kafiil_agreed_durations.push(days);
                    kafiil_duration_counts[duration_bucket_index(days)] += 1;
                }
            }
        }
    }

    let build_offer_stats = |platform: Platform, in_scope: bool, market: &mut Vec<f64>| {
        let mut my_bids = my_bids_by_platform[platform_index(platform)].clone();
        PlatformOfferStats {
            platform,
            in_scope,
            market_count: market.len() as u64,
            market_mean: mean_f64(market),
            market_stats: compute_budget_stats(market),
            my_bid_count: my_bids.len() as u64,
            my_bid_mean: mean_f64(&my_bids),
            my_bid_median: median_f64(&mut my_bids),
        }
    };

    let mostaql_offer_stats =
        build_offer_stats(Platform::Mostaql, mostaql_in_scope, &mut mostaql_avg_offers);
    let kafiil_offer_stats =
        build_offer_stats(Platform::Kafiil, kafiil_in_scope, &mut kafiil_avg_offers);
    let avg_offer_comparison = AvgOfferComparison {
        in_scope: avg_offer_in_scope,
        total_jobs_with_metric: mostaql_offer_stats.market_count + kafiil_offer_stats.market_count,
        mostaql: mostaql_offer_stats,
        kafiil: kafiil_offer_stats,
        buckets: avg_offer_buckets,
        non_usd_skipped: avg_offer_non_usd_skipped,
    };

    let mut my_kafiil_bids = my_bids_by_platform[platform_index(Platform::Kafiil)].clone();
    let my_kafiil_duration_median = {
        my_kafiil_durations.sort_unstable();
        if my_kafiil_durations.is_empty() {
            None
        } else {
            let mid = my_kafiil_durations.len() / 2;
            Some(if my_kafiil_durations.len() % 2 == 1 {
                f64::from(my_kafiil_durations[mid])
            } else {
                (f64::from(my_kafiil_durations[mid - 1]) + f64::from(my_kafiil_durations[mid]))
                    / 2.0
            })
        }
    };
    let kafiil_agreed = KafiilAgreedMetrics {
        in_scope: kafiil_in_scope,
        price_count: kafiil_agreed_prices.len() as u64,
        price_stats: compute_budget_stats(&mut kafiil_agreed_prices),
        price_buckets: kafiil_price_buckets,
        duration_count: kafiil_agreed_durations.len() as u64,
        duration_stats: compute_duration_stats(&mut kafiil_agreed_durations),
        duration_buckets: std::array::from_fn(|i| LabeledCount {
            label: DURATION_BUCKET_LABELS[i],
            count: kafiil_duration_counts[i],
        }),
        my_bid_count: my_kafiil_bids.len() as u64,
        my_bid_median: median_f64(&mut my_kafiil_bids),
        my_duration_count: my_kafiil_durations.len() as u64,
        my_duration_median: my_kafiil_duration_median,
        non_usd_price_skipped: kafiil_price_non_usd_skipped,
    };

    // Mostaql tracked_events ongoing_communications activity.
    let mut comms_increased_events = 0_u64;
    let mut status_changed_events = 0_u64;
    let mut total_tracked_events = 0_u64;
    let mut distinct_comms_jobs = HashSet::<String>::new();
    let mut by_day: BTreeMap<NaiveDate, (u64, u64, u64)> = BTreeMap::new();
    let scope_active = query.scope == AnalyticsScope::Matched || !query.profile_ids.is_empty();

    if mostaql_in_scope && has_table(conn, "tracked_events")? {
        let mut ev_clauses = vec!["e.platform = 'mostaql'".to_string()];
        let mut ev_binds: Vec<Value> = Vec::new();
        if let Some((start, end)) = date_bounds {
            ev_clauses.push("e.recorded_at >= ?".to_string());
            ev_binds.push(Value::Text(start.clone()));
            ev_clauses.push("e.recorded_at < ?".to_string());
            ev_binds.push(Value::Text(end.clone()));
        }
        let sql = format!(
            "SELECT e.external_id, e.event_kind, e.recorded_at, j.is_matched, j.matched_profile_ids_json
             FROM tracked_events e
             LEFT JOIN jobs j ON j.platform = e.platform AND j.external_id = e.external_id
             WHERE {}
             ORDER BY e.recorded_at ASC",
            ev_clauses.join(" AND ")
        );
        let mut stmt = conn.prepare_cached(&sql)?;
        let mut rows = stmt.query(rusqlite::params_from_iter(ev_binds))?;
        while let Some(r) = rows.next()? {
            let ext_id = crate::col_str(r, 0)?;
            let kind_raw = crate::col_str(r, 1)?;
            let recorded_raw = crate::col_str(r, 2)?;
            let is_matched: Option<i64> = r.get(3)?;
            let matched_json = crate::col_opt_str(r, 4)?;
            if scope_active
                && !is_matched.is_some_and(|m| {
                    job_matches_scope_and_profiles(m != 0, matched_json.unwrap_or("[]"), query)
                })
            {
                continue;
            }
            total_tracked_events += 1;
            let kind = TrackedEventKind::from_str(kind_raw).ok();
            let day_entry = parse_effective_utc(recorded_raw).map(|dt| {
                let date = local_components_in_tz(dt, query.timezone).0;
                by_day.entry(date).or_insert((0, 0, 0))
            });
            if let Some(entry) = day_entry {
                entry.2 += 1;
                if kind == Some(TrackedEventKind::CommsIncreased) {
                    entry.0 += 1;
                } else if kind == Some(TrackedEventKind::StatusChanged) {
                    entry.1 += 1;
                }
            }
            if kind == Some(TrackedEventKind::CommsIncreased) {
                comms_increased_events += 1;
                distinct_comms_jobs.insert(ext_id.to_string());
            } else if kind == Some(TrackedEventKind::StatusChanged) {
                status_changed_events += 1;
            }
        }
    }

    let activity_by_day = by_day
        .into_iter()
        .map(|(date, (comms, status, total))| DailyCommsActivity {
            date,
            label: date.format("%b %d").to_string(),
            comms_increased: comms,
            status_changed: status,
            total_events: total,
        })
        .collect();

    let mostaql_comms = MostaqlCommsActivity {
        in_scope: mostaql_in_scope,
        jobs_with_metric: mostaql_jobs_with_metric,
        jobs_with_active_comms: mostaql_jobs_with_active,
        buckets: std::array::from_fn(|i| LabeledCount {
            label: COMMS_BUCKET_LABELS[i],
            count: mostaql_comms_counts[i],
        }),
        comms_increased_events,
        distinct_jobs_with_comms_increase: distinct_comms_jobs.len() as u64,
        status_changed_events,
        total_tracked_events,
        activity_by_day,
    };

    Ok((avg_offer_comparison, kafiil_agreed, mostaql_comms))
}

/// Runs all read-only Applications analytics queries over `conn` without any row cap.
pub(crate) fn query_applications_analytics_conn(
    conn: &Connection,
    query: &AnalyticsQuery,
) -> Result<ApplicationsQueryOutput, StorageError> {
    let date_bounds = date_bounds_utc(query);
    let scope_active = query.scope == AnalyticsScope::Matched || !query.profile_ids.is_empty();
    let (high_threshold, mid_threshold) = read_policy_thresholds(conn);
    let score_tiers = load_latest_score_tiers(conn, high_threshold, mid_threshold)?;
    let sync_quotas = load_sync_quotas(conn)?;
    let LoadedDrafts {
        by_job_id: drafts_by_job,
        by_ext: drafts_by_ext,
        funnel: mut draft_funnel,
    } = load_drafts_and_funnel(conn, query, date_bounds.as_ref(), scope_active)?;
    let mut earliest_tracked_offers: Option<HashMap<(Platform, String), u32>> = None;

    let mut result_counts = [0_u64; 7];
    let mut result_usd_totals = [0.0_f64; 7];
    let mut result_usd_counts = [0_u64; 7];

    let mut values = BidValueTotals::default();
    let mut won_bids = Vec::<f64>::new();
    let mut lost_bids = Vec::<f64>::new();
    let mut my_bids_by_platform: [Vec<f64>; 4] = Default::default();
    let mut my_kafiil_durations = Vec::<u32>::new();
    let mut platform_rows: [OutcomeBreakdownRow; 4] = std::array::from_fn(|i| {
        OutcomeBreakdownRow::new(
            Platform::ALL[i].display_name().to_string(),
            Some(Platform::ALL[i]),
        )
    });

    let include_platform_prefix = query.platforms.len() != 1;
    let mut category_map = HashMap::<String, OutcomeBreakdownRow>::new();
    let mut skill_groups: BTreeMap<String, (OutcomeBreakdownRow, HashMap<String, u64>)> =
        BTreeMap::new();
    let mut row_seen_norms = HashSet::<String>::new();
    let mut row_seen_raws = HashSet::<String>::new();
    let mut language_map = HashMap::<String, OutcomeBreakdownRow>::new();
    let mut budget_rows: Vec<OutcomeBreakdownRow> = BUDGET_BUCKET_LABELS
        .into_iter()
        .chain(std::iter::once("No linked USD budget"))
        .map(|l| OutcomeBreakdownRow::new(l.to_string(), None))
        .collect();
    let mut offer_rows: Vec<OutcomeBreakdownRow> = OFFER_COUNT_LABELS
        .into_iter()
        .map(|l| OutcomeBreakdownRow::new(l.to_string(), None))
        .collect();
    let mut offers_from_baseline_events = 0_u64;
    let mut score_rows: Vec<OutcomeBreakdownRow> = ["High", "Mid", "Low", "Unscored"]
        .into_iter()
        .map(|l| OutcomeBreakdownRow::new(l.to_string(), None))
        .collect();
    let mut template_map = HashMap::<String, OutcomeBreakdownRow>::new();
    let mut persona_map = HashMap::<String, OutcomeBreakdownRow>::new();
    let mut send_method_map = HashMap::<String, OutcomeBreakdownRow>::new();
    let mut draft_linked_proposals = 0_u64;

    let mut speed_rows: Vec<OutcomeBreakdownRow> = RESPONSE_SPEED_LABELS
        .into_iter()
        .map(|l| OutcomeBreakdownRow::new(l.to_string(), None))
        .collect();
    let mut all_response_secs = Vec::<i64>::new();
    let mut won_response_secs = Vec::<i64>::new();
    let mut non_won_response_secs = Vec::<i64>::new();
    let mut missing_link_or_posted_at = 0_u64;
    let mut negative_delta_skipped = 0_u64;

    let mut excluded_unlinked_for_scope = 0_u64;
    let mut linked_proposal_job_ids = HashSet::<i64>::new();

    if has_table(conn, "proposals")? {
        let mut clauses = Vec::new();
        let mut binds: Vec<Value> = Vec::new();
        if let Some((start, end)) = &date_bounds {
            clauses.push("COALESCE(p.submitted_at, p.created_at) >= ?".to_string());
            binds.push(Value::Text(start.clone()));
            clauses.push("COALESCE(p.submitted_at, p.created_at) < ?".to_string());
            binds.push(Value::Text(end.clone()));
        }
        if !query.platforms.is_empty() {
            let ph = std::iter::repeat_n("?", query.platforms.len())
                .collect::<Vec<_>>()
                .join(", ");
            clauses.push(format!("p.platform IN ({ph})"));
            for &p in &query.platforms {
                binds.push(Value::Text(p.as_str().to_string()));
            }
        }
        let where_sql = if clauses.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", clauses.join(" AND "))
        };

        let sql = format!(
            "SELECT p.platform, p.external_job_id, p.status, p.outcome,
                    p.bid_amount, p.currency, p.duration_days,
                    p.submitted_at, p.language, p.category, p.skills_json,
                    COALESCE(j_id.id, j_ext.id),
                    COALESCE(j_id.category, j_ext.category),
                    COALESCE(j_id.skills_json, j_ext.skills_json),
                    COALESCE(j_id.budget_min, j_ext.budget_min),
                    COALESCE(j_id.budget_max, j_ext.budget_max),
                    COALESCE(j_id.currency, j_ext.currency),
                    COALESCE(j_id.offers_count, j_ext.offers_count),
                    COALESCE(j_id.posted_at, j_ext.posted_at),
                    COALESCE(j_id.is_matched, j_ext.is_matched),
                    COALESCE(j_id.matched_profile_ids_json, j_ext.matched_profile_ids_json)
             FROM proposals p
             LEFT JOIN jobs j_id ON j_id.id = p.job_id
             LEFT JOIN jobs j_ext ON p.job_id IS NULL
                                  AND p.external_job_id IS NOT NULL
                                  AND j_ext.platform = p.platform
                                  AND j_ext.external_id = p.external_job_id
             {where_sql}"
        );

        let mut stmt = conn.prepare_cached(&sql)?;
        let mut rows = stmt.query(rusqlite::params_from_iter(binds))?;
        while let Some(r) = rows.next()? {
            let plat_str = crate::col_str(r, 0)?;
            let platform = Platform::from_str(plat_str).unwrap_or(Platform::Mostaql);
            let ext_job_id = crate::col_opt_str(r, 1)?;
            let status_raw = crate::col_str(r, 2)?;
            let outcome_raw = crate::col_opt_str(r, 3)?;
            let bid_amount: Option<f64> = r.get(4)?;
            let currency = crate::col_opt_str(r, 5)?;
            let duration_days: Option<i64> = r.get(6)?;
            let submitted_at_raw = crate::col_opt_str(r, 7)?;
            let prop_lang = crate::col_opt_str(r, 8)?;
            let prop_cat = crate::col_opt_str(r, 9)?;
            let prop_skills_json = crate::col_str(r, 10)?;

            let job_id: Option<i64> = r.get(11)?;
            let job_cat = crate::col_opt_str(r, 12)?;
            let job_skills_json = crate::col_opt_str(r, 13)?;
            let job_budget_min: Option<f64> = r.get(14)?;
            let job_budget_max: Option<f64> = r.get(15)?;
            let job_currency = crate::col_opt_str(r, 16)?;
            let job_offers: Option<i64> = r.get(17)?;
            let job_posted_raw = crate::col_opt_str(r, 18)?;
            let job_is_matched: Option<i64> = r.get(19)?;
            let job_matched_json = crate::col_opt_str(r, 20)?;

            if scope_active {
                match job_is_matched {
                    None => {
                        excluded_unlinked_for_scope += 1;
                        continue;
                    }
                    Some(m) => {
                        if !job_matches_scope_and_profiles(
                            m != 0,
                            job_matched_json.unwrap_or("[]"),
                            query,
                        ) {
                            continue;
                        }
                    }
                }
            }

            if let Some(jid) = job_id {
                linked_proposal_job_ids.insert(jid);
            }

            let status = ProposalStatus::from_str(status_raw).unwrap_or(ProposalStatus::Unknown);
            let outcome = outcome_raw.and_then(|s| ProposalOutcome::from_str(s).ok());
            let bucket = classify_proposal_result(status, outcome);
            let bucket_idx = bucket as usize;

            let valid_usd = valid_usd_amount(bid_amount, currency);
            result_counts[bucket_idx] += 1;
            if let Some(usd) = valid_usd {
                result_usd_totals[bucket_idx] += usd;
                result_usd_counts[bucket_idx] += 1;
                values.total_usd += usd;
                values.total_count += 1;
                my_bids_by_platform[platform_index(platform)].push(usd);
                match bucket {
                    ProposalResultBucket::Pending => {
                        values.pending_usd += usd;
                        values.pending_count += 1;
                    }
                    ProposalResultBucket::Won => {
                        values.won_usd += usd;
                        values.won_count += 1;
                        won_bids.push(usd);
                    }
                    ProposalResultBucket::Lost => {
                        values.lost_usd += usd;
                        values.lost_count += 1;
                        lost_bids.push(usd);
                    }
                    ProposalResultBucket::ClosedNoHire => {
                        values.closed_usd += usd;
                        values.closed_count += 1;
                    }
                    ProposalResultBucket::Withdrawn | ProposalResultBucket::Cancelled => {
                        values.withdrawn_or_cancelled_usd += usd;
                        values.withdrawn_or_cancelled_count += 1;
                    }
                    ProposalResultBucket::Unknown => {}
                }
            } else {
                values.non_usd_or_missing_count += 1;
            }

            if platform == Platform::Kafiil
                && let Some(days) = duration_days.and_then(|d| u32::try_from(d).ok())
                && days > 0
            {
                my_kafiil_durations.push(days);
            }

            // Platform
            platform_rows[platform_index(platform)].record(bucket, valid_usd);

            // Category
            let raw_cat = prop_cat
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| job_cat.map(str::trim).filter(|s| !s.is_empty()));
            let cat_label = match raw_cat {
                Some(cat) if include_platform_prefix => {
                    format!("{} · {cat}", platform.display_name())
                }
                Some(cat) => cat.to_string(),
                None => "Uncategorized".to_string(),
            };
            record_map_row(
                &mut category_map,
                truncate_axis_label(&cat_label, 34),
                bucket,
                valid_usd,
            );

            // Skills (union of proposal + linked job skills, normalized Arabic/English dedup).
            row_seen_norms.clear();
            row_seen_raws.clear();
            for json_str in [Some(prop_skills_json), job_skills_json]
                .into_iter()
                .flatten()
            {
                if json_str.len() <= 2 {
                    continue;
                }
                if let Ok(skills) = serde_json::from_str::<Vec<String>>(json_str) {
                    for skill in skills {
                        let trimmed = skill.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        let norm = normalize_text(trimmed);
                        if norm.is_empty() {
                            continue;
                        }
                        let entry = skill_groups.entry(norm.clone()).or_insert_with(|| {
                            (
                                OutcomeBreakdownRow::new(String::new(), None),
                                HashMap::new(),
                            )
                        });
                        if row_seen_norms.insert(norm) {
                            entry.0.record(bucket, valid_usd);
                        }
                        if row_seen_raws.insert(trimmed.to_string()) {
                            *entry.1.entry(trimmed.to_string()).or_insert(0) += 1;
                        }
                    }
                }
            }

            // Language
            record_map_row(
                &mut language_map,
                language_label(prop_lang).to_string(),
                bucket,
                valid_usd,
            );

            // Budget band (from linked job USD midpoint)
            let b_idx = if job_id.is_some() {
                compute_budget_band_for_job(job_budget_min, job_budget_max, job_currency)
            } else {
                7
            };
            budget_rows[b_idx].record(bucket, valid_usd);

            // Offers count (current job count, falling back to earliest tracked snapshot)
            let offers = job_offers.and_then(|v| u32::try_from(v).ok()).or_else(|| {
                let ext = ext_job_id?;
                if earliest_tracked_offers.is_none() {
                    earliest_tracked_offers = load_earliest_tracked_offers(conn).ok();
                }
                let found = earliest_tracked_offers
                    .as_ref()
                    .and_then(|map| map.get(&(platform, ext.to_string())).copied());
                if found.is_some() {
                    offers_from_baseline_events += 1;
                }
                found
            });
            offer_rows[offer_bucket_index(offers)].record(bucket, valid_usd);

            // Score tier (aligned with #6 / #92 apply_policies bands)
            let score_idx = match job_id.and_then(|jid| score_tiers.get(&jid).copied()) {
                Some(ScoreTier::High) => 0,
                Some(ScoreTier::Mid) => 1,
                Some(ScoreTier::Low) => 2,
                None => 3,
            };
            score_rows[score_idx].record(bucket, valid_usd);

            // Draft-based attribution (template, persona, send method)
            let matched_draft = job_id.and_then(|jid| drafts_by_job.get(&jid)).or_else(|| {
                ext_job_id
                    .filter(|s| !s.trim().is_empty())
                    .and_then(|ext| drafts_by_ext.get(&(platform, ext.to_string())))
            });
            if let Some(draft) = matched_draft {
                draft_linked_proposals += 1;
                let tpl = draft
                    .template_label
                    .clone()
                    .unwrap_or_else(|| "No template recorded".to_string());
                let persona = draft
                    .persona_label
                    .clone()
                    .unwrap_or_else(|| "No persona recorded".to_string());
                record_map_row(&mut template_map, tpl, bucket, valid_usd);
                record_map_row(&mut persona_map, persona, bucket, valid_usd);
                record_map_row(
                    &mut send_method_map,
                    send_method_label(draft.execution_mode).to_string(),
                    bucket,
                    valid_usd,
                );
            } else {
                record_map_row(
                    &mut template_map,
                    "No draft linked".to_string(),
                    bucket,
                    valid_usd,
                );
                record_map_row(
                    &mut persona_map,
                    "No draft linked".to_string(),
                    bucket,
                    valid_usd,
                );
                record_map_row(
                    &mut send_method_map,
                    send_method_label(None).to_string(),
                    bucket,
                    valid_usd,
                );
            }

            // Response speed (`submitted_at - posted_at` only; never falls back to `scraped_at`)
            match (
                submitted_at_raw.and_then(parse_effective_utc),
                job_posted_raw.and_then(parse_effective_utc),
            ) {
                (Some(submitted), Some(posted)) => {
                    let delta = (submitted - posted).num_seconds();
                    if delta < 0 {
                        negative_delta_skipped += 1;
                    } else {
                        speed_rows[response_speed_bucket_index(delta)].record(bucket, valid_usd);
                        all_response_secs.push(delta);
                        if bucket == ProposalResultBucket::Won {
                            won_response_secs.push(delta);
                        } else {
                            non_won_response_secs.push(delta);
                        }
                    }
                }
                _ => {
                    missing_link_or_posted_at += 1;
                }
            }
        }
    }

    values.avg_won_bid_usd = mean_f64(&won_bids);
    values.avg_lost_bid_usd = mean_f64(&lost_bids);

    let total_proposals: u64 = result_counts.iter().sum();
    draft_funnel.sent_proposals = total_proposals;
    let pending = result_counts[ProposalResultBucket::Pending as usize];
    let won = result_counts[ProposalResultBucket::Won as usize];
    let lost = result_counts[ProposalResultBucket::Lost as usize];
    let closed_no_hire = result_counts[ProposalResultBucket::ClosedNoHire as usize];
    let withdrawn = result_counts[ProposalResultBucket::Withdrawn as usize];
    let cancelled = result_counts[ProposalResultBucket::Cancelled as usize];
    let unknown = result_counts[ProposalResultBucket::Unknown as usize];
    let decided_count = won + lost + closed_no_hire;

    let mut results: Vec<ResultCountRow> = ProposalResultBucket::CORE
        .into_iter()
        .map(|bucket| {
            let idx = bucket as usize;
            let count = result_counts[idx];
            ResultCountRow {
                bucket,
                count,
                share_pct: (total_proposals > 0)
                    .then_some(count as f64 * 100.0 / total_proposals as f64),
                usd_total: result_usd_totals[idx],
                usd_count: result_usd_counts[idx],
            }
        })
        .collect();
    if unknown > 0 {
        let idx = ProposalResultBucket::Unknown as usize;
        results.push(ResultCountRow {
            bucket: ProposalResultBucket::Unknown,
            count: unknown,
            share_pct: (total_proposals > 0)
                .then_some(unknown as f64 * 100.0 / total_proposals as f64),
            usd_total: result_usd_totals[idx],
            usd_count: result_usd_counts[idx],
        });
    }

    for row in &mut platform_rows {
        row.finalize();
    }
    let by_platform: Vec<OutcomeBreakdownRow> = platform_rows
        .into_iter()
        .filter(|r| r.platform.is_some_and(|p| platform_in_query(query, p)))
        .collect();

    let quota_efficiency: Vec<QuotaEfficiencyRow> = Platform::ALL
        .into_iter()
        .filter(|&p| platform_in_query(query, p))
        .map(|platform| {
            let prow = by_platform.iter().find(|r| r.platform == Some(platform));
            let bids_spent = prow.map_or(0, |r| r.total);
            let pwon = prow.map_or(0, |r| r.won);
            let (avail, max_lim) = sync_quotas
                .get(&platform)
                .map(|q| (q.available_bids, q.max_bids_limit))
                .unwrap_or((None, None));
            QuotaEfficiencyRow {
                platform,
                has_bid_quota: platform.has_bid_quota(),
                bids_spent,
                won: pwon,
                wins_per_10_bids: (bids_spent > 0)
                    .then_some(pwon as f64 * 10.0 / bids_spent as f64),
                available_bids: avail,
                max_bids_limit: max_lim,
            }
        })
        .collect();

    let mut by_skill: Vec<OutcomeBreakdownRow> = skill_groups
        .into_values()
        .map(|(mut row, variants)| {
            row.label = variants
                .into_iter()
                .min_by(|(na, ca), (nb, cb)| cb.cmp(ca).then_with(|| na.cmp(nb)))
                .map(|(raw, _)| raw)
                .unwrap_or_default();
            row.finalize();
            row
        })
        .collect();
    by_skill.sort_by(|a, b| {
        b.total
            .cmp(&a.total)
            .then_with(|| b.won.cmp(&a.won))
            .then_with(|| a.label.cmp(&b.label))
    });
    by_skill.truncate(15);

    for row in &mut budget_rows {
        row.finalize();
    }
    for row in &mut offer_rows {
        row.finalize();
    }
    for row in &mut score_rows {
        row.finalize();
    }
    for row in &mut speed_rows {
        row.finalize();
    }

    let sample_count = all_response_secs.len() as u64;
    let median_response_secs = median_i64(&mut all_response_secs);
    let won_median_secs = median_i64(&mut won_response_secs);
    let non_won_median_secs = median_i64(&mut non_won_response_secs);

    let (avg_offer_comparison, kafiil_agreed, mostaql_comms) = query_platform_job_comparisons(
        conn,
        query,
        date_bounds.as_ref(),
        &my_bids_by_platform,
        &mut my_kafiil_durations,
    )?;

    let kpi = ApplicationsAnalyticsKpi {
        total_proposals,
        pending,
        won,
        lost,
        closed_no_hire,
        withdrawn,
        cancelled,
        unknown,
        decided_count,
        win_rate_of_decided_pct: (decided_count > 0)
            .then_some(won as f64 * 100.0 / decided_count as f64),
        win_rate_of_all_pct: (total_proposals > 0)
            .then_some(won as f64 * 100.0 / total_proposals as f64),
        wins_per_10_bids: (total_proposals > 0)
            .then_some(won as f64 * 10.0 / total_proposals as f64),
        median_response_secs,
        excluded_unlinked_for_scope,
        time_to_outcome_available: false,
    };

    Ok(ApplicationsQueryOutput {
        report: ApplicationsAnalyticsReport {
            kpi,
            results,
            draft_funnel,
            breakdowns: OutcomeBreakdowns {
                by_platform,
                by_category: finalize_sorted_rows(category_map, Some(15)),
                by_skill,
                by_language: finalize_sorted_rows(language_map, None),
                by_budget_band: budget_rows,
                by_offer_count: offer_rows,
                offers_from_baseline_events,
                by_score_tier: score_rows,
                high_score_threshold: high_threshold,
                mid_score_threshold: mid_threshold,
                by_template: finalize_sorted_rows(template_map, Some(15)),
                by_persona: finalize_sorted_rows(persona_map, Some(15)),
                by_send_method: finalize_sorted_rows(send_method_map, None),
                draft_linked_proposals,
                rule_attribution_available: false,
            },
            response_speed: ResponseSpeedSummary {
                buckets: speed_rows,
                sample_count,
                missing_link_or_posted_at,
                negative_delta_skipped,
                median_secs: median_response_secs,
                won_median_secs,
                non_won_median_secs,
            },
            quota_efficiency,
            values,
            avg_offer_comparison,
            kafiil_agreed,
            mostaql_comms,
        },
        linked_proposal_job_ids,
    })
}

/// Optional Applications-side inputs passed to [`crate::build_analytics_report_in_memory`]
/// so headless demo scenes and unit tests run through the exact same SQLite query engine.
#[derive(Debug, Default)]
pub struct AnalyticsExtraInputs<'a> {
    pub proposals: &'a [radar_core::ProposalRecord],
    pub drafts: &'a [radar_core::ProposalDraft],
    pub tracked_events: &'a [radar_core::TrackedEvent],
    pub apply_decisions: &'a [radar_core::ApplyDecisionRecord],
    pub apply_policy: Option<&'a ApplyPolicy>,
    pub prompt_templates: &'a [radar_core::PromptTemplate],
    pub default_templates: &'a [radar_core::DefaultTemplate],
    pub personas: &'a [radar_core::FreelancerPersona],
    pub sync_states: &'a [radar_core::ProposalSyncState],
}

/// Creates and populates the Applications analytics tables inside an in-memory SQLite connection.
pub(crate) fn seed_applications_tables_in_memory(
    conn: &mut Connection,
    extra: &AnalyticsExtraInputs<'_>,
) -> Result<(), StorageError> {
    conn.execute_batch(
        "CREATE TABLE proposals (
            id INTEGER PRIMARY KEY,
            job_id INTEGER,
            platform TEXT NOT NULL,
            external_job_id TEXT,
            status TEXT NOT NULL,
            outcome TEXT,
            bid_amount REAL,
            currency TEXT,
            duration_days INTEGER,
            submitted_at TEXT,
            created_at TEXT NOT NULL,
            language TEXT,
            category TEXT,
            skills_json TEXT NOT NULL DEFAULT '[]'
        );
        CREATE TABLE drafts (
            id INTEGER PRIMARY KEY,
            job_id INTEGER,
            platform TEXT NOT NULL,
            external_job_id TEXT,
            status TEXT NOT NULL,
            execution_mode TEXT,
            prompt_template_id INTEGER,
            template_id INTEGER,
            persona_id TEXT,
            persona_name TEXT,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );
        CREATE TABLE tracked_events (
            local_id INTEGER PRIMARY KEY AUTOINCREMENT,
            platform TEXT NOT NULL,
            external_id TEXT NOT NULL,
            event_kind TEXT NOT NULL,
            snapshot_json TEXT NOT NULL,
            recorded_at TEXT NOT NULL
        );
        CREATE TABLE apply_policies (
            id INTEGER PRIMARY KEY,
            high_score_threshold INTEGER NOT NULL,
            mid_score_threshold INTEGER NOT NULL
        );
        CREATE TABLE apply_decisions (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            job_id INTEGER NOT NULL,
            score INTEGER,
            score_tier TEXT,
            evaluated_at TEXT NOT NULL
        );
        CREATE TABLE prompt_templates (
            id INTEGER PRIMARY KEY,
            name TEXT NOT NULL
        );
        CREATE TABLE default_templates (
            id INTEGER PRIMARY KEY,
            name TEXT NOT NULL
        );
        CREATE TABLE freelancer_personas (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL
        );
        CREATE TABLE proposal_sync_state (
            platform TEXT PRIMARY KEY,
            available_bids INTEGER,
            max_bids_limit INTEGER
        );",
    )?;

    let tx = conn.transaction()?;
    {
        let pol = extra.apply_policy.cloned().unwrap_or_default();
        let (high, mid) = pol.normalized_band_thresholds();
        tx.execute(
            "INSERT INTO apply_policies (id, high_score_threshold, mid_score_threshold) VALUES (1, ?1, ?2)",
            rusqlite::params![i64::from(high), i64::from(mid)],
        )?;

        let mut pt_stmt =
            tx.prepare_cached("INSERT INTO prompt_templates (id, name) VALUES (?1, ?2)")?;
        for pt in extra.prompt_templates {
            pt_stmt.execute(rusqlite::params![pt.id, pt.name])?;
        }
        let mut dt_stmt =
            tx.prepare_cached("INSERT INTO default_templates (id, name) VALUES (?1, ?2)")?;
        for dt in extra.default_templates {
            dt_stmt.execute(rusqlite::params![dt.id, dt.name])?;
        }
        let mut fp_stmt =
            tx.prepare_cached("INSERT INTO freelancer_personas (id, name) VALUES (?1, ?2)")?;
        for fp in extra.personas {
            fp_stmt.execute(rusqlite::params![fp.id, fp.name])?;
        }
        let mut q_stmt = tx.prepare_cached(
            "INSERT INTO proposal_sync_state (platform, available_bids, max_bids_limit) VALUES (?1, ?2, ?3)",
        )?;
        for ss in extra.sync_states {
            q_stmt.execute(rusqlite::params![
                ss.platform.as_str(),
                ss.available_bids.map(i64::from),
                ss.max_bids_limit.map(i64::from),
            ])?;
        }
        let mut dec_stmt = tx.prepare_cached(
            "INSERT INTO apply_decisions (job_id, score, score_tier, evaluated_at) VALUES (?1, ?2, ?3, ?4)",
        )?;
        for dec in extra.apply_decisions {
            dec_stmt.execute(rusqlite::params![
                dec.job_id,
                dec.score.map(i64::from),
                dec.score_tier.map(ScoreTier::as_str),
                format_utc_secs(dec.evaluated_at),
            ])?;
        }
        let mut prop_stmt = tx.prepare_cached(
            "INSERT INTO proposals (
                id, job_id, platform, external_job_id, status, outcome,
                bid_amount, currency, duration_days, submitted_at, created_at,
                language, category, skills_json
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
        )?;
        for p in extra.proposals {
            prop_stmt.execute(rusqlite::params![
                p.id,
                p.job_id,
                p.platform.as_str(),
                p.external_job_id,
                p.status.as_str(),
                p.outcome.map(ProposalOutcome::as_str),
                p.bid_amount,
                p.currency,
                p.duration_days.map(i64::from),
                p.submitted_at.map(format_utc_secs),
                format_utc_secs(p.created_at),
                p.language,
                p.category,
                serde_json::to_string(&p.skills)?,
            ])?;
        }
        let mut draft_stmt = tx.prepare_cached(
            "INSERT INTO drafts (
                id, job_id, platform, external_job_id, status, execution_mode,
                prompt_template_id, template_id, persona_id, persona_name,
                created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        )?;
        for d in extra.drafts {
            draft_stmt.execute(rusqlite::params![
                d.id,
                d.job_id,
                d.platform.as_str(),
                d.external_job_id,
                d.status.as_str(),
                d.execution_mode.map(ExecutionMode::as_str),
                d.prompt_template_id,
                d.template_id,
                d.persona_id,
                d.persona_name,
                format_utc_secs(d.created_at),
                format_utc_secs(d.updated_at),
            ])?;
        }
        let mut ev_stmt = tx.prepare_cached(
            "INSERT INTO tracked_events (
                platform, external_id, event_kind, snapshot_json, recorded_at
             ) VALUES (?1, ?2, ?3, ?4, ?5)",
        )?;
        for ev in extra.tracked_events {
            ev_stmt.execute(rusqlite::params![
                ev.platform.as_str(),
                ev.external_id,
                ev.event_kind.as_str(),
                serde_json::to_string(&ev.snapshot)?,
                format_utc_secs(ev.recorded_at),
            ])?;
        }
    }
    tx.commit()?;
    Ok(())
}

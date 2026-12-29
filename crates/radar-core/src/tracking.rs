use crate::model::{
    ClientMetrics, JobDetailData, Platform, ProjectStatus, RefreshCooldown, ScrapedJob,
    truncate_utc_secs,
};
use crate::seams::HttpResponse;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use rand::RngExt;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;
use std::time::Duration;

// Code constants (settings UI for these values is explicitly out of scope for v1).
pub const TRACKED_ACTIVE_WARNING_THRESHOLD: usize = 20;
pub const TRACKED_ACTIVE_HARD_CAP: usize = 25;
pub const TRACKED_ACTIVE_POLL_MIN_SECS: u64 = 5 * 60;
pub const TRACKED_ACTIVE_POLL_MAX_SECS: u64 = 10 * 60;
pub const TRACKED_SLOW_POLL_MIN_SECS: u64 = 30 * 60;
pub const TRACKED_SLOW_POLL_MAX_SECS: u64 = 60 * 60;
pub const TRACKED_INACTIVITY_CAP_DAYS: i64 = 14;
pub const TRACKED_MAX_AGE_CAP_DAYS: i64 = 45;
pub const TRACKED_MANUAL_CHECK_COOLDOWN_SECS: u64 = 60;
pub const TRACKED_REMOVED_NOT_FOUND_THRESHOLD: u32 = 2;
pub const TRACKED_EVENT_RETENTION_DAYS: i64 = 90;
pub const TRACKED_CIRCUIT_BREAKER_FAILURES: u32 = 5;

/// Lifecycle state for a tracked project watch (#18).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackingState {
    Active,
    SlowPoll,
    Stopped,
}

impl TrackingState {
    pub fn as_str(self) -> &'static str {
        match self {
            TrackingState::Active => "active",
            TrackingState::SlowPoll => "slow_poll",
            TrackingState::Stopped => "stopped",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            TrackingState::Active => "Active",
            TrackingState::SlowPoll => "Slow poll",
            TrackingState::Stopped => "Stopped",
        }
    }

    pub fn counts_toward_cap(self) -> bool {
        matches!(self, TrackingState::Active | TrackingState::SlowPoll)
    }
}

impl fmt::Display for TrackingState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for TrackingState {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "active" => Ok(TrackingState::Active),
            "slow_poll" => Ok(TrackingState::SlowPoll),
            "stopped" => Ok(TrackingState::Stopped),
            other => Err(format!("unknown tracking state: {other}")),
        }
    }
}

/// Reason why a tracked watch entered `stopped` (#18).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackStopReason {
    UserUntracked,
    TerminalStatus,
    ClosedNotApplied,
    Removed404,
    InactivityCap,
    MaxAgeCap,
}

impl TrackStopReason {
    pub fn as_str(self) -> &'static str {
        match self {
            TrackStopReason::UserUntracked => "user_untracked",
            TrackStopReason::TerminalStatus => "terminal_status",
            TrackStopReason::ClosedNotApplied => "closed_not_applied",
            TrackStopReason::Removed404 => "removed_404",
            TrackStopReason::InactivityCap => "inactivity_cap",
            TrackStopReason::MaxAgeCap => "max_age_cap",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            TrackStopReason::UserUntracked => "Untracked",
            TrackStopReason::TerminalStatus => "Terminal status",
            TrackStopReason::ClosedNotApplied => "Closed (not applied)",
            TrackStopReason::Removed404 => "Removed / private",
            TrackStopReason::InactivityCap => "Inactive 14d",
            TrackStopReason::MaxAgeCap => "Age cap 45d",
        }
    }
}

impl fmt::Display for TrackStopReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for TrackStopReason {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "user_untracked" => Ok(TrackStopReason::UserUntracked),
            "terminal_status" => Ok(TrackStopReason::TerminalStatus),
            "closed_not_applied" => Ok(TrackStopReason::ClosedNotApplied),
            "removed_404" => Ok(TrackStopReason::Removed404),
            "inactivity_cap" => Ok(TrackStopReason::InactivityCap),
            "max_age_cap" => Ok(TrackStopReason::MaxAgeCap),
            other => Err(format!("unknown stop reason: {other}")),
        }
    }
}

/// Kind of append-only entry recorded in `tracked_events` (#18).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackedEventKind {
    Baseline,
    FieldChanged,
    CommsIncreased,
    StatusChanged,
    Removed,
    AutoStopped,
    PollWarning,
}

impl TrackedEventKind {
    pub fn as_str(self) -> &'static str {
        match self {
            TrackedEventKind::Baseline => "baseline",
            TrackedEventKind::FieldChanged => "field_changed",
            TrackedEventKind::CommsIncreased => "comms_increased",
            TrackedEventKind::StatusChanged => "status_changed",
            TrackedEventKind::Removed => "removed",
            TrackedEventKind::AutoStopped => "auto_stopped",
            TrackedEventKind::PollWarning => "poll_warning",
        }
    }
}

impl fmt::Display for TrackedEventKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for TrackedEventKind {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "baseline" => Ok(TrackedEventKind::Baseline),
            "field_changed" => Ok(TrackedEventKind::FieldChanged),
            "comms_increased" => Ok(TrackedEventKind::CommsIncreased),
            "status_changed" => Ok(TrackedEventKind::StatusChanged),
            "removed" => Ok(TrackedEventKind::Removed),
            "auto_stopped" => Ok(TrackedEventKind::AutoStopped),
            "poll_warning" => Ok(TrackedEventKind::PollWarning),
            other => Err(format!("unknown tracked event kind: {other}")),
        }
    }
}

/// Normalized project & client metrics snapshot stored on `tracked_jobs` and `tracked_events` (#18).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TrackedSnapshot {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_status: Option<ProjectStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_status_raw: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offers_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avg_offer_amount: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ongoing_communications: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_hiring_rate: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_open_projects: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_in_progress_projects: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_joined: Option<String>,
}

impl TrackedSnapshot {
    pub fn from_job(job: &ScrapedJob) -> Self {
        let metrics = job
            .client_metrics_json
            .as_deref()
            .and_then(ClientMetrics::from_json_str)
            .unwrap_or_default();
        Self {
            project_status: job.project_status,
            project_status_raw: metrics.project_status_raw,
            offers_count: job.offers_count,
            avg_offer_amount: metrics.avg_offer_amount.as_value().copied(),
            ongoing_communications: metrics.ongoing_communications.as_value().copied(),
            client_hiring_rate: metrics.hiring_rate.as_value().copied(),
            client_open_projects: metrics.open_projects.as_value().copied(),
            client_in_progress_projects: metrics.in_progress_projects.as_value().copied(),
            client_name: metrics.client_name,
            client_joined: metrics.client_joined,
        }
    }

    pub fn from_detail(detail: &JobDetailData) -> Self {
        let metrics = detail
            .client_metrics_json
            .as_deref()
            .and_then(ClientMetrics::from_json_str)
            .unwrap_or_default();
        Self {
            project_status: detail.project_status,
            project_status_raw: metrics.project_status_raw,
            offers_count: detail.offers_count,
            avg_offer_amount: metrics.avg_offer_amount.as_value().copied(),
            ongoing_communications: metrics.ongoing_communications.as_value().copied(),
            client_hiring_rate: metrics.hiring_rate.as_value().copied(),
            client_open_projects: metrics.open_projects.as_value().copied(),
            client_in_progress_projects: metrics.in_progress_projects.as_value().copied(),
            client_name: metrics.client_name,
            client_joined: metrics.client_joined,
        }
    }

    /// Merges newly parsed metrics over `prev` non-destructively so missing optional fields
    /// (e.g. a platform detail page omitting a status badge) never erase prior baseline values.
    pub fn merge_over(&self, prev: &TrackedSnapshot) -> TrackedSnapshot {
        TrackedSnapshot {
            project_status: self.project_status.or(prev.project_status),
            project_status_raw: self
                .project_status_raw
                .clone()
                .or_else(|| prev.project_status_raw.clone()),
            offers_count: self.offers_count.or(prev.offers_count),
            avg_offer_amount: self.avg_offer_amount.or(prev.avg_offer_amount),
            ongoing_communications: self.ongoing_communications.or(prev.ongoing_communications),
            client_hiring_rate: self.client_hiring_rate.or(prev.client_hiring_rate),
            client_open_projects: self.client_open_projects.or(prev.client_open_projects),
            client_in_progress_projects: self
                .client_in_progress_projects
                .or(prev.client_in_progress_projects),
            client_name: self
                .client_name
                .clone()
                .or_else(|| prev.client_name.clone()),
            client_joined: self
                .client_joined
                .clone()
                .or_else(|| prev.client_joined.clone()),
        }
    }

    pub fn display_status(&self) -> Option<String> {
        self.project_status_raw
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| self.project_status.map(|s| s.display_name().to_string()))
    }
}

/// Single changed field recorded in `tracked_events.changed_fields_json` (#18).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackedFieldChange {
    pub field: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_value: Option<String>,
    #[serde(default)]
    pub is_high_signal: bool,
}

impl TrackedFieldChange {
    pub fn format_summary(&self) -> String {
        match (self.old_value.as_deref(), self.new_value.as_deref()) {
            (Some(old), Some(new)) => format!("{}: {old} to {new}", self.label),
            (None, Some(new)) => format!("{}: {new}", self.label),
            (Some(old), None) => format!("{}: {old} to -", self.label),
            (None, None) => self.label.clone(),
        }
    }
}

/// Persisted tracked project watch row across `ServerStore` and `DesktopStore` (#18).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrackedJob {
    pub platform: Platform,
    pub external_id: String,
    pub is_tracked: bool,
    pub tracking_state: TrackingState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<TrackStopReason>,
    pub is_applied: bool,
    pub manual_retrack_on_closed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_poll_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_poll_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_change_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_manual_check_at: Option<DateTime<Utc>>,
    pub consecutive_not_found: u32,
    pub consecutive_poll_failures: u32,
    pub ownership_epoch: i64,
    pub client_updated_at: DateTime<Utc>,
    pub first_seen_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_snapshot: Option<TrackedSnapshot>,
    /// Desktop-only flag indicating an offline local mutation awaiting server sync.
    #[serde(default)]
    pub sync_pending: bool,
    /// Desktop-only unread badge flag scoped strictly to high-signal events.
    #[serde(default)]
    pub has_unread_high_signal: bool,
}

impl TrackedJob {
    pub fn composite_key(&self) -> String {
        format!("{}:{}", self.platform, self.external_id)
    }

    pub fn is_active_watch(&self) -> bool {
        self.is_tracked && self.tracking_state.counts_toward_cap()
    }
}

/// Confidence classification for a Mostaql `CommsIncreased` alert (#81).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommsAlertConfidence {
    Confident,
    Uncertain,
}

const MOSTAQL_UNCERTAIN_OTHER_ACTIVE_NOTE: &str =
    "Client has other active projects; chat may belong to another listing";
const MOSTAQL_UNCERTAIN_MAY_HAVE_OTHER_ACTIVE_NOTE: &str =
    "Client may have other active projects; chat may belong to another listing";

fn mostaql_project_open_state(snapshot: &TrackedSnapshot) -> Option<bool> {
    let raw = snapshot.project_status_raw.as_deref();
    if is_mostaql_closed_status(Platform::Mostaql, snapshot.project_status, raw)
        || is_terminal_project_status(Platform::Mostaql, snapshot.project_status, raw)
    {
        return Some(false);
    }
    let raw_status = raw.map(crate::text::parse_project_status);
    match snapshot.project_status {
        Some(ProjectStatus::Open) => {
            if matches!(
                raw_status,
                Some(ProjectStatus::Closed | ProjectStatus::InProgress | ProjectStatus::Completed)
            ) {
                Some(false)
            } else {
                Some(true)
            }
        }
        Some(ProjectStatus::Unknown) => None,
        Some(_) => Some(false),
        None => match raw_status {
            Some(ProjectStatus::Open) => Some(true),
            Some(ProjectStatus::Unknown) | None => None,
            Some(_) => Some(false),
        },
    }
}

/// Append-only history event recorded on `tracked_events` (#18).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrackedEvent {
    pub event_seq_id: i64,
    pub platform: Platform,
    pub external_id: String,
    pub event_kind: TrackedEventKind,
    pub changed_fields: Vec<TrackedFieldChange>,
    pub is_high_signal: bool,
    pub snapshot: TrackedSnapshot,
    pub recorded_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_title: Option<String>,
}

impl TrackedEvent {
    pub fn composite_key(&self) -> String {
        format!("{}:{}", self.platform, self.external_id)
    }

    /// Classifies a Mostaql `CommsIncreased` event as confident only when the tracked project is
    /// open with exactly one open client project and zero in-progress client projects (#81).
    /// Returns `None` for non-Mostaql platforms or non-`CommsIncreased` event kinds.
    pub fn comms_alert_confidence(&self) -> Option<CommsAlertConfidence> {
        if self.platform != Platform::Mostaql || self.event_kind != TrackedEventKind::CommsIncreased
        {
            return None;
        }
        let is_open = mostaql_project_open_state(&self.snapshot) == Some(true);
        if is_open
            && self.snapshot.client_open_projects == Some(1)
            && self.snapshot.client_in_progress_projects == Some(0)
        {
            Some(CommsAlertConfidence::Confident)
        } else {
            Some(CommsAlertConfidence::Uncertain)
        }
    }

    fn comms_uncertainty_note(&self) -> Option<&'static str> {
        if self.comms_alert_confidence() != Some(CommsAlertConfidence::Uncertain) {
            return None;
        }
        let open_state = mostaql_project_open_state(&self.snapshot);
        let has_other_active = self.snapshot.client_open_projects.is_some_and(|n| n > 1)
            || (open_state == Some(false)
                && self.snapshot.client_open_projects.is_some_and(|n| n > 0))
            || (open_state == Some(true)
                && self
                    .snapshot
                    .client_in_progress_projects
                    .is_some_and(|n| n > 0))
            || self
                .snapshot
                .client_in_progress_projects
                .is_some_and(|n| n > 1);
        if has_other_active {
            Some(MOSTAQL_UNCERTAIN_OTHER_ACTIVE_NOTE)
        } else {
            Some(MOSTAQL_UNCERTAIN_MAY_HAVE_OTHER_ACTIVE_NOTE)
        }
    }

    pub fn summary_line(&self) -> String {
        let base = if !self.changed_fields.is_empty() {
            self.changed_fields
                .iter()
                .map(TrackedFieldChange::format_summary)
                .collect::<Vec<_>>()
                .join(" · ")
        } else {
            match self.event_kind {
                TrackedEventKind::Baseline => "Tracking started".to_string(),
                TrackedEventKind::Removed => "Listing confirmed removed or private".to_string(),
                TrackedEventKind::AutoStopped => "Tracking auto-stopped".to_string(),
                TrackedEventKind::PollWarning => "Temporary poll warning".to_string(),
                TrackedEventKind::CommsIncreased => "Ongoing comms increased".to_string(),
                TrackedEventKind::StatusChanged => "Project status changed".to_string(),
                TrackedEventKind::FieldChanged => "Project metrics updated".to_string(),
            }
        };
        match self.comms_uncertainty_note() {
            Some(note) => format!("{base} · {note}"),
            None => base,
        }
    }
}

/// Request payload for `PUT /tracked/{platform}/{external_id}`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UpsertTrackedRequest {
    #[serde(default)]
    pub is_applied: bool,
    #[serde(default)]
    pub manual_retrack_on_closed: Option<bool>,
    #[serde(default)]
    pub baseline_snapshot: Option<TrackedSnapshot>,
    #[serde(default)]
    pub ownership_epoch: Option<i64>,
    pub client_updated_at: DateTime<Utc>,
    #[serde(default)]
    pub first_seen_at: Option<DateTime<Utc>>,
    /// When `Some(true)`, explicitly enables/re-tracks; when `None`, defaults to `true`.
    #[serde(default)]
    pub is_tracked: Option<bool>,
    /// When `Some(state)` during fallback handoff, preserves desktop's latest tracking state.
    #[serde(default)]
    pub tracking_state: Option<TrackingState>,
    #[serde(default)]
    pub stop_reason: Option<TrackStopReason>,
    #[serde(default)]
    pub last_change_at: Option<DateTime<Utc>>,
}

/// Request payload for `DELETE /tracked/{platform}/{external_id}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteTrackedRequest {
    pub client_updated_at: DateTime<Utc>,
    #[serde(default)]
    pub ownership_epoch: Option<i64>,
}

/// Response payload for `GET /tracked`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrackedListResponse {
    pub tracked: Vec<TrackedJob>,
    pub latest_seq_id: i64,
    pub pruned_through_seq: i64,
    pub active_count: usize,
}

/// Response payload for `GET /tracked/events?since_seq={N}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrackedEventsResponse {
    pub events: Vec<TrackedEvent>,
    pub latest_seq_id: i64,
    pub pruned_through_seq: i64,
}

/// Error/SSE payload emitted when `since_seq` / `Last-Event-ID` is older than `pruned_through_seq`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CursorExpiredPayload {
    pub error: String,
    pub reason: String,
    pub pruned_through_seq: i64,
    pub latest_seq_id: i64,
}

impl CursorExpiredPayload {
    pub fn new(pruned_through_seq: i64, latest_seq_id: i64) -> Self {
        Self {
            error: "tracking event cursor expired; fetch GET /tracked for full snapshot"
                .to_string(),
            reason: "cursor_expired".to_string(),
            pruned_through_seq,
            latest_seq_id,
        }
    }
}

/// Response payload for `POST /tracked/{platform}/{external_id}/check`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrackedCheckResponse {
    pub tracked: TrackedJob,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<TrackedEvent>,
}

/// Result of enforcing the 20-warning / 25-active-job cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrackCapStatus {
    pub active_count_after: usize,
    pub warn_threshold_reached: bool,
}

/// Enforces configurable warning / active-job caps (counting only `active` and `slow_poll` watches).
pub fn check_track_cap_with_limits(
    current_active_count: usize,
    already_active: bool,
    warning_threshold: usize,
    hard_cap: usize,
) -> Result<TrackCapStatus, String> {
    let cap = hard_cap.max(1);
    let warn = warning_threshold.clamp(1, cap);
    if already_active {
        return Ok(TrackCapStatus {
            active_count_after: current_active_count,
            warn_threshold_reached: current_active_count >= warn,
        });
    }
    if current_active_count >= cap {
        return Err(format!(
            "Active tracking limit reached ({cap}/{cap}). Stop an existing watch before tracking another project."
        ));
    }
    let after = current_active_count + 1;
    Ok(TrackCapStatus {
        active_count_after: after,
        warn_threshold_reached: after >= warn,
    })
}

/// Enforces the 25-active-job cap (counting only `active` and `slow_poll` watches).
pub fn check_track_cap(
    current_active_count: usize,
    already_active: bool,
) -> Result<TrackCapStatus, String> {
    check_track_cap_with_limits(
        current_active_count,
        already_active,
        TRACKED_ACTIVE_WARNING_THRESHOLD,
        TRACKED_ACTIVE_HARD_CAP,
    )
}

/// Returns `true` when `status` / `raw` represents Mostaql's reversible `مغلق` (closed) state.
pub fn is_mostaql_closed_status(
    platform: Platform,
    status: Option<ProjectStatus>,
    raw: Option<&str>,
) -> bool {
    if platform != Platform::Mostaql {
        return false;
    }
    if let Some(r) = raw {
        let trimmed = r.trim();
        if trimmed.contains("ملغي") || trimmed.contains("ملغى") || trimmed.contains("خاص")
        {
            return false;
        }
        if trimmed.contains("مغلق") {
            return true;
        }
    }
    status == Some(ProjectStatus::Closed)
}

/// Returns `true` when the parsed project status is terminal for `platform`.
/// Note: Mostaql `مغلق` is NOT terminal — it uses slow-poll (if `is_applied` or
/// `manual_retrack_on_closed`) or `closed_not_applied`.
pub fn is_terminal_project_status(
    platform: Platform,
    status: Option<ProjectStatus>,
    raw: Option<&str>,
) -> bool {
    if let Some(r) = raw {
        let trimmed = r.trim();
        if trimmed.contains("ملغي")
            || trimmed.contains("ملغى")
            || trimmed.contains("منتهى")
            || trimmed.contains("منتهي")
            || trimmed.contains("قيد التنفيذ")
            || trimmed.contains("مكتمل")
            || (platform == Platform::Mostaql && trimmed.contains("خاص"))
        {
            return true;
        }
        if trimmed.contains("مغلق") && platform != Platform::Mostaql {
            return true;
        }
    }
    match status {
        Some(ProjectStatus::InProgress | ProjectStatus::Completed) => true,
        Some(ProjectStatus::Closed) => platform != Platform::Mostaql,
        Some(ProjectStatus::Open | ProjectStatus::Unknown) | None => false,
    }
}

fn f64_changed(old: Option<f64>, new: Option<f64>) -> bool {
    match (old, new) {
        (None, None) => false,
        (Some(a), Some(b)) => (a - b).abs() > 0.01,
        _ => true,
    }
}

fn fmt_num_opt(v: Option<u32>) -> Option<String> {
    v.map(|n| n.to_string())
}

fn fmt_pct_opt(v: Option<f64>) -> Option<String> {
    v.map(|n| {
        if (n - n.round()).abs() < 0.05 {
            format!("{n:.0}%")
        } else {
            format!("{n:.1}%")
        }
    })
}

fn fmt_money_opt(v: Option<f64>) -> Option<String> {
    v.map(|n| format!("${n:.0}"))
}

/// Diffs two normalized snapshots and returns `(changes, event_kind, is_high_signal)`.
/// Only `ongoing_communications` **increases** and `project_status` changes are high-signal.
/// Offers count, average offer, and client-level metrics are recorded silently.
pub fn diff_tracked_snapshots(
    old: &TrackedSnapshot,
    new: &TrackedSnapshot,
) -> (Vec<TrackedFieldChange>, TrackedEventKind, bool) {
    let mut changes = Vec::new();
    let mut comms_increased = false;
    let mut status_changed = false;

    // Status change (high-signal).
    let old_status_disp = old.display_status();
    let new_status_disp = new.display_status();
    let raw_changed = old.project_status_raw.is_some()
        && new.project_status_raw.is_some()
        && old.project_status_raw != new.project_status_raw;
    if (old.project_status != new.project_status || raw_changed)
        && (new.project_status.is_some() || new.project_status_raw.is_some())
    {
        status_changed = true;
        changes.push(TrackedFieldChange {
            field: "project_status".to_string(),
            label: "Status".to_string(),
            old_value: old_status_disp,
            new_value: new_status_disp,
            is_high_signal: true,
        });
    }

    // Ongoing communications (high-signal ONLY on strict increase).
    if old.ongoing_communications != new.ongoing_communications
        && new.ongoing_communications.is_some()
    {
        let increased = match (old.ongoing_communications, new.ongoing_communications) {
            (Some(a), Some(b)) => b > a,
            (None, Some(b)) => b > 0,
            _ => false,
        };
        if increased {
            comms_increased = true;
        }
        changes.push(TrackedFieldChange {
            field: "ongoing_communications".to_string(),
            label: "Ongoing comms".to_string(),
            old_value: fmt_num_opt(old.ongoing_communications),
            new_value: fmt_num_opt(new.ongoing_communications),
            is_high_signal: increased,
        });
    }

    // Offers count (silent).
    if old.offers_count != new.offers_count && new.offers_count.is_some() {
        changes.push(TrackedFieldChange {
            field: "offers_count".to_string(),
            label: "Offers".to_string(),
            old_value: fmt_num_opt(old.offers_count),
            new_value: fmt_num_opt(new.offers_count),
            is_high_signal: false,
        });
    }

    // Average offer amount (silent).
    if f64_changed(old.avg_offer_amount, new.avg_offer_amount) && new.avg_offer_amount.is_some() {
        changes.push(TrackedFieldChange {
            field: "avg_offer_amount".to_string(),
            label: "Avg offer".to_string(),
            old_value: fmt_money_opt(old.avg_offer_amount),
            new_value: fmt_money_opt(new.avg_offer_amount),
            is_high_signal: false,
        });
    }

    // Client-level metrics (silent).
    if f64_changed(old.client_hiring_rate, new.client_hiring_rate)
        && new.client_hiring_rate.is_some()
    {
        changes.push(TrackedFieldChange {
            field: "client_hiring_rate".to_string(),
            label: "Hiring rate".to_string(),
            old_value: fmt_pct_opt(old.client_hiring_rate),
            new_value: fmt_pct_opt(new.client_hiring_rate),
            is_high_signal: false,
        });
    }
    if old.client_open_projects != new.client_open_projects && new.client_open_projects.is_some() {
        changes.push(TrackedFieldChange {
            field: "client_open_projects".to_string(),
            label: "Open projects".to_string(),
            old_value: fmt_num_opt(old.client_open_projects),
            new_value: fmt_num_opt(new.client_open_projects),
            is_high_signal: false,
        });
    }
    if old.client_in_progress_projects != new.client_in_progress_projects
        && new.client_in_progress_projects.is_some()
    {
        changes.push(TrackedFieldChange {
            field: "client_in_progress_projects".to_string(),
            label: "In-progress projects".to_string(),
            old_value: fmt_num_opt(old.client_in_progress_projects),
            new_value: fmt_num_opt(new.client_in_progress_projects),
            is_high_signal: false,
        });
    }

    let is_high_signal = comms_increased || status_changed;
    let kind = if comms_increased {
        TrackedEventKind::CommsIncreased
    } else if status_changed {
        TrackedEventKind::StatusChanged
    } else {
        TrackedEventKind::FieldChanged
    };
    (changes, kind, is_high_signal)
}

/// Returns `true` if any change touches offers count, project status, or ongoing communications
/// (used to reset the 14-day inactivity cap timer).
pub fn changes_reset_inactivity(changes: &[TrackedFieldChange]) -> bool {
    changes.iter().any(|c| {
        matches!(
            c.field.as_str(),
            "offers_count" | "project_status" | "ongoing_communications"
        )
    })
}

/// Detects redirects to login/listing pages and soft-404 HTTP 200 responses that must be
/// treated as non-terminal warnings rather than confirmed deletions (#18).
pub fn is_soft_404_or_login_redirect(
    platform: Platform,
    resp: &HttpResponse,
) -> Option<&'static str> {
    if (300..400).contains(&resp.status) {
        return Some("redirected to another page");
    }
    let lower_url = resp.url.to_ascii_lowercase();
    if lower_url.contains("/login")
        || lower_url.contains("/signin")
        || lower_url.contains("/auth")
        || lower_url.contains("accounts.hsoub.com")
    {
        return Some("redirected to login page");
    }
    if let Ok(parsed) = url::Url::parse(&resp.url) {
        let path = parsed.path().trim_end_matches('/');
        if path.is_empty()
            || matches!(
                path,
                "/projects" | "/requests" | "/community/requests" | "/home"
            )
        {
            return Some("redirected to listing/home page");
        }
    }

    let body = resp.body.as_str();
    if body.trim().is_empty() {
        return Some("empty HTTP 200 body");
    }
    static SOFT_404_RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let soft_re = SOFT_404_RE.get_or_init(|| {
        crate::platforms::compile_icase_literals(&[
            "صفحة غير موجودة",
            "غير متاح",
            "تم حذف المشروع",
            "page not found",
            "404 not found",
            "تسجيل الدخول",
        ])
    });
    if !soft_re.is_match(body) {
        return None;
    }

    let detail_re = match platform {
        Platform::Mostaql => {
            static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
            RE.get_or_init(|| {
                crate::platforms::compile_icase_literals(&[
                    "projectdetailstab",
                    "project-post__body",
                    "carda__content",
                    "project-meta",
                    "معدل التوظيف",
                    "حالة المشروع",
                ])
            })
        }
        Platform::Khamsat => {
            static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
            RE.get_or_init(|| {
                crate::platforms::compile_icase_literals(&[
                    "topic-main",
                    "post-text",
                    "replace_urls",
                ])
            })
        }
        Platform::Nafezly => {
            static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
            RE.get_or_init(|| {
                crate::platforms::compile_icase_literals(&[
                    "project-body",
                    "project-details",
                    "حالة المشروع",
                    "dateposted",
                ])
            })
        }
        Platform::Kafiil => {
            static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
            RE.get_or_init(|| {
                crate::platforms::compile_icase_literals(&[
                    "project-description",
                    "project-details",
                    "متوسط العروض",
                    "مدة المشروع",
                ])
            })
        }
    };
    if !detail_re.is_match(body) {
        return Some("soft-404 or login page returned HTTP 200");
    }
    None
}

/// Computes the next jittered poll interval using configured [`crate::tuning::ServerTuning`] bounds.
pub fn next_tracked_poll_interval_with_tuning<R: rand::Rng + ?Sized>(
    state: TrackingState,
    tuning: &crate::tuning::ServerTuning,
    rng: &mut R,
) -> Duration {
    let t = tuning.clamped();
    let (min_s, max_s) = match state {
        TrackingState::SlowPoll => (
            t.tracked_slow_poll_min_secs(),
            t.tracked_slow_poll_max_secs(),
        ),
        TrackingState::Active | TrackingState::Stopped => (
            t.tracked_active_poll_min_secs(),
            t.tracked_active_poll_max_secs(),
        ),
    };
    if max_s <= min_s {
        return Duration::from_secs(min_s);
    }
    Duration::from_secs(rng.random_range(min_s..=max_s))
}

/// Computes the next jittered poll interval for active (5–10m) or slow-poll (30–60m) watches.
pub fn next_tracked_poll_interval<R: rand::Rng + ?Sized>(
    state: TrackingState,
    rng: &mut R,
) -> Duration {
    next_tracked_poll_interval_with_tuning(state, &crate::tuning::ServerTuning::default(), rng)
}

/// Staggers initial `next_poll_at` timestamps evenly across `[active_min_secs, active_max_secs]`.
pub fn staggered_initial_poll_at_with_bounds(
    now: DateTime<Utc>,
    index: usize,
    total: usize,
    active_min_secs: u64,
    active_max_secs: u64,
) -> DateTime<Utc> {
    let now = truncate_utc_secs(now);
    let min_s = active_min_secs;
    let max_s = active_max_secs.max(min_s);
    let span = max_s - min_s;
    let offset_secs = if total <= 1 {
        0
    } else {
        let ratio = (index.min(total - 1) as f64) / ((total - 1) as f64);
        min_s + (ratio * span as f64).round() as u64
    };
    now + ChronoDuration::seconds(offset_secs as i64)
}

/// Staggers initial `next_poll_at` timestamps evenly across the 5–10 minute window on server
/// startup and active-window resume so tracked jobs never stampede the browser gate.
pub fn staggered_initial_poll_at(now: DateTime<Utc>, index: usize, total: usize) -> DateTime<Utc> {
    staggered_initial_poll_at_with_bounds(
        now,
        index,
        total,
        TRACKED_ACTIVE_POLL_MIN_SECS,
        TRACKED_ACTIVE_POLL_MAX_SECS,
    )
}

/// Enforces the configured manual Check now cooldown and any active platform backoff.
pub fn check_tracking_manual_cooldown_with_secs(
    last_manual_check_at: Option<DateTime<Utc>>,
    backoff_until: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
    cooldown_secs: u64,
) -> Result<(), RefreshCooldown> {
    let bounded = cooldown_secs.clamp(
        crate::tuning::MIN_TRACKED_MANUAL_CHECK_COOLDOWN_SECS,
        crate::tuning::MAX_TRACKED_MANUAL_CHECK_COOLDOWN_SECS,
    );
    crate::model::check_cooldown(last_manual_check_at, backoff_until, now, bounded)
}

/// Enforces the 60-second manual Check now cooldown and any active platform backoff.
pub fn check_tracking_manual_cooldown(
    last_manual_check_at: Option<DateTime<Utc>>,
    backoff_until: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Result<(), RefreshCooldown> {
    check_tracking_manual_cooldown_with_secs(
        last_manual_check_at,
        backoff_until,
        now,
        TRACKED_MANUAL_CHECK_COOLDOWN_SECS,
    )
}

/// Evaluates whether a tracked watch has exceeded the configured max-age or inactivity caps.
pub fn evaluate_tracking_age_caps_with_days(
    tracked: &TrackedJob,
    posted_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
    inactivity_days: i64,
    max_age_days: i64,
) -> Option<TrackStopReason> {
    let max_age = max_age_days.clamp(
        crate::tuning::MIN_TRACKED_MAX_AGE_DAYS as i64,
        crate::tuning::MAX_TRACKED_MAX_AGE_DAYS as i64,
    );
    let inactivity = inactivity_days.clamp(
        crate::tuning::MIN_TRACKED_INACTIVITY_DAYS as i64,
        max_age.min(crate::tuning::MAX_TRACKED_INACTIVITY_DAYS as i64),
    );
    let age_anchor = posted_at.unwrap_or(tracked.first_seen_at);
    if now.signed_duration_since(age_anchor) >= ChronoDuration::days(max_age) {
        return Some(TrackStopReason::MaxAgeCap);
    }
    let inactivity_anchor = tracked.last_change_at.unwrap_or(tracked.first_seen_at);
    if tracked.tracking_state == TrackingState::Active
        && now.signed_duration_since(inactivity_anchor) >= ChronoDuration::days(inactivity)
    {
        return Some(TrackStopReason::InactivityCap);
    }
    None
}

/// Evaluates whether a tracked watch has exceeded the 45-day age cap or 14-day inactivity cap.
pub fn evaluate_tracking_age_caps(
    tracked: &TrackedJob,
    posted_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Option<TrackStopReason> {
    evaluate_tracking_age_caps_with_days(
        tracked,
        posted_at,
        now,
        TRACKED_INACTIVITY_CAP_DAYS,
        TRACKED_MAX_AGE_CAP_DAYS,
    )
}

/// Capped exponential backoff for tracking poll failures / warnings (5m -> 10m -> 20m -> 40m -> 60m).
pub fn compute_tracking_failure_backoff(
    consecutive_failures: u32,
    retry_after_secs: Option<u64>,
) -> Duration {
    crate::schedule::compute_exp_backoff(
        consecutive_failures,
        retry_after_secs,
        5 * 60,
        4,
        60 * 60,
        2 * 60 * 60,
    )
}

/// Input outcome fetched during a single tracking poll cycle.
#[derive(Debug, Clone)]
pub enum TrackingFetchOutcome {
    Detail(Box<JobDetailData>),
    NotFound(u16),
    Blocked {
        http_status: u16,
        retry_after_secs: Option<u64>,
        error: String,
    },
    SoftWarning(String),
}

/// Pure transition output after evaluating a tracking poll cycle.
#[derive(Debug, Clone)]
pub struct TrackingPollTransition {
    pub updated: TrackedJob,
    pub event: Option<TrackedEvent>,
    pub merged_detail: Option<JobDetailData>,
    pub emit_circuit_breaker_warning: bool,
}

/// Applies all Issue #18 lifecycle rules to produce the updated `TrackedJob` and optional
/// append-only `TrackedEvent`. Never mutates SQLite directly.
pub fn evaluate_tracking_poll_outcome(
    current: &TrackedJob,
    posted_at: Option<DateTime<Utc>>,
    job_title: Option<&str>,
    outcome: TrackingFetchOutcome,
    now: DateTime<Utc>,
    next_interval: Duration,
) -> TrackingPollTransition {
    evaluate_tracking_poll_outcome_with_tuning(
        current,
        posted_at,
        job_title,
        outcome,
        now,
        next_interval,
        &crate::tuning::ServerTuning::default(),
    )
}

/// Variant of [`evaluate_tracking_poll_outcome`] applying configured [`crate::tuning::ServerTuning`]
/// slow-poll floor and inactivity/max-age caps (#96).
pub fn evaluate_tracking_poll_outcome_with_tuning(
    current: &TrackedJob,
    posted_at: Option<DateTime<Utc>>,
    job_title: Option<&str>,
    outcome: TrackingFetchOutcome,
    now: DateTime<Utc>,
    next_interval: Duration,
    tuning: &crate::tuning::ServerTuning,
) -> TrackingPollTransition {
    let t = tuning.clamped();
    let slow_poll_min_secs = t.tracked_slow_poll_min_secs();
    let inactivity_days = i64::from(t.tracked_inactivity_days);
    let max_age_days = i64::from(t.tracked_max_age_days);
    let now = truncate_utc_secs(now);
    let mut updated = current.clone();
    updated.last_poll_at = Some(now);
    let prev_snap = current.latest_snapshot.clone().unwrap_or_default();
    let title = job_title.map(ToOwned::to_owned);

    match outcome {
        TrackingFetchOutcome::Detail(detail) => {
            updated.consecutive_not_found = 0;
            updated.consecutive_poll_failures = 0;

            let incoming_snap = TrackedSnapshot::from_detail(&detail);
            let merged_snap = incoming_snap.merge_over(&prev_snap);
            let (changes, mut kind, mut is_high_signal) =
                diff_tracked_snapshots(&prev_snap, &merged_snap);

            let has_changes = !changes.is_empty();
            if has_changes && changes_reset_inactivity(&changes) {
                updated.last_change_at = Some(now);
            }
            updated.latest_snapshot = Some(merged_snap.clone());

            let terminal = is_terminal_project_status(
                updated.platform,
                merged_snap.project_status,
                merged_snap.project_status_raw.as_deref(),
            );
            let mostaql_closed = is_mostaql_closed_status(
                updated.platform,
                merged_snap.project_status,
                merged_snap.project_status_raw.as_deref(),
            );

            if terminal {
                updated.tracking_state = TrackingState::Stopped;
                updated.stop_reason = Some(TrackStopReason::TerminalStatus);
                updated.next_poll_at = None;
                is_high_signal = true;
                if kind != TrackedEventKind::CommsIncreased {
                    kind = TrackedEventKind::StatusChanged;
                }
            } else if mostaql_closed {
                if updated.is_applied || updated.manual_retrack_on_closed {
                    updated.tracking_state = TrackingState::SlowPoll;
                    updated.stop_reason = None;
                    updated.next_poll_at = Some(
                        now + ChronoDuration::seconds(
                            next_interval.as_secs().max(slow_poll_min_secs) as i64,
                        ),
                    );
                } else {
                    updated.tracking_state = TrackingState::Stopped;
                    updated.stop_reason = Some(TrackStopReason::ClosedNotApplied);
                    updated.next_poll_at = None;
                    is_high_signal = true;
                    if kind != TrackedEventKind::CommsIncreased {
                        kind = TrackedEventKind::StatusChanged;
                    }
                }
            } else if let Some(cap_reason) = evaluate_tracking_age_caps_with_days(
                &updated,
                posted_at,
                now,
                inactivity_days,
                max_age_days,
            ) {
                updated.tracking_state = TrackingState::Stopped;
                updated.stop_reason = Some(cap_reason);
                updated.next_poll_at = None;
                if !has_changes {
                    kind = TrackedEventKind::AutoStopped;
                    is_high_signal = false;
                }
            } else {
                // Reopened or active project returns to regular active poll interval.
                updated.tracking_state = TrackingState::Active;
                updated.stop_reason = None;
                updated.next_poll_at =
                    Some(now + ChronoDuration::seconds(next_interval.as_secs() as i64));
            }

            let state_stopped_now = updated.tracking_state == TrackingState::Stopped
                && current.tracking_state != TrackingState::Stopped;
            let event = (has_changes || state_stopped_now).then(|| TrackedEvent {
                event_seq_id: 0,
                platform: updated.platform,
                external_id: updated.external_id.clone(),
                event_kind: kind,
                changed_fields: changes,
                is_high_signal,
                snapshot: merged_snap,
                recorded_at: now,
                job_title: title,
            });

            TrackingPollTransition {
                updated,
                event,
                merged_detail: Some(*detail),
                emit_circuit_breaker_warning: false,
            }
        }
        TrackingFetchOutcome::NotFound(status) => {
            updated.consecutive_not_found = updated.consecutive_not_found.saturating_add(1);
            if updated.consecutive_not_found >= TRACKED_REMOVED_NOT_FOUND_THRESHOLD {
                updated.tracking_state = TrackingState::Stopped;
                updated.stop_reason = Some(TrackStopReason::Removed404);
                updated.next_poll_at = None;
                let event = TrackedEvent {
                    event_seq_id: 0,
                    platform: updated.platform,
                    external_id: updated.external_id.clone(),
                    event_kind: TrackedEventKind::Removed,
                    changed_fields: vec![TrackedFieldChange {
                        field: "removed".to_string(),
                        label: "Availability".to_string(),
                        old_value: Some("Available".to_string()),
                        new_value: Some(if status == 403 {
                            "Private or removed (HTTP 403)".to_string()
                        } else {
                            format!("Removed (HTTP {status})")
                        }),
                        is_high_signal: true,
                    }],
                    is_high_signal: true,
                    snapshot: prev_snap,
                    recorded_at: now,
                    job_title: title,
                };
                TrackingPollTransition {
                    updated,
                    event: Some(event),
                    merged_detail: None,
                    emit_circuit_breaker_warning: false,
                }
            } else {
                // First 404/410: wait normal backoff before confirming removal.
                let backoff = compute_tracking_failure_backoff(1, None);
                updated.next_poll_at =
                    Some(now + ChronoDuration::seconds(backoff.as_secs() as i64));
                TrackingPollTransition {
                    updated,
                    event: None,
                    merged_detail: None,
                    emit_circuit_breaker_warning: false,
                }
            }
        }
        TrackingFetchOutcome::Blocked {
            http_status,
            retry_after_secs,
            error: _,
        } => {
            updated.consecutive_poll_failures = updated.consecutive_poll_failures.saturating_add(1);
            let backoff = compute_tracking_failure_backoff(
                updated.consecutive_poll_failures,
                retry_after_secs,
            );
            updated.next_poll_at = Some(now + ChronoDuration::seconds(backoff.as_secs() as i64));
            let tripped = updated.consecutive_poll_failures == TRACKED_CIRCUIT_BREAKER_FAILURES;
            let event = tripped.then(|| TrackedEvent {
                event_seq_id: 0,
                platform: updated.platform,
                external_id: updated.external_id.clone(),
                event_kind: TrackedEventKind::PollWarning,
                changed_fields: vec![TrackedFieldChange {
                    field: "poll_warning".to_string(),
                    label: "Poll warning".to_string(),
                    old_value: None,
                    new_value: Some(format!(
                        "HTTP {http_status} block ({} consecutive)",
                        updated.consecutive_poll_failures
                    )),
                    is_high_signal: false,
                }],
                is_high_signal: false,
                snapshot: prev_snap,
                recorded_at: now,
                job_title: title,
            });
            TrackingPollTransition {
                updated,
                event,
                merged_detail: None,
                emit_circuit_breaker_warning: tripped,
            }
        }
        TrackingFetchOutcome::SoftWarning(reason) => {
            // Non-terminal warning: NEVER auto-stop! Apply capped backoff.
            updated.consecutive_poll_failures = updated.consecutive_poll_failures.saturating_add(1);
            let backoff = compute_tracking_failure_backoff(updated.consecutive_poll_failures, None);
            updated.next_poll_at = Some(now + ChronoDuration::seconds(backoff.as_secs() as i64));
            let tripped = updated.consecutive_poll_failures == TRACKED_CIRCUIT_BREAKER_FAILURES;
            let event = tripped.then(|| TrackedEvent {
                event_seq_id: 0,
                platform: updated.platform,
                external_id: updated.external_id.clone(),
                event_kind: TrackedEventKind::PollWarning,
                changed_fields: vec![TrackedFieldChange {
                    field: "poll_warning".to_string(),
                    label: "Poll warning".to_string(),
                    old_value: None,
                    new_value: Some(reason),
                    is_high_signal: false,
                }],
                is_high_signal: false,
                snapshot: prev_snap,
                recorded_at: now,
                job_title: title,
            });
            TrackingPollTransition {
                updated,
                event,
                merged_detail: None,
                emit_circuit_breaker_warning: tripped,
            }
        }
    }
}

/// Evaluates whether enabling tracking on a job should start in `SlowPoll` (for manual re-track
/// on an already `مغلق` Mostaql job) or `Active`, returning `(state, manual_retrack_on_closed)`.
pub fn initial_tracking_state(
    platform: Platform,
    snapshot: Option<&TrackedSnapshot>,
    is_applied: bool,
    explicit_manual_retrack: Option<bool>,
) -> (TrackingState, bool) {
    let closed_mostaql = snapshot.is_some_and(|s| {
        is_mostaql_closed_status(platform, s.project_status, s.project_status_raw.as_deref())
    });
    if closed_mostaql {
        let manual = explicit_manual_retrack.unwrap_or(!is_applied);
        (TrackingState::SlowPoll, manual)
    } else {
        (
            TrackingState::Active,
            explicit_manual_retrack.unwrap_or(false),
        )
    }
}

/// Formats a coalesced summary title and body for multiple missed high-signal tracking events
/// arriving on SSE reconnect (#18).
pub fn format_coalesced_tracking_summary(events: &[TrackedEvent]) -> (String, String) {
    let count = events.len();
    let title = if count == 1 {
        let ev = &events[0];
        let job_label = ev
            .job_title
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&ev.external_id);
        format!("Tracked update: {job_label}")
    } else {
        format!("{count} tracked project updates")
    };

    let mut comms = 0usize;
    let mut status = 0usize;
    let mut removed = 0usize;
    for ev in events {
        match ev.event_kind {
            TrackedEventKind::CommsIncreased => comms += 1,
            TrackedEventKind::StatusChanged => status += 1,
            TrackedEventKind::Removed => removed += 1,
            _ => {}
        }
    }
    let body = if count == 1 {
        events[0].summary_line()
    } else {
        let mut parts = Vec::new();
        if comms > 0 {
            parts.push(format!("{comms} new comms"));
        }
        if status > 0 {
            parts.push(format!("{status} status"));
        }
        if removed > 0 {
            parts.push(format!("{removed} removed"));
        }
        if parts.is_empty() {
            format!("Open Radar Tracked view to review {count} updates.")
        } else {
            format!("{} — open Tracked view for details.", parts.join(", "))
        }
    };
    (title, body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::MetricValue;
    use std::collections::BTreeMap;

    fn sample_job(offers: u32, comms: u32, status: ProjectStatus, raw: &str) -> ScrapedJob {
        let metrics = ClientMetrics {
            project_status_raw: Some(raw.to_string()),
            ongoing_communications: MetricValue::Value(comms),
            hiring_rate: MetricValue::Value(65.0),
            open_projects: MetricValue::Value(1),
            in_progress_projects: MetricValue::Value(2),
            avg_offer_amount: MetricValue::Value(150.0),
            client_name: Some("Ahmed".to_string()),
            client_joined: Some("2022-05-01".to_string()),
            ..ClientMetrics::default()
        };
        ScrapedJob {
            platform: Platform::Mostaql,
            external_id: "100".to_string(),
            title: "Build API".to_string(),
            description: "Rust API".to_string(),
            url: "https://mostaql.com/project/100".to_string(),
            budget_min: Some(100.0),
            budget_max: Some(300.0),
            currency: Some("USD".to_string()),
            budget_raw: None,
            category: None,
            skills: vec![],
            offers_count: Some(offers),
            offers_count_is_lower_bound: false,
            project_type: None,
            renew_every: None,
            renew_raw: None,
            duration_raw: Some("10 أيام".to_string()),
            duration_days: Some(10),
            project_status: Some(status),
            client_metrics_json: metrics.to_json_if_non_empty(),
            attachments_json: None,
            last_activity_at: None,
            agreed_price: None,
            agreed_duration_days: None,
            views_count: None,
            work_started_at: None,
            completed_at: None,
            category_id: None,
            posted_at: None,
            posted_raw: None,
            scraped_at: Utc::now(),
        }
    }

    #[test]
    fn diff_classifies_high_signal_vs_silent_changes() {
        let base = TrackedSnapshot::from_job(&sample_job(12, 0, ProjectStatus::Open, "مفتوح"));

        // Offers + avg offer + client metrics only -> silent.
        let mut silent = base.clone();
        silent.offers_count = Some(19);
        silent.avg_offer_amount = Some(210.0);
        silent.client_hiring_rate = Some(70.0);
        silent.client_open_projects = Some(3);
        silent.client_in_progress_projects = Some(4);
        let (changes, kind, high) = diff_tracked_snapshots(&base, &silent);
        assert_eq!(kind, TrackedEventKind::FieldChanged);
        assert!(!high);
        assert!(changes.iter().all(|c| !c.is_high_signal));
        assert!(
            changes
                .iter()
                .any(|c| c.format_summary() == "Offers: 12 to 19")
        );

        // Comms decrease -> silent.
        let mut dec = base.clone();
        dec.ongoing_communications = Some(2);
        let (_, _, inc_high) = diff_tracked_snapshots(&base, &dec);
        assert!(inc_high);
        let mut back_down = dec.clone();
        back_down.ongoing_communications = Some(1);
        let (_, _, dec_high) = diff_tracked_snapshots(&dec, &back_down);
        assert!(!dec_high);

        // Status change -> high-signal.
        let mut status = base.clone();
        status.project_status = Some(ProjectStatus::InProgress);
        status.project_status_raw = Some("قيد التنفيذ".to_string());
        let (changes, kind, high) = diff_tracked_snapshots(&base, &status);
        assert_eq!(kind, TrackedEventKind::StatusChanged);
        assert!(high);
        assert_eq!(changes[0].format_summary(), "Status: مفتوح to قيد التنفيذ");
    }

    #[test]
    fn two_consecutive_404s_required_and_soft_warnings_never_stop() {
        let now = Utc::now();
        let tracked = TrackedJob {
            platform: Platform::Mostaql,
            external_id: "100".into(),
            is_tracked: true,
            tracking_state: TrackingState::Active,
            stop_reason: None,
            is_applied: false,
            manual_retrack_on_closed: false,
            next_poll_at: Some(now),
            last_poll_at: None,
            last_change_at: Some(now),
            last_manual_check_at: None,
            consecutive_not_found: 0,
            consecutive_poll_failures: 0,
            ownership_epoch: 1,
            client_updated_at: now,
            first_seen_at: now,
            latest_snapshot: None,
            sync_pending: false,
            has_unread_high_signal: false,
        };

        // First 404 keeps tracking active.
        let first = evaluate_tracking_poll_outcome(
            &tracked,
            None,
            Some("Build API"),
            TrackingFetchOutcome::NotFound(404),
            now,
            Duration::from_secs(300),
        );
        assert_eq!(first.updated.tracking_state, TrackingState::Active);
        assert_eq!(first.updated.consecutive_not_found, 1);
        assert!(first.event.is_none());

        // Second consecutive 404 stops tracking and emits high-signal Removed event.
        let second = evaluate_tracking_poll_outcome(
            &first.updated,
            None,
            Some("Build API"),
            TrackingFetchOutcome::NotFound(410),
            now + ChronoDuration::minutes(5),
            Duration::from_secs(300),
        );
        assert_eq!(second.updated.tracking_state, TrackingState::Stopped);
        assert_eq!(
            second.updated.stop_reason,
            Some(TrackStopReason::Removed404)
        );
        assert_eq!(
            TrackStopReason::Removed404.display_name(),
            "Removed / private"
        );
        let ev = second.event.expect("removed event");
        assert_eq!(ev.event_kind, TrackedEventKind::Removed);
        assert!(ev.is_high_signal);

        // Consecutive private HTTP 403 responses stop identically with a 403-specific summary.
        let p1 = evaluate_tracking_poll_outcome(
            &tracked,
            None,
            Some("Build API"),
            TrackingFetchOutcome::NotFound(403),
            now,
            Duration::from_secs(300),
        );
        assert_eq!(p1.updated.tracking_state, TrackingState::Active);
        assert_eq!(p1.updated.consecutive_not_found, 1);
        let p2 = evaluate_tracking_poll_outcome(
            &p1.updated,
            None,
            Some("Build API"),
            TrackingFetchOutcome::NotFound(403),
            now + ChronoDuration::minutes(5),
            Duration::from_secs(300),
        );
        assert_eq!(p2.updated.tracking_state, TrackingState::Stopped);
        assert_eq!(p2.updated.stop_reason, Some(TrackStopReason::Removed404));
        assert_eq!(
            p2.event.expect("403 removed event").changed_fields[0]
                .new_value
                .as_deref(),
            Some("Private or removed (HTTP 403)")
        );

        // Soft warning never stops even after circuit breaker threshold.
        let mut warn_job = tracked.clone();
        warn_job.consecutive_poll_failures = TRACKED_CIRCUIT_BREAKER_FAILURES - 1;
        let warned = evaluate_tracking_poll_outcome(
            &warn_job,
            None,
            Some("Build API"),
            TrackingFetchOutcome::SoftWarning("soft-404".into()),
            now,
            Duration::from_secs(300),
        );
        assert_eq!(warned.updated.tracking_state, TrackingState::Active);
        assert!(warned.emit_circuit_breaker_warning);
        assert_eq!(
            warned.event.unwrap().event_kind,
            TrackedEventKind::PollWarning
        );
    }

    #[test]
    fn mostaql_closed_respects_is_applied_and_manual_retrack() {
        let now = Utc::now();
        let closed_detail = JobDetailData {
            project_status: Some(ProjectStatus::Closed),
            client_metrics_json: ClientMetrics {
                project_status_raw: Some("مغلق".into()),
                ..ClientMetrics::default()
            }
            .to_json_if_non_empty(),
            ..JobDetailData::default()
        };
        let base = TrackedJob {
            platform: Platform::Mostaql,
            external_id: "100".into(),
            is_tracked: true,
            tracking_state: TrackingState::Active,
            stop_reason: None,
            is_applied: false,
            manual_retrack_on_closed: false,
            next_poll_at: Some(now),
            last_poll_at: None,
            last_change_at: Some(now),
            last_manual_check_at: None,
            consecutive_not_found: 0,
            consecutive_poll_failures: 0,
            ownership_epoch: 1,
            client_updated_at: now,
            first_seen_at: now,
            latest_snapshot: None,
            sync_pending: false,
            has_unread_high_signal: false,
        };

        // Not applied -> stop immediately with ClosedNotApplied.
        let stopped = evaluate_tracking_poll_outcome(
            &base,
            Some(now),
            Some("P"),
            TrackingFetchOutcome::Detail(Box::new(closed_detail.clone())),
            now,
            Duration::from_secs(1800),
        );
        assert_eq!(stopped.updated.tracking_state, TrackingState::Stopped);
        assert_eq!(
            stopped.updated.stop_reason,
            Some(TrackStopReason::ClosedNotApplied)
        );
        assert!(stopped.event.unwrap().is_high_signal);

        // Applied -> SlowPoll.
        let mut applied = base.clone();
        applied.is_applied = true;
        let slow = evaluate_tracking_poll_outcome(
            &applied,
            Some(now),
            Some("P"),
            TrackingFetchOutcome::Detail(Box::new(closed_detail.clone())),
            now,
            Duration::from_secs(1800),
        );
        assert_eq!(slow.updated.tracking_state, TrackingState::SlowPoll);
        assert_eq!(slow.updated.stop_reason, None);

        // Manual retrack on already-closed Mostaql job -> SlowPoll.
        let mut retrack = base;
        retrack.manual_retrack_on_closed = true;
        let retracked = evaluate_tracking_poll_outcome(
            &retrack,
            Some(now),
            Some("P"),
            TrackingFetchOutcome::Detail(Box::new(closed_detail)),
            now,
            Duration::from_secs(1800),
        );
        assert_eq!(retracked.updated.tracking_state, TrackingState::SlowPoll);
    }

    #[test]
    fn age_caps_stagger_and_soft_404_detection() {
        let now = Utc::now();
        let tracked = TrackedJob {
            platform: Platform::Kafiil,
            external_id: "5".into(),
            is_tracked: true,
            tracking_state: TrackingState::Active,
            stop_reason: None,
            is_applied: false,
            manual_retrack_on_closed: false,
            next_poll_at: Some(now),
            last_poll_at: None,
            last_change_at: Some(now - ChronoDuration::days(15)),
            last_manual_check_at: None,
            consecutive_not_found: 0,
            consecutive_poll_failures: 0,
            ownership_epoch: 1,
            client_updated_at: now,
            first_seen_at: now - ChronoDuration::days(46),
            latest_snapshot: None,
            sync_pending: false,
            has_unread_high_signal: false,
        };
        assert_eq!(
            evaluate_tracking_age_caps(&tracked, None, now),
            Some(TrackStopReason::MaxAgeCap)
        );
        assert_eq!(
            evaluate_tracking_age_caps(&tracked, Some(now - ChronoDuration::days(20)), now),
            Some(TrackStopReason::InactivityCap)
        );

        let login_resp = HttpResponse {
            status: 200,
            url: "https://accounts.hsoub.com/login".into(),
            headers: BTreeMap::new(),
            body: "<html>تسجيل الدخول</html>".into(),
        };
        assert!(is_soft_404_or_login_redirect(Platform::Mostaql, &login_resp).is_some());

        let first_s = staggered_initial_poll_at(now, 0, 5);
        let last_s = staggered_initial_poll_at(now, 4, 5);
        assert_eq!(
            (first_s - truncate_utc_secs(now)).num_seconds(),
            TRACKED_ACTIVE_POLL_MIN_SECS as i64
        );
        assert_eq!(
            (last_s - truncate_utc_secs(now)).num_seconds(),
            TRACKED_ACTIVE_POLL_MAX_SECS as i64
        );
    }

    #[test]
    fn track_cap_warns_at_20_and_rejects_at_25() {
        assert!(!check_track_cap(18, false).unwrap().warn_threshold_reached);
        assert!(check_track_cap(19, false).unwrap().warn_threshold_reached);
        assert!(check_track_cap(24, false).unwrap().warn_threshold_reached);
        assert!(check_track_cap(25, false).is_err());
        // Already-active updates bypass hard cap.
        assert!(check_track_cap(25, true).is_ok());
    }

    #[test]
    fn mostaql_comms_confidence_and_summary_cover_all_boundaries() {
        let mk_comms_event =
            |platform: Platform,
             status: Option<ProjectStatus>,
             raw: Option<&str>,
             open: Option<u32>,
             in_progress: Option<u32>,
             changed_fields: Vec<TrackedFieldChange>| {
                TrackedEvent {
                    event_seq_id: 1,
                    platform,
                    external_id: "100".into(),
                    event_kind: TrackedEventKind::CommsIncreased,
                    changed_fields,
                    is_high_signal: true,
                    snapshot: TrackedSnapshot {
                        project_status: status,
                        project_status_raw: raw.map(ToOwned::to_owned),
                        ongoing_communications: Some(2),
                        client_open_projects: open,
                        client_in_progress_projects: in_progress,
                        ..TrackedSnapshot::default()
                    },
                    recorded_at: Utc::now(),
                    job_title: Some("Build API".into()),
                }
            };
        let comms_change = || {
            vec![TrackedFieldChange {
                field: "ongoing_communications".into(),
                label: "Ongoing comms".into(),
                old_value: Some("0".into()),
                new_value: Some("2".into()),
                is_high_signal: true,
            }]
        };

        // Confident: open Mostaql project with open == 1 and in_progress == 0.
        for (status, raw) in [
            (Some(ProjectStatus::Open), Some("مفتوح")),
            (Some(ProjectStatus::Open), None),
            (None, Some("مفتوح")),
            (None, Some("open")),
        ] {
            let ev = mk_comms_event(
                Platform::Mostaql,
                status,
                raw,
                Some(1),
                Some(0),
                comms_change(),
            );
            assert_eq!(
                ev.comms_alert_confidence(),
                Some(CommsAlertConfidence::Confident)
            );
            assert!(ev.is_high_signal);
            assert_eq!(ev.summary_line(), "Ongoing comms: 0 to 2");
            let (_, body) = format_coalesced_tracking_summary(std::slice::from_ref(&ev));
            assert_eq!(body, "Ongoing comms: 0 to 2");
        }

        // Uncertain with confirmed other active projects.
        for (status, raw, open, in_progress) in [
            (Some(ProjectStatus::Open), Some("مفتوح"), Some(2), Some(0)),
            (Some(ProjectStatus::Open), Some("مفتوح"), Some(1), Some(1)),
            (Some(ProjectStatus::Open), Some("مفتوح"), Some(2), Some(1)),
            (Some(ProjectStatus::Open), Some("مفتوح"), Some(2), None),
            (Some(ProjectStatus::Open), Some("مفتوح"), None, Some(1)),
            (Some(ProjectStatus::Closed), Some("مغلق"), Some(1), Some(0)),
            (
                Some(ProjectStatus::InProgress),
                Some("قيد التنفيذ"),
                Some(1),
                Some(0),
            ),
            (
                Some(ProjectStatus::InProgress),
                Some("قيد التنفيذ"),
                Some(0),
                Some(2),
            ),
            (Some(ProjectStatus::Open), Some("مغلق"), Some(1), Some(0)),
            (
                Some(ProjectStatus::Open),
                Some("cancelled"),
                Some(1),
                Some(0),
            ),
            (Some(ProjectStatus::Open), Some("خاص"), Some(1), Some(0)),
            (Some(ProjectStatus::Completed), None, Some(1), Some(0)),
        ] {
            let ev = mk_comms_event(
                Platform::Mostaql,
                status,
                raw,
                open,
                in_progress,
                comms_change(),
            );
            assert_eq!(
                ev.comms_alert_confidence(),
                Some(CommsAlertConfidence::Uncertain),
                "case ({status:?}, {raw:?}, {open:?}, {in_progress:?})"
            );
            assert!(ev.is_high_signal);
            assert_eq!(
                ev.summary_line(),
                format!("Ongoing comms: 0 to 2 · {MOSTAQL_UNCERTAIN_OTHER_ACTIVE_NOTE}"),
                "case ({status:?}, {raw:?}, {open:?}, {in_progress:?})"
            );
        }

        // Uncertain without proving other active projects (missing counts / zero / unknown status).
        for (status, raw, open, in_progress) in [
            (Some(ProjectStatus::Open), Some("مفتوح"), Some(0), Some(0)),
            (Some(ProjectStatus::Open), Some("مفتوح"), None, Some(0)),
            (Some(ProjectStatus::Open), Some("مفتوح"), Some(1), None),
            (Some(ProjectStatus::Open), Some("مفتوح"), None, None),
            (Some(ProjectStatus::Unknown), None, Some(1), Some(0)),
            (None, None, Some(1), Some(0)),
            (
                Some(ProjectStatus::InProgress),
                Some("قيد التنفيذ"),
                Some(0),
                Some(1),
            ),
        ] {
            let ev = mk_comms_event(
                Platform::Mostaql,
                status,
                raw,
                open,
                in_progress,
                comms_change(),
            );
            assert_eq!(
                ev.comms_alert_confidence(),
                Some(CommsAlertConfidence::Uncertain),
                "case ({status:?}, {raw:?}, {open:?}, {in_progress:?})"
            );
            assert!(ev.is_high_signal);
            assert_eq!(
                ev.summary_line(),
                format!("Ongoing comms: 0 to 2 · {MOSTAQL_UNCERTAIN_MAY_HAVE_OTHER_ACTIVE_NOTE}"),
                "case ({status:?}, {raw:?}, {open:?}, {in_progress:?})"
            );
        }

        // Empty changed_fields fallback still carries uncertainty note when uncertain.
        let fallback_ev = mk_comms_event(
            Platform::Mostaql,
            Some(ProjectStatus::Open),
            Some("مفتوح"),
            Some(2),
            Some(0),
            vec![],
        );
        assert_eq!(
            fallback_ev.summary_line(),
            format!("Ongoing comms increased · {MOSTAQL_UNCERTAIN_OTHER_ACTIVE_NOTE}")
        );

        // Single-event coalesced summary preserves the uncertainty note; multi-event stays compact.
        let uncertain = mk_comms_event(
            Platform::Mostaql,
            Some(ProjectStatus::Open),
            Some("مفتوح"),
            Some(2),
            Some(0),
            comms_change(),
        );
        let (_, single_body) = format_coalesced_tracking_summary(std::slice::from_ref(&uncertain));
        assert_eq!(
            single_body,
            format!("Ongoing comms: 0 to 2 · {MOSTAQL_UNCERTAIN_OTHER_ACTIVE_NOTE}")
        );
        let confident = mk_comms_event(
            Platform::Mostaql,
            Some(ProjectStatus::Open),
            Some("مفتوح"),
            Some(1),
            Some(0),
            comms_change(),
        );
        let (_, multi_body) = format_coalesced_tracking_summary(&[uncertain, confident]);
        assert_eq!(multi_body, "2 new comms — open Tracked view for details.");

        // Non-Mostaql CommsIncreased and non-CommsIncreased Mostaql events return None.
        for platform in [Platform::Khamsat, Platform::Nafezly, Platform::Kafiil] {
            let ev = mk_comms_event(
                platform,
                Some(ProjectStatus::Open),
                None,
                Some(3),
                Some(2),
                comms_change(),
            );
            assert_eq!(ev.comms_alert_confidence(), None);
            assert_eq!(ev.summary_line(), "Ongoing comms: 0 to 2");
        }
        for kind in [
            TrackedEventKind::Baseline,
            TrackedEventKind::FieldChanged,
            TrackedEventKind::StatusChanged,
            TrackedEventKind::Removed,
            TrackedEventKind::AutoStopped,
            TrackedEventKind::PollWarning,
        ] {
            let mut ev = mk_comms_event(
                Platform::Mostaql,
                Some(ProjectStatus::Open),
                Some("مفتوح"),
                Some(3),
                Some(2),
                vec![TrackedFieldChange {
                    field: "offers_count".into(),
                    label: "Offers".into(),
                    old_value: Some("1".into()),
                    new_value: Some("2".into()),
                    is_high_signal: false,
                }],
            );
            ev.event_kind = kind;
            assert_eq!(ev.comms_alert_confidence(), None);
            assert_eq!(ev.summary_line(), "Offers: 1 to 2");
        }

        // Simultaneous Open -> InProgress transition + comms increase stays CommsIncreased and is uncertain.
        let now = Utc::now();
        let tracked = TrackedJob {
            platform: Platform::Mostaql,
            external_id: "100".into(),
            is_tracked: true,
            tracking_state: TrackingState::Active,
            stop_reason: None,
            is_applied: true,
            manual_retrack_on_closed: false,
            next_poll_at: Some(now),
            last_poll_at: None,
            last_change_at: Some(now),
            last_manual_check_at: None,
            consecutive_not_found: 0,
            consecutive_poll_failures: 0,
            ownership_epoch: 1,
            client_updated_at: now,
            first_seen_at: now,
            latest_snapshot: Some(TrackedSnapshot {
                project_status: Some(ProjectStatus::Open),
                project_status_raw: Some("مفتوح".into()),
                ongoing_communications: Some(0),
                client_open_projects: Some(1),
                client_in_progress_projects: Some(0),
                ..TrackedSnapshot::default()
            }),
            sync_pending: false,
            has_unread_high_signal: false,
        };
        let detail = JobDetailData {
            project_status: Some(ProjectStatus::InProgress),
            client_metrics_json: ClientMetrics {
                project_status_raw: Some("قيد التنفيذ".into()),
                ongoing_communications: MetricValue::Value(1),
                open_projects: MetricValue::Value(1),
                in_progress_projects: MetricValue::Value(0),
                ..ClientMetrics::default()
            }
            .to_json_if_non_empty(),
            ..JobDetailData::default()
        };
        let transition = evaluate_tracking_poll_outcome(
            &tracked,
            Some(now),
            Some("Build API"),
            TrackingFetchOutcome::Detail(Box::new(detail)),
            now,
            Duration::from_secs(300),
        );
        let ev = transition.event.expect("transition event");
        assert_eq!(ev.event_kind, TrackedEventKind::CommsIncreased);
        assert!(ev.is_high_signal);
        assert_eq!(
            ev.comms_alert_confidence(),
            Some(CommsAlertConfidence::Uncertain)
        );
        assert!(
            ev.summary_line()
                .contains(MOSTAQL_UNCERTAIN_OTHER_ACTIVE_NOTE)
        );
    }
}

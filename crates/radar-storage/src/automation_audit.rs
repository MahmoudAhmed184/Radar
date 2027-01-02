use crate::{DesktopStore, StorageError};
use chrono::{DateTime, Duration, Utc};
use radar_core::{
    AUTO_APPLY_ACTION_PREFILLED, AUTO_APPLY_ACTION_SKIPPED, AUTO_APPLY_ARRIVAL_AUDIT_STAGE,
    AUTO_SUBMIT_ACTION_AMBIGUOUS, AUTO_SUBMIT_ACTION_BLOCKED_ABORTED,
    AUTO_SUBMIT_ACTION_BLOCKED_PREFILLED, AUTO_SUBMIT_ACTION_FAILED, AUTO_SUBMIT_ACTION_SUBMITTED,
    AUTO_SUBMIT_AUDIT_STAGE, ApplyAuditEntry, format_utc_secs, truncate_utc_secs,
};
use rusqlite::params;
use std::collections::BTreeMap;

/// Rolling automation activity for Settings -> Activity (`#17`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AutomationAuditSummary {
    pub last_7_days: AutomationAuditWindow,
    pub last_30_days: AutomationAuditWindow,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AutomationAuditWindow {
    pub auto_submitted: u64,
    pub prefilled: u64,
    pub skipped: u64,
    pub blocked: u64,
    pub failed: u64,
    pub ambiguous: u64,
    /// Up to five primary skip/block reasons, ranked by count then code.
    pub top_reasons: Vec<(String, u64)>,
}

#[derive(Default)]
struct WindowCounts {
    totals: AutomationAuditWindow,
    reasons: BTreeMap<String, u64>,
}

impl WindowCounts {
    fn add(&mut self, action: &str, reason: &str, count: u64) {
        if count == 0 {
            return;
        }
        match action {
            AUTO_SUBMIT_ACTION_SUBMITTED => self.totals.auto_submitted += count,
            AUTO_APPLY_ACTION_PREFILLED => self.totals.prefilled += count,
            AUTO_SUBMIT_ACTION_FAILED => self.totals.failed += count,
            AUTO_SUBMIT_ACTION_AMBIGUOUS => self.totals.ambiguous += count,
            AUTO_APPLY_ACTION_SKIPPED
            | AUTO_SUBMIT_ACTION_BLOCKED_PREFILLED
            | AUTO_SUBMIT_ACTION_BLOCKED_ABORTED => {
                if action == AUTO_APPLY_ACTION_SKIPPED {
                    self.totals.skipped += count;
                } else {
                    self.totals.blocked += count;
                }
                *self.reasons.entry(reason.to_owned()).or_default() += count;
            }
            _ => {}
        }
    }

    fn finish(mut self) -> AutomationAuditWindow {
        let reasons = &mut self.totals.top_reasons;
        reasons.extend(self.reasons);
        reasons.sort_unstable_by(|(a, x), (b, y)| y.cmp(x).then_with(|| a.cmp(b)));
        reasons.truncate(5);
        self.totals
    }
}

// Stage 1 stores a shared error code and a human-readable list of gates. Use the
// first recorded gate, never the job's current decision or its variable details.
fn primary_reason<'a>(code: Option<&'a str>, first_gate: Option<&str>) -> &'a str {
    let code = code
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("unknown");
    if code != "stage1_screening_failed" && code != "unknown" {
        return code;
    }
    let Some(gate) = first_gate.and_then(|s| s.strip_prefix("Skipped by screening rules: ")) else {
        return code;
    };
    let gate = gate.split("; ").next().unwrap_or_default();
    // The offer count and delivery duration precede the name of the limit.
    if gate
        .split_once(" offers exceeds max ")
        .is_some_and(|(offers, _)| offers.parse::<u32>().is_ok())
    {
        return "offers_cap_exceeded";
    }
    if gate.starts_with("Delivery duration ") {
        if gate.contains(" below minimum ") {
            return "delivery_days_below_min";
        }
        if gate.contains(" above maximum ") {
            return "delivery_days_above_max";
        }
    }
    for (prefix, reason) in [
        (
            "Freelancer availability is turned off",
            "freelancer_unavailable",
        ),
        ("Khamsat category ", "khamsat_category_blocked"),
        ("Job language ", "preferred_language_mismatch"),
        ("Client account age ", "min_account_age_days"),
        ("Hiring rate ", "min_hiring_rate"),
        ("Open projects ", "open_projects_cap_exceeded"),
        ("In-progress projects ", "in_progress_projects_cap_exceeded"),
        ("Ongoing communications ", "ongoing_comms_cap_exceeded"),
        ("Missing client metric ", "client_metrics_missing"),
        ("New client (", "client_metrics_not_calculated"),
        ("Matched exclusion ", "hard_exclusion_matched"),
        ("No overlap with target skills", "no_target_skill_overlap"),
        ("Missing budget", "missing_budget"),
        ("Non-USD budget ", "non_usd_budget"),
        ("Budget max ", "budget_below_min"),
        ("Budget min ", "budget_above_max"),
        ("Decision is Skip ", "draft_threshold"),
    ] {
        if gate.starts_with(prefix) {
            return reason;
        }
    }
    code
}

impl DesktopStore {
    /// Count both windows in one index-bounded pass, independent of the recent-row limit.
    pub fn automation_audit_summary(
        &self,
        now: DateTime<Utc>,
    ) -> Result<AutomationAuditSummary, StorageError> {
        let now = truncate_utc_secs(now);
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let mut stmt = conn.prepare_cached(
            "SELECT action_taken, error_code,
                    CASE WHEN action_taken IN (?6, ?7, ?8)
                              AND (error_code IS NULL OR TRIM(error_code) IN ('', 'unknown', 'stage1_screening_failed'))
                              AND json_valid(gate_failure_reasons_json)
                         THEN json_extract(gate_failure_reasons_json, '$[0]') END AS first_gate,
                    SUM(occurred_at >= ?1), COUNT(*)
             FROM apply_audit_log
             WHERE occurred_at BETWEEN ?2 AND ?3
               AND stage_reached IN (?4, ?5)
             GROUP BY action_taken, error_code, first_gate",
        )?;
        let mut rows = stmt.query(params![
            format_utc_secs(now - Duration::days(7)),
            format_utc_secs(now - Duration::days(30)),
            format_utc_secs(now),
            AUTO_SUBMIT_AUDIT_STAGE,
            AUTO_APPLY_ARRIVAL_AUDIT_STAGE,
            AUTO_APPLY_ACTION_SKIPPED,
            AUTO_SUBMIT_ACTION_BLOCKED_ABORTED,
            AUTO_SUBMIT_ACTION_BLOCKED_PREFILLED,
        ])?;
        let mut week = WindowCounts::default();
        let mut month = WindowCounts::default();
        while let Some(row) = rows.next()? {
            let action: String = row.get(0)?;
            let code: Option<String> = row.get(1)?;
            let gate: Option<String> = row.get(2)?;
            let reason = primary_reason(code.as_deref(), gate.as_deref());
            week.add(&action, reason, row.get::<_, i64>(3)? as u64);
            month.add(&action, reason, row.get::<_, i64>(4)? as u64);
        }
        Ok(AutomationAuditSummary {
            last_7_days: week.finish(),
            last_30_days: month.finish(),
        })
    }
}

impl AutomationAuditSummary {
    /// In-memory equivalent for the desktop's engine-free demo and tests.
    pub fn from_entries(entries: &[ApplyAuditEntry], now: DateTime<Utc>) -> Self {
        let now = truncate_utc_secs(now);
        let week_start = now - Duration::days(7);
        let month_start = now - Duration::days(30);
        let mut week = WindowCounts::default();
        let mut month = WindowCounts::default();
        for entry in entries {
            let at = truncate_utc_secs(entry.occurred_at);
            if !matches!(
                entry.stage_reached.as_str(),
                AUTO_SUBMIT_AUDIT_STAGE | AUTO_APPLY_ARRIVAL_AUDIT_STAGE
            ) || !(month_start..=now).contains(&at)
            {
                continue;
            }
            let reason = primary_reason(
                entry.error_code.as_deref(),
                entry.gate_failure_reasons.first().map(String::as_str),
            );
            month.add(&entry.action_taken, reason, 1);
            if at >= week_start {
                week.add(&entry.action_taken, reason, 1);
            }
        }
        Self {
            last_7_days: week.finish(),
            last_30_days: month.finish(),
        }
    }
}

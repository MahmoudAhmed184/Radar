use crate::desktop_store::merge_linked_note;
use crate::{
    DesktopStore, StorageError, col_dt, col_opt_str, ensure_generated_column, parse_dt_ref,
};
use chrono::{DateTime, Utc};
use radar_core::{
    ClientMetrics, DesktopJob, Platform, ProjectStatus, ProposalOutcome, ProposalRecord,
    ProposalStatus, TrackStopReason, TrackedJob, TrackedSnapshot, normalize_text,
};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::str::FromStr;

const MAX_PRIOR_JOBS_SCAN: usize = 200;
const MIN_REPOST_NON_SPACE_CHARS: usize = 12;
const MIN_TWO_WORD_EXACT_CHARS: usize = 15;
const MIN_FUZZY_MEANINGFUL_TOKENS: usize = 3;
const FUZZY_JACCARD_DIRECT_THRESHOLD: f64 = 0.72;
const FUZZY_JACCARD_FALLBACK_THRESHOLD: f64 = 0.60;
const FUZZY_TRIGRAM_DICE_THRESHOLD: f64 = 0.86;
const FUZZY_LEVENSHTEIN_THRESHOLD: f64 = 0.85;

/// Additive `v44 -> v45` migration (`#7`):
/// - Adds virtual generated column `jobs.client_id_norm` extracting a trimmed non-empty string
///   or integer `$.client_id` from valid `client_metrics_json`.
/// - Creates partial covering index `idx_jobs_platform_client_id` on
///   `(platform, client_id_norm, sort_ts DESC, id DESC) WHERE client_id_norm IS NOT NULL`
///   so repeat-client lookups execute as an index seek with zero table scan.
pub(crate) fn migrate_v44_to_v45(conn: &mut Connection) -> Result<(), StorageError> {
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version >= 45 {
        return Ok(());
    }
    let tx = conn.transaction()?;
    ensure_generated_column(
        &tx,
        "jobs",
        "client_id_norm",
        "ALTER TABLE jobs ADD COLUMN client_id_norm TEXT GENERATED ALWAYS AS (
            CASE
                WHEN client_metrics_json IS NOT NULL
                 AND json_valid(client_metrics_json)
                 AND json_type(client_metrics_json, '$.client_id') IN ('text', 'integer')
                THEN NULLIF(TRIM(CAST(json_extract(client_metrics_json, '$.client_id') AS TEXT)), '')
                ELSE NULL
            END
        ) VIRTUAL",
    )?;
    tx.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_jobs_platform_client_id
             ON jobs(platform, client_id_norm, sort_ts DESC, id DESC)
             WHERE client_id_norm IS NOT NULL;",
    )?;
    tx.pragma_update(None, "user_version", 45_i64)?;
    tx.commit()?;
    Ok(())
}

/// Whether an earlier posting from the same client shows evidence of hiring.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PriorHireState {
    /// Confirmed hire (`in_progress`, `completed`, `work_started_at`, `completed_at`,
    /// `agreed_price`, or winning bid).
    Hired,
    /// Closed, cancelled, or removed without recorded hire.
    ClosedNoHire,
    /// Still listed as open with no recorded hire.
    OpenNoHire,
    /// Project status missing or unknown with no recorded hire.
    UnknownNoHire,
}

impl PriorHireState {
    pub fn is_hired(self) -> bool {
        matches!(self, PriorHireState::Hired)
    }

    pub fn short_label(self) -> &'static str {
        match self {
            PriorHireState::Hired => "Hired",
            PriorHireState::ClosedNoHire => "Closed",
            PriorHireState::OpenNoHire => "Open",
            PriorHireState::UnknownNoHire => "Status unknown",
        }
    }

    pub fn repost_reason_label(self) -> &'static str {
        match self {
            PriorHireState::Hired => "hired",
            PriorHireState::ClosedNoHire => "closed without hire",
            PriorHireState::OpenNoHire => "still open",
            PriorHireState::UnknownNoHire => "no hire recorded",
        }
    }
}

/// Summary of the user's prior bid/proposal on a repeat client's earlier job.
#[derive(Debug, Clone, PartialEq)]
pub struct PriorBidSummary {
    pub proposal_id: i64,
    pub status: ProposalStatus,
    pub outcome: Option<ProposalOutcome>,
    pub outcome_is_manual: bool,
    pub bid_amount: Option<f64>,
    pub currency: Option<String>,
    pub submitted_at: Option<DateTime<Utc>>,
    pub notes: Option<String>,
}

impl PriorBidSummary {
    /// Effective label respecting manual `outcome` overrides ahead of raw platform status.
    pub fn effective_label(&self) -> &'static str {
        match self.outcome {
            Some(ProposalOutcome::Won) => "Won",
            Some(ProposalOutcome::Lost) => "Lost",
            Some(ProposalOutcome::Withdrawn) => "Withdrawn",
            None => self.status.display_name(),
        }
    }

    pub fn is_won(&self) -> bool {
        matches!(self.outcome, Some(ProposalOutcome::Won))
            || (self.outcome.is_none()
                && matches!(
                    self.status,
                    ProposalStatus::InProgress | ProposalStatus::Completed
                ))
    }

    pub fn is_lost(&self) -> bool {
        matches!(self.outcome, Some(ProposalOutcome::Lost))
            || (self.outcome.is_none() && self.status == ProposalStatus::Excluded)
    }

    pub fn is_withdrawn(&self) -> bool {
        matches!(self.outcome, Some(ProposalOutcome::Withdrawn))
            || (self.outcome.is_none() && self.status == ProposalStatus::Withdrawn)
    }

    pub fn is_pending(&self) -> bool {
        self.outcome.is_none() && self.status == ProposalStatus::Pending
    }

    pub fn formatted_amount(&self) -> Option<String> {
        let amt = self.bid_amount?;
        if !amt.is_finite() || amt <= 0.0 {
            return None;
        }
        let rounded = amt.round() as i64;
        let currency = self
            .currency
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("USD");
        if currency.eq_ignore_ascii_case("USD") || currency == "$" {
            Some(format!("${rounded}"))
        } else {
            Some(format!("{rounded} {currency}"))
        }
    }
}

/// One archived job from the same `(platform, client_id)` (excluding the currently viewed job).
#[derive(Debug, Clone, PartialEq)]
pub struct ClientHistoryItem {
    pub job_id: i64,
    pub external_id: String,
    pub title: String,
    pub url: String,
    pub posted_at: DateTime<Utc>,
    pub is_hidden: bool,
    pub project_status: Option<ProjectStatus>,
    pub hire_state: PriorHireState,
    pub bid: Option<PriorBidSummary>,
    /// Merged trimmed note from `jobs.notes` and any linked non-hidden `proposals.notes`.
    pub notes: Option<String>,
    /// Similarity in `[0.0, 1.0]` when flagged as a likely non-hired repost of this job.
    pub repost_similarity: Option<f64>,
    pub is_repost: bool,
}

/// Repeat-client history and non-hired repost matches for one currently viewed job.
#[derive(Debug, Clone, PartialEq)]
pub struct ClientHistorySummary {
    pub platform: Platform,
    pub client_id: String,
    /// Other archived jobs from this `(platform, client_id)`, newest first.
    pub prior_jobs: Vec<ClientHistoryItem>,
    pub prior_bids_count: usize,
    pub won_count: usize,
    pub lost_count: usize,
    pub withdrawn_count: usize,
    pub pending_count: usize,
    pub other_bid_count: usize,
    pub notes_count: usize,
    pub repost_count: usize,
}

impl ClientHistorySummary {
    /// Earlier non-hired listings whose normalized titles strongly match the viewed job.
    pub fn reposts(&self) -> impl Iterator<Item = &ClientHistoryItem> {
        self.prior_jobs.iter().filter(|item| item.is_repost)
    }

    /// Compact single-line summary shared by the Inbox inspector rail and collapsed banner.
    pub fn compact_summary_line(&self) -> String {
        let mut parts = Vec::with_capacity(3);
        let job_count = self.prior_jobs.len();
        parts.push(if job_count == 1 {
            "1 prior job".to_string()
        } else {
            format!("{job_count} prior jobs")
        });

        if self.prior_bids_count > 0 {
            let bid_word = if self.prior_bids_count == 1 {
                "bid"
            } else {
                "bids"
            };
            let mut outcomes = Vec::new();
            if self.won_count > 0 {
                outcomes.push(format!("{} won", self.won_count));
            }
            if self.lost_count > 0 {
                outcomes.push(format!("{} lost", self.lost_count));
            }
            if self.withdrawn_count > 0 {
                outcomes.push(format!("{} withdrawn", self.withdrawn_count));
            }
            if self.pending_count > 0 {
                outcomes.push(format!("{} pending", self.pending_count));
            }
            if self.other_bid_count > 0 {
                outcomes.push(format!("{} other", self.other_bid_count));
            }
            if outcomes.is_empty() {
                parts.push(format!("{} {bid_word}", self.prior_bids_count));
            } else {
                parts.push(format!(
                    "{} {bid_word} ({})",
                    self.prior_bids_count,
                    outcomes.join(", ")
                ));
            }
        }

        if self.notes_count > 0 {
            parts.push(if self.notes_count == 1 {
                "1 note".to_string()
            } else {
                format!("{} notes", self.notes_count)
            });
        }

        parts.join(" · ")
    }
}

/// Raw job candidate passed into [`compute_client_history`] from SQLite or in-memory state.
#[derive(Debug, Clone)]
pub struct ClientHistoryCandidateJob {
    pub job_id: i64,
    pub external_id: String,
    pub title: String,
    pub url: String,
    pub posted_at: DateTime<Utc>,
    pub is_hidden: bool,
    pub project_status: Option<ProjectStatus>,
    pub has_hire_metadata: bool,
    pub notes: Option<String>,
    pub tracked_stop_reason: Option<TrackStopReason>,
    pub tracked_status: Option<ProjectStatus>,
}

/// Raw proposal row passed into [`compute_client_history`] from SQLite or in-memory state.
#[derive(Debug, Clone)]
pub struct ClientHistoryProposalInput {
    pub proposal_id: i64,
    pub job_id: Option<i64>,
    pub external_job_id: Option<String>,
    pub status: ProposalStatus,
    pub outcome: Option<ProposalOutcome>,
    pub outcome_is_manual: bool,
    pub bid_amount: Option<f64>,
    pub currency: Option<String>,
    pub submitted_at: Option<DateTime<Utc>>,
    pub updated_at: DateTime<Utc>,
    pub notes: Option<String>,
}

/// Normalizes an optional raw `client_id` by trimming whitespace and rejecting empty strings.
pub fn normalize_client_id(raw: Option<&str>) -> Option<&str> {
    raw.map(str::trim).filter(|s| !s.is_empty())
}

/// Extracts a normalized non-empty `client_id` from a JSON blob (`jobs.client_metrics_json`).
pub fn extract_client_id_from_metrics_json(raw: Option<&str>) -> Option<String> {
    let raw = raw?.trim();
    if raw.is_empty() {
        return None;
    }
    let metrics = ClientMetrics::from_json_str(raw)?;
    normalize_client_id(metrics.client_id.as_deref()).map(ToOwned::to_owned)
}

/// Normalizes a job title for deterministic Arabic/English repost comparison:
/// - Applies `radar_core::normalize_text` (diacritics, tatweel, bidi marks, hamza/alef,
///   teh marbuta, alef maksura, Arabic/Persian digits, lowercase).
/// - Strips punctuation/symbols into single ASCII spaces.
pub fn normalize_title_for_repost(title: &str) -> String {
    let base = normalize_text(title);
    let mut out = String::with_capacity(base.len());
    let mut prev_space = true;
    for ch in base.chars() {
        if ch.is_alphanumeric() {
            out.push(ch);
            prev_space = false;
        } else if !prev_space {
            out.push(' ');
            prev_space = true;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

fn is_arabic_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{0600}'..='\u{06FF}' | '\u{0750}'..='\u{077F}' | '\u{08A0}'..='\u{08FF}'
    )
}

fn is_repost_stopword(tok: &str) -> bool {
    matches!(
        tok,
        // English articles, prepositions, and generic listing boilerplate
        "a"
            | "an"
            | "the"
            | "for"
            | "to"
            | "of"
            | "in"
            | "on"
            | "at"
            | "and"
            | "or"
            | "with"
            | "by"
            | "is"
            | "are"
            | "be"
            | "need"
            | "needed"
            | "looking"
            | "wanted"
            | "urgent"
            | "asap"
            // Arabic (already passed through `radar_core::normalize_text`)
            | "في"
            | "من"
            | "علي"
            | "الي"
            | "عن"
            | "مع"
            | "او"
            | "هذا"
            | "هذه"
            | "تم"
            | "اليوم"
            | "عاجل"
            | "مطلوب"
            | "احتاج"
            | "اريد"
            | "ابحث"
            | "بشكل"
            | "فوري"
            | "لعمل"
    )
}

fn strip_arabic_definite_article(tok: &str) -> &str {
    if tok.chars().any(is_arabic_char)
        && tok.chars().count() >= 5
        && let Some(rest) = tok.strip_prefix("ال")
    {
        rest
    } else {
        tok
    }
}

fn meaningful_title_tokens(norm: &str) -> Vec<&str> {
    norm.split_whitespace()
        .filter(|tok| !is_repost_stopword(tok))
        .map(strip_arabic_definite_article)
        .filter(|tok| !tok.is_empty())
        .collect()
}

fn char_trigram_dice(a: &[char], b: &[char]) -> f64 {
    if a.len() < 3 || b.len() < 3 {
        return 0.0;
    }
    let mut map_a: HashMap<[char; 3], usize> = HashMap::new();
    for w in a.windows(3) {
        *map_a.entry([w[0], w[1], w[2]]).or_insert(0) += 1;
    }
    let mut inter = 0usize;
    let total_a = a.len() - 2;
    let total_b = b.len() - 2;
    for w in b.windows(3) {
        if let Some(count) = map_a.get_mut(&[w[0], w[1], w[2]])
            && *count > 0
        {
            *count -= 1;
            inter += 1;
        }
    }
    (2.0 * inter as f64) / (total_a + total_b) as f64
}

fn normalized_levenshtein(a: &[char], b: &[char]) -> f64 {
    let max_len = a.len().max(b.len());
    if max_len == 0 {
        return 1.0;
    }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut curr = vec![0usize; b.len() + 1];
    for (i, &ca) in a.iter().enumerate() {
        curr[0] = i + 1;
        for (j, &cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            curr[j + 1] = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    1.0 - (prev[b.len()] as f64 / max_len as f64)
}

/// Returns `Some(similarity)` in `[0.0, 1.0]` when two job titles are close enough to indicate
/// a likely repost, or `None` when they differ or are too short to match reliably.
pub fn title_repost_similarity(current_title: &str, earlier_title: &str) -> Option<f64> {
    let norm_a = normalize_title_for_repost(current_title);
    let norm_b = normalize_title_for_repost(earlier_title);
    let non_space_a = norm_a.chars().filter(|c| !c.is_whitespace()).count();
    let non_space_b = norm_b.chars().filter(|c| !c.is_whitespace()).count();
    let min_chars = non_space_a.min(non_space_b);
    if min_chars < MIN_REPOST_NON_SPACE_CHARS {
        return None;
    }

    let raw_toks_a = norm_a.split_whitespace().count();
    if norm_a == norm_b {
        if raw_toks_a >= 3 || min_chars >= MIN_TWO_WORD_EXACT_CHARS {
            return Some(1.0);
        }
        return None;
    }

    let toks_a = meaningful_title_tokens(&norm_a);
    let toks_b = meaningful_title_tokens(&norm_b);
    if toks_a.is_empty() || toks_b.is_empty() {
        return None;
    }

    let set_a: BTreeSet<&str> = toks_a.iter().copied().collect();
    let set_b: BTreeSet<&str> = toks_b.iter().copied().collect();
    if set_a == set_b && set_a.len() >= 2 {
        return Some(0.98);
    }

    if set_a.len() < MIN_FUZZY_MEANINGFUL_TOKENS || set_b.len() < MIN_FUZZY_MEANINGFUL_TOKENS {
        return None;
    }

    let inter = set_a.intersection(&set_b).count();
    let union = set_a.union(&set_b).count();
    if union == 0 {
        return None;
    }
    let jaccard = inter as f64 / union as f64;
    if jaccard >= FUZZY_JACCARD_DIRECT_THRESHOLD {
        return Some(jaccard);
    }
    if jaccard >= FUZZY_JACCARD_FALLBACK_THRESHOLD {
        let joined_a: Vec<char> = toks_a.join(" ").chars().collect();
        let joined_b: Vec<char> = toks_b.join(" ").chars().collect();
        let trigram = char_trigram_dice(&joined_a, &joined_b);
        if trigram >= FUZZY_TRIGRAM_DICE_THRESHOLD {
            let lev = normalized_levenshtein(&joined_a, &joined_b);
            if lev >= FUZZY_LEVENSHTEIN_THRESHOLD {
                return Some(trigram.min(lev));
            }
        }
    }
    None
}

fn classify_prior_hire_state(
    candidate: &ClientHistoryCandidateJob,
    bid: Option<&PriorBidSummary>,
) -> PriorHireState {
    let effective_status = candidate.tracked_status.or(candidate.project_status);
    if candidate.has_hire_metadata
        || matches!(
            effective_status,
            Some(ProjectStatus::InProgress | ProjectStatus::Completed)
        )
        || bid.is_some_and(PriorBidSummary::is_won)
    {
        return PriorHireState::Hired;
    }
    if effective_status == Some(ProjectStatus::Closed)
        || matches!(
            candidate.tracked_stop_reason,
            Some(TrackStopReason::Removed404 | TrackStopReason::ClosedNotApplied)
        )
        || bid.is_some_and(|b| {
            b.outcome.is_none()
                && matches!(b.status, ProposalStatus::Closed | ProposalStatus::Cancelled)
        })
    {
        return PriorHireState::ClosedNoHire;
    }
    if effective_status == Some(ProjectStatus::Open) {
        return PriorHireState::OpenNoHire;
    }
    PriorHireState::UnknownNoHire
}

fn proposal_priority(p: &ClientHistoryProposalInput) -> (bool, bool, DateTime<Utc>, i64) {
    (
        p.outcome_is_manual,
        p.outcome.is_some(),
        p.submitted_at.unwrap_or(p.updated_at),
        p.proposal_id,
    )
}

/// Pure repeat-client history and repost-detection builder shared by SQLite queries and
/// in-memory demo/test views.
#[allow(clippy::too_many_arguments)]
pub fn compute_client_history(
    platform: Platform,
    client_id: &str,
    current_job_id: i64,
    current_title: &str,
    current_posted_at: DateTime<Utc>,
    candidates: Vec<ClientHistoryCandidateJob>,
    proposals: &[ClientHistoryProposalInput],
) -> Option<ClientHistorySummary> {
    let client_id = normalize_client_id(Some(client_id))?;

    let mut by_job_id: HashMap<i64, Vec<&ClientHistoryProposalInput>> = HashMap::new();
    let mut by_ext_id: HashMap<&str, Vec<&ClientHistoryProposalInput>> = HashMap::new();
    for prop in proposals {
        if let Some(jid) = prop.job_id {
            by_job_id.entry(jid).or_default().push(prop);
        } else if let Some(ext) = prop
            .external_job_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            by_ext_id.entry(ext).or_default().push(prop);
        }
    }

    let mut prior_jobs = Vec::new();
    let mut prior_bids_count = 0usize;
    let mut won_count = 0usize;
    let mut lost_count = 0usize;
    let mut withdrawn_count = 0usize;
    let mut pending_count = 0usize;
    let mut other_bid_count = 0usize;
    let mut notes_count = 0usize;
    let mut repost_count = 0usize;

    for cand in candidates {
        if cand.job_id == current_job_id {
            continue;
        }
        let mut matched_props: Vec<&ClientHistoryProposalInput> = Vec::new();
        if let Some(list) = by_job_id.get(&cand.job_id) {
            matched_props.extend(list.iter().copied());
        }
        let ext_trimmed = cand.external_id.trim();
        if !ext_trimmed.is_empty()
            && let Some(list) = by_ext_id.get(ext_trimmed)
        {
            for p in list {
                if !matched_props
                    .iter()
                    .any(|existing| existing.proposal_id == p.proposal_id)
                {
                    matched_props.push(*p);
                }
            }
        }
        matched_props.sort_by_key(|p| std::cmp::Reverse(proposal_priority(p)));

        let mut merged_notes = cand
            .notes
            .clone()
            .and_then(|n| merge_linked_note(Some(&n), None));
        for p in &matched_props {
            merged_notes = merge_linked_note(merged_notes.as_deref(), p.notes.as_deref());
        }

        let bid = matched_props.first().map(|p| PriorBidSummary {
            proposal_id: p.proposal_id,
            status: p.status,
            outcome: p.outcome,
            outcome_is_manual: p.outcome_is_manual,
            bid_amount: p.bid_amount,
            currency: p.currency.clone(),
            submitted_at: p.submitted_at,
            notes: p
                .notes
                .clone()
                .and_then(|n| merge_linked_note(Some(&n), None)),
        });

        let hire_state = classify_prior_hire_state(&cand, bid.as_ref());
        let is_earlier = cand.posted_at < current_posted_at
            || (cand.posted_at == current_posted_at && cand.job_id < current_job_id);
        let repost_similarity = if is_earlier && !hire_state.is_hired() {
            title_repost_similarity(current_title, &cand.title)
        } else {
            None
        };
        let is_repost = repost_similarity.is_some();

        if let Some(ref b) = bid {
            prior_bids_count += 1;
            if b.is_won() {
                won_count += 1;
            } else if b.is_lost() {
                lost_count += 1;
            } else if b.is_withdrawn() {
                withdrawn_count += 1;
            } else if b.is_pending() {
                pending_count += 1;
            } else {
                other_bid_count += 1;
            }
        }
        if merged_notes.is_some() {
            notes_count += 1;
        }
        if is_repost {
            repost_count += 1;
        }

        prior_jobs.push(ClientHistoryItem {
            job_id: cand.job_id,
            external_id: cand.external_id,
            title: cand.title,
            url: cand.url,
            posted_at: cand.posted_at,
            is_hidden: cand.is_hidden,
            project_status: cand.tracked_status.or(cand.project_status),
            hire_state,
            bid,
            notes: merged_notes,
            repost_similarity,
            is_repost,
        });
    }

    if prior_jobs.is_empty() {
        return None;
    }

    prior_jobs.sort_by(|a, b| {
        b.posted_at
            .cmp(&a.posted_at)
            .then_with(|| b.job_id.cmp(&a.job_id))
    });

    Some(ClientHistorySummary {
        platform,
        client_id: client_id.to_string(),
        prior_jobs,
        prior_bids_count,
        won_count,
        lost_count,
        withdrawn_count,
        pending_count,
        other_bid_count,
        notes_count,
        repost_count,
    })
}

/// Computes repeat-client history directly from in-memory jobs/proposals (demo/headless views
/// without a live SQLite `DesktopStore`).
pub fn compute_client_history_in_memory(
    current: &DesktopJob,
    all_jobs: &[DesktopJob],
    proposals: &[ProposalRecord],
    tracked_jobs: &BTreeMap<String, TrackedJob>,
) -> Option<ClientHistorySummary> {
    let client_id =
        extract_client_id_from_metrics_json(current.job.client_metrics_json.as_deref())?;
    let current_ts = current.job.posted_at.unwrap_or(current.job.scraped_at);

    let candidates: Vec<ClientHistoryCandidateJob> = all_jobs
        .iter()
        .filter(|j| j.id != current.id && j.job.platform == current.job.platform)
        .filter(|j| {
            extract_client_id_from_metrics_json(j.job.client_metrics_json.as_deref()).as_deref()
                == Some(client_id.as_str())
        })
        .map(|j| {
            let tracked = tracked_jobs.get(&j.job.composite_key());
            ClientHistoryCandidateJob {
                job_id: j.id,
                external_id: j.job.external_id.clone(),
                title: j.job.title.clone(),
                url: j.job.url.clone(),
                posted_at: j.job.posted_at.unwrap_or(j.job.scraped_at),
                is_hidden: j.is_hidden,
                project_status: j.job.project_status,
                has_hire_metadata: j.job.work_started_at.is_some()
                    || j.job.completed_at.is_some()
                    || j.job.agreed_price.is_some(),
                notes: j.notes.clone(),
                tracked_stop_reason: tracked.and_then(|t| t.stop_reason),
                tracked_status: tracked
                    .and_then(|t| t.latest_snapshot.as_ref())
                    .and_then(|s| s.project_status),
            }
        })
        .collect();
    if candidates.is_empty() {
        return None;
    }

    let prop_inputs: Vec<ClientHistoryProposalInput> = proposals
        .iter()
        .filter(|p| !p.is_hidden && p.platform == current.job.platform)
        .map(|p| ClientHistoryProposalInput {
            proposal_id: p.id,
            job_id: p.job_id,
            external_job_id: p.external_job_id.clone(),
            status: p.status,
            outcome: p.outcome,
            outcome_is_manual: false,
            bid_amount: p.bid_amount,
            currency: p.currency.clone(),
            submitted_at: p.submitted_at,
            updated_at: p.updated_at,
            notes: p.notes.clone(),
        })
        .collect();

    compute_client_history(
        current.job.platform,
        &client_id,
        current.id,
        &current.job.title,
        current_ts,
        candidates,
        &prop_inputs,
    )
}

fn load_client_history_proposals(
    conn: &Connection,
    platform: Platform,
    job_ids: &[i64],
    ext_ids: &[&str],
) -> Result<Vec<ClientHistoryProposalInput>, StorageError> {
    let mut out = Vec::new();
    let mut seen_ids = BTreeSet::new();

    if !job_ids.is_empty() {
        let placeholders = std::iter::repeat_n("?", job_ids.len())
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "SELECT id, job_id, external_job_id, status, outcome, outcome_is_manual != 0,
                    bid_amount, currency, submitted_at, updated_at, notes
             FROM proposals
             WHERE is_hidden = 0
               AND platform = ?
               AND job_id IN ({placeholders})"
        );
        let mut params: Vec<rusqlite::types::Value> = Vec::with_capacity(job_ids.len() + 1);
        params.push(rusqlite::types::Value::Text(platform.as_str().to_string()));
        for &jid in job_ids {
            params.push(rusqlite::types::Value::Integer(jid));
        }
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(params), row_to_proposal_input)?;
        for row in rows {
            let p = row?;
            if seen_ids.insert(p.proposal_id) {
                out.push(p);
            }
        }
    }

    if !ext_ids.is_empty() {
        let placeholders = std::iter::repeat_n("?", ext_ids.len())
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "SELECT id, job_id, external_job_id, status, outcome, outcome_is_manual != 0,
                    bid_amount, currency, submitted_at, updated_at, notes
             FROM proposals
             WHERE is_hidden = 0
               AND platform = ?
               AND job_id IS NULL
               AND external_job_id IN ({placeholders})"
        );
        let mut params: Vec<rusqlite::types::Value> = Vec::with_capacity(ext_ids.len() + 1);
        params.push(rusqlite::types::Value::Text(platform.as_str().to_string()));
        for ext in ext_ids {
            params.push(rusqlite::types::Value::Text((*ext).to_string()));
        }
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(params), row_to_proposal_input)?;
        for row in rows {
            let p = row?;
            if seen_ids.insert(p.proposal_id) {
                out.push(p);
            }
        }
    }

    Ok(out)
}

fn row_to_proposal_input(r: &rusqlite::Row<'_>) -> rusqlite::Result<ClientHistoryProposalInput> {
    let status_raw = col_opt_str(r, 3)?.unwrap_or("unknown");
    let outcome_raw = col_opt_str(r, 4)?;
    let updated_at = col_dt(r, 9)?.unwrap_or_else(Utc::now);
    Ok(ClientHistoryProposalInput {
        proposal_id: r.get(0)?,
        job_id: r.get(1)?,
        external_job_id: r.get(2)?,
        status: ProposalStatus::from_str(status_raw).unwrap_or(ProposalStatus::Unknown),
        outcome: outcome_raw.and_then(|s| ProposalOutcome::from_str(s).ok()),
        outcome_is_manual: r.get(5)?,
        bid_amount: r.get(6)?,
        currency: r.get(7)?,
        submitted_at: col_dt(r, 8)?,
        updated_at,
        notes: r.get(10)?,
    })
}

pub(crate) const CLIENT_HISTORY_CANDIDATES_SQL: &str =
    "SELECT j.id, j.external_id, j.title, j.url, j.sort_ts, j.is_hidden,
            j.project_status, j.work_started_at, j.completed_at, j.agreed_price,
            j.notes, t.stop_reason, t.latest_snapshot_json
     FROM jobs j
     LEFT JOIN tracked_jobs t
       ON t.platform = j.platform AND t.external_id = j.external_id
     WHERE j.platform = ?1
       AND j.client_id_norm = ?2
       AND j.id != ?3
     ORDER BY j.sort_ts DESC, j.id DESC
     LIMIT ?4";

impl DesktopStore {
    /// Looks up prior jobs, bids, outcomes, notes, and non-hired reposts matching the same
    /// `(platform, client_id)` as `job_id`, strictly against local SQLite with no network calls.
    pub fn get_client_history_for_job(
        &self,
        job_id: i64,
    ) -> Result<Option<ClientHistorySummary>, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let target: Option<(String, Option<String>, String, String)> = conn
            .prepare_cached(
                "SELECT platform, client_id_norm, title, sort_ts
                 FROM jobs
                 WHERE id = ?1",
            )?
            .query_row(params![job_id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .optional()?;
        let Some((platform_raw, Some(client_id), current_title, current_sort_ts)) = target else {
            return Ok(None);
        };
        let Ok(platform) = Platform::from_str(&platform_raw) else {
            return Ok(None);
        };
        let Some(client_id) = normalize_client_id(Some(&client_id)) else {
            return Ok(None);
        };
        let current_ts = parse_dt_ref(Some(&current_sort_ts)).unwrap_or_else(Utc::now);

        let mut stmt = conn.prepare_cached(CLIENT_HISTORY_CANDIDATES_SQL)?;
        let candidates: Vec<ClientHistoryCandidateJob> = stmt
            .query_map(
                params![
                    platform.as_str(),
                    client_id,
                    job_id,
                    MAX_PRIOR_JOBS_SCAN as i64
                ],
                |r| {
                    let status_raw = col_opt_str(r, 6)?;
                    let work_started = col_opt_str(r, 7)?;
                    let completed_at = col_opt_str(r, 8)?;
                    let agreed_price: Option<f64> = r.get(9)?;
                    let stop_reason_raw = col_opt_str(r, 11)?;
                    let snap_json = col_opt_str(r, 12)?;
                    let tracked_status = snap_json
                        .and_then(|s| serde_json::from_str::<TrackedSnapshot>(s).ok())
                        .and_then(|sn| sn.project_status);
                    Ok(ClientHistoryCandidateJob {
                        job_id: r.get(0)?,
                        external_id: r.get(1)?,
                        title: r.get(2)?,
                        url: r.get(3)?,
                        posted_at: col_dt(r, 4)?.unwrap_or_else(Utc::now),
                        is_hidden: r.get::<_, i64>(5)? != 0,
                        project_status: status_raw.and_then(|s| ProjectStatus::from_str(s).ok()),
                        has_hire_metadata: work_started.is_some()
                            || completed_at.is_some()
                            || agreed_price.is_some(),
                        notes: r.get(10)?,
                        tracked_stop_reason: stop_reason_raw
                            .and_then(|s| TrackStopReason::from_str(s).ok()),
                        tracked_status,
                    })
                },
            )?
            .collect::<Result<Vec<_>, _>>()?;

        if candidates.is_empty() {
            return Ok(None);
        }

        let job_ids: Vec<i64> = candidates.iter().map(|c| c.job_id).collect();
        let ext_ids: Vec<&str> = candidates
            .iter()
            .map(|c| c.external_id.trim())
            .filter(|s| !s.is_empty())
            .collect();
        let proposals = load_client_history_proposals(&conn, platform, &job_ids, &ext_ids)?;

        Ok(compute_client_history(
            platform,
            client_id,
            job_id,
            &current_title,
            current_ts,
            candidates,
            &proposals,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_title_handles_arabic_diacritics_tatweel_and_punctuation() {
        let a = "مَطْلُووب: بَرْمَجَةُ مَوقِع إلكتروني — WordPress!";
        let b = "مطلوب برمجة موقع الكتروني wordpress";
        assert_eq!(
            normalize_title_for_repost(a),
            "مطلووب برمجه موقع الكتروني wordpress"
        );
        assert_eq!(
            normalize_title_for_repost("تطـــوير تطبيـق أندرويد (Flutter/Firebase)"),
            "تطوير تطبيق اندرويد flutter firebase"
        );
        assert_eq!(
            normalize_title_for_repost(b),
            "مطلوب برمجه موقع الكتروني wordpress"
        );
    }

    #[test]
    fn title_similarity_flags_arabic_and_english_reposts_and_rejects_short_or_distinct() {
        // Exact & normalized Arabic reposts
        assert!(
            title_repost_similarity(
                "مطلوب تطوير متجر إلكتروني متكامل باستخدام ووكومرس",
                "تطوير متجر الكتروني متكامل باستخدام ووكوميرس!"
            )
            .is_some()
        );
        assert!(
            title_repost_similarity(
                "عاجل: مطلوب تصميم واجهات تطبيق توصيل طلبات احترافي",
                "تصميم واجهات التطبيق توصيل طلبات احترافي"
            )
            .is_some()
        );
        // English repost with punctuation/filler change
        assert!(
            title_repost_similarity(
                "Urgent: Build a REST API scraper service in Rust!",
                "Need build REST API scraper service in Rust"
            )
            .is_some()
        );
        // Distinct Arabic projects sharing generic template
        assert!(
            title_repost_similarity(
                "مطلوب تصميم شعار احترافي لشركة عقارات",
                "مطلوب تصميم موقع الكتروني لشركة عقارات"
            )
            .is_none()
        );
        // Distinct English microservices sharing prefix
        assert!(
            title_repost_similarity(
                "Build REST API service in Rust for billing",
                "Build REST API service in Rust for invoices"
            )
            .is_none()
        );
        // Short titles safely skipped
        assert!(title_repost_similarity("Logo", "Logo").is_none());
        assert!(title_repost_similarity("تصميم شعار", "تصميم شعار").is_none());
        assert!(title_repost_similarity("Fix bug", "Fix bug").is_none());
        assert!(title_repost_similarity("تعديل بسيط في موقع", "تعديل بسيط في متجر").is_none());
    }
}
